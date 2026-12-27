//! yt-dlp 子进程运行器：启动、按 CR/LF 切段解析进度、取消杀进程与 `*.part` 残留清理。
//!
//! @author mkc
//! @date 2026-12-27 11:11:40
//! @update mkc
//! @updateDate 2026-12-27 12:46:30
//! @update mkc
//! @updateDate 2026-12-27 14:37:46

use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, BufReader};
use tokio::sync::mpsc::UnboundedSender;

use super::args::{build_yt_dlp_args, DownloadJob};
use super::progress::{parse_download_line, parse_phase_line, parse_playlist_item, DownloadProgress, Phase};
use super::tools::{resolve_tool, tool_missing_hint};

/// 引擎可执行与前置参数：测试注入假脚本，生产默认 `yt-dlp` 无前缀。
///
/// @author mkc
/// @date 2026-12-27 11:11:40
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub program: String,
    pub prefix_args: Vec<String>,
}

/// 默认配置：优先 EXE 同目录的 `yt-dlp.exe`，未命中退回 PATH 上的 `yt-dlp`，不带前置参数。
///
/// @return 生产环境用的 EngineConfig
/// @author mkc
/// @date 2026-12-27 11:11:40
/// @update mkc
/// @updateDate 2026-12-27 13:06:07
impl Default for EngineConfig {
    fn default() -> Self {
        Self { program: resolve_tool("yt-dlp").display().to_string(), prefix_args: vec![] }
    }
}

/// 运行器推给队列的事件：进度更新或任务收尾。
/// `item` 为最近一次 `Downloading item N of M` 解析结果，随进度事件透传给队列做页码映射。
/// `phase` 为最近一次阶段行（Destination/Merger）解析结果，视频模式的进度条靠它区分双轨与合并。
///
/// @author mkc
/// @date 2026-12-27 11:11:40
/// @update mkc
/// @updateDate 2026-12-27 12:36:35
/// @update mkc
/// @updateDate 2026-12-27 14:37:46
pub enum RunnerEvent {
    Progress { task_id: i64, progress: DownloadProgress, item: Option<(u32, u32)>, phase: Option<Phase> },
    Finished { task_id: i64, result: Result<(), String> },
}

/// 启动唯一 yt-dlp 子进程并把进度事件推给队列；调用方保证全局只有一个 run 在飞。
/// 启动前主动清理本专辑目录的 `*.part` 残留，避免同 id 重下互相干扰。
/// 取消时先 `taskkill /T /F` 杀整棵进程树：`start_kill` 只杀直接子进程，yt-dlp 派生的 ffmpeg 会存活继续写文件。
/// 输出按块读取并以 CR 或 LF 切段后 lossy 解码：yt-dlp 的百分比重写段用 `\r` 分隔、
/// 整块只以 `\n` 收尾，只按 `\n` 读行会把一块更新当成一行导致解析全落空。
/// yt-dlp 中文歌名在 GBK 控制台编码下会吐非 UTF-8 字节，
/// 严格 `lines()` 遇首个畸形行即报错中断整个任务；注入 `PYTHONIOENCODING` 从源头强制 UTF-8，双保险。
///
/// @param task_id 队列任务号，原样回写在事件里
/// @param job 下载输入
/// @param cfg 可执行与前置参数（测试注入假脚本用）
/// @param cancel 置 true 后杀掉子进程并以 Err("已取消 …") 收尾
/// @param tx 事件出口，接收端断开只停止转发不中断下载
///
/// @author mkc
/// @date 2026-12-27 11:11:40
/// @update mkc
/// @updateDate 2026-12-27 11:16:11
/// @update mkc
/// @updateDate 2026-12-27 11:44:32
/// @update mkc
/// @updateDate 2026-12-27 12:36:35
/// @update mkc
/// @updateDate 2026-12-27 12:46:30
/// @update mkc
/// @updateDate 2026-12-27 13:06:07
/// @update mkc
/// @updateDate 2026-12-27 14:37:46
pub async fn run(
    task_id: i64,
    job: &DownloadJob,
    cfg: &EngineConfig,
    cancel: Arc<AtomicBool>,
    tx: UnboundedSender<RunnerEvent>,
) {
    clean_part_files(&job.out_dir);
    let mut cmd = tokio::process::Command::new(&cfg.program);
    cmd.args(&cfg.prefix_args)
        .args(build_yt_dlp_args(job))
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        // tokio::process::Command 在 Windows 上自带 creation_flags，无需 std 扩展 trait
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            // 裸名回退 PATH 后仍找不到才报 NotFound，此时给可操作的放置指引而非系统报错原文
            let msg = if e.kind() == std::io::ErrorKind::NotFound {
                tool_missing_hint("yt-dlp")
            } else {
                format!("启动失败：{e}")
            };
            let _ = tx.send(RunnerEvent::Finished { task_id, result: Err(msg) });
            return;
        }
    };

    let stdout = child.stdout.take().expect("piped stdout");
    let mut reader = BufReader::new(stdout);
    // 分块读取 + CR/LF 切段 + lossy 解码：残留非 UTF-8 字节只污染当段，不再让整任务以读流出错收尾
    let mut acc: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    // 条目行先于进度行出现，记住最近一条供后续进度段携带
    let mut current_item: Option<(u32, u32)> = None;
    // 阶段行（Destination/Merger）先于对应进度段出现，记住最近一条随进度携带
    let mut current_phase: Option<Phase> = None;
    // 取消轮询用 interval 而非每轮重建 sleep：进度行密集时 sleep 分支永远轮不到，取消延迟无上界
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(500));
    let finish = loop {
        tokio::select! {
            maybe = reader.read(&mut chunk) => match maybe {
                Ok(n) if n == 0 => {
                    // EOF：无分隔符的尾段按完整段处理，进度不能因缺换行丢掉
                    drain_segments(&mut acc, true, task_id, &mut current_item, &mut current_phase, &tx);
                    break child.wait().await.ok();
                }
                Ok(n) => {
                    acc.extend_from_slice(&chunk[..n]);
                    drain_segments(&mut acc, false, task_id, &mut current_item, &mut current_phase, &tx);
                }
                Err(_) => {
                    drain_segments(&mut acc, true, task_id, &mut current_item, &mut current_phase, &tx);
                    break None;
                }
            },
            _ = tick.tick() => {
                if cancel.load(Ordering::SeqCst) {
                    kill_process_tree(child.id());
                    let _ = child.start_kill();
                    let _ = tx.send(RunnerEvent::Finished {
                        task_id,
                        result: Err("已取消（子进程终止）".into()),
                    });
                    return;
                }
            }
        }
    };

    match finish {
        Some(status) if status.success() => {
            let _ = tx.send(RunnerEvent::Finished { task_id, result: Ok(()) });
        }
        _ if cancel.load(Ordering::SeqCst) => {
            let _ = tx.send(RunnerEvent::Finished {
                task_id,
                result: Err("已取消（子进程终止）".into()),
            });
        }
        Some(status) => {
            let _ = tx.send(RunnerEvent::Finished {
                task_id,
                result: Err(format!("yt-dlp 退出码 {:?}", status.code())),
            });
        }
        None => {
            let _ = tx.send(RunnerEvent::Finished { task_id, result: Err("读取子进程输出失败".into()) });
        }
    }
}

/// 从累计缓冲里切出所有以 CR 或 LF 结尾的完整段并逐段解析；连续分隔符产生的空段直接丢弃。
/// 未闭合的尾段留在缓冲里等下一次读取；EOF 或读流出错时置 `flush` 把尾段也当完整段消费。
///
/// @param acc 跨读取累积的原始字节，消费掉的段会从中移除
/// @param flush true 表示输入已结束，残留字节即便无分隔符也按完整段处理
/// @param task_id 回写在进度事件里的队列任务号
/// @param current_item 最近一次条目行解析结果，随条目段更新
/// @param current_phase 最近一次阶段行解析结果，随阶段段更新
/// @param tx 事件出口
///
/// @author mkc
/// @date 2026-12-27 12:46:30
/// @update mkc
/// @updateDate 2026-12-27 14:37:46
fn drain_segments(
    acc: &mut Vec<u8>,
    flush: bool,
    task_id: i64,
    current_item: &mut Option<(u32, u32)>,
    current_phase: &mut Option<Phase>,
    tx: &UnboundedSender<RunnerEvent>,
) {
    loop {
        let end = match acc.iter().position(|&b| b == b'\r' || b == b'\n') {
            Some(pos) => pos + 1,
            None if flush && !acc.is_empty() => acc.len(),
            None => break,
        };
        let segment: Vec<u8> = acc.drain(..end).collect();
        let decoded = String::from_utf8_lossy(&segment).into_owned();
        let line = decoded.trim_matches(|c| c == '\r' || c == '\n');
        if line.is_empty() {
            continue;
        }
        if let Some(item) = parse_playlist_item(line) {
            *current_item = Some(item);
        }
        // 阶段先于百分比解析：同一批输出里 Destination 行要生效在紧随的进度段上
        if let Some(phase) = parse_phase_line(line) {
            *current_phase = Some(phase);
        }
        if let Some(p) = parse_download_line(line) {
            let _ = tx.send(RunnerEvent::Progress {
                task_id,
                progress: p,
                item: *current_item,
                phase: *current_phase,
            });
        }
    }
}

/// 杀掉子进程整棵进程树：`start_kill` 只杀直接子进程，yt-dlp 派生的 ffmpeg 等孙进程需 `taskkill /T /F` 兜底。
/// 应用仅发 Windows，故不做 cfg 门控；进程已退出或 taskkill 失败一律静默容忍，后续 `start_kill` 仍会收尾。
///
/// @param pid 子进程 PID（`Child::id` 在进程已回收时返回 None，此时跳过）
/// @author mkc
/// @date 2026-12-27 11:16:11
fn kill_process_tree(pid: Option<u32>) {
    let Some(pid) = pid else {
        return;
    };
    let mut cmd = std::process::Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd.status();
}

/// 删掉专辑目录里所有 `*.part` 残留（同目录任务已全局串行，不存在误删在途文件）。
///
/// @param dir 专辑输出目录；目录不存在时静默跳过
/// @author mkc
/// @date 2026-12-27 11:11:40
fn clean_part_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.path().extension().is_some_and(|x| x == "part") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
