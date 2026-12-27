use std::path::PathBuf;

use regex::Regex;
use std::sync::OnceLock;

/// 一次 yt-dlp 运行的完整输入：一个视频 + 勾选的分P集合 + 专辑目录。
///
/// @author mkc
/// @date 2026-12-27 11:00:11
#[derive(Debug, Clone)]
#[allow(dead_code)] // 字段由 Task 6/7 下载流程填充消费
pub struct DownloadJob {
    pub bvid: String,
    pub pages: Vec<u32>,
    pub out_dir: PathBuf,
    pub album_title: String,
    pub multi_part: bool,
}

/// 多分P标题 `专辑 pNN 曲名` 的拆分结果。
///
/// @author mkc
/// @date 2026-12-27 11:00:11
#[allow(dead_code)] // 消费点在 Task 6/7 元数据标签写入
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartSplit {
    pub album: String,
    pub num: u32,
    pub song: String,
}

/// 分P标题拆分正则（进程内编译一次）。
///
/// @return 共享的已编译正则引用
/// @author mkc
/// @date 2026-12-27 11:00:11
fn part_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // 数字位宽必须是 \d+：写死 \d{2} 时 p100 起拆分全失败
    RE.get_or_init(|| Regex::new(r"^(?P<album>.+) p(?P<num>\d+) (?P<song>.+)$").unwrap())
}

/// 按 yt-dlp `--parse-metadata` 同款规则拆分多分P标题 `专辑 pNN 曲名`。
///
/// @param full 拼装后的完整标题
/// @return 拆分结果；不含标记时返回 None（单P视频走 %(title)s 不需要拆）
/// @author mkc
/// @date 2026-12-27 11:00:11
#[allow(dead_code)] // 供 Task 6/7 预览与标签写入复用
pub fn split_part_title(full: &str) -> Option<PartSplit> {
    let cap = part_re().captures(full)?;
    Some(PartSplit {
        album: cap["album"].to_string(),
        num: cap["num"].parse().ok()?,
        song: cap["song"].to_string(),
    })
}

/// 把勾选页码压缩成 yt-dlp `-I` 接受的选择器，如 `1-3,7,9-10`。
///
/// @param pages 页码集合，内部先排序去重
/// @return 选择器字符串；空集合返回 `*`（全量）
/// @author mkc
/// @date 2026-12-27 11:00:11
pub fn format_page_ranges(pages: &[u32]) -> String {
    let mut sorted: Vec<u32> = pages.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return "*".to_string();
    }
    let mut out = String::new();
    let mut start = sorted[0];
    let mut prev = sorted[0];
    for &p in &sorted[1..] {
        if p == prev + 1 {
            prev = p;
            continue;
        }
        push_range(&mut out, start, prev);
        start = p;
        prev = p;
    }
    push_range(&mut out, start, prev);
    out
}

/// 向选择器字符串追加一段区间，多段间以逗号分隔。
///
/// @param out 目标字符串
/// @param start 区间起始页码
/// @param end 区间结束页码；与起始相同时只写单页
/// @author mkc
/// @date 2026-12-27 11:00:11
fn push_range(out: &mut String, start: u32, end: u32) {
    if !out.is_empty() {
        out.push(',');
    }
    if start == end {
        out.push_str(&start.to_string());
    } else {
        out.push_str(&format!("{start}-{end}"));
    }
}

/// 装配与手工命令一致的 yt-dlp 参数序列（不含可执行文件本身）。
///
/// @param job 下载任务输入
/// @return 参数列表；archive 恒为 `<out_dir>\archive.txt`
/// @author mkc
/// @date 2026-12-27 11:00:11
#[allow(dead_code)] // 消费点在 Task 6/7 下载进程启动
pub fn build_yt_dlp_args(job: &DownloadJob) -> Vec<String> {
    let archive = job.out_dir.join("archive.txt");
    let output = if job.multi_part {
        format!(r"{}\%(playlist_index)03d-%(song)s.%(ext)s", job.out_dir.display())
    } else {
        format!(r"{}\%(playlist_index)03d-%(title)s.%(ext)s", job.out_dir.display())
    };
    let mut args: Vec<String> = vec![
        "-f".into(),
        "30280/ba".into(),
    ];
    if job.multi_part {
        args.push("--parse-metadata".into());
        args.push(r"title:(?P<album>.+) p(?P<num>\d+) (?P<song>.+)".into());
    }
    args.extend([
        "-o".into(),
        output,
        "--download-archive".into(),
        archive.display().to_string(),
        "-I".into(),
        format_page_ranges(&job.pages),
        "--ignore-errors".into(),
        "--retries".into(),
        "3".into(),
        "--fragment-retries".into(),
        "3".into(),
        "--sleep-requests".into(),
        "0.5".into(),
        "--no-write-playlist-metafiles".into(),
        "--no-write-info-json".into(),
        format!("https://www.bilibili.com/video/{}", job.bvid),
    ]);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_compress_contiguous_pages() {
        assert_eq!(format_page_ranges(&[1, 2, 3, 7, 9, 10]), "1-3,7,9-10");
        assert_eq!(format_page_ranges(&[5]), "5");
        assert_eq!(format_page_ranges(&[]), "*");
    }

    #[test]
    fn splits_two_digit_boundary() {
        let s = split_part_title("夏日歌单 p99 小城花").unwrap();
        assert_eq!(s.num, 99);
        assert_eq!(s.album, "夏日歌单");
        assert_eq!(s.song, "小城花");
    }

    #[test]
    fn splits_three_digit_pages() {
        // p100 若正则写死 \d{2} 会从这轮开始全崩
        for num in [100u32, 101, 190] {
            let full = format!("夏日歌单 p{num} 曲名{num}");
            let s = split_part_title(&full).unwrap_or_else(|| panic!("p{num} 拆分失败"));
            assert_eq!(s.num, num);
            assert_eq!(s.song, format!("曲名{num}"));
        }
    }

    #[test]
    fn splits_takes_last_marker_when_song_contains_p_digits() {
        // album 贪婪匹配到最后一个合法标记，"p12 鼓点" 这类歌名不被误拆
        let s = split_part_title("专辑 p100 p12 鼓点").unwrap();
        assert_eq!(s.num, 12);
        assert_eq!(s.album, "专辑 p100");
        assert_eq!(s.song, "鼓点");
    }

    #[test]
    fn rejects_title_without_marker() {
        assert!(split_part_title("没有编号的标题").is_none());
    }

    #[test]
    fn multi_part_args_contain_parse_metadata_and_archive() {
        let job = DownloadJob {
            bvid: "BV1Zj411f7gF".into(),
            pages: vec![1, 2, 3],
            out_dir: "D:\\Music\\夏日歌单".into(),
            album_title: "夏日歌单".into(),
            multi_part: true,
        };
        let args = build_yt_dlp_args(&job);
        let joined = args.join(" ");
        assert!(joined.contains("-f 30280/ba"));
        assert!(joined.contains(r#"p(?<num>\d+)"#) || joined.contains(r"p(?P<num>\d+)"));
        assert!(joined.contains(r"%(playlist_index)03d-%(song)s.%(ext)s"));
        assert!(joined.contains("archive.txt"));
        assert!(joined.contains("-I 1-3"));
        assert!(joined.contains("https://www.bilibili.com/video/BV1Zj411f7gF"));
    }

    #[test]
    fn single_part_args_skip_parse_metadata() {
        let job = DownloadJob {
            bvid: "BV1Zj411f7gF".into(),
            pages: vec![1],
            out_dir: "D:\\Music\\单曲".into(),
            album_title: "单曲".into(),
            multi_part: false,
        };
        let args = build_yt_dlp_args(&job);
        let joined = args.join(" ");
        assert!(!joined.contains("--parse-metadata"));
        assert!(joined.contains(r"%(playlist_index)03d-%(title)s.%(ext)s"));
    }
}
