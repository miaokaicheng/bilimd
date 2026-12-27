# bilimd M3 · 音频标签写入 + 媒体库完整版 设计

状态：待评审
基线：v0.2.0
范围决策：一个 spec 两模块，A（标签）先行、B（媒体库）后置；批量写标签复用串行 worker（方案一）。

## 1. 目标

- 音频产物（m4a/mp3）自动写入 ID3/MP4 标签：曲名、UP主、专辑、曲号、年份、封面——在任何播放器呈现正常音乐库视图
- 媒体库从「最简版」升级为完整管理界面：全局搜索、状态筛选、批量写标签、单曲操作（播放/目录/重写）、从库移除

## 2. 非目标

- 不给视频文件写标签（lofty 支持但无使用场景）
- 不做删除磁盘文件（不可逆，从库移除仅删 DB 记录）
- 不做外部元数据源（MusicBrainz/网易云匹配）、不做歌词
- 不做并发执行（沿用全局单进程约束）

## 3. 标签字段口径

| 字段 | 来源 | 说明 |
| --- | --- | --- |
| title | track.part 剥前导序号 | 正则 `^\d+[.、]\s*` 只剥一次；剥空则回退原 part |
| artist | album.owner_name | view 接口 `data.owner.name` |
| album | album.title | 视频标题 |
| track | track.page | 数字曲号 |
| year | album.pubdate 的年份 | view 接口 `data.pubdate`（unix 秒） |
| cover | album.cover_url | view `data.pic` 加 `@500w` 缩放后缀；失败回退原图；再失败无封面继续写其余字段 |
| 容器 | m4a → MP4 ilst（covr atom）；mp3 → ID3v2.4（APIC） | lofty 库承担；实现时先查 crates.io 当前稳定版并按 `major.minor` 固定（项目规则：未验证的方法不用） |

## 4. 数据模型变更（ALTER 迁移，DB 仍是可丢弃缓存）

```sql
ALTER TABLE album ADD COLUMN owner_name TEXT NOT NULL DEFAULT '';
ALTER TABLE album ADD COLUMN pubdate   INTEGER NOT NULL DEFAULT 0;   -- unix 秒，0=未知
ALTER TABLE album ADD COLUMN cover_url TEXT NOT NULL DEFAULT '';
ALTER TABLE track_file ADD COLUMN tag_state TEXT NOT NULL DEFAULT 'none'; -- none|done|failed
ALTER TABLE download_task ADD COLUMN action TEXT NOT NULL DEFAULT 'download'
    CHECK (action IN ('download','tag'));
```

- 迁移在 `store::open` 内逐列执行（先 `PRAGMA table_info` 探测，缺列才 ALTER，幂等）
- 老 album 缺元数据不批量回源——写标签时按需补（§6）

## 5. 执行模型

### 5.1 下载内自动写标签（默认开）

- `TaskOpts` 增 `tag: bool`（serde default false——**DB 默认关，UI 勾选默认开**，新任务由前端传 true；retry 场景不自动带 tag，与 danmaku_ass 同策略）
- worker 后置步骤顺序：下载 → 转码(音频&&convert_mp3) → **写标签(音频&&tag)** → 弹幕/ASS(视频) → 探测(视频)
- 写标签对象：该页当前存在的全部音频产物（m4a 与转出的 mp3 都写）
- **失败语义**：写标签失败不回退任务状态——track_file 仍 Done、file_path 保留，`tag_state='failed'` + error 记媒体库侧；任务事件流发一条 tag_state 变更（UI 行内标注「标签失败」）。理由：文件本体完整是既成事实

### 5.2 媒体库批量写标签（tag 任务）

- `write_tags(track_ids)` 命令：每个目标音频产物插一条 `download_task(action='tag', kind='audio')`，opts 快照含 tag 元数据所需信息
- 串行 worker 消费：与下载任务共用队列天然互斥；执行 = ensure 元数据 → 写标签 → 更新 track_file.tag_state；失败 → task Failed + tag_state='failed'
- 任务历史面板按 `action` 过滤显示（默认只看 download，切「标签」页签看 tag 任务）——避免历史列表污染

## 6. 元数据按需回源

`ensure_album_meta(store, bili, album_id)`：owner_name/pubdate/cover_url 任一缺失 → 调 view 接口补齐入库；网络失败 → Err 传播给调用方（下载后置步骤失败→tag_state=failed；批量任务失败→task Failed 可重试）

封面下载：GET `cover_url + "@500w"`（bili client 复用，带 Referer 防盗链）；404/超时 → 回退原 URL；再失败 → 无封面写其余字段（不算失败）

## 7. 标签模块边界

`src-tauri/src/engine/tag.rs`：
- `pub fn strip_track_prefix(part: &str) -> String`（纯函数，单测覆盖 `11.`/`1、`/`99. `/无序号/剥空回退）
- `pub struct AudioTags { title, artist, album, track: u32, year: Option<u32>, cover: Option<Vec<u8>> }`
- `pub fn write_tags(path: &Path, tags: &AudioTags) -> Result<(), String>`（lofty，按容器分派；同步函数，worker 内直接调）
- 往返测试：内嵌最小合法 m4a 字节 fixture（base64，几 KB）→ 写入 → 读回断言各字段与封面字节一致

## 8. 媒体库完整版（UI）

布局：左列专辑面板（封面缩略 + 标题/UP主 + 音频 x/y 视频 x/y 计数），右列全局曲目表。

- **全局搜索**：输入词 → `search_tracks(keyword, filters)` 命令，SQL LIKE 匹配 part/album.title/album.owner_name（跨专辑，上限 500 行）
- **筛选器**：音频状态、视频状态、标签状态（none/done/failed）三组下拉，与搜索叠加
- **批量**：勾选曲目 → 「写标签」按钮 → write_tags 入队
- **行操作**：播放（opener 插件 open_path 系统默认播放器）、打开目录、重写标签（单曲）
- **专辑操作**：从库移除（确认后删 album 行，CASCADE 删 track/track_file；任务历史保留；文件与 archive 不动）
- 状态列展示 tag_state 与 error（tooltip）
- 复用现有 view 切换（下载/媒体库），媒体库为默认第二视图

## 9. 命令契约增量

| 命令 | 签名 | 说明 |
| --- | --- | --- |
| `enqueue` | + `tag: Option<bool>` | 音频模式透传；视频强制 false |
| `write_tags` | `(track_ids: Vec<i64>) -> Vec<i64>` | 建 tag 任务并唤醒 |
| `search_tracks` | `(keyword: Option<String>, audio: Option<String>, video: Option<String>, tagged: Option<String>) -> Vec<GlobalTrackView>` | GlobalTrackView 含 album 摘要 + 两 track_file（含 tag_state/error） |
| `remove_album` | `(album_id: i64) -> ()` | 级联删记录，不碰文件 |
| `list_tasks` | + `action: Option<String>` 过滤参数 | 默认 'download' |

## 10. 测试策略

| 层 | 内容 |
| --- | --- |
| 纯函数 | strip_track_prefix 边界；tag_state/action 迁移幂等（旧库文件 ALTER 后列齐） |
| lofty 往返 | 内嵌 m4a fixture 写→读全字段+封面；mp3 同理（fixture 各一） |
| 调度 | tag 任务入队/执行/失败语义；下载后置 tag 失败不回退 Done |
| SQL | search_tracks 组合过滤、上限；remove_album 级联 |
| 手工验收 | 老专辑补写标签后 PotPlayer/资源属性显示专辑封面；批量 20 首队列串行；从库移除后重进链接不重下 |

## 11. 里程碑内顺序（供计划拆分）

A 模块：迁移+tag.rs+回源 → 下载后置接线 → write_tags/批量任务
B 模块：search_tracks/remove_album/命令 → 媒体库 UI 完整版 → 任务历史 action 过滤
