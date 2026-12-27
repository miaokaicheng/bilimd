//! ffmpeg 转码与分辨率探测：把下载产物 m4a/m4s 转成 mp3（spec §9，M1 最小集，仅 libmp3lame -q:a 2）；
//! 用 `ffmpeg -i` 解析产物视频流高度（ffprobe 不在发布前提内，只能借 ffmpeg 的输入横幅）。
//!
//! @author mkc
//! @date 2026-12-27 11:53:10
//! @update mkc
//! @updateDate 2026-12-27 14:06:58

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use regex::Regex;

use super::tools::{resolve_tool, tool_missing_hint};

/// 视频产物扩展名集合（yt-dlp 合并输出与直下容器）。
pub const VIDEO_EXTS: [&str; 5] = ["mp4", "mkv", "webm", "flv", "m4v"];

/// 音频产物扩展名集合：转码前 m4a / 分段残留 m4s / 转码后 mp3。
pub const AUDIO_EXTS: [&str; 3] = ["m4a", "m4s", "mp3"];

/// ffmpeg 可执行与前置参数：测试注入假脚本，生产默认 `ffmpeg` 无前缀。
///
/// @author mkc
/// @date 2026-12-27 11:53:10
#[derive(Debug, Clone)]
pub struct FfmpegConfig {
    pub program: String,
    pub prefix_args: Vec<String>,
}

/// 默认配置：优先 EXE 同目录的 `ffmpeg.exe`，未命中退回 PATH 上的 `ffmpeg`，不带前置参数。
///
/// @return 生产环境用的 FfmpegConfig
/// @author mkc
/// @date 2026-12-27 11:53:10
/// @update mkc
/// @updateDate 2026-12-27 13:06:07
impl Default for FfmpegConfig {
    fn default() -> Self {
        Self { program: resolve_tool("ffmpeg").display().to_string(), prefix_args: vec![] }
    }
}

/// 输入音频对应的 mp3 路径：同目录同主名，扩展名换成 .mp3。
///
/// @param input m4a/m4s 源文件路径
/// @return 恒为 `<input 主名>.mp3`（不检查文件是否存在）
/// @author mkc
/// @date 2026-12-27 11:53:10
pub fn mp3_output_path(input: &Path) -> PathBuf {
    input.with_extension("mp3")
}

/// 装配单条转码命令参数（不含可执行文件本身）：VBR ≈245k，覆盖既有输出。
///
/// @param input m4a/m4s 源文件路径
/// @param output 目标 mp3 路径
/// @return ffmpeg 参数序列 `-y -i <input> -c:a libmp3lame -q:a 2 <output>`
/// @author mkc
/// @date 2026-12-27 11:53:10
pub fn build_ffmpeg_args(input: &Path, output: &Path) -> Vec<String> {
    vec![
        "-y".into(),
        "-i".into(),
        input.display().to_string(),
        "-c:a".into(),
        "libmp3lame".into(),
        "-q:a".into(),
        "2".into(),
        output.display().to_string(),
    ]
}

/// 转码单个音频到 mp3（生产入口，用默认 ffmpeg）。
///
/// @param input m4a/m4s 源文件路径
/// @return 生成的 mp3 路径；目标已存在时直接返回旧路径（重跑幂等）
/// @throws String ffmpeg 启动失败、非零退出（含退出码与 stderr 摘要）
/// @author mkc
/// @date 2026-12-27 11:53:10
pub async fn convert_to_mp3(input: &Path) -> Result<PathBuf, String> {
    convert_to_mp3_with(input, &FfmpegConfig::default()).await
}

/// 可注入配置的转码实现：调度器与测试注入 FfmpegConfig（假 PowerShell 脚本冒充 ffmpeg）。
/// 失败只报错不删源文件（spec §9：转码失败保留原 m4a）；
/// 非零退出时回收半截 mp3——进入本函数前目标必不存在（存在已在上面短路返回），
/// 故此时磁盘上的目标一定是当前进程写坏的产物。
///
/// @param input m4a/m4s 源文件路径
/// @param cfg 可执行与前置参数
/// @return 生成的 mp3 路径；目标已存在时直接返回旧路径
/// @author mkc
/// @date 2026-12-27 11:53:10
/// @update mkc
/// @updateDate 2026-12-27 12:00:31
/// @update mkc
/// @updateDate 2026-12-27 13:06:07
/// @update mkc
/// @updateDate 2026-12-27 16:12:00
pub(crate) async fn convert_to_mp3_with(input: &Path, cfg: &FfmpegConfig) -> Result<PathBuf, String> {
    let output = mp3_output_path(input);
    if output.exists() {
        return Ok(output);
    }
    let mut cmd = tokio::process::Command::new(&cfg.program);
    cmd.args(&cfg.prefix_args)
        .args(build_ffmpeg_args(input, &output))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        // 与 runner 同款：GUI 进程下不弹控制台窗口
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn().map_err(|e| {
        // 裸名回退 PATH 后仍找不到才报 NotFound，此时给可操作的放置指引而非系统报错原文
        if e.kind() == std::io::ErrorKind::NotFound {
            tool_missing_hint("ffmpeg")
        } else {
            format!("ffmpeg 启动失败：{e}")
        }
    })?;
    let done = child.wait_with_output().await.map_err(|e| format!("ffmpeg 运行失败：{e}"))?;
    if !done.status.success() {
        // 半截产物若留在磁盘，重入队会被幂等短路当成成功，必须删掉再报错
        std::fs::remove_file(&output).ok();
        // stderr 只取尾部若干行做摘要：ffmpeg 头部横幅与逐帧进度对定位失败无益
        let tail = String::from_utf8_lossy(&done.stderr);
        let brief: Vec<&str> = tail.lines().rev().take(3).filter(|l| !l.trim().is_empty()).collect();
        return Err(format!("ffmpeg 退出码 {:?}：{}", done.status.code(), brief.join(" | ")));
    }
    Ok(output)
}

/// 收集转码源文件：目录下文件名以各页 `NNN-` 前缀开头（页码补零到 3 位，
/// 4 位及以上页码按自然宽度匹配）且扩展名为 .m4a/.m4s 的条目，按路径升序返回。
/// 目录不可读（不存在/无权限）返回空列表；重复页码自动去重。
///
/// @param dir 专辑目录
/// @param pages 勾选页码
/// @return 待转码的源文件路径列表（可能为空）
/// @author mkc
/// @date 2026-12-27 12:00:31
pub fn collect_mp3_sources(dir: &Path, pages: &[u32]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut prefixes: Vec<String> = pages.iter().map(|p| format!("{p:03}-")).collect();
    prefixes.sort();
    prefixes.dedup();
    let mut sources = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        let ext = path.extension().and_then(|s| s.to_str()).unwrap_or_default().to_ascii_lowercase();
        if ext != "m4a" && ext != "m4s" {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        if prefixes.iter().any(|p| name.starts_with(p)) {
            sources.push(path);
        }
    }
    sources.sort();
    sources
}

/// 从 ffmpeg 的 stderr 解析视频流高度：取首个「Video:」所在行里第一处
/// `(\d{3,5})x(\d{3,5})` 的第二个数。旋转视频（如 1080x1920）按流行的第二个数原样上报，
/// 不做显示方向校正；纯音频产物无 Video 行返回 None。
///
/// @param stderr_text `ffmpeg -i` 捕获的完整 stderr
/// @return 视频流高度（像素）；解析不到返回 None
/// @author mkc
/// @date 2026-12-27 14:06:58
pub fn parse_video_height(stderr_text: &str) -> Option<u32> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(\d{3,5})x(\d{3,5})").unwrap());
    let at = stderr_text.find("Video:")?;
    // 只看 Video: 所在行的剩余部分：维度一定与流描述同行，跨行匹配会把别处数字对误当尺寸
    let line = stderr_text[at..].split('\n').next()?;
    let cap = re.captures(line)?;
    cap[2].parse().ok()
}

/// 用 `ffmpeg -hide_banner -i <file>` 探测单个视频文件的实际高度。
/// `-i` 不带输出参数时 ffmpeg 必以非零退出，属正常现象，退出码不参与判定，只看 stderr。
///
/// @param file 视频产物路径
/// @param cfg ffmpeg 可执行与前置参数（测试注入假脚本）
/// @return 视频流高度；启动失败、输出不可读或解析不到返回 None
/// @author mkc
/// @date 2026-12-27 14:06:58
pub async fn probe_video_height(file: &Path, cfg: &FfmpegConfig) -> Option<u32> {
    let mut cmd = tokio::process::Command::new(&cfg.program);
    cmd.args(&cfg.prefix_args)
        .args(["-hide_banner", "-i", &file.display().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        // 与转码同款：GUI 进程下不弹控制台窗口
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.spawn().ok()?;
    let done = child.wait_with_output().await.ok()?;
    parse_video_height(&String::from_utf8_lossy(&done.stderr))
}

/// 按 `NNN-` 页前缀在目录内找第一个媒体文件：候选为扩展名在集合内的条目，按路径升序取最先；目录不可读或无命中返回 None。
///
/// @param dir 查找目录
/// @param page 页码（前缀为零填充三位）
/// @param exts 允许的扩展名集合（不含点，比对忽略大小写）
/// @return 命中文件路径；未找到 None
/// @author mkc
/// @date 2026-12-27 16:00:32
pub fn find_media_by_prefix(dir: &Path, page: u32, exts: &[&str]) -> Option<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|s| s.to_str())
                .map(|ext| exts.iter().any(|x| x.eq_ignore_ascii_case(ext)))
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    let prefix = format!("{page:03}-");
    files.into_iter().find(|f| {
        f.file_name().and_then(|s| s.to_str()).unwrap_or_default().starts_with(&prefix)
    })
}

/// 收集本任务勾选页在专辑目录内的视频产物：文件名以 `NNN-` 页前缀开头且扩展名在视频容器集合内。
/// 一页命中多个时按路径升序取第一个（重下产生的副本取最先落盘的稳定名）；目录不可读或页无产物跳过。
///
/// @param dir 专辑目录
/// @param pages 勾选页码
/// @return (页码, 产物路径) 列表，按页码升序
/// @author mkc
/// @date 2026-12-27 14:06:58
/// @update mkc
/// @updateDate 2026-12-27 16:00:32
pub fn collect_video_files(dir: &Path, pages: &[u32]) -> Vec<(u32, PathBuf)> {
    let mut pages: Vec<u32> = pages.to_vec();
    pages.sort_unstable();
    pages.dedup();
    pages
        .into_iter()
        .filter_map(|page| find_media_by_prefix(dir, page, &VIDEO_EXTS).map(|path| (page, path)))
        .collect()
}

/// 逐页探测视频产物实际高度（探测为纯展示，任何缺失都静默跳过，不构成任务失败）。
/// 每个文件探测前后查取消标志，置位即带已有结果提前收摊。
///
/// @param dir 专辑目录
/// @param pages 勾选页码
/// @param cfg ffmpeg 可执行与前置参数
/// @param cancel 取消标志位
/// @return (页码, 高度) 列表，仅含探测成功的页（可能为空）
/// @author mkc
/// @date 2026-12-27 14:06:58
pub async fn probe_page_heights(
    dir: &Path,
    pages: &[u32],
    cfg: &FfmpegConfig,
    cancel: &AtomicBool,
) -> Vec<(u32, u32)> {
    let mut heights = Vec::new();
    for (page, path) in collect_video_files(dir, pages) {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        if let Some(h) = probe_video_height(&path, cfg).await {
            heights.push((page, h));
        }
    }
    heights
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 集成测试 fixture 目录（随 crate 源码走，不依赖运行位置）。
    ///
    /// @return tests/fixtures 的绝对路径
    /// @author mkc
    /// @date 2026-12-27 11:53:10
    fn fixture_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    /// 构造假 ffmpeg 配置：program 指向 powershell，前置参数直接跑指定 fixture 脚本。
    ///
    /// @param script fixture 脚本绝对路径
    /// @return 可注入 convert_to_mp3_with 的 FfmpegConfig
    /// @author mkc
    /// @date 2026-12-27 11:53:10
    fn fake_cfg(script: &str) -> FfmpegConfig {
        FfmpegConfig {
            program: "powershell".into(),
            prefix_args: vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script.into(),
            ],
        }
    }

    #[test]
    fn mp3_path_keeps_dir_and_name_only_swaps_extension() {
        assert_eq!(
            mp3_output_path(Path::new(r"D:\Music\夏日歌单\001-小城花.m4a")),
            PathBuf::from(r"D:\Music\夏日歌单\001-小城花.mp3")
        );
        assert_eq!(
            mp3_output_path(Path::new(r"D:\Music\x\012-曲名.m4s")),
            PathBuf::from(r"D:\Music\x\012-曲名.mp3")
        );
    }

    #[test]
    fn args_follow_spec_defaults() {
        let args = build_ffmpeg_args(Path::new(r"D:\a\001-x.m4a"), Path::new(r"D:\a\001-x.mp3"));
        assert_eq!(args, vec![
            "-y".to_string(),
            "-i".to_string(),
            r"D:\a\001-x.m4a".to_string(),
            "-c:a".to_string(),
            "libmp3lame".to_string(),
            "-q:a".to_string(),
            "2".to_string(),
            r"D:\a\001-x.mp3".to_string(),
        ]);
    }

    #[tokio::test]
    async fn convert_success_returns_mp3_path() {
        let dir = std::env::temp_dir().join("bilimd-ffmpeg-ok");
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("001-fake.m4a");
        std::fs::write(&input, b"fake m4a").unwrap();
        let cfg = fake_cfg(&fixture_dir().join("fake_ffmpeg.ps1").display().to_string());
        let out = convert_to_mp3_with(&input, &cfg).await.unwrap();
        assert_eq!(out, dir.join("001-fake.mp3"));
        assert!(out.exists(), "假 ffmpeg 未产出 mp3");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn existing_mp3_short_circuits_without_invoking_ffmpeg() {
        let dir = std::env::temp_dir().join("bilimd-ffmpeg-idempotent");
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("002-已转.m4a");
        std::fs::write(&input, b"fake m4a").unwrap();
        let output = dir.join("002-已转.mp3");
        std::fs::write(&output, b"old mp3").unwrap();
        // 配置指向必然失败的假 ffmpeg：命中幂等短路就不该被调用
        let cfg = fake_cfg(&fixture_dir().join("fake_ffmpeg_fail.ps1").display().to_string());
        let out = convert_to_mp3_with(&input, &cfg).await.unwrap();
        assert_eq!(out, output);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn nonzero_exit_reports_error_and_keeps_source() {
        let dir = std::env::temp_dir().join("bilimd-ffmpeg-fail");
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("003-坏源.m4a");
        std::fs::write(&input, b"fake m4a").unwrap();
        let cfg = fake_cfg(&fixture_dir().join("fake_ffmpeg_fail.ps1").display().to_string());
        let err = convert_to_mp3_with(&input, &cfg).await.unwrap_err();
        assert!(err.contains("退出码"), "期望含退出码文案，实际：{err}");
        assert!(input.exists(), "转码失败必须保留原 m4a");
        assert!(!dir.join("003-坏源.mp3").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn failed_conversion_with_partial_output_is_cleaned_up() {
        // 假 ffmpeg 先写出半截 mp3 再以非零退出：产物必须被回收，
        // 否则重入队命中幂等短路会把坏文件当成功
        let dir = std::env::temp_dir().join("bilimd-ffmpeg-partial");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("004-中断.m4a");
        std::fs::write(&input, b"fake m4a").unwrap();
        let cfg = fake_cfg(&fixture_dir().join("fake_ffmpeg_partial.ps1").display().to_string());
        let err = convert_to_mp3_with(&input, &cfg).await.unwrap_err();
        assert!(err.contains("退出码"), "期望含退出码文案，实际：{err}");
        assert!(!dir.join("004-中断.mp3").exists(), "半截 mp3 必须删除");
        assert!(input.exists(), "回收产物不得动源文件");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn collect_matches_prefixed_media_and_ignores_rest() {
        let dir = std::env::temp_dir().join("bilimd-collect");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        // 页 10 → 前缀 010-：m4a/m4s 均收，其他前缀/扩展名/裸目录不收
        // 文件名用 ASCII，避免断言依赖中文排序的字节序
        std::fs::write(dir.join("010-a.m4a"), b"x").unwrap();
        std::fs::write(dir.join("010-b.m4s"), b"x").unwrap();
        std::fs::write(dir.join("010-done.mp3"), b"x").unwrap();
        std::fs::write(dir.join("10-narrow.m4a"), b"x").unwrap();
        std::fs::write(dir.join("011-other.m4a"), b"x").unwrap();
        std::fs::write(dir.join("readme.txt"), b"x").unwrap();
        let found = collect_mp3_sources(&dir, &[10, 10]);
        assert_eq!(found, vec![dir.join("010-a.m4a"), dir.join("010-b.m4s")]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn collect_page_1000_matches_natural_width_prefix() {
        let dir = std::env::temp_dir().join("bilimd-collect-4digit");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("1000-长目录.m4a"), b"x").unwrap();
        std::fs::write(dir.join("999-短目录.m4a"), b"x").unwrap();
        let found = collect_mp3_sources(&dir, &[1000]);
        assert_eq!(found, vec![dir.join("1000-长目录.m4a")]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn collect_on_missing_dir_returns_empty() {
        let dir = std::env::temp_dir().join("bilimd-collect-not-exist");
        assert!(collect_mp3_sources(&dir, &[1, 2, 3]).is_empty());
    }

    #[test]
    fn parse_video_height_reads_first_video_line() {
        // gyan 6.1.1 实测横幅：HEVC 十六进制 fourcc 含 x，不得被当成尺寸
        let stderr = "ffmpeg version 6.1.1 Copyright (c) 2000-2023 the FFmpeg developers\n\
                      Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'D:\\Video\\001-x.mp4':\n\
                        Duration: 00:04:33.66, start: 0.000000, bitrate: 3998 kb/s\n\
                        Stream #0:0(und): Video: hevc (Main) (HEVC / 0x43564548), yuv420p(tv, bt709), 1920x1080 [SAR 1:1 DAR 16:9], 3902 kb/s, 30 fps, 30 tbr, 15360 tbn (default)\n\
                        Stream #0:1(und): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, stereo, fltp, 92 kb/s (default)\n\
                      At least one output file must be specified\n";
        assert_eq!(parse_video_height(stderr), Some(1080));
    }

    #[test]
    fn parse_video_height_audio_only_returns_none() {
        let stderr = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'D:\\Music\\001-a.m4a':\n\
                      Stream #0:0(und): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, stereo, fltp, 92 kb/s (default)\n\
                      At least one output file must be specified\n";
        assert_eq!(parse_video_height(stderr), None);
    }

    #[test]
    fn parse_video_height_rotated_reports_stream_second_number() {
        // 旋转视频按流行原样上报第二个数，不做显示方向校正
        let stderr = "Stream #0:0: Video: hevc (Main), yuv420p(tv, bt709), 1080x1920, 30 fps\n";
        assert_eq!(parse_video_height(stderr), Some(1920));
    }

    #[tokio::test]
    async fn probe_video_height_parses_fake_ffmpeg_stderr() {
        // 假 fixture 输出 1280x720 的流描述并以 1 退出（与真 ffmpeg -i 无输出同款），退出码不得影响结果
        let cfg = fake_cfg(&fixture_dir().join("fake_ffprobe.ps1").display().to_string());
        let got = probe_video_height(Path::new(r"D:\Video\001-x.mp4"), &cfg).await;
        assert_eq!(got, Some(720));
    }

    #[tokio::test]
    async fn probe_video_height_spawn_failure_returns_none() {
        let cfg = FfmpegConfig { program: "no-such-ffmpeg-binary-xyz".into(), prefix_args: vec![] };
        assert_eq!(probe_video_height(Path::new(r"D:\Video\001-x.mp4"), &cfg).await, None);
    }

    #[test]
    fn collect_video_files_matches_containers_and_picks_first_per_page() {
        let dir = std::env::temp_dir().join("bilimd-collect-video");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("001-a.mp4"), b"x").unwrap();
        std::fs::write(dir.join("001-b.mkv"), b"x").unwrap();
        std::fs::write(dir.join("002-x.flv"), b"x").unwrap();
        std::fs::write(dir.join("003-y.txt"), b"x").unwrap();
        std::fs::write(dir.join("004-z.m4v"), b"x").unwrap();
        std::fs::write(dir.join("005-w.mp3"), b"x").unwrap();
        let found = collect_video_files(&dir, &[4, 1, 1, 3, 5, 2]);
        assert_eq!(found, vec![
            (1, dir.join("001-a.mp4")),
            (2, dir.join("002-x.flv")),
            (4, dir.join("004-z.m4v")),
        ]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn find_media_by_prefix_filters_ext_and_picks_first_sorted() {
        let dir = std::env::temp_dir().join("bilimd-find-media-prefix");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("001-a.txt"), b"x").unwrap();
        std::fs::write(dir.join("001-b.m4a"), b"x").unwrap();
        std::fs::write(dir.join("001-c.mkv"), b"x").unwrap();
        std::fs::write(dir.join("002-d.MP3"), b"x").unwrap();
        std::fs::write(dir.join("010-e.m4a"), b"x").unwrap();
        // 同名前缀多命中按文件名升序取第一；扩展名大小写不敏感
        assert_eq!(find_media_by_prefix(&dir, 1, &["m4a"]), Some(dir.join("001-b.m4a")));
        assert_eq!(find_media_by_prefix(&dir, 1, &["m4a", "mkv"]), Some(dir.join("001-b.m4a")));
        assert_eq!(find_media_by_prefix(&dir, 2, &["mp3"]), Some(dir.join("002-d.MP3")));
        assert_eq!(find_media_by_prefix(&dir, 10, &["m4a"]), Some(dir.join("010-e.m4a")));
        // 扩展名不在集合 / 页码无命中 / 目录不存在均为 None
        assert_eq!(find_media_by_prefix(&dir, 1, &["mp3"]), None);
        assert_eq!(find_media_by_prefix(&dir, 3, &["m4a"]), None);
        assert_eq!(find_media_by_prefix(&dir.join("no-such"), 1, &["m4a"]), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn probe_page_heights_returns_hits_in_page_order() {
        let dir = std::env::temp_dir().join("bilimd-probe-pages");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("001-x.mp4"), b"fake").unwrap();
        std::fs::write(dir.join("002-y.mp4"), b"fake").unwrap();
        let cfg = fake_cfg(&fixture_dir().join("fake_ffprobe.ps1").display().to_string());
        let cancel = AtomicBool::new(false);
        let heights = probe_page_heights(&dir, &[1, 2, 3], &cfg, &cancel).await;
        // 页 3 无产物静默跳过
        assert_eq!(heights, vec![(1, 720), (2, 720)]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
