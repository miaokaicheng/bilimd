use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// 拼 yt-dlp archive 行；单P条目历史行无 `_p` 后缀，页码按 1 记。
///
/// @param bvid 视频号
/// @param page 分P页码（从 1 起）
/// @return 形如 `bilibili BV1Zj411f7gF_p57` 的一行（不含换行）
/// @author mkc
/// @date 2026-12-27 11:00:11
#[allow(dead_code)] // 消费点在 Task 7 下载完成后回写
pub fn archive_line(bvid: &str, page: u32) -> String {
    format!("bilibili {bvid}_p{page}")
}

/// 读取 archive.txt 成 (bvid, page) 集合，文件不存在返回空集。
///
/// @param path archive 文件路径
/// @return 已下载记录集合；畸形行静默跳过
/// @author mkc
/// @date 2026-12-27 11:00:11
#[allow(dead_code)] // 消费点在 Task 7 任务预处理去重
pub fn read_archive_set(path: &Path) -> HashSet<(String, u32)> {
    let mut set = HashSet::new();
    let Ok(content) = fs::read_to_string(path) else {
        return set;
    };
    for line in content.lines() {
        let mut it = line.split_whitespace();
        let Some("bilibili") = it.next() else { continue };
        let Some(id) = it.next() else { continue };
        if let Some((bvid, page)) = id.split_once('_') {
            let page = page.strip_prefix('p').and_then(|p| p.parse().ok()).unwrap_or(1);
            set.insert((bvid.to_string(), page));
        } else {
            set.insert((id.to_string(), 1));
        }
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_page_and_bare_lines() {
        let dir = std::env::temp_dir().join("bilimd-archive-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.txt");
        std::fs::write(&path, "bilibili BV1Zj411f7gF_p57\nbilibili BV1AAAA\n\n").unwrap();
        let set = read_archive_set(&path);
        assert!(set.contains(&("BV1Zj411f7gF".to_string(), 57u32)));
        assert!(set.contains(&("BV1AAAA".to_string(), 1u32)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn formats_page_line() {
        assert_eq!(archive_line("BV1Zj411f7gF", 57), "bilibili BV1Zj411f7gF_p57");
    }
}
