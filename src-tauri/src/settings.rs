//! 轻量设置存储：JSON 文件落在 `<config_dir>/bilimd/settings.json`，M2 换 SQLite。
//!
//! @author mkc
//! @date 2026-12-27 15:02:44

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// 用户设置：当前仅 cookies.txt 路径。
///
/// @author mkc
/// @date 2026-12-27 15:02:44
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub cookie_path: Option<String>,
}

/// 设置文件的绝对路径。
///
/// @return `<config_dir>/bilimd/settings.json`；系统取不到配置目录时返回 None
/// @author mkc
/// @date 2026-12-27 15:02:44
fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("bilimd").join("settings.json"))
}

/// 读取设置：文件缺失或 JSON 损坏一律按空设置处理。
/// 设置只影响可选能力（cookies），损坏时静默回退默认比报错阻断启动更有用。
///
/// @return 已保存的设置；任何读取/解析失败返回 Default
/// @author mkc
/// @date 2026-12-27 15:02:44
pub fn load() -> Settings {
    settings_path().map(|p| load_from(&p)).unwrap_or_default()
}

/// 从指定文件读取设置（单测注入路径用，生产走 load）。
///
/// @param path settings.json 路径
/// @return 解析成功返回设置；读失败或 JSON 损坏返回 Default
/// @author mkc
/// @date 2026-12-27 15:02:44
pub fn load_from(path: &Path) -> Settings {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return Settings::default(),
    };
    serde_json::from_str(&text).unwrap_or_default()
}

/// 保存设置到默认路径。
///
/// @param settings 待写入的设置
/// @return Ok 表示已落盘；Err 为可读失败文案（配置目录不可用/写盘失败）
/// @author mkc
/// @date 2026-12-27 15:02:44
pub fn save(settings: &Settings) -> Result<(), String> {
    let path = settings_path().ok_or_else(|| "无法定位系统配置目录".to_string())?;
    save_to(&path, settings)
}

/// 写设置到指定文件，父目录缺失先创建（单测注入路径用，生产走 save）。
///
/// @param path settings.json 路径
/// @param settings 待写入的设置
/// @return Ok 表示已落盘；Err 为可读失败文案
/// @author mkc
/// @date 2026-12-27 15:02:44
pub fn save_to(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(path, text).map_err(|e| format!("写入设置失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每次测试独立临时文件，避免读写用户真实配置目录。
    ///
    /// @param name 测试名，用于拼唯一路径
    /// @return 本次测试专属的 settings.json 路径
    /// @author mkc
    /// @date 2026-12-27 15:02:44
    fn tmp_settings(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("bilimd-settings-{name}.json"))
    }

    #[test]
    fn load_missing_file_returns_default() {
        let path = tmp_settings("missing").with_extension("nonexistent");
        let s = load_from(&path);
        assert_eq!(s, Settings::default());
        assert_eq!(s.cookie_path, None);
    }

    #[test]
    fn save_load_roundtrip() {
        let path = tmp_settings("roundtrip");
        let s = Settings { cookie_path: Some("D:\\cookies.txt".into()) };
        save_to(&path, &s).unwrap();
        assert_eq!(load_from(&path), s);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn corrupted_json_falls_back_to_default() {
        let path = tmp_settings("corrupt");
        fs::write(&path, "{ not json !!!").unwrap();
        assert_eq!(load_from(&path), Settings::default());
        fs::remove_file(&path).ok();
    }

    #[test]
    fn save_creates_missing_parent_dir() {
        let path = std::env::temp_dir()
            .join("bilimd-settings-nested")
            .join("sub")
            .join("settings.json");
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).ok();
        save_to(&path, &Settings::default()).unwrap();
        assert!(path.exists());
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).ok();
    }
}
