//! ffmpeg 转码：把下载产物 m4a/m4s 转成 mp3（spec §9，M1 最小集，仅 libmp3lame -q:a 2）。
//!
//! @author mkc
//! @date 2026-12-27 11:53:10

use std::path::{Path, PathBuf};
use std::process::Stdio;

use super::tools::{resolve_tool, tool_missing_hint};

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

/// 可注入配置的转码实现：集成测试用假 PowerShell 脚本冒充 ffmpeg。
/// 失败只报错不删源文件（spec §9：转码失败保留原 m4a）；
/// 非零退出时回收半截 mp3——进入本函数前目标必不存在（存在已在上面短路返回），
/// 故此时磁盘上的目标一定是本次进程写坏的产物。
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
async fn convert_to_mp3_with(input: &Path, cfg: &FfmpegConfig) -> Result<PathBuf, String> {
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
}
