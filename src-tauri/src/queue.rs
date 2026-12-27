//! DB 落地的 track×kind 级调度器：一行 download_task = 一次单页 yt-dlp 运行（`-I <page>`）。
//! 队列真相在 SQLite（重启不丢），内存只保留在途任务的取消标志与唤醒通道；
//! 单进程全局串行不变：worker 逐条取任务，下载与后置步骤（转码/弹幕/探测）同协程顺序执行。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;
use tauri::Emitter;
use tokio::sync::mpsc;

use crate::bili::ass::build_ass;
use crate::bili::client::BiliClient;
use crate::bili::danmaku::{ass_file_name, build_xml, xml_file_name};
use crate::engine::archive::remove_archive_line;
use crate::engine::args::{archive_file_name, DownloadJob};
use crate::engine::post::{
    collect_mp3_sources, convert_to_mp3_with, find_media_by_prefix, mp3_output_path,
    probe_video_height, FfmpegConfig, AUDIO_EXTS, VIDEO_EXTS,
};
use crate::engine::runner::{run, EngineConfig, RunnerEvent};
use crate::store::{FileState, Kind, Store, TaskOpts, TaskState};

/// 任务视图状态：task://state 事件与 list_tasks 快照共用的前端口径。
/// 与库内 TaskState 的差异仅在命名过渡：queued→pending、running→downloading，
/// 另保留 skipped（曲目文件级）与 cancelled（任务取消）。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewState {
    Pending,
    Downloading,
    Done,
    Failed,
    Skipped,
    Cancelled,
}

impl ViewState {
    /// 库内任务状态 → 前端视图状态。
    ///
    /// @param state 库中 download_task.state 对应值
    /// @return 视图状态
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn from_db(state: TaskState) -> ViewState {
        match state {
            TaskState::Queued => ViewState::Pending,
            TaskState::Running => ViewState::Downloading,
            TaskState::Done => ViewState::Done,
            TaskState::Failed => ViewState::Failed,
            TaskState::Cancelled => ViewState::Cancelled,
        }
    }
}

/// 模式 → 事件载荷字符串（与库内 kind 列同值）。
///
/// @param kind 下载模式
/// @return "audio" / "video"
/// @author mkc
/// @date 2026-12-27 16:20:00
fn kind_str(kind: Kind) -> &'static str {
    match kind {
        Kind::Audio => "audio",
        Kind::Video => "video",
    }
}

/// list_tasks 快照行：字段口径即前端 TaskView，新增 trackId/kind。
/// 页码集合恒为单元素（一行任务 = 一个分P），out_dir/cookies 等取入队时的 opts 快照。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub id: i64,
    pub track_id: i64,
    pub kind: &'static str,
    pub bvid: String,
    pub album_title: String,
    pub pages: Vec<u32>,
    pub out_dir: String,
    pub multi_part: bool,
    pub convert_mp3: bool,
    pub video: bool,
    pub height: Option<u32>,
    pub danmaku: bool,
    pub cookies: Option<String>,
    /// (页码, 实际视频高度 px)，仅视频模式且已探测时有值
    pub page_heights: Vec<(u32, u32)>,
    pub state: ViewState,
    pub percent: f64,
    pub speed_bps: Option<f64>,
    /// 下载阶段标签：DB 不持久化阶段，快照恒为 None，运行期由事件流提供
    pub phase: Option<String>,
    pub error: Option<String>,
}

/// 事件出口抽象：生产走 Tauri AppHandle，测试收集进内存向量断言。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
pub trait TaskSink: Send + Sync {
    /// 发送一条事件。
    ///
    /// @param event 事件名（task://progress 等）
    /// @param payload camelCase 载荷
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn emit(&self, event: &str, payload: Value);
}

/// 生产事件出口：经 AppHandle 转发给前端监听。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
pub struct AppSink(pub tauri::AppHandle);

impl TaskSink for AppSink {
    fn emit(&self, event: &str, payload: Value) {
        let _ = self.0.emit(event, payload);
    }
}

/// `task://progress` 事件载荷：track 级任务恒单页，page 即本任务页码；
/// 新增 trackId/kind 供曲目行定位，旧字段保留兼容 UI 过渡。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    task_id: i64,
    track_id: i64,
    kind: &'static str,
    percent: f64,
    speed_bps: Option<f64>,
    eta_s: Option<u64>,
    page: u32,
    phase: Option<String>,
}

/// `task://state` 事件载荷。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StateEvent {
    task_id: i64,
    track_id: i64,
    kind: &'static str,
    state: ViewState,
    error: Option<String>,
}

/// `task://resolution` 事件载荷：视频任务下载成功后的实际高度回传（单页）。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ResolutionEvent {
    task_id: i64,
    page_heights: Vec<(u32, u32)>,
}

/// DB 调度器：入队写库并唤醒 worker，取消经在途标志位或库状态落点，重启恢复靠 wake_all_queued。
/// exec_cfg 为 yt-dlp 运行配置（默认同目录优先解析，测试注入假脚本）；
/// ffmpeg_cfg 同理覆盖转码与分辨率探测两个后置步骤（测试注入假 ffmpeg）。
///
/// @author mkc
/// @date 2026-12-27 16:20:00
pub struct Scheduler {
    pub store: Arc<Store>,
    pub exec_cfg: EngineConfig,
    pub ffmpeg_cfg: FfmpegConfig,
    cancel_flags: Mutex<HashMap<i64, Arc<AtomicBool>>>,
    tx: Mutex<Option<mpsc::UnboundedSender<i64>>>,
}

impl Scheduler {
    /// 构造调度器并绑定 worker 通道；运行配置取生产默认。
    ///
    /// @param store 已建表的存储层共享句柄
    /// @return (调度器句柄, 任务 id 唤醒通道接收端)，接收端交给 spawn_worker
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    pub fn new(store: Arc<Store>) -> (Arc<Self>, mpsc::UnboundedReceiver<i64>) {
        Self::build(store, EngineConfig::default(), FfmpegConfig::default())
    }

    /// 测试专用构造：注入假引擎与假 ffmpeg 配置。
    ///
    /// @param store 临时库存储层
    /// @param exec_cfg 假 yt-dlp 运行配置
    /// @param ffmpeg_cfg 假 ffmpeg 运行配置（转码/探测）
    /// @return (调度器句柄, 唤醒通道接收端)
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    #[cfg(test)]
    pub(crate) fn with_cfg(
        store: Arc<Store>,
        exec_cfg: EngineConfig,
        ffmpeg_cfg: FfmpegConfig,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<i64>) {
        Self::build(store, exec_cfg, ffmpeg_cfg)
    }

    /// 共用构造体：新建通道并挂载发送端。
    ///
    /// @param store 存储层
    /// @param exec_cfg yt-dlp 配置
    /// @param ffmpeg_cfg ffmpeg 配置
    /// @return (调度器句柄, 接收端)
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn build(
        store: Arc<Store>,
        exec_cfg: EngineConfig,
        ffmpeg_cfg: FfmpegConfig,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<i64>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                store,
                exec_cfg,
                ffmpeg_cfg,
                cancel_flags: Mutex::new(HashMap::new()),
                tx: Mutex::new(Some(tx)),
            }),
            rx,
        )
    }

    /// 入队一组分P任务：每页 ensure_track_file + insert_task(queued) + 唤醒投递。
    /// 不做 archive 预筛——去重由 yt-dlp `--download-archive` 空跑兜底，后置步骤仍需派发。
    ///
    /// @param album_id 已建档专辑 id
    /// @param pages 勾选页码（内部排序去重；页无 track 行整体报错且不落任何任务）
    /// @param kind 下载模式
    /// @param opts 任务选项快照（cookies/画质/转码/弹幕/目录）
    /// @return (task_id, track_id) 列表，按任务 id 升序
    /// @throws String 某页未建档或写库失败
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    /// @update mkc
    /// @updateDate 2026-12-27 17:06:28
    pub fn enqueue(
        &self,
        album_id: i64,
        pages: &[u32],
        kind: Kind,
        opts: &TaskOpts,
    ) -> Result<Vec<(i64, i64)>, String> {
        let mut sorted = pages.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let tracks = self.store.list_tracks(album_id)?;
        let mut picked = Vec::with_capacity(sorted.len());
        for page in sorted {
            let track = tracks
                .iter()
                .find(|(t, _)| t.page == page)
                .ok_or_else(|| format!("分P {page} 未建档，请先刷新分P列表"))?
                .0
                .clone();
            picked.push(track);
        }
        let mut ids = Vec::with_capacity(picked.len());
        for track in picked {
            self.store.ensure_track_file(track.id, kind)?;
            let task_id = self.store.insert_task(track.id, kind, opts)?;
            ids.push((task_id, track.id));
            // 插入成功即唤醒：后续页写库失败时，已落库的行不致于滞留到重启
            if let Some(tx) = self.tx.lock().unwrap().as_ref() {
                let _ = tx.send(task_id);
            }
        }
        Ok(ids)
    }

    /// 取消任务：在途（已注册取消标志）置标志只杀当前页；queued 行走条件更新落库 cancelled
    /// 并发状态事件。落库未命中时复核标志表——标志注册先于 queued→running 迁移，
    /// begin 刚赢下迁移的场景必然能在标志表命中，置标志走杀进程路径；仍无标志即为终态行，历史不动。
    /// 后续 queued 任务不受影响（行级取消粒度）。
    ///
    /// @param sink 事件出口（落库取消成功时发 state/queue 事件）
    /// @param task_id 任务 id
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    /// @update mkc
    /// @updateDate 2026-12-27 16:26:06
    pub fn cancel(&self, sink: &dyn TaskSink, task_id: i64) {
        if let Some(flag) = self.cancel_flags.lock().unwrap().get(&task_id).cloned() {
            flag.store(true, Ordering::SeqCst);
            return;
        }
        if self.store.cancel_queued(task_id).unwrap_or(false) {
            if let Ok(Some(row)) = self.store.task_by_id(task_id) {
                emit_state(
                    sink,
                    task_id,
                    row.track_id,
                    row.kind,
                    ViewState::Cancelled,
                    Some("已取消（尚未开始）".into()),
                );
            }
            return;
        }
        if let Some(flag) = self.cancel_flags.lock().unwrap().get(&task_id).cloned() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// 启动恢复：把库中全部 queued 任务按 id 升序推入唤醒通道。
    /// 需在 reset_running_to_queued 之后调用；取数失败静默（启动路径不因队列残亏阻断）。
    ///
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    pub fn wake_all_queued(&self) {
        let Ok(ids) = self.store.queued_task_ids() else {
            return;
        };
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            for id in ids {
                let _ = tx.send(id);
            }
        }
    }

    /// 任务快照列表（list_tasks 命令消费）：任务行联 track/album 还原前端 TaskView 口径。
    /// 曲目/专辑行被外部删除的孤儿任务静默跳过。
    ///
    /// @param limit 最多返回条数（id 倒序）
    /// @return 视图列表；仅 DB 查询失败返回 Err
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    pub fn task_list(&self, limit: i64) -> Result<Vec<TaskView>, String> {
        let rows = self.store.list_tasks(limit)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(track) = self.store.track_by_id(row.track_id)? else {
                continue;
            };
            let Some(album) = self.store.album_by_id(track.album_id)? else {
                continue;
            };
            let file_height = self
                .store
                .get_track_files(row.track_id)?
                .into_iter()
                .find(|f| f.kind == row.kind)
                .and_then(|f| f.height);
            let video = row.kind == Kind::Video;
            out.push(TaskView {
                id: row.id,
                track_id: row.track_id,
                kind: kind_str(row.kind),
                bvid: album.bvid,
                album_title: row.opts.album_title,
                pages: vec![track.page],
                out_dir: row.opts.out_dir,
                multi_part: album.page_count > 1,
                convert_mp3: row.opts.convert_mp3,
                video,
                height: row.opts.height,
                danmaku: row.opts.danmaku,
                cookies: row.opts.cookies,
                page_heights: if video {
                    file_height.map(|h| vec![(track.page, h)]).unwrap_or_default()
                } else {
                    Vec::new()
                },
                state: ViewState::from_db(row.state),
                percent: row.progress * 100.0,
                speed_bps: row.speed_bps,
                phase: None,
                error: row.error,
            });
        }
        Ok(out)
    }

    /// 执行一条任务的完整生命周期（状态变更同步写库 + 事件）。
    /// 取消标志注册先于 queued→running 迁移，cancel 看到 running 必然拿得到标志位。
    ///
    /// @param sched 调度器（store + 引擎配置 + 取消标志表）
    /// @param sink 事件出口
    /// @param bili B 站客户端；None 时弹幕后置步骤按失败收尾（测试不触网）
    /// @param id 任务 id
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    pub(crate) async fn exec_task(
        sched: &Scheduler,
        sink: &dyn TaskSink,
        bili: Option<&BiliClient>,
        id: i64,
    ) {
        let store = sched.store.as_ref();
        let Ok(Some(row)) = store.task_by_id(id) else {
            return;
        };
        if row.state != TaskState::Queued {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        sched.cancel_flags.lock().unwrap().insert(id, cancel.clone());
        // begin_task 原子迁移 queued→running 并 attempts+1：与 cancel 的落库取消互斥，无中间态
        if !store.begin_task(id).unwrap_or(false) {
            sched.cancel_flags.lock().unwrap().remove(&id);
            return;
        }
        let kind = row.kind;
        let video = kind == Kind::Video;
        emit_state(sink, id, row.track_id, kind, ViewState::Downloading, None);

        let track = match store.track_by_id(row.track_id) {
            Ok(Some(t)) => t,
            _ => {
                finish_failed(sched, sink, id, row.track_id, kind, "曲目记录缺失");
                sched.cancel_flags.lock().unwrap().remove(&id);
                return;
            }
        };
        let album = match store.album_by_id(track.album_id) {
            Ok(Some(a)) => a,
            _ => {
                finish_failed(sched, sink, id, track.id, kind, "专辑记录缺失");
                sched.cancel_flags.lock().unwrap().remove(&id);
                return;
            }
        };
        let dir = PathBuf::from(&row.opts.out_dir);
        let page = track.page;
        let files = store.get_track_files(track.id).unwrap_or_default();
        let file_row = files.iter().find(|f| f.kind == kind).cloned();
        let existing_height = file_row.as_ref().and_then(|f| f.height);

        // 归档行修复：对账判定「archive 有行但产物文件缺失」的行，spawn 前删掉该行，
        // 否则 yt-dlp 按档跳过、产物永远补不上；archive 唯一一处写路径，在本串行 worker 内完成
        let mut result: Result<(), String> = Ok(());
        let needs_repair = file_row
            .as_ref()
            .is_some_and(|f| f.state == FileState::Failed && f.error.as_deref() == Some("产物文件缺失"));
        if needs_repair {
            result = remove_archive_line(&dir.join(archive_file_name(video)), &album.bvid, page)
                .map(|_| ());
            if result.is_err() {
                result = Err(format!(
                    "归档行修复失败：{}",
                    result.as_ref().err().unwrap()
                ));
            }
        }

        if result.is_ok() && !cancel.load(Ordering::SeqCst) {
            let job = DownloadJob {
                bvid: album.bvid.clone(),
                pages: vec![page],
                out_dir: dir.clone(),
                album_title: row.opts.album_title.clone(),
                // 多分P口径：以建档时的总页数判定，与勾选数量无关
                multi_part: album.page_count > 1,
                video,
                cookies: row.opts.cookies.as_deref().map(PathBuf::from),
                height: row.opts.height,
            };
            result = run_download(sched, sink, id, track.id, kind, page, job, &cancel).await;
        }
        // 转码仅音频、弹幕/探测仅视频；每步进入前查取消，置位即按取消收尾
        if result.is_ok() && !video && row.opts.convert_mp3 {
            if let Err(e) = convert_page(sched, sink, id, track.id, kind, page, &dir, &cancel).await {
                result = Err(e);
            }
        }
        if result.is_ok() && video && row.opts.danmaku {
            result = match bili {
                Some(c) => {
                    // ASS 舞台基准按所选画质档推算 16:9；未限档按 1080p 基准（PotPlayer 会缩放适配）
                    let ass_height = row.opts.height.unwrap_or(1080);
                    let ass_width = ass_height * 16 / 9;
                    fetch_danmaku_page(c, &dir, page, &track.part, track.cid, track.duration, row.opts.danmaku_ass, ass_width, ass_height, &cancel).await
                }
                None => Err("弹幕失败：弹幕客户端未就绪".to_string()),
            };
        }
        // 产物定位（成功判定最后一道）：转码开时以 mp3 为准，缺产物按「产物文件缺失」记档
        let mut artifact: Option<PathBuf> = None;
        if result.is_ok() && !cancel.load(Ordering::SeqCst) {
            artifact = locate_artifact(&dir, page, video, row.opts.convert_mp3);
            if artifact.is_none() {
                result = Err("产物文件缺失".into());
            }
        }
        // 分辨率探测纯展示：探不到不致败，保留已有档位
        let mut height = existing_height;
        if result.is_ok() && video {
            if let Some(f) = &artifact {
                height = probe_video_height(f, &sched.ffmpeg_cfg).await.or(height);
            }
        }
        let cancelled = cancel.load(Ordering::SeqCst);
        sched.cancel_flags.lock().unwrap().remove(&id);
        let state = if cancelled {
            TaskState::Cancelled
        } else if result.is_err() {
            TaskState::Failed
        } else {
            TaskState::Done
        };
        match state {
            TaskState::Cancelled => {
                let _ = store.set_task_state(id, TaskState::Cancelled, Some("已取消"));
                emit_state(sink, id, track.id, kind, ViewState::Cancelled, Some("已取消".into()));
            }
            TaskState::Failed => {
                let err = result.unwrap_err();
                let _ = store.set_task_state(id, TaskState::Failed, Some(&err));
                let _ = store.set_track_file(track.id, kind, FileState::Failed, None, Some(&err), existing_height);
                emit_state(sink, id, track.id, kind, ViewState::Failed, Some(err));
            }
            _ => {
                let _ = store.set_task_progress(id, 1.0, None);
                let _ = store.set_task_state(id, TaskState::Done, None);
                let _ = store.set_track_file(track.id, kind, FileState::Done, artifact.as_deref(), None, height);
                if video {
                    if let Some(h) = height {
                        let json = serde_json::to_value(ResolutionEvent {
                            task_id: id,
                            page_heights: vec![(page, h)],
                        })
                        .unwrap_or(Value::Null);
                        sink.emit("task://resolution", json);
                    }
                }
                emit_state(sink, id, track.id, kind, ViewState::Done, None);
            }
        }
    }
}

/// 消费唤醒通道的 worker 协程：同一时刻只有一条任务在飞（spec §7.2 单进程串行）。
///
/// @param app 事件出口句柄
/// @param sched 调度器共享句柄
/// @param bili B 站客户端（弹幕抓取与命令层共用同一实例保闸门）
/// @param rx 唤醒通道接收端，所有权随协程移入
/// @author mkc
/// @date 2026-12-27 16:20:00
pub fn spawn_worker(
    app: tauri::AppHandle,
    sched: Arc<Scheduler>,
    bili: Arc<BiliClient>,
    mut rx: mpsc::UnboundedReceiver<i64>,
) {
    tauri::async_runtime::spawn(async move {
        let sink = AppSink(app);
        while let Some(id) = rx.recv().await {
            Scheduler::exec_task(&sched, &sink, Some(&bili), id).await;
        }
    });
}

/// 单页 yt-dlp 运行：进度事件透传（页码恒为本任务页）并落库进度（0~1 入库，事件发 0~100）。
///
/// @param sched 调度器（取 exec_cfg 与 store）
/// @param sink 事件出口
/// @param id 任务 id
/// @param track_id 曲目 id（事件定位）
/// @param kind 模式
/// @param page 本任务页码
/// @param job 已按任务装配好的单页下载输入
/// @param cancel 取消标志位
/// @return 子进程正常退出 Ok(())；失败/取消为 Err（runner 文案）
/// @author mkc
/// @date 2026-12-27 16:20:00
async fn run_download(
    sched: &Scheduler,
    sink: &dyn TaskSink,
    id: i64,
    track_id: i64,
    kind: Kind,
    page: u32,
    job: DownloadJob,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RunnerEvent>();
    let cfg = sched.exec_cfg.clone();
    let cancel_for_run = cancel.clone();
    let handle = tokio::spawn(async move {
        run(id, &job, &cfg, cancel_for_run, ev_tx).await;
    });
    let mut result = Ok(());
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            RunnerEvent::Progress { progress, phase, .. } => {
                let _ = sched
                    .store
                    .set_task_progress(id, progress.percent / 100.0, progress.speed_bps);
                let json = serde_json::to_value(ProgressEvent {
                    task_id: id,
                    track_id,
                    kind: kind_str(kind),
                    percent: progress.percent,
                    speed_bps: progress.speed_bps,
                    eta_s: progress.eta_s,
                    page,
                    phase: phase.map(|p| p.as_str().to_string()),
                })
                .unwrap_or(Value::Null);
                sink.emit("task://progress", json);
            }
            RunnerEvent::Finished { result: r, .. } => {
                result = r;
                break;
            }
        }
    }
    // 子协程 panic 或被中止时拿不到 Finished，result 会停留在初值 Ok，必须强制置失败
    if handle.await.is_err() {
        result = Err("引擎任务异常终止".into());
    }
    result
}

/// 本任务单页产物的 m4a/m4s 逐条转码 mp3（产物收集见 collect_mp3_sources）。
/// 任一文件失败或转码途中取消：删除刚产出的 mp3（半截产物留下会被重入队幂等短路当成
/// 成功），再整体报错；重码失败的源文件全保留。
///
/// @param sched 调度器（取 ffmpeg_cfg 与 store 进度）
/// @param sink 事件出口（转码完成的脉冲事件）
/// @param id 任务 id
/// @param track_id 曲目 id
/// @param kind 模式
/// @param page 页码
/// @param dir 专辑目录
/// @param cancel 取消标志位
/// @return Ok(()) 全部转码成功（目录内无待转产物也算成功，产物判定在后续定位步骤）
/// @author mkc
/// @date 2026-12-27 16:20:00
async fn convert_page(
    sched: &Scheduler,
    sink: &dyn TaskSink,
    id: i64,
    track_id: i64,
    kind: Kind,
    page: u32,
    dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let sources = collect_mp3_sources(dir, &[page]);
    for path in sources {
        if cancel.load(Ordering::SeqCst) {
            return Err("已取消（转码阶段）".into());
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let output = mp3_output_path(&path);
        // 转码前已存在的 mp3 是早前成功产物，取消/失败时不得回收
        let pre_existing = output.exists();
        let cleanup_partial = |out: &Path| {
            if !pre_existing {
                std::fs::remove_file(out).ok();
            }
        };
        if let Err(err) = convert_to_mp3_with(&path, &sched.ffmpeg_cfg).await {
            cleanup_partial(&output);
            return Err(format!("转码失败（{name}）：{err}"));
        }
        if cancel.load(Ordering::SeqCst) {
            cleanup_partial(&output);
            return Err("已取消（转码阶段）".into());
        }
        emit_progress_pulse(sched, sink, id, track_id, kind, page);
    }
    Ok(())
}

/// 单页弹幕落盘（XML 必写、ASS 按开关，文件名口径见 danmaku::xml_file_name/ass_file_name）：
/// cid 直接取 track 行，不再逐任务重拉 pagelist；分段扫描段数按 track 时长推算
/// （时长缺失走兜底口径）。本轮新建的 XML/ASS 在写盘中断或写完后取消时回收，
/// 写盘前已存在的保留。
///
/// @param bili B 站客户端
/// @param dir 专辑目录
/// @param page 页码
/// @param part 分P段名（建文件名用）
/// @param cid 弹幕接口 oid；0 表示建档时未拿到（接口旧数据缺字段）
/// @param duration 分P时长（秒），决定弹幕分段扫描段数；≤0 走兜底口径
/// @param danmaku_ass 是否在同名位置另写 ASS（PotPlayer 按同名自动加载）
/// @param ass_width ASS 舞台基准宽（PlayResX）
/// @param ass_height ASS 舞台基准高（PlayResY）
/// @param cancel 取消标志位
/// @return 抓取写盘成功 Ok(())；失败或取消返回 Err（弹幕文案）
/// @author mkc
/// @date 2026-12-27 16:20:00
/// @update mkc
/// @updateDate 2026-12-27 19:12:00
async fn fetch_danmaku_page(
    bili: &BiliClient,
    dir: &Path,
    page: u32,
    part: &str,
    cid: u64,
    duration: f64,
    danmaku_ass: bool,
    ass_width: u32,
    ass_height: u32,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    if cancel.load(Ordering::SeqCst) {
        return Err("已取消（弹幕阶段）".into());
    }
    if cid == 0 {
        return Err(format!("弹幕失败（{page}）：分P缺少 cid，请刷新分P列表后重试"));
    }
    let elems = bili
        .danmaku_elems(cid, duration)
        .await
        .map_err(|e| format!("弹幕失败（{page}）：{e}"))?;
    let xml = build_xml(cid, &elems);
    let file = dir.join(xml_file_name(page, part));
    // 写盘前已存在的 XML 是早前成功产物，失败/取消时不得回收
    let pre_existing = file.exists();
    let cleanup_partial = |f: &Path| {
        if !pre_existing {
            std::fs::remove_file(f).ok(); // 本轮新建的半截文件不留，重入队才会重新抓取
        }
    };
    if let Err(e) = std::fs::write(&file, xml.as_bytes()) {
        cleanup_partial(&file);
        return Err(format!("弹幕失败（{page}）：写入文件出错：{e}"));
    }
    let mut cleanup_ass: Option<(PathBuf, bool)> = None;
    if danmaku_ass {
        let ass = build_ass(&elems, ass_width, ass_height);
        let ass_file = dir.join(ass_file_name(page, part));
        // ASS 同 XML 口径：本轮新建的半截文件失败/取消时回收，早前产物保留
        let ass_pre_existing = ass_file.exists();
        cleanup_ass = Some((ass_file.clone(), ass_pre_existing));
        if let Err(e) = std::fs::write(&ass_file, ass.as_bytes()) {
            if !ass_pre_existing {
                std::fs::remove_file(&ass_file).ok();
            }
            // 此处不回滚本轮 XML：XML 单独即为完整产物，重试重抓时由 pre_existing 规则保护既有文件
            return Err(format!("弹幕失败（{page}）：写入 ASS 文件出错：{e}"));
        }
    }
    if cancel.load(Ordering::SeqCst) {
        cleanup_partial(&file);
        if let Some((f, pre_existing)) = &cleanup_ass {
            if !pre_existing {
                std::fs::remove_file(f).ok();
            }
        }
        return Err("已取消（弹幕阶段）".into());
    }
    Ok(())
}

/// 定位单页产物绝对路径：视频按容器集合；音频开了转码以 mp3 优先，未开按 m4a/m4s/mp3。
///
/// @param dir 专辑目录
/// @param page 页码
/// @param video 是否视频模式
/// @param convert_mp3 是否开了转码
/// @return 产物路径；无产物 None
/// @author mkc
/// @date 2026-12-27 16:20:00
/// @update mkc
/// @updateDate 2026-12-27 17:06:28
fn locate_artifact(dir: &Path, page: u32, video: bool, convert_mp3: bool) -> Option<PathBuf> {
    if video {
        return find_media_by_prefix(dir, page, &VIDEO_EXTS);
    }
    if convert_mp3 {
        return find_media_by_prefix(dir, page, &["mp3"])
            .or_else(|| find_media_by_prefix(dir, page, &["m4a", "m4s"]));
    }
    find_media_by_prefix(dir, page, &AUDIO_EXTS)
}

/// 后置步骤间的进度脉冲：只重发库内当前 percent，不伪造数值。
///
/// @param sched 调度器
/// @param sink 事件出口
/// @param id 任务 id
/// @param track_id 曲目 id
/// @param kind 模式
/// @param page 页码
/// @author mkc
/// @date 2026-12-27 16:20:00
fn emit_progress_pulse(sched: &Scheduler, sink: &dyn TaskSink, id: i64, track_id: i64, kind: Kind, page: u32) {
    let percent = sched
        .store
        .task_by_id(id)
        .ok()
        .flatten()
        .map(|t| t.progress * 100.0)
        .unwrap_or(0.0);
    let json = serde_json::to_value(ProgressEvent {
        task_id: id,
        track_id,
        kind: kind_str(kind),
        percent,
        speed_bps: None,
        eta_s: None,
        page,
        phase: None,
    })
    .unwrap_or(Value::Null);
    sink.emit("task://progress", json);
}

/// 曲目记录缺失等早期失败的收尾：只落任务终态与事件（无 track 可写 track_file）。
///
/// @param sched 调度器
/// @param sink 事件出口
/// @param id 任务 id
/// @param track_id 曲目 id（可能已不存在，仅事件定位用）
/// @param kind 模式
/// @param err 失败文案
/// @author mkc
/// @date 2026-12-27 16:20:00
fn finish_failed(sched: &Scheduler, sink: &dyn TaskSink, id: i64, track_id: i64, kind: Kind, err: &str) {
    let _ = sched.store.set_task_state(id, TaskState::Failed, Some(err));
    emit_state(sink, id, track_id, kind, ViewState::Failed, Some(err.to_string()));
}

/// 发 `task://state` 事件并顺带通知队列视图刷新。
///
/// @param sink 事件出口
/// @param task_id 任务 id
/// @param track_id 曲目 id
/// @param kind 模式
/// @param state 新视图状态
/// @param error 失败原因；非失败传 None
/// @author mkc
/// @date 2026-12-27 16:20:00
fn emit_state(
    sink: &dyn TaskSink,
    task_id: i64,
    track_id: i64,
    kind: Kind,
    state: ViewState,
    error: Option<String>,
) {
    let json = serde_json::to_value(StateEvent {
        task_id,
        track_id,
        kind: kind_str(kind),
        state,
        error,
    })
    .unwrap_or(Value::Null);
    sink.emit("task://state", json);
    sink.emit("queue://changed", Value::Null);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::PageMeta;
    use std::fs;

    /// 每测试独立临时库文件（系统临时目录 + 测试名 + 纳秒随机后缀）。
    ///
    /// @param name 测试名，用于拼唯一路径
    /// @return 该测试专属的 .db 路径
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn tmp_db(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        std::env::temp_dir().join(format!("bilimd-sched-{name}-{nanos}.db"))
    }

    /// 删除临时库及其 WAL 附属文件。
    ///
    /// @param path 库文件路径
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn cleanup_db(path: &Path) {
        fs::remove_file(path).ok();
        fs::remove_file(path.with_extension("db-wal")).ok();
        fs::remove_file(path.with_extension("db-shm")).ok();
    }

    /// 每测试独立临时专辑目录（已创建）。
    ///
    /// @param name 测试名，用于拼唯一路径
    /// @return 目录路径
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn tmp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let dir = std::env::temp_dir().join(format!("bilimd-sched-{name}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 假引擎 fixture 脚本绝对路径。
    ///
    /// @param script fixture 文件名
    /// @return tests/fixtures 下的绝对路径字符串
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn fixture(script: &str) -> String {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(script)
            .display()
            .to_string()
    }

    /// 假引擎配置：powershell 直接跑 fixture 脚本。
    ///
    /// @param script fixture 文件名
    /// @return 可注入 Scheduler 的 EngineConfig
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn fake_engine(script: &str) -> EngineConfig {
        EngineConfig {
            program: "powershell".into(),
            prefix_args: vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                fixture(script),
            ],
        }
    }

    /// 假 ffmpeg 配置：同构注入转码与探测两个后置步骤。
    ///
    /// @param script fixture 文件名
    /// @return 可注入 Scheduler 的 FfmpegConfig
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn fake_ffmpeg(script: &str) -> FfmpegConfig {
        FfmpegConfig {
            program: "powershell".into(),
            prefix_args: vec![
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                fixture(script),
            ],
        }
    }

    /// 测试事件收集器：按发出顺序记录 (事件名, 载荷)。
    ///
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    struct CollectSink {
        events: Mutex<Vec<(String, Value)>>,
    }

    impl CollectSink {
        /// 新建空收集器。
        ///
        /// @return 收集器
        /// @author mkc
        /// @date 2026-12-27 16:20:00
        fn new() -> Self {
            Self { events: Mutex::new(Vec::new()) }
        }

        /// 取某事件名的全部载荷快照。
        ///
        /// @param event 事件名
        /// @return 载荷列表（发出顺序）
        /// @author mkc
        /// @date 2026-12-27 16:20:00
        fn payloads(&self, event: &str) -> Vec<Value> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|(name, _)| name == event)
                .map(|(_, payload)| payload.clone())
                .collect()
        }
    }

    impl TaskSink for CollectSink {
        fn emit(&self, event: &str, payload: Value) {
            self.events.lock().unwrap().push((event.to_string(), payload));
        }
    }

    /// 建一张 N 页的专辑（含 track 行），返回 album_id。
    ///
    /// @param store 存储层
    /// @param bvid BV 号
    /// @param dir 专辑目录
    /// @param page_count 页数
    /// @return 专辑 id
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn seed_album(store: &Store, bvid: &str, dir: &Path, page_count: u32) -> i64 {
        let album_id = store
            .upsert_album(bvid, "调度专辑", dir, page_count)
            .unwrap();
        let metas: Vec<PageMeta> = (1..=page_count)
            .map(|p| PageMeta {
                page: p,
                part: format!("P{p}"),
                cid: 100 + p as u64,
                duration: 60.0,
            })
            .collect();
        store.upsert_tracks(album_id, &metas).unwrap();
        album_id
    }

    /// 构造测试选项快照（目录固定传入，其余取默认）。
    ///
    /// @param dir 专辑目录
    /// @return TaskOpts
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn opts_for(dir: &Path) -> TaskOpts {
        TaskOpts {
            album_title: "调度专辑".into(),
            out_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        }
    }

    /// 排空唤醒通道里已投递的任务 id。
    ///
    /// @param rx 通道接收端
    /// @return 收到的 id 序列
    /// @author mkc
    /// @date 2026-12-27 16:20:00
    fn drain_ids(rx: &mut mpsc::UnboundedReceiver<i64>) -> Vec<i64> {
        let mut ids = Vec::new();
        while let Ok(id) = rx.try_recv() {
            ids.push(id);
        }
        ids
    }

    #[test]
    fn enqueue_expands_per_page_tasks() {
        // 3 页 → 3 条 queued 行、id 升序；勾选乱序也按页升序展开
        let db = tmp_db("expand");
        let dir = tmp_dir("expand");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Ex", &dir, 3);
        let (sched, mut rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[3, 1, 2], Kind::Audio, &opts_for(&dir)).unwrap();
        assert_eq!(ids.len(), 3);
        assert!(ids.windows(2).all(|w| w[0].0 < w[1].0), "task_id 应升序: {ids:?}");
        let rows = store.list_tasks(10).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.state == TaskState::Queued));
        let mut pages: Vec<u32> = Vec::new();
        for r in rows.iter().rev() {
            pages.push(store.track_by_id(r.track_id).unwrap().unwrap().page);
        }
        assert_eq!(pages, vec![1, 2, 3]);
        assert_eq!(drain_ids(&mut rx), ids.iter().map(|(t, _)| *t).collect::<Vec<_>>());
        // 每页都补建了 track_file pending 行
        for (_, track_id) in &ids {
            let files = store.get_track_files(*track_id).unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].state, FileState::Pending);
        }
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn enqueue_wakes_channel_per_insert() {
        // 入队即唤醒：3 页全部成功后通道内已有 3 个 id，与返回顺序一致且不多投
        let db = tmp_db("wake-per-insert");
        let dir = tmp_dir("wake-per-insert");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Wk", &dir, 3);
        let (sched, mut rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1, 2, 3], Kind::Audio, &opts_for(&dir)).unwrap();
        let woke = drain_ids(&mut rx);
        assert_eq!(woke, ids.iter().map(|(t, _)| *t).collect::<Vec<_>>());
        assert!(drain_ids(&mut rx).is_empty(), "唤醒不重复投递");
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn enqueue_rejects_unknown_page() {
        // 页未建档：整体报错，一条任务都不落
        let db = tmp_db("unknown-page");
        let dir = tmp_dir("unknown-page");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Un", &dir, 2);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let err = sched.enqueue(album_id, &[1, 9], Kind::Audio, &opts_for(&dir)).unwrap_err();
        assert!(err.contains("9"), "文案应点出缺页: {err}");
        assert!(store.list_tasks(10).unwrap().is_empty());
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn enqueue_carries_opts_snapshot() {
        // 任务携带 convert/height/danmaku/cookies：opts 快照随任务行入库
        let db = tmp_db("opts");
        let dir = tmp_dir("opts");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Op", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let opts = TaskOpts {
            convert_mp3: true,
            danmaku: false,
            danmaku_ass: false,
            height: Some(1080),
            cookies: Some("D:/cookies.txt".into()),
            album_title: "opts专辑".into(),
            out_dir: dir.to_string_lossy().to_string(),
        };
        let ids = sched.enqueue(album_id, &[1], Kind::Video, &opts).unwrap();
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.kind, Kind::Video);
        assert!(row.opts.convert_mp3);
        assert_eq!(row.opts.height, Some(1080));
        assert_eq!(row.opts.cookies.as_deref(), Some("D:/cookies.txt"));
        assert_eq!(row.opts.danmaku, false);
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cancel_queued_only_kills_that_task() {
        // 取消第 2 条：该行条件更新落库 cancelled 并发状态事件，第 1、3 条仍 queued 且唤醒投递不受影响
        let db = tmp_db("cancel-queued");
        let dir = tmp_dir("cancel-queued");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Ca", &dir, 3);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1, 2, 3], Kind::Audio, &opts_for(&dir)).unwrap();
        let sink = CollectSink::new();
        sched.cancel(&sink, ids[1].0);
        let states: Vec<TaskState> = ids
            .iter()
            .map(|(t, _)| store.task_by_id(*t).unwrap().unwrap().state)
            .collect();
        assert_eq!(states, vec![TaskState::Queued, TaskState::Cancelled, TaskState::Queued]);
        // 取消原因经事件送达，库内 error 不占用（该列留给失败语义）
        let events = sink.payloads("task://state");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["state"], serde_json::json!("cancelled"));
        assert_eq!(events[0]["taskId"], serde_json::json!(ids[1].0));
        assert!(events[0]["error"].as_str().unwrap_or_default().contains("取消"));
        assert_eq!(store.task_by_id(ids[1].0).unwrap().unwrap().error, None);
        // 对已取消行再取消：不落库、不发事件，历史不动
        sched.cancel(&sink, ids[1].0);
        assert_eq!(sink.payloads("task://state").len(), 1);
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn running_reset_and_wake_requeues() {
        // 启动恢复链：running→queued 重置后，wake_all_queued 依 id 升序补投全部 queued
        let db = tmp_db("wake");
        let dir = tmp_dir("wake");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Wa", &dir, 3);
        let (sched, mut rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1, 2, 3], Kind::Audio, &opts_for(&dir)).unwrap();
        drain_ids(&mut rx); // 排空入队时的首轮投递，只看 wake 的补投
        store.set_task_state(ids[0].0, TaskState::Running, None).unwrap();
        assert_eq!(store.reset_running_to_queued().unwrap(), 1);
        sched.wake_all_queued();
        assert_eq!(drain_ids(&mut rx), vec![ids[0].0, ids[1].0, ids[2].0]);
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn cancel_running_kills_current_page_only() {
        // 在途取消：杀当前页落库 cancelled，后续 queued 行原样保留
        let db = tmp_db("cancel-running");
        let dir = tmp_dir("cancel-running");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Cr", &dir, 2);
        let (sched, mut rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp_slow.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1, 2], Kind::Audio, &opts_for(&dir)).unwrap();
        drain_ids(&mut rx);
        let sched2 = sched.clone();
        let sink = Arc::new(CollectSink::new());
        let sink2: Arc<dyn TaskSink + Send + Sync> = sink.clone();
        let store2 = store.clone();
        let first = ids[0].0;
        let handle = tokio::spawn(async move {
            Scheduler::exec_task(&sched2, sink2.as_ref(), None, first).await;
        });
        // 等第一条真正进入 running（取消标志已注册）
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if store2.task_by_id(first).unwrap().unwrap().state == TaskState::Running {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("任务未进入 running");
        sched.cancel(sink.as_ref(), first);
        tokio::time::timeout(std::time::Duration::from_secs(10), handle)
            .await
            .expect("exec 未在取消后收尾")
            .unwrap();
        let done = store.task_by_id(first).unwrap().unwrap();
        assert_eq!(done.state, TaskState::Cancelled);
        assert!(done.error.unwrap().contains("取消"));
        let second = store.task_by_id(ids[1].0).unwrap().unwrap();
        assert_eq!(second.state, TaskState::Queued);
        assert!(sched.cancel_flags.lock().unwrap().is_empty(), "收尾后取消标志必须摘除");
        let states: Vec<String> = sink
            .payloads("task://state")
            .iter()
            .map(|p| p["state"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(states, vec!["downloading", "cancelled"]);
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_skips_non_queued_task() {
        // 旧 try_begin 防竞态语义：已取消的行直接跳过，attempts 不加
        let db = tmp_db("skip-cancel");
        let dir = tmp_dir("skip-cancel");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Sk", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp_produce_audio.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts_for(&dir)).unwrap();
        let cancel_sink = CollectSink::new();
        sched.cancel(&cancel_sink, ids[0].0);
        // 落库取消已生效：running 行直接跳过，标志表不残留、也不再补发事件
        assert_eq!(cancel_sink.payloads("task://state").len(), 1);
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Cancelled);
        assert_eq!(row.attempts, 0);
        assert!(sink.payloads("task://state").is_empty());
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_success_marks_task_and_file_done() {
        // 成功链：running→done，track_file Done 写 file_path，进度事件带 trackId/kind
        let db = tmp_db("exec-ok");
        let dir = tmp_dir("exec-ok");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Ok", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp_produce_audio.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts_for(&dir)).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Done);
        assert_eq!(row.attempts, 1);
        assert!((row.progress - 1.0).abs() < 1e-9);
        let files = store.get_track_files(ids[0].1).unwrap();
        assert_eq!(files[0].state, FileState::Done);
        assert_eq!(files[0].file_path.as_deref(), Some(dir.join("001-fake.m4a").to_string_lossy().as_ref()));
        let states = sink.payloads("task://state");
        let state_seq: Vec<&str> = states.iter().map(|p| p["state"].as_str().unwrap()).collect();
        assert_eq!(state_seq, vec!["downloading", "done"]);
        assert_eq!(states[1]["trackId"], serde_json::json!(ids[0].1));
        assert_eq!(states[1]["kind"], serde_json::json!("audio"));
        assert_eq!(states[1]["taskId"], serde_json::json!(ids[0].0));
        let progresses = sink.payloads("task://progress");
        assert!(!progresses.is_empty());
        assert_eq!(progresses[0]["page"], serde_json::json!(1));
        assert_eq!(progresses[0]["trackId"], serde_json::json!(ids[0].1));
        assert!(!sink.payloads("queue://changed").is_empty());
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_exit0_without_artifact_marks_missing_file_failed() {
        // 引擎 0 退出但产物不在盘：任务与曲目文件同记「产物文件缺失」，为归档行修复留入口
        let db = tmp_db("exec-noartifact");
        let dir = tmp_dir("exec-noartifact");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Na", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts_for(&dir)).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Failed);
        assert_eq!(row.error.as_deref(), Some("产物文件缺失"));
        let files = store.get_track_files(ids[0].1).unwrap();
        assert_eq!(files[0].state, FileState::Failed);
        assert_eq!(files[0].error.as_deref(), Some("产物文件缺失"));
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_download_failure_marks_both_failed() {
        // 引擎非零退出：task Failed + track_file Failed 同文案，媒体文件不新增
        let db = tmp_db("exec-fail");
        let dir = tmp_dir("exec-fail");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Fl", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp_fail.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts_for(&dir)).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Failed);
        assert!(row.error.as_ref().unwrap().contains("退出码"), "文案: {:?}", row.error);
        let files = store.get_track_files(ids[0].1).unwrap();
        assert_eq!(files[0].state, FileState::Failed);
        assert_eq!(files[0].error, row.error);
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn missing_file_repair_deletes_archive_line_and_reruns() {
        // 对账置 Failed("产物文件缺失") 的行重跑：spawn 前删光该页归档行
        // （单P历史裸行与 _p1 行都算该页），无关行保留，重下成功后任务与文件行转 Done
        let db = tmp_db("repair");
        let dir = tmp_dir("repair");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Rc", &dir, 1);
        let track_id = store.list_tracks(album_id).unwrap()[0].0.id;
        store
            .set_track_file(track_id, Kind::Audio, FileState::Failed, None, Some("产物文件缺失"), None)
            .unwrap();
        let archive = dir.join("archive.txt");
        fs::write(
            &archive,
            "bilibili BV1Rc\nbilibili BV1Rc_p1\nbilibili BV1Other\nbilibili BV1Other_p1\n",
        )
        .unwrap();
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp_produce_audio.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts_for(&dir)).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let kept = fs::read_to_string(&archive).unwrap();
        assert!(!kept.contains("BV1Rc"), "该页归档行必须删净:\n{kept}");
        assert!(kept.contains("bilibili BV1Other\n"), "无关裸行必须保留:\n{kept}");
        assert!(kept.contains("bilibili BV1Other_p1"), "无关分页行必须保留:\n{kept}");
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Done);
        let files = store.get_track_files(track_id).unwrap();
        assert_eq!(files[0].state, FileState::Done);
        assert_eq!(files[0].error, None);
        assert_eq!(files[0].file_path.as_deref(), Some(dir.join("001-fake.m4a").to_string_lossy().as_ref()));
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn missing_file_repair_failure_fails_task() {
        // 归档文件只读（改名替换不可行）：修复失败直接落 task Failed，
        // 不带着坏档进 spawn，track_file 改写为修复失败文案
        let db = tmp_db("repair-fail");
        let dir = tmp_dir("repair-fail");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Rf", &dir, 1);
        let track_id = store.list_tracks(album_id).unwrap()[0].0.id;
        store
            .set_track_file(track_id, Kind::Audio, FileState::Failed, None, Some("产物文件缺失"), None)
            .unwrap();
        let archive = dir.join("archive.txt");
        fs::write(&archive, "bilibili BV1Rf\n").unwrap();
        let mut perm = fs::metadata(&archive).unwrap().permissions();
        perm.set_readonly(true);
        fs::set_permissions(&archive, perm).unwrap();
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp_produce_audio.ps1"), FfmpegConfig::default());
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts_for(&dir)).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let mut perm = fs::metadata(&archive).unwrap().permissions();
        perm.set_readonly(false);
        fs::set_permissions(&archive, perm).unwrap();
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Failed);
        assert!(row.error.unwrap().contains("归档行修复失败"));
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_video_probes_height_and_writes_path() {
        // 视频链：产物 mp4 写 file_path，注入假 ffmpeg 探得 720，发 task://resolution
        let db = tmp_db("exec-video");
        let dir = tmp_dir("exec-video");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Vh", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(
            store.clone(),
            fake_engine("fake_ytdlp_produce_video.ps1"),
            fake_ffmpeg("fake_ffprobe.ps1"),
        );
        let opts = TaskOpts {
            danmaku: false,
            height: Some(720),
            album_title: "调度专辑".into(),
            out_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let ids = sched.enqueue(album_id, &[1], Kind::Video, &opts).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Done);
        let files = store.get_track_files(ids[0].1).unwrap();
        assert_eq!(files[0].state, FileState::Done);
        assert_eq!(files[0].height, Some(720));
        assert_eq!(files[0].file_path.as_deref(), Some(dir.join("001-fake.mp4").to_string_lossy().as_ref()));
        let resolutions = sink.payloads("task://resolution");
        assert_eq!(resolutions.len(), 1);
        assert_eq!(resolutions[0]["pageHeights"][0][1], serde_json::json!(720));
        // multi_part 由建档总页数判定：1 页专辑为 false
        let views = sched.task_list(200).unwrap();
        assert!(!views[0].multi_part);
        assert_eq!(views[0].page_heights, vec![(1u32, 720u32)]);
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_audio_convert_mp3_records_mp3_path() {
        // 音频+转码链：假 ffmpeg 产出 mp3 后，file_path 记 mp3（转码产物优先）
        let db = tmp_db("exec-convert");
        let dir = tmp_dir("exec-convert");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Cv", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(
            store.clone(),
            fake_engine("fake_ytdlp_produce_audio.ps1"),
            fake_ffmpeg("fake_ffmpeg.ps1"),
        );
        let opts = TaskOpts {
            convert_mp3: true,
            album_title: "调度专辑".into(),
            out_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        assert!(dir.join("001-fake.mp3").exists(), "假 ffmpeg 未产出 mp3");
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Done);
        let files = store.get_track_files(ids[0].1).unwrap();
        assert_eq!(files[0].file_path.as_deref(), Some(dir.join("001-fake.mp3").to_string_lossy().as_ref()));
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_convert_failure_keeps_source_and_fails() {
        // 转码失败：报错文案带「转码失败」前缀，源 m4a 保留，任务与文件行同 Failed
        let db = tmp_db("exec-convert-fail");
        let dir = tmp_dir("exec-convert-fail");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Cf", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(
            store.clone(),
            fake_engine("fake_ytdlp_produce_audio.ps1"),
            fake_ffmpeg("fake_ffmpeg_fail.ps1"),
        );
        let opts = TaskOpts {
            convert_mp3: true,
            album_title: "调度专辑".into(),
            out_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let ids = sched.enqueue(album_id, &[1], Kind::Audio, &opts).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Failed);
        assert!(row.error.as_ref().unwrap().contains("转码失败"), "文案: {:?}", row.error);
        assert!(dir.join("001-fake.m4a").exists(), "转码失败必须保留源 m4a");
        assert!(!dir.join("001-fake.mp3").exists(), "半截 mp3 必须回收");
        let files = store.get_track_files(ids[0].1).unwrap();
        assert_eq!(files[0].state, FileState::Failed);
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn exec_video_danmaku_without_client_fails() {
        // 弹幕开启但客户端未就绪（测试不触网口径）：下载成功仍按弹幕失败收尾
        let db = tmp_db("exec-danmaku");
        let dir = tmp_dir("exec-danmaku");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Dm", &dir, 1);
        let (sched, _rx) = Scheduler::with_cfg(
            store.clone(),
            fake_engine("fake_ytdlp_produce_video.ps1"),
            fake_ffmpeg("fake_ffprobe.ps1"),
        );
        let opts = TaskOpts {
            danmaku: true,
            album_title: "调度专辑".into(),
            out_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let ids = sched.enqueue(album_id, &[1], Kind::Video, &opts).unwrap();
        let sink = CollectSink::new();
        Scheduler::exec_task(&sched, &sink, None, ids[0].0).await;
        let row = store.task_by_id(ids[0].0).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Failed);
        assert!(row.error.unwrap().contains("弹幕失败"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn task_view_maps_states_and_serializes_camel_case() {
        // list_tasks 快照序列化为前端 TaskView 口径：
        // queued→pending 映射、camelCase 字段名、phase 恒 null、pageHeights 空列表
        let db = tmp_db("view");
        let dir = tmp_dir("view");
        let store = Arc::new(Store::open(&db).unwrap());
        let album_id = seed_album(&store, "BV1Vw", &dir, 2);
        let (sched, _rx) = Scheduler::with_cfg(store.clone(), fake_engine("fake_ytdlp.ps1"), FfmpegConfig::default());
        let opts = TaskOpts {
            danmaku: true,
            height: Some(480),
            album_title: "视图专辑".into(),
            out_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let ids = sched.enqueue(album_id, &[1, 2], Kind::Video, &opts).unwrap();
        store.set_task_state(ids[0].0, TaskState::Running, None).unwrap();
        store.set_task_state(ids[1].0, TaskState::Failed, Some("x")).unwrap();
        let views = sched.task_list(200).unwrap();
        // list_tasks 为 id 倒序：失败的第 2 页在前
        assert_eq!(views[0].state, ViewState::Failed);
        assert_eq!(views[1].state, ViewState::Downloading);
        let json = serde_json::to_value(&views[1]).unwrap();
        assert_eq!(json["state"], serde_json::json!("downloading"));
        assert_eq!(json["video"], serde_json::json!(true));
        assert_eq!(json["height"], serde_json::json!(480));
        assert_eq!(json["danmaku"], serde_json::json!(true));
        assert_eq!(json["cookies"], serde_json::Value::Null);
        assert_eq!(json["phase"], serde_json::Value::Null);
        assert_eq!(json["pageHeights"], serde_json::json!([]));
        assert_eq!(json["trackId"], serde_json::json!(views[1].track_id));
        assert_eq!(json["kind"], serde_json::json!("video"));
        assert_eq!(json["multiPart"], serde_json::json!(true), "2 页专辑 multi_part 应为 true");
        assert_eq!(json["pages"], serde_json::json!([1]));
        assert_eq!(json["outDir"], serde_json::json!(dir.to_string_lossy()));
        drop(sched);
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }
}
