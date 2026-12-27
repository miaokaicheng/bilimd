pub mod ass;
pub mod client;
pub mod danmaku;
pub mod types;

use thiserror::Error;
use types::SourceKind;

/// bili 模块对外错误类型，Display 为中文可读文案。
/// 部分变体由后续探源/下载任务构造。
///
/// @author mkc
/// @date 2026-12-27 10:53:59
#[allow(dead_code)]
#[derive(Debug, Error)]
pub enum BiliError {
    #[error("暂不支持该来源：{0}（收藏夹/UP主/合集入口在后续里程碑提供）")]
    UnsupportedSource(String),
    #[error("无法从 URL 中识别 B 站视频号：{0}")]
    UnrecognizedUrl(String),
    #[error("HTTP 状态异常：{0}")]
    HttpStatus(u16),
    #[error("接口返回错误 code={code}: {msg}")]
    Api { code: i64, msg: String },
    #[error("网络错误：{0}")]
    Network(#[from] reqwest::Error),
    #[error("响应解析失败：{0}")]
    Parse(String),
}

/// URL 解析结果：来源类型与主键。
///
/// @author mkc
/// @date 2026-12-27 10:53:59
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSource {
    pub kind: SourceKind,
    pub id: String,
}

/// 从 B 站页面 URL 解析来源类型与主键。M1 只认 /video/BVxxxx，
/// 收藏夹 URL 能识别出 kind=FavList 但上层入口在 M4 才开放。
///
/// @param url 用户粘贴的分享链接（可带查询参数、可短链以外的常见写法）
/// @return 解析出的来源；BV 号大小写原样保留
/// @throws BiliError::UnrecognizedUrl 没有 BV 号且不像已知来源格式
/// @throws BiliError::UnsupportedSource 预留：M1 之外的 kind
/// @author mkc
/// @date 2026-12-27 10:50:24
#[allow(dead_code)] // 由后续探源命令接入调用
pub fn parse_source_url(url: &str) -> Result<ParsedSource, BiliError> {
    let lower = url.to_ascii_lowercase();
    if lower.contains("/video/") {
        if let Some(bvid) = extract_bvid(url) {
            return Ok(ParsedSource { kind: SourceKind::Video, id: bvid });
        }
    }
    if lower.contains("favlist") || lower.contains("/favorite/") || lower.contains("media_id=") {
        return Ok(ParsedSource { kind: SourceKind::FavList, id: String::new() });
    }
    Err(BiliError::UnrecognizedUrl(url.to_string()))
}

/// 抓取 URL 里第一个 BV 号（BV + 10 位大小写字母数字）。
///
/// @param url 待抓取的原始链接
/// @return 第一个满足长度的 BV 号（截取 12 字符）；没有则返回 None
/// @author mkc
/// @date 2026-12-27 10:50:24
#[allow(dead_code)] // parse_source_url 接入后消除
fn extract_bvid(url: &str) -> Option<String> {
    let mut idx = 0;
    while let Some(pos) = url[idx..].find("BV") {
        let start = idx + pos;
        let rest = &url[start + 2..];
        let n = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        if n >= 10 {
            return Some(url[start..start + 12].to_string());
        }
        idx = start + 2;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_video_url_with_query() {
        let r = parse_source_url("https://www.bilibili.com/video/BV1Zj411f7gF?p=57&vd_source=abc").unwrap();
        assert_eq!(r.kind, SourceKind::Video);
        assert_eq!(r.id, "BV1Zj411f7gF");
    }

    #[test]
    fn parses_favlist_url() {
        let r = parse_source_url("https://space.bilibili.com/123/favlist?fid=456").unwrap();
        assert_eq!(r.kind, SourceKind::FavList);
    }

    #[test]
    fn rejects_unknown_url() {
        assert!(matches!(
            parse_source_url("https://example.com/nope"),
            Err(BiliError::UnrecognizedUrl(_))
        ));
    }
}
