# bilimd M2 · SQLite 持久化 设计增量

状态：待评审
基线：v0.1.0（`docs/superpowers/specs/2026-12-27-bilimd-design.md` §4.2/§5 的本轮落地）
范围：持久化 + track 级任务模型 + settings 进库。**不含**收藏夹多来源入口（M4）、媒体库浏览页（M3）、lofty 标签（M3）。

## 1. 目标

- 重启不丢：专辑/曲目状态、未完成任务队列、设置，全部从磁盘恢复
- 任务粒度升级为 **track 级**（一分P一种模式 = 一条任务），修掉「部分分P失败整报 done」
- 队列契约对齐基线 spec §5：`enqueue(track_ids, opts)`、`retry_failed(album_id)`
- 数据库定位不变：**可丢弃重建的缓存**，去重真相仍是 archive 文件（基线 §4.1）

## 2. 数据模型

```sql
CREATE TABLE album (
  id           INTEGER PRIMARY KEY,
  bvid         TEXT NOT NULL UNIQUE,
  title        TEXT NOT NULL,
  dir          TEXT NOT NULL,          -- 专辑目录绝对路径
  page_count   INTEGER NOT NULL,
  created_at   TEXT NOT NULL           -- ISO8601
);

CREATE TABLE track (
  id        INTEGER PRIMARY KEY,
  album_id  INTEGER NOT NULL REFERENCES album(id) ON DELETE CASCADE,
  page      INTEGER NOT NULL,          -- 分P序号，单P视频恒为 1
  part      TEXT NOT NULL,             -- 原始分P名（未清洗）
  cid       INTEGER NOT NULL DEFAULT 0,
  duration  REAL NOT NULL DEFAULT 0,
  UNIQUE (album_id, page)
);

-- 每曲目最多两行：audio / video。模式级状态分档与 archive 分档一致
CREATE TABLE track_file (
  track_id  INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  kind      TEXT NOT NULL CHECK (kind IN ('audio','video')),
  state     TEXT NOT NULL,             -- 持久终态：pending|done|failed|skipped（下载中/转码中等瞬时阶段由在途 download_task 提供，不入库）
  file_path TEXT,                      -- 完成后的产物绝对路径
  error     TEXT,
  height    INTEGER,                   -- 仅 video：探测到的真实高度 px
  PRIMARY KEY (track_id, kind)
);

-- 持久化队列：一行 = 一次待执行/执行中的 track_file 工作单元
CREATE TABLE download_task (
  id         INTEGER PRIMARY KEY,
  track_id   INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  kind       TEXT NOT NULL CHECK (kind IN ('audio','video')),
  opts_json  TEXT NOT NULL,            -- {convertMp3,danmaku,height,cookies} 快照
  state      TEXT NOT NULL,            -- queued|running|done|failed|cancelled
  progress   REAL NOT NULL DEFAULT 0,
  speed_bps  REAL,
  attempts   INTEGER NOT NULL DEFAULT 0,
  error      TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX idx_task_state ON download_task(state);

CREATE TABLE settings (
  key   TEXT PRIMARY KEY,              -- 'cookie_path' 等
  value TEXT NOT NULL
);
```

**与基线 §4.2 的差异及理由**：

- 基线 `track.state` 单列改为 `track_file` 按模式分档——archive 已分 `archive.txt`/`archive_video.txt`，同一分P音频完成不影响视频状态，单列表达不了
- `download_task` 从「按 track 引用」细化为 `(track_id, kind)` 工作单元；`opts_json` 快照入队时的 cookies/分辨率选择，避免设置中途变更影响在途任务
- album 不再存 archive_path（两条路径由 `dir` 拼固定文件名，与 args.rs 单一来源函数一致）

## 3. 存储层与生命周期

- 依赖 `rusqlite = { version = "0.32", features = ["bundled"] }`（静态编译 SQLite，无运行时 DLL）
- 库文件：`<config_dir>/bilimd/bilimd.db`（与 settings.json 同目录）
- 单连接 `Mutex<Connection>` 挂 AppState；所有 SQL 为短事务，worker 与命令共用；WAL 模式
- `store` 模块（`src-tauri/src/store.rs`）是唯一 SQL 出口：`open()`（建表+迁移）、专辑/曲目/任务/设置的 CRUD、启动对账 `reconcile()`
- **启动流程**：
  1. `store::open()` 建表；若旧 `settings.json` 存在则导入 `settings` 表并改名 `.bak`
  2. `reconcile()`：对库中每个 album，读两个 archive 文件 → 对应 `track_file` 回填 done（校验产物文件存在；archive 有行但文件被手动删除 → 置 failed("产物文件缺失")，修复动作延迟到该任务重执行时，见 §4 归档行修复）
  3. 队列恢复：`running` → 重置为 `queued`（进程已死无残留子进程）；`queued` 原样重新入内存调度器
  4. 空库首启正常（无专辑即空媒体库）
- **写路径纪律不变**：archive 文件仍只由 yt-dlp 追加；store 只读 archive、只写 DB

## 4. track 级执行模型

- `enqueue(bvid, pages, kind, opts)`：album/track 不存在则插入（track 元数据来自 pagelist 接口，含 cid）；为每个 (page, kind) 建 `download_task`，state=queued
- worker 逐条取任务执行，**每条 = 一次独立 yt-dlp 运行**（`-I <page>` 单页）：
  - 命名不变：playlist_index 在单页运行时仍等于页码（v0.1.0 已实测 `-I 11,44` 出 011-/044-，单页同理）
  - 代价：每分P一次进程启动（约 1~2s 固定开销），换来失败隔离与精确续传——接受
  - 单进程全局串行约束不变
- 后置步骤挂在任务内顺序执行：下载成功 → (audio&&convertMp3) 转码 → (video&&danmaku) 抓弹幕 → (video) 探测分辨率；任一失败 → task failed + track_file 记录 error，**已完成的产物保留**（转码/弹幕/探测的清理纪律沿用 v0.1.0）
- 事件：`task://progress`/`task://state` 载荷改带 `trackId/kind`；`queue://changed` 不变
- **归档行修复（archive 唯一例外写路径）**：重试 failed("产物文件缺失") 的任务时，worker 在 spawn yt-dlp 前删除该模式 archive 文件中对应行——删除动作发生在串行 worker 内、同目录任务互斥，不存在与 yt-dlp 追加写的竞态；除此一处，store 对 archive 永远只读
- `retry_failed(album_id)`：该专辑下 state=failed 的 track_file 重新建 queued 任务
- 取消语义升级：queued 直接置 cancelled；running 杀当前单页进程，该 track 置 cancelled，**后续 queued 任务不受影响**（v0.1.0 是整批取消，track 级后取消粒度更细，UI 取消按钮移到行级）

## 5. 命令契约（对齐基线 §5 + 现实增补）

| 命令 | 变化 |
| --- | --- |
| `probe_source` / `list_pages` | 不变 |
| `enqueue` | 参数改 `(bvid, album_title, out_dir, pages, kind, opts)`；返回 task_ids |
| `cancel_task` | 按单任务取消（语义见 §4） |
| `list_albums` | 新增：id/bvid/title/dir/audio_done/audio_total/video_done/video_total |
| `list_tracks(album_id, keyword?)` | 新增：track + 两个 track_file 状态（含 height、file_path） |
| `retry_failed(album_id)` | 新增 |
| `get_settings` / `set_settings` | 改走 settings 表 |
| `list_tasks` | 改读 download_task 表（含历史 done/failed，上限 200 条倒序） |

## 6. UI 变化（最小集）

- 任务队列面板：数据源换 `list_tasks`（持久历史）；取消按钮语义不变但只影响单条
- 分P行：状态来源优先本地任务流，重启后从 `list_tracks` 恢复显示（当前专辑匹配 bvid 时）
- 新增「媒体库」入口：先做**最简版**——下拉选专辑 + 表格列 track（页码/曲名/音频状态/视频状态/档位），够验证持久化；完整浏览搜索留 M3
- 设置持久化对用户透明（cookies 路径重启后仍在）

## 7. 测试策略

| 层 | 手段 |
| --- | --- |
| store 单测 | 临时文件库：建表幂等、CRUD、reconcile 回填（造 archive fixture + 文件存在/缺失两分支）、settings 迁移 |
| 队列单测 | track 级入队展开、retry_failed 重建、取消粒度、running→queued 恢复 |
| 既有 95 测试 | 语义保持，调用点适配 |
| 手工验收 | 下载中途强杀进程 → 重开自动续队且已完成档不回退；重启后 cookies/队列/媒体库状态完整 |

## 8. 迁移与兼容

- 老用户升级路径：archive 文件即历史，首启 reconcile 自动建库（对已下内容：album/track 行在首次 enqueue 或 reconcile 时补建——reconcile 只处理库中已有 album，**空库不猜盘**；用户重进同一链接即完成建档，archive 保证不重复下载）
- `settings.json` → settings 表一次性迁移（§3）
- v0.1.0 的 release 包可直接覆盖升级，数据目录不变

## 9. 里程碑内不做（明确边界）

- 收藏夹/UP主/合集入口（M4）
- 媒体库搜索/筛选/批量操作页（M3）
- lofty 标签写入（M3）
- 多任务并行（永久约束，见基线 §7.2）
