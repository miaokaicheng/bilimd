# bilimd · B 站音乐下载管理器 设计规格

状态：待评审
落地路径：`D:\Code\bilimd`

## 1. 目标与非目标

### 目标

让不会记 yt-dlp 参数的人，用图形界面完成「B 站收藏夹 / 视频 / 合集 → 按分P勾选 → 批量抽音频到本地 → 可选转 mp3 与写标签」的全流程，并保证**同一条目重复操作不会重复下载**。

### 非目标（明确不做）

- 不做视频下载（只要音频；视频格式在 UI 里不出现）
- 不做并行下载（见 §7，是有意约束不是偷懒）
- 不做自动读取浏览器 cookie（今天实测三条路全断，见 §8.3）
- 不做账号体系、不做多用户、不做插件机制
- 不替代 yt-dlp 的站点适配能力（除 B 站外的站点不承诺）

## 2. 环境与依赖（本机实测）

| 组件 | 版本 / 状态 | 用途 |
| --- | --- | --- |
| rustc / cargo | 1.87.0 / 1.87.0 | 主体 |
| MSVC 工具链 | `cl.exe` 可用 | 链接 |
| Node / pnpm | v24.22.3 / 11.2.2 | Tauri 前端构建 |
| WebView2 | 已装 | Tauri 运行时 |
| yt-dlp | 2026.12.12（`C:\ProgramData\miniconda3\Scripts\yt-dlp.exe`） | 下载引擎 |
| ffmpeg | 6.1.1（在 PATH） | mp3 转码 |
| ffprobe | **不在 PATH** | 不可依赖，时长校验改用 `ffmpeg -i` 解析 stderr |

主要 crate：`tauri` 2、`tokio`、`reqwest`、`serde`、`rusqlite`、`lofty`（音频标签）、`thiserror`、`dirs`。

## 3. 架构

```
┌─ Vue 3 UI (WebView2) ─────────────────────────┐
│ 媒体库 │ 导入 │ 任务队列 │ 设置               │
└──────────────┬────────────────────────────────┘
       Tauri IPC（命令 + 事件流）
┌──────────────▼────────────────────────────────┐
│ Rust 核心                                      │
│  bili    → api.bilibili.com（reqwest）         │
│  engine  → yt-dlp 子进程装配 / stdout 解析     │
│  post    → ffmpeg 转码 + lofty 写标签          │
│  store   → SQLite（缓存与历史）                │
│  commands→ 前端唯一入口                        │
└──────────────┬────────────────────────────────┘
               ▼
     D:\Music\<专辑>\NNN-曲名.m4a + archive.txt
```

模块依赖单向：`commands → {bili, engine, post} → store`；`engine` 与 `bili` 互不引用，便于分别替换与测试。

## 4. 数据模型

### 4.1 去重真相：`archive.txt`

每个专辑目录一份，与主任务命令行脚本共用同一格式，行内为 yt-dlp archive 记录：

```
bilibili BV1Zj411f7gF_p57
```

- 路径：`<输出目录>\<专辑名>\archive.txt`
- 读取：启动时对每个已登记目录解析成 `HashSet<(bvid, page)>`
- 写入：**只由 `engine` 模块写**（yt-dlp 自身追加），上层不得并发改写
- 分P级 id 形如 `BVxxx_pNN` 已在 yt-dlp `bilibili.py:821` 验证，故续跑粒度是单曲目而非整视频

### 4.2 SQLite（缓存，可丢弃重建）

```sql
CREATE TABLE album (
  id          INTEGER PRIMARY KEY,
  bvid        TEXT NOT NULL,
  title       TEXT NOT NULL,
  dir         TEXT NOT NULL,          -- 专辑目录绝对路径
  archive_path TEXT NOT NULL,
  page_count  INTEGER NOT NULL,
  source_kind TEXT NOT NULL,          -- favlist | video | space | series
  created_at  TEXT NOT NULL
);

CREATE TABLE track (
  id        INTEGER PRIMARY KEY,
  album_id  INTEGER NOT NULL REFERENCES album(id),
  page      INTEGER NOT NULL,         -- 分P序号，无分P时为 1
  title     TEXT NOT NULL,            -- 清洗后的歌名
  duration  REAL,
  state     TEXT NOT NULL,            -- 见 §7.1
  file_path TEXT,
  error     TEXT,
  UNIQUE (album_id, page)
);

CREATE TABLE download_task (
  id         INTEGER PRIMARY KEY,
  track_id   INTEGER NOT NULL REFERENCES track(id),
  state      TEXT NOT NULL,
  attempts   INTEGER NOT NULL DEFAULT 0,
  progress   REAL NOT NULL DEFAULT 0,
  speed      REAL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
```

`album` 与 `track` 在首次导入时写入；`track.state` 每次启动用 §4.1 的 archive 集合回填，避免库与磁盘漂移。

## 5. Tauri 命令契约

| 命令 | 入参 | 返回 |
| --- | --- | --- |
| `probe_source` | `url: String` | `{ kind: SourceKind, id: String, title: String, cover: String, items: SourceItem[] }`，`SourceItem = { bvid, title, type: video|audio, page_count }` |
| `list_pages` | `bvid: String` | `PageInfo[] { page, part, duration }`（走 pagelist，一次请求） |
| `import_source` | `url, out_dir` | `album_id` |
| `enqueue` | `track_ids: i64[], opts: DownloadOpts` | `task_ids[]` |
| `pause_task` / `cancel_task` | `task_ids: i64[]` | `()`（pause 仅对排队中任务生效，执行中任务只能 cancel） |
| `retry_failed` | `album_id: i64` | `task_ids[]`（把该专辑下 state=failed 的曲目重新入队） |
| `list_albums` | — | `AlbumView[]`（含已下数量 / 总数 / 目录） |
| `list_tracks` | `album_id: i64, keyword?: String` | `TrackView[]`（含 state、file_path、是否已在 archive） |
| `convert_to_mp3` | `track_ids, bitrate_preset` | `task_ids[]` |
| `write_tags` | `track_ids, tag_meta` | `()` |
| `get_settings` / `set_settings` | — | `Settings` |

事件流（`app.emit`）：`task://progress { task_id, percent, speed_bps, eta_s }`、`task://state { task_id, state, error? }`、`queue://changed`。

## 6. B 站接口清单

| 用途 | 接口 | 备注 |
| --- | --- | --- |
| 收藏夹条目 | `x/v3/fav/resource/list?media_id=&ps=20` | 需翻页；`ps` 上限 20；返回含 `type` 字段区分视频/音频 |
| 收藏夹轻量 id | `x/v3/fav/resource/ids?media_id=` | 一次拿全量 bvid/aid，用于快速计数 |
| 视频元信息 | `x/web-interface/view?bvid=` | 取 `pages`、`pic`、`owner.name`（匿名可用，已实测） |
| 分P清单 | `x/player/pagelist?bvid=` | 一次拿全部 `page` + `part`，比 yt-dlp 逐页解析快两个数量级 |

统一请求头：浏览器 UA + `Referer: https://www.bilibili.com/`。所有请求串行并带 ≥200ms 间隔。

## 7. 下载引擎契约

`engine` 装配出的命令行（与已验证的手工命令一致）：

```
yt-dlp -f 30280/ba
       --parse-metadata "title:(?P<album>.+) p(?P<num>\d+) (?P<song>.+)"
       -o "<dir>\%(playlist_index)03d-%(song)s.%(ext)s"
       --download-archive "<dir>\archive.txt"
       -I "<页码或区间>"
       --ignore-errors --retries 3 --fragment-retries 3
       --sleep-requests 0.5
       --no-write-playlist-metafiles --no-write-info-json
       https://www.bilibili.com/video/<bvid>
```

- 格式 `30280` = 319kbps AAC，**匿名可得**（实测），即非大会员最高音轨；`ba` 作为回退
- 编码：子进程 stdout 按行解析 `[download] xx.x% of ... at ... ETA`，转成进度事件
- 取消：`kill` 子进程；`.part` 残留文件在下次同 id 下载前由 `engine` 主动清理

### 7.1 曲目状态机

```
pending → downloading → done
                     ↘ failed(reason) → [retry] → pending
     ↘ skipped(archive 命中，导入时即判定)
```

### 7.2 并发约束（有意设计）

全局同时只允许 1 个 yt-dlp 子进程。理由：① B 站 412 由请求频率触发；② 两个进程读全量再追加写同一 `archive.txt`，后写者覆盖前者的新增记录，导致重复下载——该竞态已在本机实测复现过。

## 8. 三个必须绕开的既有缺陷

### 8.1 收藏夹「音频」条目会被静默丢弃

yt-dlp 的 `BilibiliFavoritesListIE._get_entries` 只提取带 `bvid` 的条目，B 站音频区的 `au_xxx` 条目不产生结果，用户视角就是"少了几首"且无提示。

**设计要求**：清单一律由 `bili` 模块调 favlist 接口获取（返回含音频条目），识别出音频条目后单独以 `https://www.bilibili.com/audio/au{id}` 交给 `BilibiliAudioIE` 下载，并在 UI 上用图标区分视频源与音频源。

### 8.2 分P编号：`\d{2}` 会毁掉 100 以后的全部曲目

多分P标题拼装规则是 `title + ' p' + part_id:02d + ' ' + part`。若拆分正则写死两位数字，`p100` 起匹配失败，`%(song)s` 取空变成 `NA`，**所有后续曲目写进同一个文件名互相覆盖，只剩一个文件**。本 bug 已在真实任务中出现并通过改为 `\d+` 修复验证。

**设计要求**：正则用 `p(?P<num>\d+)`；序号取 `%(playlist_index)03d` 而非标题解析结果；单测覆盖 page = 99 / 100 / 101 / 190 四个边界。

### 8.3 浏览器 cookie 自动提取不可用

实测结论（不要重复尝试）：Chrome 报 `Failed to decrypt with DPAPI`（127+ App-Bound 加密）；Edge 报 `Could not copy Chrome cookie database`（SQLite 独占，共享读复制亦失败）；Firefox 无 cookie 库；浏览器自动化通道取不到 httpOnly 的 `SESSDATA`。

**设计要求**：设置页仅提供「选择 cookies.txt」+ 当前登录态显示（通过一次 `/x/web-interface/nav` 判断）；匿名可用与需登录的功能在 UI 上明确区分标注，不承诺 1080P 视频与 FLAC。

## 9. 转码与标签（M3）

- 转码默认 `-c:a libmp3lame -q:a 2`（VBR ≈245kbps）。**不用 128k 固定码率**——源是 319kbps AAC，128k 属明显劣化；128k 作为可选档位保留（兼容旧脚本习惯）
- 同时吃 `*.m4a` 与 `*.m4s` 两种输入（旧脚本只处理 m4s，本工具下载产物是 m4a）
- 转码失败保留原 m4a 并将 track 标记 `failed`，不删除已下载文件
- 标签统一用 `lofty`：m4a 走 MP4ilst atom，mp3 走 ID3v2.4；字段为 title / artist（UP 主）/ album / track / year / cover（`view` 接口的 `pic` 缩略图）

## 10. 测试策略

| 层 | 手段 | 说明 |
| --- | --- | --- |
| Rust 单测 | 纯函数 | 正则拆分（含 99/100/101/190 边界）、archive 行读写、yt-dlp 输出解析（固定文本 fixture）、状态机转移 |
| 接口层 | 录制的 JSON fixture | favlist / view / pagelist 响应落盘，不打真实网络 |
| 集成 | 假 yt-dlp 脚本 | 用 PowerShell 脚本模拟进度输出与退出码，验证进程管理与取消 |
| 手工验收 | 清单 | 581 分P 收藏夹展开耗时、p100+ 命名、断网恢复、412 复现、archive 与库一致性 |

E2E 不打真实 B 站接口，避免测试流量触发风控。

## 11. 里程碑

每个里程碑单独一份实现计划（spec → plan → 实现 各自闭环），不合并成一份大计划；M1 先做，M2–M4 在前一个验收通过后再展开。

- **M1 骨架**：Tauri + Vue 工程、`probe_source` / `list_pages` / `enqueue`、单视频分P下载跑通（能替换现有手工命令）
- **M2 持久化**：SQLite、archive 对齐、任务队列（暂停/取消/失败重试）、设置记忆、"只下新增"
- **M3 音乐库**：mp3 转码、lofty 标签与封面、媒体库浏览与搜索
- **M4 多来源与交付**：favlist / space / series 入口、`tauri build` 出安装包并随包携带 yt-dlp.exe

## 12. 验收标准

1. 导入收藏夹 URL 后 3 秒内呈现条目树（视频条目展开出全部分P名）
2. 勾选任意分P下载，产物命名 `NNN-歌名.m4a`，与命令行脚本产物同名同格式，重跑不产生重复文件
3. 中途取消后再启动，能从断点继续且不覆盖已完成文件
4. 收藏夹含音频（au）条目时不丢失，UI 可见并可选
5. 触发 412 时给出可读提示与建议动作，不静默失败

## 13. 假设与风险

- 假设 B 站公开收藏夹接口口径不因风控策略调整而对匿名请求关闭；若关闭，需要用户自备 cookies.txt，功能降级但流程不变
- 假设本机保持有 yt-dlp 与 ffmpeg；M4 的"随包携带"版本需验证许可合规（yt-dlp 为 Unlicense，ffmpeg 为 LGPL/GPL 构建需确认）
- 风险：`x/v3/fav/resource/list` 对超大收藏夹限流；缓解为使用 `resource/ids` 轻量接口先取全量 id 再分批取详情
