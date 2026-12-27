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

/// 归档行修复：删掉 archive 文件中归属 (bvid, page) 的行并原子写回。
/// 判定与 read_archive_set 同解析口径：`bilibili <bvid>_p<page>` 与单P历史的裸行
/// （`bilibili <bvid>` 按页 1 记账）都会被命中。仅调度器重跑「产物文件缺失」行时调用，
/// 是 archive 唯一一处写路径；其余场景本文件对 archive 永远只读。
/// 空行与畸形原样丢弃不做保留（下次 yt-dlp 追加会重建文件主体）。
///
/// @param path archive 文件路径；不存在视为无需修复
/// @param bvid 视频号
/// @param page 分P页码
/// @return true 表示删除了至少一行且已写回；false 表示无命中行或文件不存在
/// @throws String 读文件、写临时文件或改名失败（含系统错误原文）
/// @author mkc
/// @date 2026-12-27 16:12:00
pub fn remove_archive_line(path: &Path, bvid: &str, page: u32) -> Result<bool, String> {
    let Ok(content) = fs::read_to_string(path) else {
        return Ok(false);
    };
    let mut kept: Vec<&str> = Vec::new();
    let mut removed = false;
    for line in content.lines() {
        if archive_line_matches(line, bvid, page) {
            removed = true;
            continue;
        }
        kept.push(line);
    }
    if !removed {
        return Ok(false);
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    // 先写 .tmp 再改名：中断不会留下半截归档文件
    let tmp = path.with_file_name(format!(
        "{}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("archive")
    ));
    fs::write(&tmp, out).map_err(|e| format!("写入临时归档文件失败：{e}"))?;
    if let Err(e) = fs::rename(&tmp, path) {
        std::fs::remove_file(&tmp).ok();
        return Err(format!("替换归档文件失败：{e}"));
    }
    Ok(true)
}

/// 单行归属判定：解析口径与 read_archive_set 一致。
///
/// @param line archive 原始行
/// @param bvid 目标视频号
/// @param page 目标页码
/// @return 该行是否属于目标 (bvid, page)
/// @author mkc
/// @date 2026-12-27 16:12:00
fn archive_line_matches(line: &str, bvid: &str, page: u32) -> bool {
    let mut it = line.split_whitespace();
    let Some("bilibili") = it.next() else {
        return false;
    };
    let Some(id) = it.next() else {
        return false;
    };
    match id.split_once('_') {
        Some((head, tail)) => {
            head == bvid
                && tail.strip_prefix('p').and_then(|p| p.parse::<u32>().ok()).unwrap_or(1) == page
        }
        None => id == bvid && page == 1,
    }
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

    #[test]
    fn remove_drops_paged_and_bare_lines_of_target_only() {
        let dir = std::env::temp_dir().join("bilimd-archive-remove");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.txt");
        std::fs::write(
            &path,
            "bilibili BV1Rm\nbilibili BV1Rm_p1\nbilibili BV1Rm_p2\nbilibili BV1Other_p1\n",
        )
        .unwrap();
        // 页 1：裸行与 _p1 同时命中；其余行原样保留
        assert!(remove_archive_line(&path, "BV1Rm", 1).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "bilibili BV1Rm_p2\nbilibili BV1Other_p1\n"
        );
        // 无命中：返回 false 且文件不动
        assert!(!remove_archive_line(&path, "BV1Rm", 9).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "bilibili BV1Rm_p2\nbilibili BV1Other_p1\n"
        );
        // 目标文件不存在：静默无事发生
        assert!(!remove_archive_line(&dir.join("no-such.txt"), "BV1Rm", 1).unwrap());
        // 全删空后不留 .tmp 残留
        assert!(remove_archive_line(&path, "BV1Rm", 2).unwrap());
        assert!(remove_archive_line(&path, "BV1Other", 1).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert!(!dir.join("archive.txt.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
