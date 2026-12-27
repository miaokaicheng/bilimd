//! 子进程运行器集成测试：用假 PowerShell 脚本冒充 yt-dlp，验证进度、成功收尾与取消杀进程。
//!
//! @author mkc
//! @date 2026-12-27 11:09:30

use std::path::PathBuf;
use std::process::Command as StdCommand;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bilimd_app::engine::args::DownloadJob;
use bilimd_app::engine::runner::{run, EngineConfig, RunnerEvent};
use tokio::sync::mpsc;

/// 集成测试 fixture 目录（随 crate 源码走，不依赖运行位置）。
///
/// @return tests/fixtures 的绝对路径
/// @author mkc
/// @date 2026-12-27 11:09:30
fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// 构造假引擎配置：program 指向 powershell，前置参数直接跑指定 fixture 脚本。
///
/// @param script fixture 脚本绝对路径
/// @return 可注入 run 的 EngineConfig
/// @author mkc
/// @date 2026-12-27 11:09:30
fn fake_cfg(script: &str) -> EngineConfig {
    EngineConfig {
        program: "powershell".into(),
        prefix_args: vec!["-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script.into()],
    }
}

/// 构造最小可运行的下载任务输入，输出目录指向临时目录。
///
/// @param dir 本次测试专属的输出目录
/// @return DownloadJob
/// @author mkc
/// @date 2026-12-27 11:09:30
/// @update mkc
/// @updateDate 2026-12-27 15:12:40
/// @update mkc
/// @updateDate 2026-12-27 17:57:12
fn job_for(dir: &PathBuf) -> DownloadJob {
    DownloadJob {
        bvid: "BV1Zj411f7gF".into(),
        pages: vec![1],
        out_dir: dir.clone(),
        album_title: "t".into(),
        multi_part: false,
        video: false,
        cookies: None,
        height: None,
    }
}

/// 前置校验：本机 PowerShell 能跑 fixture，否则集成测试没有意义。
///
/// @author mkc
/// @date 2026-12-27 11:09:30
#[test]
fn fake_script_runs() {
    let out = StdCommand::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &fixture_dir().join("fake_ytdlp.ps1").display().to_string(),
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
}

/// 跑完整流程：先收到进度事件，进程 0 退出后收到 Ok 收尾。
///
/// @author mkc
/// @date 2026-12-27 11:09:30
#[tokio::test]
async fn run_emits_progress_then_finished_ok() {
    let dir = std::env::temp_dir().join("bilimd-runner-ok");
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = fake_cfg(&fixture_dir().join("fake_ytdlp.ps1").display().to_string());
    let job = job_for(&dir);
    let (tx, mut rx) = mpsc::unbounded_channel();
    run(1, &job, &cfg, Arc::new(AtomicBool::new(false)), tx).await;
    let mut saw_progress = false;
    let mut finished = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            RunnerEvent::Progress { .. } => saw_progress = true,
            RunnerEvent::Finished { result, .. } => {
                finished = Some(result);
                break;
            }
        }
    }
    assert!(saw_progress, "未收到进度事件");
    assert!(matches!(finished, Some(Ok(()))));
    std::fs::remove_dir_all(&dir).ok();
}

/// 非 UTF-8（GBK）输出行必须被 lossy 容忍：首行是裸 cp936 字节，第二行才是有效进度，
/// 任务仍应收到进度并以 Ok 收尾，而不是读流出错终止。
///
/// @author mkc
/// @date 2026-12-27 11:44:32
#[tokio::test]
async fn run_survives_non_utf8_lines() {
    let dir = std::env::temp_dir().join("bilimd-runner-gbk");
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = fake_cfg(&fixture_dir().join("fake_ytdlp_gbk.ps1").display().to_string());
    let job = job_for(&dir);
    let (tx, mut rx) = mpsc::unbounded_channel();
    run(3, &job, &cfg, Arc::new(AtomicBool::new(false)), tx).await;
    let mut progress_count = 0;
    let mut finished = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            RunnerEvent::Progress { .. } => progress_count += 1,
            RunnerEvent::Finished { result, .. } => {
                finished = Some(result);
                break;
            }
        }
    }
    assert!(progress_count >= 1, "非 UTF-8 行后进度事件丢失");
    let err = match finished {
        Some(Ok(())) => None,
        Some(Err(e)) => Some(e),
        None => Some("未收到 Finished 事件".into()),
    };
    assert!(err.is_none(), "期望 Ok 收尾，实际：{}", err.unwrap());
    std::fs::remove_dir_all(&dir).ok();
}

/// 真实 yt-dlp 把百分比重写用 CR 分隔写进同一块输出：按 \n 读行会把整块当一行，
/// 锚定解析全落空（0 个进度事件）；按 CR/LF 切段后应收到至少 3 个进度事件。
///
/// @author mkc
/// @date 2026-12-27 12:46:30
#[tokio::test]
async fn run_parses_cr_separated_updates() {
    let dir = std::env::temp_dir().join("bilimd-runner-cr");
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = fake_cfg(&fixture_dir().join("fake_ytdlp_cr.ps1").display().to_string());
    let job = job_for(&dir);
    let (tx, mut rx) = mpsc::unbounded_channel();
    run(4, &job, &cfg, Arc::new(AtomicBool::new(false)), tx).await;
    let mut events = Vec::new();
    let mut finished = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            RunnerEvent::Progress { progress, item, .. } => events.push((progress, item)),
            RunnerEvent::Finished { result, .. } => {
                finished = Some(result);
                break;
            }
        }
    }
    assert!(events.len() >= 3, "CR 分隔段未全部解析为进度事件，实际 {} 个", events.len());
    assert_eq!(events[0].1, Some((1, 1)), "进度事件应携带条目行解析结果");
    assert!((events[0].0.percent - 0.0).abs() < 1e-9);
    assert!(events[0].0.speed_bps.is_none(), "Unknown B/s 不应解析成速率");
    assert!(matches!(finished, Some(Ok(()))));
    std::fs::remove_dir_all(&dir).ok();
}

/// 300ms 后置取消位，runner 应在下一个 500ms 轮询点杀进程并报「已取消」。
///
/// @author mkc
/// @date 2026-12-27 11:09:30
#[tokio::test]
async fn run_reports_cancelled_when_flag_set() {
    let dir = std::env::temp_dir().join("bilimd-runner-cancel");
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = fake_cfg(&fixture_dir().join("fake_ytdlp_slow.ps1").display().to_string());
    let job = job_for(&dir);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        c2.store(true, Ordering::SeqCst);
    });
    let started = std::time::Instant::now();
    run(2, &job, &cfg, cancel, tx).await;
    let elapsed = started.elapsed();
    let mut err = None;
    while let Some(ev) = rx.recv().await {
        if let RunnerEvent::Finished { result, .. } = ev {
            err = Some(result);
            break;
        }
    }
    let msg = err.unwrap().unwrap_err();
    assert!(msg.contains("取消"), "期望取消文案，实际：{msg}");
    // 取消应在秒级生效，而不是等慢脚本 30s 自然跑完
    assert!(elapsed < std::time::Duration::from_secs(5), "取消未在 5s 内生效，实际耗时 {elapsed:?}");
    std::fs::remove_dir_all(&dir).ok();
}
