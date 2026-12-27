//! Tauri 命令层：探源、分P列表、入队、取消、任务列表。
//!
//! @author mkc
//! @date 2026-12-27 11:22:30

use std::path::PathBuf;

use serde::Serialize;
use tauri::State;

use crate::bili::parse_source_url;
use crate::bili::types::{ItemKind, PageInfo, ProbeResult, SourceItem, SourceKind};
use crate::engine::archive::read_archive_set;
use crate::queue::Task;
use crate::AppState;

/// enqueue 命令返回值：M1 恒为单任务，数组结构预留批量语义。
///
/// @author mkc
/// @date 2026-12-27 11:22:30
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueResult {
    pub task_ids: Vec<i64>,
}

/// 探测来源。M1 只放行视频 URL；收藏夹返回明确的不支持文案（M4 开放）。
///
/// @param state 应用共享状态（BiliClient + 队列）
/// @param url 用户粘贴的分享链接
/// @return 来源标题、封面与条目列表
/// @throws String URL 无法识别、来源暂不支持或 B 站接口错误（中文可读文案）
/// @author mkc
/// @date 2026-12-27 11:22:30
#[tauri::command]
pub async fn probe_source(state: State<'_, AppState>, url: String) -> Result<ProbeResult, String> {
    let parsed = parse_source_url(&url).map_err(|e| e.to_string())?;
    if parsed.kind != SourceKind::Video {
        return Err(format!("暂不支持该来源（{:?}），M1 仅支持视频链接", parsed.kind));
    }
    let view = state.bili.view(&parsed.id).await.map_err(|e| e.to_string())?;
    Ok(ProbeResult {
        kind: SourceKind::Video,
        id: parsed.id.clone(),
        title: view.title.clone(),
        cover: view.pic,
        items: vec![SourceItem {
            bvid: parsed.id,
            title: view.title,
            item_kind: ItemKind::Video,
            page_count: view.pages.len() as u32,
        }],
    })
}

/// 取视频全部分P（轻量 pagelist 接口）。
///
/// @param state 应用共享状态
/// @param bvid 视频 BV 号
/// @return 分P列表（页码、分段名、时长）
/// @throws String B 站接口错误（中文可读文案）
/// @author mkc
/// @date 2026-12-27 11:22:30
#[tauri::command]
pub async fn list_pages(state: State<'_, AppState>, bvid: String) -> Result<Vec<PageInfo>, String> {
    state.bili.pagelist(&bvid).await.map_err(|e| e.to_string())
}

/// 勾选分P入队：先读目录内 archive.txt 做「只下新增」判定（spec §4.1）。
///
/// @param state 应用共享状态
/// @param bvid 视频 BV 号
/// @param album_title 专辑名
/// @param out_dir 专辑目录绝对路径
/// @param pages 勾选页码（至少一个）
/// @param multi_part 视频是否多分P（前端按探测到的总页数传，非勾选数）
/// @param convert_mp3 下载成功后是否转码 mp3；None 视为 false（旧前端不传该参数）
/// @return 新任务 id 列表
/// @throws String 未勾选任何分P
/// @author mkc
/// @date 2026-12-27 11:22:30
/// @update mkc
/// @updateDate 2026-12-27 11:53:10
#[tauri::command]
pub async fn enqueue(
    state: State<'_, AppState>,
    bvid: String,
    album_title: String,
    out_dir: String,
    pages: Vec<u32>,
    multi_part: bool,
    convert_mp3: Option<bool>,
) -> Result<EnqueueResult, String> {
    if pages.is_empty() {
        return Err("至少勾选一个分P".into());
    }
    let dir = PathBuf::from(&out_dir);
    let archived = read_archive_set(&dir.join("archive.txt"));
    let ids = state.queue.enqueue(&bvid, &album_title, &dir, &pages, &archived, multi_part, convert_mp3.unwrap_or(false));
    Ok(EnqueueResult { task_ids: ids })
}

/// 取消任务：排队中直接置失败，执行中置取消标志杀子进程。
///
/// @param state 应用共享状态
/// @param task_id 任务号
/// @return 恒为 Ok，取消结果经事件推送
/// @author mkc
/// @date 2026-12-27 11:22:30
#[tauri::command]
pub async fn cancel_task(state: State<'_, AppState>, task_id: i64) -> Result<(), String> {
    state.queue.cancel(task_id);
    Ok(())
}

/// 任务列表快照（前端初始加载与 queue://changed 后刷新用）。
///
/// @param state 应用共享状态
/// @return 全部任务，按入队顺序
/// @author mkc
/// @date 2026-12-27 11:22:30
#[tauri::command]
pub fn list_tasks(state: State<'_, AppState>) -> Vec<Task> {
    state.queue.list()
}
