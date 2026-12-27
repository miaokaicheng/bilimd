//! Tauri 命令层：探源、分P列表、入队、取消、任务/专辑/曲目查询、重试、设置与登录态检测。
//! 设置只走 settings 表（键 cookie_path）；入队 cookies 快照自表值，重试用专辑行重建任务选项。
//!
//! @author mkc
//! @date 2026-12-27 11:22:30
//! @update mkc
//! @updateDate 2026-12-27 14:06:58
//! @update mkc
//! @updateDate 2026-12-27 15:11:26
//! @update mkc
//! @updateDate 2026-12-27 16:12:00
//! @update mkc
//! @updateDate 2026-12-27 16:32:31

use std::path::PathBuf;

use serde::Serialize;
use tauri::State;

use crate::bili::client::NavInfo;
use crate::bili::parse_source_url;
use crate::bili::types::{ItemKind, PageInfo, ProbeResult, SourceItem, SourceKind};
use crate::engine::post::{probe_page_heights, FfmpegConfig};
use crate::queue::{AppSink, TaskView};
use crate::store::{AlbumRow, FileState, Kind, PageMeta, Store, TaskOpts, TrackFileRow};
use crate::AppState;

/// enqueue 命令返回值：task_ids 为新建的逐页任务（一页一条），track_ids 为对应曲目 id。
///
/// @author mkc
/// @date 2026-12-27 11:22:30
/// @update mkc
/// @updateDate 2026-12-27 16:32:31
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueResult {
    pub task_ids: Vec<i64>,
    pub track_ids: Vec<i64>,
}

/// 媒体库专辑行视图：曲目总数 + 音/视频 done 数（track_file 行缺失不计 done）。
///
/// @author mkc
/// @date 2026-12-27 16:32:31
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumView {
    pub id: i64,
    pub bvid: String,
    pub title: String,
    pub dir: String,
    pub page_count: i64,
    pub audio_total: i64,
    pub audio_done: i64,
    pub video_total: i64,
    pub video_done: i64,
}

/// 媒体库曲目行视图：audio/video 两个文件状态行，未建档的模式为 None。
///
/// @author mkc
/// @date 2026-12-27 16:32:31
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackView {
    pub id: i64,
    pub page: u32,
    pub part: String,
    pub cid: u64,
    pub duration: f64,
    pub audio: Option<TrackFileView>,
    pub video: Option<TrackFileView>,
}

/// track_file 行视图（前端按 state 渲染色标；height 仅视频已探测时有值）。
///
/// @author mkc
/// @date 2026-12-27 16:32:31
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackFileView {
    pub state: FileState,
    pub file_path: Option<String>,
    pub error: Option<String>,
    pub height: Option<u32>,
}

/// 设置视图：当前仅 cookies.txt 路径；未配置为 None。
///
/// @author mkc
/// @date 2026-12-27 16:32:31
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub cookie_path: Option<String>,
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

/// 模式守卫（纯函数）：视频模式强制不转 mp3（mp4 无需转码，不信任前端残留开关）；
/// 音频模式强制不抓弹幕（音频任务无弹幕抓取口径）；ASS 导出以弹幕为前提，
/// 弹幕未开一律按 false；height 原样透传。
///
/// @param kind 下载模式
/// @param convert_mp3 前端请求的转码开关；None 视为 false
/// @param danmaku 前端请求的弹幕开关；None 视为 false
/// @param danmaku_ass 前端请求的 ASS 导出开关；None 视为 false；弹幕关闭时强制 false
/// @param height 视频画质上限（高度 px），None 为自动
/// @return (convert_mp3, danmaku, danmaku_ass, height) 守卫后的生效值
/// @author mkc
/// @date 2026-12-27 16:32:31
/// @update mkc
/// @updateDate 2026-12-27 19:12:00
fn sanitize_opts(
    kind: Kind,
    convert_mp3: Option<bool>,
    danmaku: Option<bool>,
    danmaku_ass: Option<bool>,
    height: Option<u32>,
) -> (bool, bool, bool, Option<u32>) {
    let convert_mp3 = if kind == Kind::Video { false } else { convert_mp3.unwrap_or(false) };
    let danmaku = if kind == Kind::Video { danmaku.unwrap_or(false) } else { false };
    let danmaku_ass = if danmaku { danmaku_ass.unwrap_or(false) } else { false };
    (convert_mp3, danmaku, danmaku_ass, height)
}

/// 曲目关键字过滤（纯函数）：分段名按小写包含匹配，或页码十进制字符串包含匹配；
/// None / 去空格后为空一律放行（与前端过滤口径一致）。
///
/// @param part 分P原始段名
/// @param page 页码
/// @param keyword 用户输入关键字；None 或空白表示不过滤
/// @return true 表示该行保留
/// @author mkc
/// @date 2026-12-27 16:32:31
fn track_matches_keyword(part: &str, page: u32, keyword: Option<&str>) -> bool {
    let Some(kw) = keyword.map(str::trim).filter(|k| !k.is_empty()) else {
        return true;
    };
    let kw = kw.to_lowercase();
    part.to_lowercase().contains(&kw) || page.to_string().contains(&kw)
}

/// 重试选项重建（纯函数）：目录/专辑名取专辑行，cookies 取设置表当前值；
/// convert_mp3/danmaku/danmaku_ass 未随文件行持久化，重试一律按普通下载（弹幕与 ASS 均不重放）；
/// 视频沿用该行的历史探测高度。
///
/// @param album 所属专辑行
/// @param cookies 设置表里的 cookies 路径快照；未配置为 None
/// @param file 失败的 track_file 行（取 kind 与 height）
/// @return 重放入队用的任务选项
/// @author mkc
/// @date 2026-12-27 16:32:31
fn retry_opts(album: &AlbumRow, cookies: Option<String>, file: &TrackFileRow) -> TaskOpts {
    TaskOpts {
        convert_mp3: false,
        danmaku: false,
        // 弹幕/ASS 开关不随文件行持久化，重放一律按普通下载
        danmaku_ass: false,
        height: if file.kind == Kind::Video { file.height } else { None },
        cookies,
        album_title: album.title.clone(),
        out_dir: album.dir.clone(),
    }
}

/// 读设置表里的 cookies 路径：键缺失或值为空白按未配置（None）处理。
///
/// @param store 存储层
/// @return cookies.txt 绝对路径；未配置为 None
/// @throws String settings 表读取失败
/// @author mkc
/// @date 2026-12-27 16:32:31
fn cookie_path_from(store: &Store) -> Result<Option<String>, String> {
    Ok(store.get_setting("cookie_path")?.filter(|v| !v.trim().is_empty()))
}

/// 勾选分P入队（track 级）：先经 pagelist 建档专辑与曲目（cid 供弹幕），
/// 再为每个勾选页建一条 queued 任务。去重交给 yt-dlp `--download-archive` 空跑，入队不再预筛。
/// cookies 不入参，入队时从 settings 表读取注入，保证队列任务固化当时的配置快照。
///
/// @param state 应用共享状态
/// @param bvid 视频 BV 号
/// @param album_title 专辑名
/// @param out_dir 专辑目录绝对路径
/// @param pages 勾选页码（至少一个）
/// @param kind 下载模式字符串："audio" / "video"
/// @param convert_mp3 下载成功后是否转码 mp3；None 视为 false；视频模式下强制按 false 处理
/// @param danmaku 下载成功后是否逐页抓取弹幕 XML；None 视为 false；弹幕仅视频模式
/// @param danmaku_ass 弹幕抓取后是否另存同名 ASS；None 视为 false；弹幕未开时强制按 false 处理
/// @param height 视频画质上限（高度像素），None 为自动；仅视频模式生效
/// @return 新任务 id 列表与对应曲目 id 列表（一页一条，顺序一致）
/// @throws String 未勾选任何分P、模式字符串非法、建档失败或页未落库
/// @author mkc
/// @date 2026-12-27 11:22:30
/// @update mkc
/// @updateDate 2026-12-27 11:53:10
/// @update mkc
/// @updateDate 2026-12-27 13:31:21
/// @update mkc
/// @updateDate 2026-12-27 15:11:26
/// @update mkc
/// @updateDate 2026-12-27 16:12:00
/// @update mkc
/// @updateDate 2026-12-27 16:32:31
/// @update mkc
/// @updateDate 2026-12-27 17:53:44
/// @update mkc
/// @updateDate 2026-12-27 19:12:00
#[tauri::command]
pub async fn enqueue(
    state: State<'_, AppState>,
    bvid: String,
    album_title: String,
    out_dir: String,
    pages: Vec<u32>,
    kind: String,
    convert_mp3: Option<bool>,
    danmaku: Option<bool>,
    danmaku_ass: Option<bool>,
    height: Option<u32>,
) -> Result<EnqueueResult, String> {
    if pages.is_empty() {
        return Err("至少勾选一个分P".into());
    }
    let kind = Kind::parse(&kind)?;
    let (convert_mp3, danmaku, danmaku_ass, height) =
        sanitize_opts(kind, convert_mp3, danmaku, danmaku_ass, height);
    let cookies = cookie_path_from(&state.store)?;
    let dir = PathBuf::from(&out_dir);
    let album_id = upsert_album_from_pagelist(&state, &bvid, &album_title, &dir).await?;
    let opts = TaskOpts {
        convert_mp3,
        danmaku,
        danmaku_ass,
        height,
        cookies,
        album_title,
        out_dir,
    };
    let ids = state.sched.enqueue(album_id, &pages, kind, &opts)?;
    Ok(EnqueueResult {
        task_ids: ids.iter().map(|(task_id, _)| *task_id).collect(),
        track_ids: ids.iter().map(|(_, track_id)| *track_id).collect(),
    })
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

/// 读取用户设置（当前仅 cookies 路径），全部来自 settings 表。
///
/// @param state 应用共享状态
/// @return 设置视图；cookie_path 未配置为 None
/// @throws String settings 表读取失败
/// @author mkc
/// @date 2026-12-27 15:11:26
/// @update mkc
/// @updateDate 2026-12-27 16:32:31
#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Result<SettingsView, String> {
    Ok(SettingsView { cookie_path: cookie_path_from(&state.store)? })
}

/// 保存 cookies.txt 路径设置到 settings 表；空串覆盖后按未配置语义读取。
///
/// @param state 应用共享状态
/// @param cookie_path cookies.txt 绝对路径
/// @return Ok 表示已落库
/// @throws String settings 表写入失败（中文可读文案）
/// @author mkc
/// @date 2026-12-27 15:11:26
/// @update mkc
/// @updateDate 2026-12-27 16:32:31
#[tauri::command]
pub fn set_settings(state: State<'_, AppState>, cookie_path: String) -> Result<(), String> {
    state.store.set_setting("cookie_path", cookie_path.trim())
}

/// 检查 B 站登录态：用 settings 表里的 cookies 文件调 nav 接口。
/// 未配置 cookies 时按匿名查询（isLogin 恒 false），不报错。
///
/// @param state 应用共享状态（BiliClient + 存储层）
/// @return 登录态：{isLogin, uname}
/// @throws String cookies 文件已配置但不存在/不可读，或接口错误（中文可读文案）
/// @author mkc
/// @date 2026-12-27 15:11:26
/// @update mkc
/// @updateDate 2026-12-27 16:32:31
#[tauri::command]
pub async fn check_login(state: State<'_, AppState>) -> Result<NavInfo, String> {
    let cookie_path = cookie_path_from(&state.store)?.map(PathBuf::from);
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

/// 媒体库专辑列表：建档顺序（id 升序）+ 曲目进度统计，供「媒体库」左列消费。
///
/// @param state 应用共享状态
/// @return 专辑视图列表
/// @throws String 统计查询失败（中文可读文案）
/// @author mkc
/// @date 2026-12-27 16:32:31
#[tauri::command]
pub fn list_albums(state: State<'_, AppState>) -> Result<Vec<AlbumView>, String> {
    Ok(state
        .store
        .album_stats()?
        .into_iter()
        .map(|s| AlbumView {
            id: s.id,
            bvid: s.bvid,
            title: s.title,
            dir: s.dir,
            page_count: s.page_count,
            audio_total: s.track_count,
            audio_done: s.audio_done,
            video_total: s.track_count,
            video_done: s.video_done,
        })
        .collect())
}

/// 媒体库曲目列表：某专辑全部曲目（页码升序）联两个模式的文件状态。
/// keyword 非空时按分段名小写包含或页码字符串包含过滤，与前端筛选口径一致。
///
/// @param state 应用共享状态
/// @param album_id 专辑 id
/// @param keyword 过滤关键字；None 或空白不过滤
/// @return 曲目视图列表
/// @throws String 查询失败（中文可读文案）
/// @author mkc
/// @date 2026-12-27 16:32:31
#[tauri::command]
pub fn list_tracks(state: State<'_, AppState>, album_id: i64, keyword: Option<String>) -> Result<Vec<TrackView>, String> {
    Ok(state
        .store
        .list_tracks(album_id)?
        .into_iter()
        .filter(|(t, _)| track_matches_keyword(&t.part, t.page, keyword.as_deref()))
        .map(|(t, files)| {
            let view = |kind: Kind| -> Option<TrackFileView> {
                files.iter().find(|f| f.kind == kind).map(|f| TrackFileView {
                    state: f.state,
                    file_path: f.file_path.clone(),
                    error: f.error.clone(),
                    height: f.height,
                })
            };
            TrackView {
                id: t.id,
                page: t.page,
                part: t.part,
                cid: t.cid,
                duration: t.duration,
                audio: view(Kind::Audio),
                video: view(Kind::Video),
            }
        })
        .collect())
}

/// 重试该专辑全部 failed 的曲目文件：逐行从专辑/曲目重建 queued 任务并随入队唤醒派发。
/// 选项按 retry_opts 口径重建（弹幕/转码开关不落库，重放为普通下载）。
///
/// @param state 应用共享状态
/// @param album_id 专辑 id
/// @return 新任务 id 列表（与 failed 行一一对应，按页码+模式排序）；无失败行返回空
/// @throws String 专辑不存在或建任务写库失败（中文可读文案）
/// @author mkc
/// @date 2026-12-27 16:32:31
#[tauri::command]
pub fn retry_failed(state: State<'_, AppState>, album_id: i64) -> Result<Vec<i64>, String> {
    let failed = state.store.failed_track_files(album_id)?;
    if failed.is_empty() {
        return Ok(Vec::new());
    }
    let album = state
        .store
        .album_by_id(album_id)?
        .ok_or_else(|| "专辑不存在，无法重试".to_string())?;
    let cookies = cookie_path_from(&state.store)?;
    let mut ids = Vec::with_capacity(failed.len());
    for (track, file) in &failed {
        let opts = retry_opts(&album, cookies.clone(), file);
        let created = state.sched.enqueue(album_id, std::slice::from_ref(&track.page), file.kind, &opts)?;
        ids.extend(created.into_iter().map(|(task_id, _)| task_id));
    }
    Ok(ids)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::FileState;

    #[test]
    fn sanitize_video_forces_convert_off_keeps_danmaku() {
        let (convert, danmaku, ass, height) = sanitize_opts(Kind::Video, Some(true), Some(true), Some(true), Some(720));
        assert_eq!(convert, false);
        assert_eq!(danmaku, true);
        assert_eq!(ass, true);
        assert_eq!(height, Some(720));
    }

    #[test]
    fn sanitize_audio_forces_danmaku_off_keeps_convert() {
        let (convert, danmaku, ass, height) = sanitize_opts(Kind::Audio, Some(true), Some(true), Some(true), None);
        assert_eq!(convert, true);
        assert_eq!(danmaku, false);
        assert_eq!(ass, false, "弹幕关闭时 ASS 一并强制关闭");
        assert_eq!(height, None);
    }

    #[test]
    fn sanitize_none_flags_default_false() {
        let (convert, danmaku, ass, _) = sanitize_opts(Kind::Audio, None, None, None, Some(480));
        assert_eq!(convert, false);
        assert_eq!(danmaku, false);
        assert_eq!(ass, false);
    }

    #[test]
    fn sanitize_danmaku_off_forces_ass_off() {
        let (_, danmaku, ass, _) = sanitize_opts(Kind::Video, None, Some(false), Some(true), None);
        assert_eq!(danmaku, false);
        assert_eq!(ass, false);
    }

    #[test]
    fn kind_parse_rejects_unknown_with_chinese() {
        assert_eq!(Kind::parse("audio").unwrap(), Kind::Audio);
        assert_eq!(Kind::parse("video").unwrap(), Kind::Video);
        let err = Kind::parse("mp4").unwrap_err();
        assert!(err.contains("未知模式"), "err = {err}");
    }

    #[test]
    fn keyword_matches_part_case_insensitive_or_page() {
        assert!(track_matches_keyword("First Part", 12, Some("first")));
        assert!(track_matches_keyword("尾部分P", 12, Some(" 1 ")));
        assert!(!track_matches_keyword("Other", 12, Some("first")));
        assert!(track_matches_keyword("Any", 12, None));
        assert!(track_matches_keyword("Any", 12, Some("   ")));
    }

    #[test]
    fn retry_opts_rebuilds_from_album_and_file() {
        let album = AlbumRow {
            id: 1,
            bvid: "BV1Rt".into(),
            title: "重试专辑".into(),
            dir: "D:/retry".into(),
            page_count: 2,
            created_at: String::new(),
        };
        let video_file = TrackFileRow {
            track_id: 10,
            kind: Kind::Video,
            state: FileState::Failed,
            file_path: None,
            error: Some("产物文件缺失".into()),
            height: Some(720),
        };
        let opts = retry_opts(&album, Some("D:/cookies.txt".into()), &video_file);
        assert_eq!(opts.album_title, "重试专辑");
        assert_eq!(opts.out_dir, "D:/retry");
        assert_eq!(opts.cookies.as_deref(), Some("D:/cookies.txt"));
        assert_eq!(opts.height, Some(720));
        assert_eq!(opts.convert_mp3, false);
        assert_eq!(opts.danmaku, false);
        assert_eq!(opts.danmaku_ass, false);

        let audio_file = TrackFileRow { kind: Kind::Audio, height: Some(1080), ..video_file };
        let opts = retry_opts(&album, None, &audio_file);
        assert_eq!(opts.height, None);
        assert_eq!(opts.cookies, None);
    }

    /// 薄胶水冒烟：按 retry_opts 口径重建选项并 insert_task 落库后，
    /// list_tasks 快照能读回该 queued 行（重试链路的建表/写库/读回三段贯通）。
    ///
    /// @author mkc
    /// @date 2026-12-27 16:43:56
    #[test]
    fn retry_equivalent_inserts_show_as_queued_tasks() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let path = std::env::temp_dir().join(format!("bilimd-cmd-retry-{}.db", nanos));
        let store = Store::open(&path).unwrap();
        let album_id = store
            .upsert_album("BV1Rq", "重放", std::path::Path::new("D:/rq"), 1)
            .unwrap();
        store
            .upsert_tracks(
                album_id,
                &[PageMeta { page: 3, part: "P3".into(), cid: 33, duration: 8.0 }],
            )
            .unwrap();
        store
            .set_track_file(
                store.list_tracks(album_id).unwrap()[0].0.id,
                Kind::Video,
                FileState::Failed,
                None,
                Some("产物文件缺失"),
                Some(480),
            )
            .unwrap();
        let album = store.album_by_id(album_id).unwrap().unwrap();
        let failed = store.failed_track_files(album_id).unwrap();
        assert_eq!(failed.len(), 1);
        let (track, file) = &failed[0];
        let opts = retry_opts(&album, Some("D:/cookies.txt".into()), file);
        let task_id = store.insert_task(track.id, file.kind, &opts).unwrap();

        let rows = store.list_tasks(200).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.id, task_id);
        assert_eq!(row.state, crate::store::TaskState::Queued);
        assert_eq!(row.kind, Kind::Video);
        assert_eq!(row.track_id, track.id);
        assert_eq!(row.opts.out_dir, "D:/rq");
        assert_eq!(row.opts.album_title, "重放");
        assert_eq!(row.opts.height, Some(480));
        assert_eq!(row.opts.cookies.as_deref(), Some("D:/cookies.txt"));
        drop(store);
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(path.with_extension("db-wal")).ok();
        std::fs::remove_file(path.with_extension("db-shm")).ok();
    }
}
