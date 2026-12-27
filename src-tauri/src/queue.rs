use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::Emitter;
use tokio::sync::mpsc;

use crate::engine::args::DownloadJob;
use crate::engine::post::{collect_mp3_sources, convert_to_mp3, mp3_output_path};
use crate::engine::runner::{run, EngineConfig, RunnerEvent};

/// 任务状态机取值：排队 → 下载中 → 完成/失败，archive 全覆盖则直接跳过。
///
/// @author mkc
/// @date 2026-12-27 11:21:05
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Pending,
    Downloading,
    Done,
    Failed,
    Skipped,
}

/// 队列任务：前端 TaskView 即本结构的 camelCase 序列化。
///
/// @author mkc
/// @date 2026-12-27 11:21:05
/// @update mkc
/// @updateDate 2026-12-27 11:53:10
/// @update mkc
/// @updateDate 2026-12-27 15:09:48
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: i64,
    pub bvid: String,
    pub album_title: String,
    pub pages: Vec<u32>,
    pub out_dir: PathBuf,
    pub multi_part: bool,
    pub convert_mp3: bool,
    /// true 下载视频（mp4），false 下载音频（m4a）
    pub video: bool,
    /// 入队时从设置读取的 cookies 文件路径，随任务透传给引擎
    pub cookies: Option<PathBuf>,
    pub state: TaskState,
    pub percent: f64,
    pub speed_bps: Option<f64>,
    pub error: Option<String>,
}

/// `task://progress` 事件载荷。
/// `page` 为当前进度所属分P页码：由事件流中的条目序号映射而来，后端不落地页级状态，
/// 前端据 progress/state 事件自行推导每页显示；终态仍以 `task://state` 为准。
///
/// @author mkc
/// @date 2026-12-27 11:21:05
/// @update mkc
/// @updateDate 2026-12-27 12:36:35
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    task_id: i64,
    percent: f64,
    speed_bps: Option<f64>,
    eta_s: Option<u64>,
    page: Option<u32>,
}

/// `task://state` 事件载荷。
///
/// @author mkc
/// @date 2026-12-27 11:21:05
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StateEvent {
    task_id: i64,
    state: TaskState,
    error: Option<String>,
}

/// 进程内任务队列：全局串行执行（同时最多 1 个 yt-dlp），SQLite 版在 M2 替换。
///
/// @author mkc
/// @date 2026-12-27 11:21:05
pub struct Queue {
    next_id: AtomicI64,
    tasks: Mutex<Vec<Task>>,
    cancel_flags: Mutex<HashMap<i64, Arc<AtomicBool>>>,
    tx: Mutex<Option<mpsc::UnboundedSender<i64>>>,
}

impl Queue {
    /// 构造队列并绑定 worker 通道发送端。
    ///
    /// @param tx 任务 id 出队通道，enqueue 成功后向其投递
    /// @return 可跨线程共享的队列句柄
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    pub fn new(tx: mpsc::UnboundedSender<i64>) -> Arc<Self> {
        Arc::new(Self {
            next_id: AtomicI64::new(1),
            tasks: Mutex::new(Vec::new()),
            cancel_flags: Mutex::new(HashMap::new()),
            tx: Mutex::new(Some(tx)),
        })
    }

    /// 测试专用构造：通道接收端立即丢弃，投递失败静默。
    ///
    /// @return 未接 worker 的独立队列
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    #[cfg(test)]
    pub(crate) fn new_for_test() -> Arc<Self> {
        let (tx, _rx) = mpsc::unbounded_channel();
        Self::new(tx)
    }

    /// 入队一个视频的分P下载：archive 已覆盖的页被剔除，全部覆盖且不开转码才直接 Skipped。
    /// 全被 archive 覆盖但开了转码时仍走 Pending（下载阶段靠 archive 快速空跑，转码阶段补产物）。
    ///
    /// @param bvid 视频号
    /// @param album_title 专辑名（同时是目录名的来源展示）
    /// @param out_dir 专辑目录
    /// @param pages 勾选页码
    /// @param archived 启动时从对应模式 archive 文件读出的已下集合
    /// @param multi_part 视频本身是否多分P（决定命令行 parse-metadata，与勾选数量无关）
    /// @param convert_mp3 下载成功后是否逐文件转码 mp3（spec §9，默认关）
    /// @param video true 走视频模式（DASH 合并 mp4），false 音频模式
    /// @param cookies cookies.txt 路径，None 不带；随任务透传给引擎
    /// @return 新任务 id（M1 恒为单任务）
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    /// @update mkc
    /// @updateDate 2026-12-27 11:53:10
    /// @update mkc
    /// @updateDate 2026-12-27 12:00:31
    /// @update mkc
    /// @updateDate 2026-12-27 15:09:48
    pub fn enqueue(
        &self,
        bvid: &str,
        album_title: &str,
        out_dir: &Path,
        pages: &[u32],
        archived: &HashSet<(String, u32)>,
        multi_part: bool,
        convert_mp3: bool,
        video: bool,
        cookies: Option<PathBuf>,
    ) -> Vec<i64> {
        let kept: Vec<u32> = pages
            .iter()
            .copied()
            .filter(|p| !archived.contains(&(bvid.to_string(), *p)))
            .collect();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        // 转码开启时即使全部页已在 archive 也要派发任务：转码失败重试正是这种场景
        let all_skipped = kept.is_empty() && !convert_mp3;
        let task = Task {
            id,
            bvid: bvid.to_string(),
            album_title: album_title.to_string(),
            pages: if kept.is_empty() { pages.to_vec() } else { kept },
            out_dir: out_dir.to_path_buf(),
            multi_part,
            convert_mp3,
            video,
            cookies,
            state: if all_skipped { TaskState::Skipped } else { TaskState::Pending },
            percent: if all_skipped { 100.0 } else { 0.0 },
            speed_bps: None,
            error: None,
        };
        self.tasks.lock().unwrap().push(task);
        if !all_skipped {
            if let Some(tx) = self.tx.lock().unwrap().as_ref() {
                let _ = tx.send(id);
            }
        }
        vec![id]
    }

    /// 快照当前全部任务（前端轮询 list_tasks 用）。
    ///
    /// @return 任务克隆列表，按入队顺序
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    pub fn list(&self) -> Vec<Task> {
        self.tasks.lock().unwrap().clone()
    }

    /// 按 id 取任务快照。
    ///
    /// @param id 任务号
    /// @return 任务克隆
    /// @throws panic id 不存在时直接 panic（id 全部来自本队列，属程序性错误）
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    pub fn get(&self, id: i64) -> Task {
        self.tasks.lock().unwrap().iter().find(|t| t.id == id).cloned().expect("task not found")
    }

    /// 条件迁移 Pending → Downloading：单次持锁内检查并改状态，取消无法插入中间态。
    ///
    /// @param id 任务号
    /// @return 迁移成功返回任务克隆；非 Pending（已取消/已跳过）返回 None
    /// @author mkc
    /// @date 2026-12-27 11:25:25
    pub fn try_begin(&self, id: i64) -> Option<Task> {
        let mut tasks = self.tasks.lock().unwrap();
        let t = tasks.iter_mut().find(|t| t.id == id)?;
        if t.state != TaskState::Pending {
            return None;
        }
        t.state = TaskState::Downloading;
        t.error = None;
        Some(t.clone())
    }

    /// 取消任务：排队中直接置 Failed(取消)；执行中通过标志位杀子进程。
    ///
    /// @param id 任务号
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    pub fn cancel(&self, id: i64) {
        let flag = self.cancel_flags.lock().unwrap().get(&id).cloned();
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
            if t.state == TaskState::Pending {
                t.state = TaskState::Failed;
                t.error = Some("已取消（尚未开始）".into());
                return;
            }
        }
        drop(tasks);
        if let Some(f) = flag {
            f.store(true, Ordering::SeqCst);
        }
    }

    /// 更新任务状态与错误信息（worker 内部迁移用）。
    ///
    /// @param id 任务号
    /// @param state 目标状态
    /// @param error 失败原因；非 Failed 传 None
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    fn set_state(&self, id: i64, state: TaskState, error: Option<String>) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
            t.state = state;
            t.error = error;
        }
    }

    /// 更新任务进度字段（不触发事件，emit 由 worker 直接做）。
    ///
    /// @param id 任务号
    /// @param percent 百分比 0-100
    /// @param speed 瞬时速率（字节/秒），未知传 None
    /// @author mkc
    /// @date 2026-12-27 11:21:05
    fn set_progress(&self, id: i64, percent: f64, speed: Option<f64>) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
            t.percent = percent;
            t.speed_bps = speed;
        }
    }
}

/// 消费队列 id 的工作协程：同一时刻只 run 一个子进程（spec §7.2）。
///
/// @param app 事件出口句柄
/// @param q 任务队列共享句柄
/// @param rx 入队 id 通道接收端，所有权随协程移入
/// @author mkc
/// @date 2026-12-27 11:21:05
/// @update mkc
/// @updateDate 2026-12-27 11:25:25
/// @update mkc
/// @updateDate 2026-12-27 11:53:10
/// @update mkc
/// @updateDate 2026-12-27 12:36:35
/// @update mkc
/// @updateDate 2026-12-27 15:09:48
pub fn spawn_worker(app: tauri::AppHandle, q: Arc<Queue>, mut rx: mpsc::UnboundedReceiver<i64>) {
    tauri::async_runtime::spawn(async move {
        while let Some(id) = rx.recv().await {
            // 取消标志先于状态迁移注册：cancel 看到 Downloading 时必然已能拿到标志位
            let cancel = Arc::new(AtomicBool::new(false));
            q.cancel_flags.lock().unwrap().insert(id, cancel.clone());
            let task = match q.try_begin(id) {
                Some(t) => t,
                None => {
                    q.cancel_flags.lock().unwrap().remove(&id);
                    continue; // 排队中已被取消
                }
            };
            emit_state(&app, id, TaskState::Downloading, None);
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RunnerEvent>();
            let job = DownloadJob {
                bvid: task.bvid.clone(),
                pages: task.pages.clone(),
                out_dir: task.out_dir.clone(),
                album_title: task.album_title.clone(),
                multi_part: task.multi_part,
                video: task.video,
                cookies: task.cookies.clone(),
            };
            // 条目序号 → 页码映射依据：-I 选择器由 format_page_ranges 排序去重生成，
            // yt-dlp 按该顺序逐条访问，故 item N of M 即此处排序去重后 pages[N-1]。
            let mut ordered_pages = task.pages.clone();
            ordered_pages.sort_unstable();
            ordered_pages.dedup();
            // run 的入参按引用消费，借用不能跨 tokio::spawn 的 'static 边界，
            // 故 job/cfg/cancel/tx 全部 move 进子协程内部再取引用；本地留一份 cancel 供转码阶段查取消
            let cfg = EngineConfig::default();
            let cancel_for_run = cancel.clone();
            let handle = tokio::spawn(async move {
                run(id, &job, &cfg, cancel_for_run, ev_tx).await;
            });
            let mut result = Ok(());
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    RunnerEvent::Progress { progress, item, .. } => {
                        q.set_progress(id, progress.percent, progress.speed_bps);
                        // 条目序号 1 起，越界（选择器为 * 等非常规展开）时不映射页码
                        let page = item
                            .filter(|(n, _)| *n >= 1)
                            .and_then(|(n, _)| ordered_pages.get((n - 1) as usize).copied());
                        let _ = app.emit(
                            "task://progress",
                            ProgressEvent {
                                task_id: id,
                                percent: progress.percent,
                                speed_bps: progress.speed_bps,
                                eta_s: progress.eta_s,
                                page,
                            },
                        );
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
            // 转码与下载共用同一 worker 循环（单进程不变量）：yt-dlp 退出后串行跑 ffmpeg。
            // 取消标志位延后到转码结束再摘除，转码阶段的 cancel 仍能经标志位生效。
            if result.is_ok() && task.convert_mp3 {
                result = convert_task_mp3(&app, &q, id, &task, &cancel).await;
            }
            q.cancel_flags.lock().unwrap().remove(&id);
            if result.is_ok() {
                // 成功后把本次页码补写进内存视图即可；文件行由 yt-dlp 自己追加
                q.set_state(id, TaskState::Done, None);
                emit_state(&app, id, TaskState::Done, None);
            } else {
                let err = result.unwrap_err();
                q.set_state(id, TaskState::Failed, Some(err.clone()));
                emit_state(&app, id, TaskState::Failed, Some(err));
            }
            let _ = app.emit("queue://changed", ());
        }
    });
}

/// 把本任务勾选页在专辑目录内的 m4a/m4s 产物逐条转码为 mp3（产物收集见 collect_mp3_sources）。
/// 目录缺失或某页无对应产物跳过不报错（下载侧 --ignore-errors 可能留下空洞）。
/// 任一文件失败或转码途中取消：删除本次刚产出的 mp3（半截产物若留下，重入队会被
/// 幂等短路当成成功），再整体报错；重码失败的源文件全保留。
/// 全部成功才由调用方迁移到 Done。进度事件只重发当前 percent 不伪造数值，状态迁移仍走 emit_state。
///
/// @param app 事件出口句柄
/// @param q 任务队列共享句柄（读当前任务快照的 percent）
/// @param id 任务号
/// @param task try_begin 时的任务快照（取 pages 与 out_dir）
/// @param cancel 取消标志位；每个文件转码前后各查一次，置位即清理并以取消收尾
/// @return 全部转码成功返回 Ok(())；失败或取消返回 Err（转码文案）
/// @author mkc
/// @date 2026-12-27 11:53:10
/// @update mkc
/// @updateDate 2026-12-27 12:00:31
async fn convert_task_mp3(
    app: &tauri::AppHandle,
    q: &Arc<Queue>,
    id: i64,
    task: &Task,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let sources = collect_mp3_sources(&task.out_dir, &task.pages);
    for path in sources {
        if cancel.load(Ordering::SeqCst) {
            return Err("已取消（转码阶段）".into());
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or_default().to_string();
        let output = mp3_output_path(&path);
        // 转码前已存在的 mp3 是早前成功产物，取消/失败时不得回收
        let pre_existing = output.exists();
        let cleanup_partial = |out: &Path| {
            if !pre_existing {
                std::fs::remove_file(out).ok();
            }
        };
        if let Err(err) = convert_to_mp3(&path).await {
            cleanup_partial(&output);
            return Err(format!("转码失败（{name}）：{err}"));
        }
        if cancel.load(Ordering::SeqCst) {
            cleanup_partial(&output);
            return Err("已取消（转码阶段）".into());
        }
        let percent = q.get(id).percent;
        let _ = app.emit(
            "task://progress",
            ProgressEvent { task_id: id, percent, speed_bps: None, eta_s: None, page: None },
        );
    }
    Ok(())
}

/// 发 `task://state` 事件并顺带刷新队列视图。
///
/// @param app 事件出口句柄
/// @param id 任务号
/// @param state 新状态
/// @param error 失败原因；非 Failed 传 None
/// @author mkc
/// @date 2026-12-27 11:21:05
fn emit_state(app: &tauri::AppHandle, id: i64, state: TaskState, error: Option<String>) {
    let _ = app.emit("task://state", StateEvent { task_id: id, state, error });
    let _ = app.emit("queue://changed", ());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job_pages() -> Vec<u32> {
        vec![1, 2, 3]
    }

    #[test]
    fn pages_all_in_archive_yield_skipped_task() {
        let q = Queue::new_for_test();
        let mut archived = std::collections::HashSet::new();
        for p in job_pages() {
            archived.insert(("BV1X".to_string(), p));
        }
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &archived, true, false, false, None);
        assert_eq!(ids.len(), 1);
        let t = q.get(ids[0]);
        assert_eq!(t.state, TaskState::Skipped);
    }

    #[test]
    fn partial_archive_pages_narrow_the_job() {
        let q = Queue::new_for_test();
        let mut archived = std::collections::HashSet::new();
        archived.insert(("BV1X".to_string(), 2u32));
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &archived, true, false, false, None);
        let t = q.get(ids[0]);
        assert_eq!(t.pages, vec![1, 3]);
        assert_eq!(t.state, TaskState::Pending);
    }

    #[test]
    fn cancel_pending_marks_failed_cancelled() {
        let q = Queue::new_for_test();
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &Default::default(), true, false, false, None);
        q.cancel(ids[0]);
        let t = q.get(ids[0]);
        assert_eq!(t.state, TaskState::Failed);
        assert!(t.error.unwrap().contains("取消"));
    }

    #[test]
    fn try_begin_on_failed_task_returns_none() {
        let q = Queue::new_for_test();
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &Default::default(), true, false, false, None);
        q.cancel(ids[0]);
        assert!(q.try_begin(ids[0]).is_none());
        assert_eq!(q.get(ids[0]).state, TaskState::Failed);
    }

    #[test]
    fn enqueue_carries_convert_mp3_flag() {
        let q = Queue::new_for_test();
        let on = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &Default::default(), true, true, false, None);
        let off = q.enqueue("BV1Y", "专辑", std::path::Path::new("D:\\tmp\\y"), &job_pages(), &Default::default(), true, false, false, None);
        assert!(q.get(on[0]).convert_mp3);
        assert!(!q.get(off[0]).convert_mp3);
    }

    #[test]
    fn all_archived_with_convert_mp3_stays_pending_for_retry() {
        // 转码失败后重入队：archive 已覆盖全部页，若照旧 Skipped 则永不派发、转码死路
        let q = Queue::new_for_test();
        let mut archived = std::collections::HashSet::new();
        for p in job_pages() {
            archived.insert(("BV1X".to_string(), p));
        }
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &archived, true, true, false, None);
        let t = q.get(ids[0]);
        assert_eq!(t.state, TaskState::Pending);
        assert_eq!(t.pages, job_pages());
        assert_eq!(t.percent, 0.0);
    }

    #[test]
    fn all_archived_without_convert_mp3_skips_as_before() {
        let q = Queue::new_for_test();
        let mut archived = std::collections::HashSet::new();
        for p in job_pages() {
            archived.insert(("BV1X".to_string(), p));
        }
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &archived, true, false, false, None);
        let t = q.get(ids[0]);
        assert_eq!(t.state, TaskState::Skipped);
        assert_eq!(t.percent, 100.0);
    }

    #[test]
    fn enqueue_carries_video_and_cookies() {
        let q = Queue::new_for_test();
        let ids = q.enqueue(
            "BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(),
            &Default::default(), true, false, true, Some(PathBuf::from("D:\\cookies.txt")),
        );
        let t = q.get(ids[0]);
        assert!(t.video);
        assert_eq!(t.cookies, Some(PathBuf::from("D:\\cookies.txt")));
    }

    #[test]
    fn task_serializes_video_and_cookies_camel_case() {
        let q = Queue::new_for_test();
        let ids = q.enqueue(
            "BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(),
            &Default::default(), false, false, true, None,
        );
        let json = serde_json::to_value(q.get(ids[0])).unwrap();
        assert_eq!(json["video"], serde_json::json!(true));
        assert!(json.get("cookies").is_some());
        assert_eq!(json["cookies"], serde_json::Value::Null);
    }
}
