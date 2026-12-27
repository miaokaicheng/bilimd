//! 外部工具解析：优先取 EXE 同目录的 `<name>.exe`，找不到再退回裸名走 PATH，保证便携分发。
//!
//! @author mkc
//! @date 2026-12-27 13:06:07

use std::path::{Path, PathBuf};

/// 解析工具可执行路径：`<exe_dir>\<name>.exe` 存在时返回其绝对路径，否则返回裸 `name` 交给 PATH 查找。
///
/// @param exe_dir 宿主程序所在目录（生产由 `resolve_tool` 传入 EXE 目录，测试注入临时目录）
/// @param name 工具名，不含扩展名（如 `yt-dlp`）
/// @return 同目录命中时为绝对路径，未命中时为裸名相对路径
/// @author mkc
/// @date 2026-12-27 13:06:07
pub fn resolve_tool_from(exe_dir: &Path, name: &str) -> PathBuf {
    let candidate = exe_dir.join(format!("{name}.exe"));
    if candidate.is_file() {
        return candidate;
    }
    PathBuf::from(name)
}

/// 按当前 EXE 所在目录解析工具，供各引擎默认配置调用。
///
/// @param name 工具名，不含扩展名
/// @return 同目录 `<name>.exe` 的绝对路径，未命中或 EXE 目录取不到时返回裸 `name`
/// @author mkc
/// @date 2026-12-27 13:06:07
pub fn resolve_tool(name: &str) -> PathBuf {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
    match exe_dir {
        Some(dir) => resolve_tool_from(&dir, name),
        None => PathBuf::from(name),
    }
}

/// 工具缺失时的用户提示文案：说明两个放置位置（程序同目录 / 系统 PATH）。
///
/// @param name 工具名，不含扩展名
/// @return 可直接展示给用户的中文提示
/// @author mkc
/// @date 2026-12-27 13:06:07
pub fn tool_missing_hint(name: &str) -> String {
    format!("找不到 {name}.exe：请把它放在 bilimd 程序同目录，或加入系统 PATH")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_dir_exe_wins_with_absolute_path() {
        let dir = std::env::temp_dir().join("bilimd-tools-same-dir");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("yt-dlp.exe"), b"fake").unwrap();
        let resolved = resolve_tool_from(&dir, "yt-dlp");
        assert_eq!(resolved, dir.join("yt-dlp.exe"));
        assert!(resolved.is_absolute());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_same_dir_exe_falls_back_to_bare_name() {
        let dir = std::env::temp_dir().join("bilimd-tools-empty-dir");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(resolve_tool_from(&dir, "ffmpeg"), PathBuf::from("ffmpeg"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn hint_names_tool_and_both_locations() {
        let hint = tool_missing_hint("yt-dlp");
        assert!(hint.contains("yt-dlp.exe"));
        assert!(hint.contains("同目录"));
        assert!(hint.contains("PATH"));
    }
}
