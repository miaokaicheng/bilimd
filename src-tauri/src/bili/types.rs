use serde::{Deserialize, Serialize};

/// 来源类型：视频页 / 收藏夹 / UP主空间 / 合集。
///
/// @author mkc
/// @date 2026-12-27 10:50:24
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    Video,
    FavList,
    Space,
    Series,
}

/// 条目类型：视频或有声内容。
///
/// @author mkc
/// @date 2026-12-27 10:50:24
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Video,
    Audio,
}

/// 来源下的单条条目（一 P 视频或一条音频）。
///
/// @author mkc
/// @date 2026-12-27 10:50:24
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceItem {
    pub bvid: String,
    pub title: String,
    pub item_kind: ItemKind,
    pub page_count: u32,
}

/// 探源结果：来源标题、封面与条目列表。
///
/// @author mkc
/// @date 2026-12-27 10:50:24
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub kind: SourceKind,
    pub id: String,
    pub title: String,
    pub cover: String,
    pub items: Vec<SourceItem>,
}

/// 视频分 P 信息。
///
/// @author mkc
/// @date 2026-12-27 10:50:24
/// @update mkc
/// @updateDate 2026-12-27 17:45:10
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    pub page: u32,
    pub part: String,
    pub duration: f64,
    /// 弹幕接口 oid；旧夹具 JSON 可能缺该字段，缺失按 0 处理
    #[serde(default)]
    pub cid: u64,
}
