//! yt-dlp 下载进度行解析。
//!
//! @author mkc
//! @date 2026-12-27 11:04:06
//! @update mkc
//! @updateDate 2026-12-27 14:37:16

use regex::Regex;
use serde::Serialize;
use std::sync::OnceLock;

/// 下载阶段：视频（DASH）模式先视频轨、再音频轨、最后合并，进度条会 0→100 走两遍，
/// 需要阶段标签区分；音频模式单流下载无阶段划分。
///
/// @author mkc
/// @date 2026-12-27 14:37:16
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Video,
    Audio,
    Merge,
}

impl Phase {
    /// 与 serde 序列化一致的小写标识串，供事件载荷直接携带。
    ///
    /// @return "video" / "audio" / "merge"
    /// @author mkc
    /// @date 2026-12-27 14:37:16
    pub fn as_str(&self) -> &'static str {
        match self {
            Phase::Video => "video",
            Phase::Audio => "audio",
            Phase::Merge => "merge",
        }
    }
}

/// 单行进度解析出的三元组。
///
/// @author mkc
/// @date 2026-12-27 11:04:06
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadProgress {
    pub percent: f64,
    pub speed_bps: Option<f64>,
    pub eta_s: Option<u64>,
}

/// 进度行正则（编译一次，全局复用）。
/// 速率组用惰性 `.+?`：首段速率是两词的 `Unknown B/s`，`\S+` 会卡在第一个词上匹配失败。
///
/// @return 已编译的静态正则
/// @author mkc
/// @date 2026-12-27 11:04:06
/// @update mkc
/// @updateDate 2026-12-27 12:46:30
fn line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^\[download\]\s+(?P<pct>[\d.]+)%\s+of\s+~?\s+\S+\s+at\s+(?P<speed>.+?)\s+ETA\s+(?P<eta>\S+)\s*$",
        )
        .unwrap()
    })
}

/// 解析 yt-dlp 单行进度（`[download] xx.x% of ... at ... ETA ...`）。
///
/// @param line stdout 按 CR/LF 切出的文本段（已去尾部换行）
/// @return 进度三元组；非进度行返回 None；速率无法解析（如 `Unknown B/s`）时 speed_bps 为 None
/// @author mkc
/// @date 2026-12-27 11:04:06
/// @update mkc
/// @updateDate 2026-12-27 12:46:30
pub fn parse_download_line(line: &str) -> Option<DownloadProgress> {
    let cap = line_re().captures(line.trim_end())?;
    Some(DownloadProgress {
        percent: cap["pct"].parse().ok()?,
        speed_bps: parse_rate(&cap["speed"]),
        eta_s: parse_eta(&cap["eta"]),
    })
}

/// 解析分P条目切换行（`[download] Downloading item N of M`）。
///
/// @param line stdout 按 CR/LF 切出的文本段（已去尾部换行）
/// @return (当前条目序号, 总条目数)，均为 1 起；非条目行返回 None
/// @author mkc
/// @date 2026-12-27 12:36:35
pub fn parse_playlist_item(line: &str) -> Option<(u32, u32)> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^\[download\]\s+Downloading\s+item\s+(\d+)\s+of\s+(\d+)\s*$").unwrap()
    });
    let cap = re.captures(line.trim_end())?;
    Some((cap[1].parse().ok()?, cap[2].parse().ok()?))
}

/// 解析阶段标记行：Destination 行按目标文件扩展名分轨，Merger 行标记合并。
///
/// @param line stdout 按 CR/LF 切出的文本段（已去尾部换行）
/// @return 下载阶段；进度行、非媒体目标等返回 None
/// @author mkc
/// @date 2026-12-27 14:37:16
pub fn parse_phase_line(line: &str) -> Option<Phase> {
    static DEST_RE: OnceLock<Regex> = OnceLock::new();
    static MERGE_RE: OnceLock<Regex> = OnceLock::new();
    let line = line.trim_end();
    let merge_re = MERGE_RE.get_or_init(|| {
        Regex::new(r#"^\[Merger\]\s+Merging formats into\s+"(.*)"$"#).unwrap()
    });
    if merge_re.is_match(line) {
        return Some(Phase::Merge);
    }
    let dest_re = DEST_RE.get_or_init(|| {
        Regex::new(r"^\[download\]\s+Destination:\s+(.*)$").unwrap()
    });
    let path = dest_re.captures(line)?.get(1)?.as_str();
    classify_dest(path)
}

/**
 * Destination 路径按文件扩展名归类下载轨：纯字符串取扩展名，不依赖平台路径语义。
 *
 * @param path yt-dlp 输出的目标文件路径
 * @return 媒体扩展名对应的阶段；非媒体扩展名返回 None
 * @author mkc
 * @date 2026-12-27 14:37:16
 */
fn classify_dest(path: &str) -> Option<Phase> {
    let name = path.rsplit(['/', '\\']).next()?;
    let ext = name.rfind('.')?;
    let ext = name[ext + 1..].to_ascii_lowercase();
    match ext.as_str() {
        "m4a" | "mp3" | "aac" | "opus" => Some(Phase::Audio),
        "mp4" | "mkv" | "webm" | "flv" | "m4v" | "mov" => Some(Phase::Video),
        _ => None,
    }
}

/// 把 `512.00KiB/s` / `5.00MiB/s` / `1024.00B/s` 转成字节每秒。
///
/// @param s 速度原文（正则 speed 组）
/// @return 字节每秒；单位不认识或数字畸形返回 None
/// @author mkc
/// @date 2026-12-27 11:04:06
fn parse_rate(s: &str) -> Option<f64> {
    let num_part = s.strip_suffix("/s")?;
    let (num, unit) = if let Some(v) = num_part.strip_suffix("GiB") {
        (v, 1073741824.0)
    } else if let Some(v) = num_part.strip_suffix("MiB") {
        (v, 1048576.0)
    } else if let Some(v) = num_part.strip_suffix("KiB") {
        (v, 1024.0)
    } else if let Some(v) = num_part.strip_suffix("B") {
        (v, 1.0)
    } else {
        return None;
    };
    num.trim().parse::<f64>().ok().map(|n| n * unit)
}

/// `00:25` → 25；`1:02:03` → 3723；`Unknown` → None。
///
/// @param s ETA 原文（正则 eta 组）
/// @return 秒数；Unknown 或畸形返回 None
/// @author mkc
/// @date 2026-12-27 11:04:06
fn parse_eta(s: &str) -> Option<u64> {
    if s.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let mut total = 0u64;
    for seg in s.split(':') {
        total = total * 60 + seg.parse::<u64>().ok()?;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tilde_estimate_line() {
        let p = parse_download_line("[download]  42.3% of ~  12.34MiB at   512.00KiB/s ETA 00:25").unwrap();
        assert!((p.percent - 42.3).abs() < 1e-9);
        assert!((p.speed_bps.unwrap() - 512.0 * 1024.0).abs() < 1.0);
        assert_eq!(p.eta_s, Some(25));
    }

    #[test]
    fn parses_mebibyte_speed_and_zero_eta() {
        let p = parse_download_line("[download] 100.0% of   123.45MiB at     5.00MiB/s ETA 00:00").unwrap();
        assert!((p.percent - 100.0).abs() < 1e-9);
        assert!((p.speed_bps.unwrap() - 5.0 * 1048576.0).abs() < 1.0);
        assert_eq!(p.eta_s, Some(0));
    }

    #[test]
    fn unknown_eta_is_none() {
        let p = parse_download_line("[download]   3.1% of ~  20.00MiB at  1024.00B/s ETA Unknown").unwrap();
        assert_eq!(p.eta_s, None);
    }

    /**
     * 真实 yt-dlp 首段速率为两词 "Unknown B/s"，锚定正则必须容忍多词速率 token。
     *
     * @author mkc
     * @date 2026-12-27 12:46:30
     */
    #[test]
    fn parses_unknown_speed_multword_token() {
        let p = parse_download_line("[download]   0.0% of    3.45MiB at  Unknown B/s ETA Unknown").unwrap();
        assert!((p.percent - 0.0).abs() < 1e-9);
        assert_eq!(p.speed_bps, None);
        assert_eq!(p.eta_s, None);
    }

    #[test]
    fn ignores_non_progress_lines() {
        assert!(parse_download_line("[download] Destination: D:\\Music\\x.m4a").is_none());
        assert!(parse_download_line("[info] writing language info").is_none());
    }

    #[test]
    fn parses_playlist_item_line() {
        assert_eq!(parse_playlist_item("[download] Downloading item 3 of 79"), Some((3, 79)));
        assert_eq!(parse_playlist_item("[download] Downloading item 1 of 1"), Some((1, 1)));
    }

    #[test]
    fn parses_playlist_item_weird_spacing() {
        assert_eq!(parse_playlist_item("[download]  Downloading   item  12  of  300 "), Some((12, 300)));
    }

    #[test]
    fn playlist_item_rejects_other_lines() {
        assert!(parse_playlist_item("[download]  42.3% of ~  12.34MiB at   512.00KiB/s ETA 00:25").is_none());
        assert!(parse_playlist_item("[download] Destination: D:\\Music\\x.m4a").is_none());
        assert!(parse_playlist_item("[download] Downloading item abc of 79").is_none());
    }

    #[test]
    fn phase_video_dest() {
        assert_eq!(parse_phase_line("[download] Destination: D:\\Video\\x.f30077.mp4"), Some(Phase::Video));
    }

    #[test]
    fn phase_uppercase_ext_is_video() {
        assert_eq!(parse_phase_line("[download] Destination: D:\\Video\\x.f30080.MP4"), Some(Phase::Video));
    }

    #[test]
    fn phase_media_ext_mid_name_uses_last_dot() {
        // 文件名本身含媒体扩展名时仍按最后一个点后的扩展归类
        assert_eq!(
            parse_phase_line("[download] Destination: D:\\Video\\song.m4a video.f30080.mp4"),
            Some(Phase::Video)
        );
    }

    #[test]
    fn phase_audio_dest() {
        assert_eq!(parse_phase_line("[download] Destination: D:\\Video\\x.f30280.m4a"), Some(Phase::Audio));
    }

    #[test]
    fn phase_merger_line() {
        assert_eq!(
            parse_phase_line("[Merger] Merging formats into \"D:\\Video\\x.mp4\""),
            Some(Phase::Merge)
        );
    }

    #[test]
    fn phase_percent_line_is_none() {
        assert!(parse_phase_line("[download]  42.3% of ~  12.34MiB at   512.00KiB/s ETA 00:25").is_none());
    }

    #[test]
    fn phase_non_media_dest_is_none() {
        assert!(parse_phase_line("[download] Destination: D:\\Video\\info.json").is_none());
        assert!(parse_phase_line("[download] Destination: D:\\Video\\noext").is_none());
    }
}
