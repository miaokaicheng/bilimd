//! Tauri 命令层：探源、分P列表、入队、取消、任务列表、设置与登录态检测。
//! 入队走 DB 调度器（track 级任务）；list_albums 等新命令与 settings 表化在后续任务接管。
//!
//! @author mkc
//! @date 2026-12-27 11:22:30
//! @update mkc
//! @updateDate 2026-12-27 15:11:26
//! @update mkc
//! @updateDate 2026-12-27 14:06:58
//! @update mkc
//! @updateDate 2026-12-27 16:12:00

use std::path::PathBuf;

use serde::Serialize;
use tauri::State;

use crate::bili::client::NavInfo;
use crate::bili::parse_source_url;
use crate::bili::types::{ItemKind, PageInfo, ProbeResult, SourceItem, SourceKind};
use crate::engine::post::{probe_page_heights, FfmpegConfig};
use crate::queue::{AppSink, TaskView};
use crate::settings::{self, Settings};
use crate::store::{Kind, PageMeta, TaskOpts};
use crate::AppState;

/// enqueue 命令返回值：task_ids 为新建的逐页任务（一页一条）。
///
/// @author mkc
/// @date 2026-12-27 11:22:30
/// @update mkc
/// @updateDate 2026-12-27 16:12:00
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueResult {
    pub task_ids: Vec<i64>,
}

/// 探测来源。M1 只放行视频 URL；收藏夹返回明确的不支持文案（M4 开放）。
///
/// @param state 应用共享状态（BiliClient + 调度器）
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

/// 勾选分P入队（track 级）：先经 pagelist 建档专辑与曲目（cid 供弹幕），
/// 再为每个勾选页建一条 queued 任务。去重交给 yt-dlp `--download-archive` 空跑，入队不再预筛。
/// cookies 不入参，入队时从设置读取注入，保证队列任务固化当时的配置快照。
/// multi_part 不被消费：多分P判定以建档总页数（album.page_count）为准，参数位保留供前端现调用。
///
/// @param state 应用共享状态
/// @param bvid 视频 BV 号
/// @param album_title 专辑名
/// @param out_dir 专辑目录绝对路径
/// @param pages 勾选页码（至少一个）
/// @param multi_part 不再消费：判定以 album.page_count 为准，参数位保留兼容前端调用
/// @param convert_mp3 下载成功后是否转码 mp3；None 视为 false；视频模式下强制按 false 处理
/// @param video 是否视频模式（mp4）；None 视为 false；mp4 无需转码，此模式恒不转 mp3
/// @param height 视频画质上限（高度像素），None 为自动；仅视频模式生效
/// @param danmaku 下载成功后是否逐页抓取弹幕 XML；None 视为 false；弹幕仅视频模式
/// @return 新任务 id 列表（一页一条）
/// @throws String 未勾选任何分P、建档失败或页未落库
/// @author mkc
/// @date 2026-12-27 11:22:30
/// @update mkc
/// @updateDate 2026-12-27 11:53:10
/// @update mkc
/// @updateDate 2026-12-27 15:11:26
/// @update mkc
/// @updateDate 2026-12-27 13:31:21
/// @update mkc
/// @updateDate 2026-12-27 17:53:44
/// @update mkc
/// @updateDate 2026-12-27 16:12:00
#[tauri::command]
pub async fn enqueue(
    state: State<'_, AppState>,
    bvid: String,
    album_title: String,
    out_dir: String,
    pages: Vec<u32>,
    multi_part: bool,
    convert_mp3: Option<bool>,
    video: Option<bool>,
    height: Option<u32>,
    danmaku: Option<bool>,
) -> Result<EnqueueResult, String> {
    if pages.is_empty() {
        return Err("至少勾选一个分P".into());
    }
    let _ = multi_part;
    let dir = PathBuf::from(&out_dir);
    let video = video.unwrap_or(false);
    // mp4 无需转码：视频模式强制不转 mp3，不信任前端可能残留的转码开关
    let convert_mp3 = if video { false } else { convert_mp3.unwrap_or(false) };
    // 弹幕仅视频模式：音频任务抓取口径不存在，强制关闭
    let danmaku = if video { danmaku.unwrap_or(false) } else { false };
    let cookies = settings::load().cookie_path;
    let album_id = upsert_album_from_pagelist(&state, &bvid, &album_title, &dir).await?;
    let opts = TaskOpts {
        convert_mp3,
        danmaku,
        height,
        cookies,
        album_title,
        out_dir,
    };
    let kind = if video { Kind::Video } else { Kind::Audio };
    let ids = state.sched.enqueue(album_id, &pages, kind, &opts)?;
    Ok(EnqueueResult { task_ids: ids.into_iter().map(|(task_id, _)| task_id).collect() })
}

/// 入队前建档：pagelist 可用时刷新专辑与全部曲目元数据；
/// 接口失败退回已建档专辑（页面缺 track 行时由调度器报错提示刷新分P列表）。
///
/// @param state 应用共享状态
/// @param bvid 视频 BV 号
/// @param album_title 专辑名
/// @param dir 专辑目录
/// @return 专辑 id
/// @throws String 接口失败且该 BV 号从未建档（无法确定曲目元数据）
/// @author mkc
/// @date 2026-12-27 16:12:00
async fn upsert_album_from_pagelist(
    state: &State<'_, AppState>,
    bvid: &str,
    album_title: &str,
    dir: &PathBuf,
) -> Result<i64, String> {
    match state.bili.pagelist(bvid).await {
        Ok(info) => {
            let album_id = state.store.upsert_album(bvid, album_title, dir, info.len() as u32)?;
            let metas: Vec<PageMeta> = info
                .iter()
                .map(|p| PageMeta { page: p.page, part: p.part.clone(), cid: p.cid, duration: p.duration })
                .collect();
            state.store.upsert_tracks(album_id, &metas)?;
            Ok(album_id)
        }
        Err(e) => {
            let existing = state.store.album_by_bvid(bvid)?;
            match existing {
                Some(a) => Ok(a.id),
                None => Err(format!("获取分P信息失败且该专辑未建档：{e}")),
            }
        }
    }
}

/// 读取用户设置（cookies 路径等）。
///
/// @return 当前设置；文件缺失或损坏返回默认空设置
/// @author mkc
/// @date 2026-12-27 15:11:26
#[tauri::command]
pub fn get_settings() -> Settings {
    settings::load()
}

/// 保存 cookies.txt 路径设置。
///
/// @param cookie_path cookies.txt 绝对路径；空串按未配置处理
/// @return Ok 表示已落盘
/// @throws String 配置目录不可用或写盘失败（中文可读文案）
/// @author mkc
/// @date 2026-12-27 15:11:26
#[tauri::command]
pub fn set_settings(cookie_path: String) -> Result<(), String> {
    let path = cookie_path.trim();
    settings::save(&Settings {
        cookie_path: if path.is_empty() { None } else { Some(path.to_string()) },
    })
}

/// 检查 B 站登录态：用设置里的 cookies 文件调 nav 接口。
/// 未配置 cookies 时按匿名查询（isLogin 恒 false），不报错。
///
/// @param state 应用共享状态（BiliClient）
/// @return 登录态：{isLogin, uname}
/// @throws String cookies 文件已配置但不存在/不可读，或接口错误（中文可读文案）
/// @author mkc
/// @date 2026-12-27 15:11:26
#[tauri::command]
pub async fn check_login(state: State<'_, AppState>) -> Result<NavInfo, String> {
    let cookie_path = settings::load().cookie_path.map(PathBuf::from);
    if let Some(p) = &cookie_path {
        if !p.is_file() {
            return Err(format!("cookies 文件不存在：{}", p.display()));
        }
    }
    state.bili.nav(cookie_path.as_deref()).await.map_err(|e| e.to_string())
}

/// 取消任务：未开跑的走 queued 条件更新落库 cancelled；在途的置标志只杀当前页，后续任务不受影响。
///
/// @param app 应用句柄（取消事件出口）
/// @param state 应用共享状态
/// @param task_id 任务号
/// @return 恒为 Ok，取消结果经事件推送
/// @author mkc
/// @date 2026-12-27 11:22:30
/// @update mkc
/// @updateDate 2026-12-27 16:12:00
/// @update mkc
/// @updateDate 2026-12-27 16:26:06
#[tauri::command]
pub async fn cancel_task(app: tauri::AppHandle, state: State<'_, AppState>, task_id: i64) -> Result<(), String> {
    state.sched.cancel(&AppSink(app), task_id);
    Ok(())
}

/// 任务列表快照（前端初始加载与 queue://changed 后刷新用）：读持久任务表，最新 200 条倒序。
///
/// @param state 应用共享状态
/// @return 任务视图列表；读取失败按空列表兜底（快照展示路径不因 DB 抖动打断）
/// @author mkc
/// @date 2026-12-27 11:22:30
/// @update mkc
/// @updateDate 2026-12-27 16:12:00
#[tauri::command]
pub fn list_tasks(state: State<'_, AppState>) -> Vec<TaskView> {
    state.sched.task_list(200).unwrap_or_default()
}

/// 按需探测专辑目录内已归档视频产物的实际分辨率（产物缺失行走重试时由 worker 补探）。
/// 只读不写：逐页按 `NNN-` 前缀定位视频文件跑 `ffmpeg -i`，探不到的页静默跳过。
/// bvid 与 enqueue 入参对齐保留（前端复用行数据直接调用），目录内按页前缀定位文件，当前不消费。
///
/// @param bvid 视频 BV 号（保留入参，未使用）
/// @param out_dir 专辑目录绝对路径
/// @param pages 勾选页码
/// @return (页码, 高度 px) 列表；目录不可读或无产物返回空
/// @author mkc
/// @date 2026-12-27 14:06:58
#[tauri::command]
pub async fn probe_resolutions(bvid: String, out_dir: String, pages: Vec<u32>) -> Vec<(u32, u32)> {
    let _ = bvid;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    probe_page_heights(&PathBuf::from(out_dir), &pages, &FfmpegConfig::default(), &cancel).await
}
