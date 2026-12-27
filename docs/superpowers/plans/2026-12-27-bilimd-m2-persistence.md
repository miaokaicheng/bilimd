# bilimd M2 SQLite 持久化 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把媒体库（专辑/曲目/模式终态）、任务队列、设置全部落 SQLite，重启自动恢复；任务粒度升级为 track×kind 级。

**Architecture:** 新增 `store` 模块作为唯一 SQL 出口（rusqlite bundled，单连接 Mutex + WAL）；`queue` 重写为 DB 支撑的串行调度器（每条任务 = 单页 yt-dlp 运行 + 模式后置步骤）；`commands` 对齐 spec §5 契约；UI 换数据源并加最简媒体库面板。

**Tech Stack:** rusqlite 0.32 (bundled)、既有 tokio/reqwest/regex/flate2 不变。

**Spec:** `docs/superpowers/specs/2026-12-27-bilimd-m2-persistence-design.md`（§2 schema、§3 生命周期、§4 执行模型、§5 命令表、§6 UI、§7 测试逐条对应本计划）

## Global Constraints

- rusqlite 固定 `rusqlite = { version = "0.32", features = ["bundled"] }`；库文件 `<config_dir>/bilimd/bilimd.db`；开库即 `PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;`
- DB 是可丢弃缓存：**archive 文件仍是去重真相**；store 对 archive 只读，唯一例外是 §spec-4「产物文件缺失修复」时 worker 在 spawn 前删对应行
- 全局同时仍只允许 1 个 yt-dlp 子进程；B 站请求 200ms 闸门不变
- `track_file.state` 只存持久终态 `pending|done|failed|skipped`；瞬时阶段（下载中/转码中）只存在于在途 `download_task`
- 单页运行 `-I <page>` 的产物命名与批量一致（playlist_index==页码，v0.1.0 实测），`{:03}-` 前缀匹配逻辑沿用 `collect_mp3_sources` 同款
- 既有 95 个测试语义保持，允许调用点适配；不允许删断言
- 新建函数文档注释 @author mkc/@date 真实时间；改动体加 @update/@updateDate
- 本地提交、禁止 push（远程已建但推送由用户决定）
- 注释只写功能逻辑，不写变更来历

---

### Task 1: store 模块——建表、CRUD、settings 迁移

**Files:**
- Create: `src-tauri/src/store.rs`
- Modify: `src-tauri/Cargo.toml`（rusqlite）
- Modify: `src-tauri/src/lib.rs`（`pub mod store;`）

**Interfaces:**
- Consumes: 无
- Produces（后续任务全部依赖，签名精确）:
  ```rust
  pub enum Kind { Audio, Video }                    // serde lowercase "audio"/"video"
  pub enum FileState { Pending, Done, Failed, Skipped }   // serde lowercase
  pub enum TaskState { Queued, Running, Done, Failed, Cancelled } // serde lowercase
  #[derive(Serialize, Deserialize, Clone, Default)]
  #[serde(rename_all = "camelCase", default)]
  pub struct TaskOpts { pub convert_mp3: bool, pub danmaku: bool,
                        pub height: Option<u32>, pub cookies: Option<String>,
                        pub album_title: String, pub out_dir: String }
  pub struct AlbumRow { pub id: i64, pub bvid: String, pub title: String,
                        pub dir: String, pub page_count: i64, pub created_at: String }
  pub struct TrackRow { pub id: i64, pub album_id: i64, pub page: u32, pub part: String,
                        pub cid: u64, pub duration: f64 }
  pub struct TrackFileRow { pub track_id: i64, pub kind: Kind, pub state: FileState,
                            pub file_path: Option<String>, pub error: Option<String>, pub height: Option<u32> }
  pub struct TaskRow { pub id: i64, pub track_id: i64, pub kind: Kind, pub opts: TaskOpts,
                       pub state: TaskState, pub progress: f64, pub speed_bps: Option<f64>,
                       pub attempts: i64, pub error: Option<String> }
  pub struct PageMeta { pub page: u32, pub part: String, pub cid: u64, pub duration: f64 }

  pub struct Store { pub conn: std::sync::Mutex<rusqlite::Connection> }
  impl Store {
      pub fn open(db_path: &Path) -> Result<Store, String>            // 建表幂等
      pub fn upsert_album(&self, bvid: &str, title: &str, dir: &Path, page_count: u32) -> Result<i64, String>
      pub fn upsert_tracks(&self, album_id: i64, pages: &[PageMeta]) -> Result<(), String>
      pub fn ensure_track_file(&self, track_id: i64, kind: Kind) -> Result<(), String>  // INSERT OR IGNORE pending
      pub fn set_track_file(&self, track_id: i64, kind: Kind, state: FileState,
                            file_path: Option<&Path>, error: Option<&str>, height: Option<u32>) -> Result<(), String>
      pub fn get_track_files(&self, track_id: i64) -> Result<Vec<TrackFileRow>, String>
      pub fn insert_task(&self, track_id: i64, kind: Kind, opts: &TaskOpts) -> Result<i64, String> // state=queued
      pub fn next_queued_task(&self) -> Result<Option<TaskRow>, String>            // ORDER BY id LIMIT 1
      pub fn set_task_state(&self, id: i64, state: TaskState, error: Option<&str>) -> Result<(), String>
      pub fn set_task_progress(&self, id: i64, progress: f64, speed_bps: Option<f64>) -> Result<(), String>
      pub fn bump_task_attempts(&self, id: i64) -> Result<(), String>
      pub fn reset_running_to_queued(&self) -> Result<usize, String>
      pub fn list_tasks(&self, limit: i64) -> Result<Vec<TaskRow>, String>         // id DESC
      pub fn list_albums(&self) -> Result<Vec<AlbumRow>, String>
      pub fn album_by_bvid(&self, bvid: &str) -> Result<Option<AlbumRow>, String>
      pub fn list_tracks(&self, album_id: i64) -> Result<Vec<(TrackRow, Vec<TrackFileRow>)>, String>
      pub fn failed_track_files(&self, album_id: i64) -> Result<Vec<(TrackRow, TrackFileRow)>, String>
      pub fn get_setting(&self, key: &str) -> Result<Option<String>, String>
      pub fn set_setting(&self, key: &str, value: &str) -> Result<(), String>
      pub fn migrate_settings_json(&self, json_path: &Path) -> Result<bool, String> // 有则导入并改名 .bak
  }
  ```
- schema 逐字用 spec §2 的五条 CREATE TABLE（`IF NOT EXISTS`）+ `idx_task_state`

- [ ] 1.1 写失败测试（`store.rs` 底部 `#[cfg(test)]`，每测试独立临时库文件 `temp_dir/bilimd-store-<随机>.db`，测后删）：
  ```rust
  #[test] fn open_is_idempotent()          // 同路径 open 两次不报错、表存在
  #[test] fn upsert_album_dedups_by_bvid() // 二次 upsert 同 bvid 返回同 id，dir 更新为新值
  #[test] fn track_file_ignore_keeps_state() // ensure 两次后 set Done，再 ensure 不重置
  #[test] fn task_roundtrip_and_reset()    // insert→next_queued→running→reset_running_to_queued==1
  #[test] fn settings_roundtrip_and_json_migration() // 写 json {cookiePath:"C:/x"} → migrate true → get_setting("cookie_path")=="C:/x"，原文件改名 .bak；损坏 json → Ok(false) 且原文件保留 .bak 不改名失败路径按实现定：损坏直接忽略返回 Ok(false)
  ```
- [ ] 1.2 `cargo test store::` 确认编译失败（红）
- [ ] 1.3 实现 store.rs（rusqlite 直写 SQL；`opts_json` 用 serde_json 存取；created_at/updated_at 一律由 SQL 侧 `datetime('now')` 生成，Rust 不造时间字符串）
- [ ] 1.4 `cargo test store::` 全绿；再跑全量 `cargo test`（95+新增）0 失败
- [ ] 1.5 提交 `feat: SQLite 存储层与设置迁移`

### Task 2: reconcile 启动对账

**Files:**
- Modify: `src-tauri/src/store.rs`（新增 reconcile 与媒体定位助手）
- Modify: `src-tauri/src/engine/post.rs`（把 `collect_video_files` 的「按页前缀找文件」逻辑泛化复用，避免重复实现）

**Interfaces:**
- Consumes: Task 1 全部 CRUD
- Produces:
  ```rust
  pub struct ReconcileReport { pub albums: usize, pub backfilled_done: usize, pub missing_marked_failed: usize }
  impl Store { pub fn reconcile(&self) -> Result<ReconcileReport, String> }
  // post.rs: 供 store 复用（store 不反向依赖 queue）
  pub fn find_media_by_prefix(dir: &Path, page: u32, exts: &[&str]) -> Option<PathBuf>
  ```
  - 音频档 ext 集合 `["m4a","mp3"]`，视频档 `["mp4","mkv","webm","flv","m4v"]`
  - 规则：album 逐 track 读 `<dir>/archive.txt`（audio）/`archive_video.txt`（video）（复用 `engine::archive::read_archive_set`）；命中且 `find_media_by_prefix` 有文件 → track_file Done（file_path 写入）；命中但无文件 → Failed("产物文件缺失")；未命中不动（pending）
- [ ] 2.1 失败测试：临时目录造 archive.txt（含 `bilibili BV1_p1`）+ 空目录 → reconcile 后 track_file 为 Failed("产物文件缺失")；补放 `001-x.m4a` → 再 reconcile 变 Done 且 file_path 正确；archive 无行 → 保持 Pending
- [ ] 2.2 实现；`cargo test` 全绿
- [ ] 2.3 提交 `feat: 启动对账从 archive 回填曲目状态`

### Task 3: track×kind 级调度器（queue 重写核心 + 命令层适配编译）

**Files:**
- Modify: `src-tauri/src/queue.rs`（重写为 DB 调度器；保留 runner 事件类型与 tools/post 调用方式）
- Modify: `src-tauri/src/commands.rs`（最小适配：旧命令改调 Scheduler/Store 使 crate 编译通过；新命令 list_albums 等留 Task 4）
- Modify: `src-tauri/src/lib.rs`（AppState 换 Scheduler + Store；setup 里先 open store/reconcile/reset，spawn_worker 暂沿用旧事件桥）

**Interfaces:**
- Consumes: Task 1/2 的 Store API、既有 engine（args/runner/post/tools）、bili client（danmaku/pagelist 已有）
- Produces:
  ```rust
  pub struct Scheduler { pub store: Arc<Store>, pub exec_cfg: EngineConfig,
                         cancel_flags: Mutex<HashMap<i64, Arc<AtomicBool>>>,
                         tx: Mutex<Option<mpsc::UnboundedSender<i64>>> }
  impl Scheduler {
      pub fn new(store: Arc<Store>) -> (Arc<Self>, mpsc::UnboundedReceiver<i64>)   // exec_cfg 取默认（yt-dlp 同目录优先解析）
      #[cfg(test)] pub fn with_cfg(store: Arc<Store>, cfg: EngineConfig) -> (Arc<Self>, mpsc::UnboundedReceiver<i64>)
      pub fn enqueue(&self, album_id: i64, pages: &[u32], kind: Kind, opts: &TaskOpts) -> Vec<(i64, i64)>
          // 每页 ensure_track_file + insert_task + 发 channel；返回 (task_id, track_id) 升序
      pub fn cancel(&self, task_id: i64)   // queued→cancelled(DB)；running→置标志杀当前页，后续任务不受影响
      pub fn wake_all_queued(&self)        // 启动恢复：把 DB 中 queued 依序推入 channel
  }
  pub fn spawn_worker(app: AppHandle, sched: Arc<Scheduler>, bili: Arc<BiliClient>, rx: mpsc::UnboundedReceiver<i64>)
  ```
  worker 单条任务执行序（全部状态变更同步写 DB + emit）：
  1. `set_task_state(Running)` + `bump_task_attempts` + `track_file→(瞬时不写，保持 pending)`；emit `task://state`
  2. 若 track_file.state==Failed 且 error=="产物文件缺失"：spawn 前删对应 archive 行（读全文→过滤该 `bilibili bvid_pNN` 行→原子写回：先写 `.tmp` 再 rename；仅此一处允许写 archive）
  3. 组 `DownloadJob{pages: vec![page], kind→multi_part 判定沿用 album.page_count>1, height, cookies}` 跑 `runner::run`；进度事件透传（page 恒为本页）
  4. 下载失败 → task Failed + track_file Failed(error)，媒体文件保留
  5. 成功后置（顺序）：audio&&convert_mp3 → `convert_task_mp3` 单页版；video&&danmaku → 单页弹幕（cid 从 track 行取）；video → 探测 height 写 track_file.height；产物绝对路径写 track_file.file_path
  6. 全部 ok → task Done + track_file Done；任一后置失败 → task Failed + track_file Failed（错误文案沿用 v0.1.0 前缀）；每步间查 cancel
  - 事件载荷扩展：`task://progress` 与 `task://state` 增加 `trackId: i64, kind: String, taskId: i64`（保留旧字段兼容 UI 过渡）
- [ ] 3.1 失败测试（临时库 + 假 yt-dlp EngineConfig 注入需先把 runner 调用点抽成可注入：`Scheduler.exec_cfg: EngineConfig`（默认 Default，测试注入 powershell 假脚本））：
  ```rust
  #[test] fn enqueue_expands_per_page_tasks()        // 3 页 → 3 条 queued 行、id 升序
  #[test] fn cancel_queued_only_kills_that_task()    // 取消第2条，第3条仍 queued
  #[test] fn running_reset_and_wake_requeues()       // reset_running_to_queued 后 wake_all_queued 推入条数正确
  #[test] fn missing_file_repair_deletes_archive_line_and_reruns() // 造 archive 行+无文件，假引擎产文件，跑后行被删且 track Done
  ```
- [ ] 3.2 实现（旧内存 Task/TaskState 删除；`list_tasks` 命令暂由 queue 内部转 store——Task 4 接管）
- [ ] 3.3 `cargo test` 全绿（旧队列测试改写为等价 DB 断言，不删语义）
- [ ] 3.4 提交 `feat: track级DB调度器与归档行修复`

### Task 4: 命令层完整化与启动收尾

**Files:**
- Modify: `src-tauri/src/commands.rs`（新命令全集）、`src-tauri/src/lib.rs`（启动序终态）
- Delete: `src-tauri/src/settings.rs`（职责已并入 store.settings；Task 3 期间其调用点已切到 store）

**Interfaces:**
- Consumes: Scheduler/Store 全 API
- Produces（tauri 命令，camelCase 入出参）:
  ```rust
  enqueue(bvid, album_title, out_dir, pages, kind: String, convert_mp3: Option<bool>,
          danmaku: Option<bool>, height: Option<u32>) -> EnqueueResult { task_ids, track_ids }
      // 内部：probe 已有信息不足时先 bili.view 拿 page_count/pagelist 拿 cid 并 upsert_tracks；
      // cookies 从 settings 表读；kind=="video" 时 convert_mp3 强制 false（沿用守卫）
  cancel_task(task_id) -> ()
  list_tasks() -> Vec<TaskView>            // store.list_tasks(200)，TaskView{id,trackId,kind,state,progress,speedBps,error,albumTitle,outDir,page}
  list_albums() -> Vec<AlbumView>          // {id,bvid,title,dir,pageCount,audioDone,audioTotal,videoDone,videoTotal}
  list_tracks(album_id, keyword: Option<String>) -> Vec<TrackView>  // {id,page,part,cid,duration,audio:TrackFileView,video:TrackFileView}
  retry_failed(album_id) -> Vec<i64>       // failed track_files → 新 queued 任务并 wake
  get_settings() -> SettingsView { cookie_path: Option<String> }
  set_settings(cookie_path: String) -> ()
  check_login() -> 不变（cookie 路径改读 settings 表）
  ```
- lib.rs 启动序：`open store → migrate_settings_json → reconcile → reset_running_to_queued → Scheduler::new → spawn_worker → wake_all_queued → manage(AppState)`
- [ ] 4.1 失败测试：commands 纯逻辑可测部分（EnqueueResult 结构、kind 守卫 video+convert 强制 false 抽成 `fn sanitize_opts`）
- [ ] 4.2 实现；删 settings.rs 及其 4 个测试（迁移逻辑已在 store 有等价测试，删除处列在报告）
- [ ] 4.3 `cargo test` 全绿 + `cargo check --all-targets` 0 警告
- [ ] 4.4 提交 `feat: M2 命令契约与启动接线`

### Task 5: UI 适配与最简媒体库

**Files:**
- Modify: `src/api.ts`、`src/App.vue`

**Interfaces:**
- Consumes: Task 4 命令与事件载荷
- Produces:
  - api.ts：`enqueue` 新签名（kind 参数）；`TaskView` 新字段；`listAlbums/listTracks/retryFailed`；事件 payload 加 trackId/kind
  - App.vue：
    - 队列面板行 = DB 任务历史（含 done/failed 灰显保留），取消按钮仅对 queued/running 行显示（行级取消）
    - 模式分段控件映射 kind（音频→audio / 视频→video），enqueue 按当前模式传单 kind
    - 分P行状态：当前 probedBvid 命中库中 album 时，mount/refresh 用 list_tracks 恢复 done/failed/skipped 与 height（替代仅事件流）
    - 新增顶部「媒体库」按钮切换视图：左列专辑列表（audioDone/total · videoDone/total），右列 track 表（页码/曲名/音频态/视频态/档位），failed 行带「重试」按钮 → retryFailed
    - 历史遗留守卫全部保留（Enter、probedBvid、clamp、unsubs）
- [ ] 5.1 实现；`pnpm build` 绿
- [ ] 5.2 手工冒烟：dev 起窗口，下载一单 → 关窗口重开 → 队列/档位/cookies 仍在
- [ ] 5.3 提交 `feat: M2 UI 任务历史与最简媒体库`

### Task 6: 验收、打包与文档

- [ ] 6.1 终回归：`cargo test` + `pnpm build`
- [ ] 6.2 `pnpm tauri build --bundles nsis`；更新 `release\`（exe+README 增 M2 段：重启恢复/媒体库/行级取消）
- [ ] 6.3 用户验收清单（写入 `docs/superpowers/plans/2026-12-27-bilimd-m2-acceptance.md`）：
  1. 下载中途杀进程 → 重开自动续队，已完成档不回退
  2. 重启后 cookies 路径与登录态、任务历史、媒体库统计完整
  3. 手动删某 mp4 保留 archive 行 → 重启显示 failed(产物文件缺失) → 重试成功且 archive 行修复
  4. 行级取消不影响同批后续任务
  5. 音频/视频同分P互不挡（archive 分档回归验证）
- [ ] 6.4 提交 `docs: M2 验收清单`
