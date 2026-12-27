# bilimd M1 骨架 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 搭起 Tauri 2 + Vue 3 骨架，跑通「B 站视频 URL → 列分P → 勾选入队 → 串行 yt-dlp 抽音频到本地」，可完全替换现有手工命令行。

**Architecture:** Rust 核心分 `bili`（B 站接口）、`engine`（yt-dlp 子进程装配/解析）、`queue`（内存任务队列）、`commands`（Tauri 入口）四个单向依赖模块；前端单页三栏（导入 / 分P勾选 / 任务队列），靠 Tauri 事件流刷新进度。SQLite 持久化、mp3 转码、favlist 多来源全部留给 M2–M4。

**Tech Stack:** Rust 1.87 + tauri 2 + tokio + reqwest + regex + thiserror；Vue 3 + TypeScript + Vite（create-tauri-app 模板）；外部依赖 yt-dlp.exe 与 ffmpeg（已在 PATH）。

**Spec:** `docs/superpowers/specs/2026-12-27-bilimd-design.md`（本计划只覆盖 §11 的 M1；§7.2 单进程、§8.2 正则、§8.3 不做 cookie 提取等约束在 M1 即生效）

## Global Constraints

- 工程根目录：`D:\Code\bilimd`；Rust crate 位于 `src-tauri/`；所有命令在项目根执行。
- 版本基线（本机已实测）：rustc/cargo 1.87.0、node v24.22.3、pnpm 11.2.2、yt-dlp 2026.12.12、ffmpeg 6.1.1；**ffprobe 不可依赖**（不在 PATH）。
- 全局同时只允许 **1 个** yt-dlp 子进程（spec §7.2）；B 站 HTTP 请求**串行且间隔 ≥200ms**，统一带浏览器 UA + `Referer: https://www.bilibili.com/`（spec §6）。
- 下载格式 `-f 30280/ba`；archive 路径 `<专辑目录>\archive.txt`，行格式 `bilibili <bvid>_p<页码>`（spec §4.1、§7）。
- 分P标题拆分正则必须用 `p(?P<num>\d+)`，**禁止 `\d{2}`**（spec §8.2）；序号取 `%(playlist_index)03d`。
- M1 的 `enqueue` 契约简化：一次入队 = 一个 `(bvid, pages, out_dir)` 任务（对应一条手工命令），spec §5 的按 track 入队随 SQLite 在 M2 落地。
- M1 不引入 rusqlite / lofty（YAGNI，M2/M3 再加）。
- 新建函数/结构体的文档注释遵循跨项目文档注释规范：正文 + `@param`/`@return`/`@throws`（如适用）+ `@author mkc` + `@date`（真实新建时间，`yyyy-MM-dd HH:mm:ss`）。
- **禁止自动 git 提交**：每个任务末尾的「检查点」只提示用户自行提交并给出建议提交说明；除非用户当轮明确要求，不得执行 `git add` / `git commit`。
- E2E 不打真实 B 站接口做自动化断言；真实网络只在「手工验收」任务里由用户确认。

---

### Task 1: 工程骨架（git 初始化 + Tauri 2 + Vue 3 模板 + 依赖固化）

**Files:**
- Create: `D:\Code\bilimd\.git`（init）、create-tauri-app 模板产物（根 `package.json`、`src/`、`src-tauri/`、`public/`、`tsconfig.json`、`vite.config.ts`、`.gitignore`）
- Modify: `src-tauri/tauri.conf.json`（productName/identifier）
- Modify: `src-tauri/Cargo.toml`（依赖清单）

**Interfaces:**
- Consumes: 无
- Produces: 可编译空壳工程：`cargo test`（在 `src-tauri/` 下）与 `pnpm build`（项目根）都能通过；后续任务的模块都挂在 `src-tauri/src/lib.rs` 的 `mod` 声明下。

- [ ] **Step 1: 初始化 git 仓库**

```bash
cd /d/Code/bilimd
git init
```

- [ ] **Step 2: 在临时目录生成模板并合并进仓库根（保留已有 docs/）**

```bash
cd /d/Code/bilimd
pnpm create tauri-app@latest bilimd-tmp --template vue-ts --manager pnpm --yes
# 把模板内容（含隐藏文件）挪到仓库根，再删临时目录
mv bilimd-tmp/* . && mv bilimd-tmp/.gitignore . 2>/dev/null; rmdir bilimd-tmp
pnpm install
```

- [ ] **Step 3: 改 `src-tauri/tauri.conf.json` 的产品名与标识**

只改这两个字段，其余保持模板值：

```json
{
  "productName": "bilimd",
  "identifier": "com.bilimd.app"
}
```

同一步里统一 Rust 命名（后续测试文件按 `bilimd_app::` 引用，必须一致）：把 `src-tauri/Cargo.toml` 改为 `[package] name = "bilimd-app"`、`[lib] name = "bilimd_app"`（模板默认带临时目录名，如 `bilimd_tmp_app`，一律改掉），并把 `src-tauri/src/main.rs` 中对 lib 的 `use`/调用同步改成 `bilimd_app_lib` 实际对应的 `bilimd_app::run()`。

- [ ] **Step 4: 固化 Rust 依赖（`src-tauri/Cargo.toml`）**

在 `[dependencies]` 追加（模板自带的不动）：

```toml
tokio = { version = "1", features = ["full"] }
reqwest = { version = "0.12", features = ["json"] }
serde_json = "1"
thiserror = "2"
regex = "1"
```

- [ ] **Step 5: 验证编译与测试链路**

```bash
cd /d/Code/bilimd/src-tauri && cargo check
cd /d/Code/bilimd && pnpm build
```

预期：两者都无错误退出。若 `cargo check` 报 WebView2/MSVC 缺失，停下向用户报告，不要自行装系统组件。

- [ ] **Step 6: 检查点（用户提交）**

建议提交说明：`chore: 初始化 bilimd Tauri2+Vue3 骨架`。不自动执行，等用户操作。

---

### Task 2: bili 模块——URL 解析与类型（纯函数，TDD）

**Files:**
- Create: `src-tauri/src/bili/mod.rs`、`src-tauri/src/bili/types.rs`
- Modify: `src-tauri/src/lib.rs`（加 `mod bili;`）

**Interfaces:**
- Consumes: 无
- Produces:
  - `bili::types::{SourceKind, ItemKind, SourceItem, ProbeResult, PageInfo}`
  - `bili::parse_source_url(url: &str) -> Result<ParsedSource, BiliError>`，`ParsedSource { kind: SourceKind, id: String }`
  - `bili::BiliError`（thiserror，`Display` 为中文可读文案）

- [ ] **Step 1: 写失败测试**

新建 `src-tauri/src/bili/mod.rs`，把测试放文件底部：

```rust
pub mod types;

use thiserror::Error;
use types::SourceKind;

#[derive(Debug, Error)]
pub enum BiliError {
    #[error("暂不支持该来源：{0}（收藏夹/UP主/合集入口在后续里程碑提供）")]
    UnsupportedSource(String),
    #[error("无法从 URL 中识别 B 站视频号：{0}")]
    UnrecognizedUrl(String),
    #[error("HTTP 状态异常：{0}")]
    HttpStatus(u16),
    #[error("接口返回错误 code={code}: {msg}")]
    Api { code: i64, msg: String },
    #[error("网络错误：{0}")]
    Network(#[from] reqwest::Error),
    #[error("响应解析失败：{0}")]
    Parse(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSource {
    pub kind: SourceKind,
    pub id: String,
}

/// 从 B 站页面 URL 解析来源类型与主键。M1 只认 /video/BVxxxx，
/// 收藏夹 URL 能识别出 kind=FavList 但上层入口在 M4 才开放。
///
/// @param url 用户粘贴的分享链接（可带查询参数、可短链以外的常见写法）
/// @return 解析出的来源；BV 号大小写原样保留
/// @throws BiliError::UnrecognizedUrl 没有 BV 号且不像已知来源格式
/// @throws BiliError::UnsupportedSource 预留：M1 之外的 kind
pub fn parse_source_url(url: &str) -> Result<ParsedSource, BiliError> {
    let lower = url.to_ascii_lowercase();
    if lower.contains("/video/") {
        if let Some(bvid) = extract_bvid(url) {
            return Ok(ParsedSource { kind: SourceKind::Video, id: bvid });
        }
    }
    if lower.contains("favlist") || lower.contains("/favorite/") || lower.contains("media_id=") {
        return Ok(ParsedSource { kind: SourceKind::FavList, id: String::new() });
    }
    Err(BiliError::UnrecognizedUrl(url.to_string()))
}

/// 抓取 URL 里第一个 BV 号（BV + 10 位大小写字母数字）。
fn extract_bvid(url: &str) -> Option<String> {
    let mut idx = 0;
    while let Some(pos) = url[idx..].find("BV") {
        let start = idx + pos;
        let rest = &url[start + 2..];
        let n = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        if n >= 10 {
            return Some(url[start..start + 12].to_string());
        }
        idx = start + 2;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_video_url_with_query() {
        let r = parse_source_url("https://www.bilibili.com/video/BV1Zj411f7gF?p=57&vd_source=abc").unwrap();
        assert_eq!(r.kind, SourceKind::Video);
        assert_eq!(r.id, "BV1Zj411f7gF");
    }

    #[test]
    fn parses_favlist_url() {
        let r = parse_source_url("https://space.bilibili.com/123/favlist?fid=456").unwrap();
        assert_eq!(r.kind, SourceKind::FavList);
    }

    #[test]
    fn rejects_unknown_url() {
        assert!(matches!(
            parse_source_url("https://example.com/nope"),
            Err(BiliError::UnrecognizedUrl(_))
        ));
    }
}
```

- [ ] **Step 2: 建 `src-tauri/src/bili/types.rs`**

```rust
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    Video,
    FavList,
    Space,
    Series,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    Video,
    Audio,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceItem {
    pub bvid: String,
    pub title: String,
    pub item_kind: ItemKind,
    pub page_count: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub kind: SourceKind,
    pub id: String,
    pub title: String,
    pub cover: String,
    pub items: Vec<SourceItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    pub page: u32,
    pub part: String,
    pub duration: f64,
}
```

- [ ] **Step 3: `src-tauri/src/lib.rs` 挂模块**

在模板生成的 `mod` 区加一行：

```rust
mod bili;
```

- [ ] **Step 4: 跑测试确认通过**

```bash
cd /d/Code/bilimd/src-tauri && cargo test bili::
```

预期：3 个测试 PASS（Step 1 的代码即实现，先跑挂的验证用 `cargo test` 在空实现上会得到编译失败，等价红）。

- [ ] **Step 5: 检查点（用户提交）**

建议提交说明：`feat: bili 模块 URL 解析与来源类型`。

---

### Task 3: bili 客户端——view / pagelist 接口与 fixture 解析（TDD）

**Files:**
- Create: `src-tauri/src/bili/client.rs`
- Modify: `src-tauri/src/bili/mod.rs`（加 `pub mod client;`）

**Interfaces:**
- Consumes: Task 2 的 `BiliError`、`PageInfo`
- Produces:
  - `client::BiliClient::new() -> Result<BiliClient, BiliError>`
  - `client::BiliClient::view(&self, bvid: &str) -> Result<ViewData, BiliError>`，`ViewData { title: String, pic: String, pages: Vec<PageInfo> }`
  - `client::BiliClient::pagelist(&self, bvid: &str) -> Result<Vec<PageInfo>, BiliError>`
  - `client::unwrap_envelope<T: DeserializeOwned>(body: serde_json::Value) -> Result<T, BiliError>`（纯函数，fixture 测试入口）

- [ ] **Step 1: 写失败测试（fixture 内联）**

```rust
use crate::bili::client::unwrap_envelope;

#[test]
fn unwraps_view_envelope() {
    let body = serde_json::json!({
        "code": 0, "message": "0",
        "data": {
            "title": "测试视频", "pic": "https://i0.hdslb.com/x.jpg",
            "pages": [
                {"page": 1, "part": "曲目A", "duration": 210.5},
                {"page": 190, "part": "曲目B", "duration": 180.0}
            ]
        }
    });
    let v: super::ViewData = unwrap_envelope(body).unwrap();
    assert_eq!(v.title, "测试视频");
    assert_eq!(v.pages.len(), 2);
    assert_eq!(v.pages[1].page, 190);
}

#[test]
fn surfaces_api_error_code() {
    let body = serde_json::json!({"code": -412, "message": "request blocked"});
    let e = unwrap_envelope::<serde_json::Value>(body).unwrap_err();
    assert!(matches!(e, super::super::BiliError::Api { code: -412, .. }));
}
```

- [ ] **Step 2: 跑测试确认失败**

```bash
cd /d/Code/bilimd/src-tauri && cargo test bili::client
```

预期：编译失败（模块不存在）。

- [ ] **Step 3: 实现 `src-tauri/src/bili/client.rs`**

```rust
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use tokio::sync::Mutex;

use super::types::PageInfo;
use super::BiliError;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const REFERER: &str = "https://www.bilibili.com/";
const MIN_INTERVAL: Duration = Duration::from_millis(200);

/// B 站开放接口客户端：全部请求串行并强制 ≥200ms 间隔，规避 412 风控。
pub struct BiliClient {
    http: reqwest::Client,
    gate: Mutex<Instant>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ViewData {
    pub title: String,
    pub pic: String,
    pub pages: Vec<PageInfo>,
}

#[derive(Deserialize)]
struct Envelope<T> {
    code: i64,
    message: String,
    data: Option<T>,
}

/// 校验 B 站统一响应外层并把 data 反序列化成目标类型。
/// 错误响应里 data 常缺失或为 null，故外层字段先行、data 后置解包。
///
/// @param body 已解析成 Value 的完整响应 JSON
/// @return data 字段对应的 T；code != 0 时不返回
/// @throws BiliError::Api code 非 0（含 -412 风控）；BiliError::Parse data 结构不符或为空
pub fn unwrap_envelope<T: DeserializeOwned>(body: serde_json::Value) -> Result<T, BiliError> {
    let env: Envelope<T> =
        serde_json::from_value(body).map_err(|e| BiliError::Parse(e.to_string()))?;
    if env.code != 0 {
        return Err(BiliError::Api { code: env.code, msg: env.message });
    }
    env.data.ok_or_else(|| BiliError::Parse("响应缺少 data".into()))
}

impl BiliClient {
    /// 构造客户端（共享连接池，禁止每请求新建）。
    pub fn new() -> Result<Self, BiliError> {
        let http = reqwest::Client::builder()
            .user_agent(UA)
            .default_headers({
                let mut h = reqwest::header::HeaderMap::new();
                h.insert(reqwest::header::REFERER, REFERER.parse().unwrap());
                h
            })
            .build()?;
        Ok(Self { http, gate: Mutex::new(Instant::now() - MIN_INTERVAL) })
    }

    /// 取视频元信息与全部分P（view 一次给全，M1 不单独调 pagelist 也行，
    /// 但保留 list_pages 契约走轻量 pagelist 接口）。
    pub async fn view(&self, bvid: &str) -> Result<ViewData, BiliError> {
        let body = self.get("https://api.bilibili.com/x/web-interface/view", &[("bvid", bvid)]).await?;
        unwrap_envelope(body)
    }

    pub async fn pagelist(&self, bvid: &str) -> Result<Vec<PageInfo>, BiliError> {
        let body = self.get("https://api.bilibili.com/x/player/pagelist", &[("bvid", bvid)]).await?;
        unwrap_envelope(body)
    }

    async fn get(&self, url: &str, qs: &[(&str, &str)]) -> Result<serde_json::Value, BiliError> {
        {
            // 串行闸门：距上次请求不足间隔就先补齐等待
            let mut last = self.gate.lock().await;
            let elapsed = last.elapsed();
            if elapsed < MIN_INTERVAL {
                tokio::time::sleep(MIN_INTERVAL - elapsed).await;
            }
            *last = Instant::now();
        }
        let resp = self.http.get(url).query(qs).send().await?;
        let status = resp.status();
        if status != reqwest::StatusCode::OK {
            return Err(BiliError::HttpStatus(status.as_u16()));
        }
        Ok(resp.json().await?)
    }
}
```

`bili/mod.rs` 顶部加 `pub mod client;`。

- [ ] **Step 4: 跑测试确认通过**

```bash
cd /d/Code/bilimd/src-tauri && cargo test bili::
```

预期：Task 2 + Task 3 全部 PASS。

- [ ] **Step 5: 检查点（用户提交）**

建议提交说明：`feat: bili 客户端与响应外层解析`。

---

### Task 4: engine 参数装配——页码区间、分P标题拆分、命令行（TDD）

**Files:**
- Create: `src-tauri/src/engine/mod.rs`、`src-tauri/src/engine/args.rs`、`src-tauri/src/engine/archive.rs`
- Modify: `src-tauri/src/lib.rs`（加 `mod engine;`）

**Interfaces:**
- Consumes: 无
- Produces:
  - `engine::args::DownloadJob { bvid: String, pages: Vec<u32>, out_dir: PathBuf, album_title: String, multi_part: bool }`
  - `engine::args::build_yt_dlp_args(job: &DownloadJob) -> Vec<String>`
  - `engine::args::format_page_ranges(pages: &[u32]) -> String`
  - `engine::args::split_part_title(full: &str) -> Option<PartSplit>`，`PartSplit { album: String, num: u32, song: String }`
  - `engine::archive::archive_line(bvid: &str, page: u32) -> String`
  - `engine::archive::read_archive_set(path: &Path) -> HashSet<(String, u32)>`

- [ ] **Step 1: 写失败测试（覆盖 §8.2 边界 99/100/101/190）**

```rust
// args.rs 底部
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_compress_contiguous_pages() {
        assert_eq!(format_page_ranges(&[1, 2, 3, 7, 9, 10]), "1-3,7,9-10");
        assert_eq!(format_page_ranges(&[5]), "5");
        assert_eq!(format_page_ranges(&[]), "*");
    }

    #[test]
    fn splits_two_digit_boundary() {
        let s = split_part_title("夏日歌单 p99 小城花").unwrap();
        assert_eq!(s.num, 99);
        assert_eq!(s.album, "夏日歌单");
        assert_eq!(s.song, "小城花");
    }

    #[test]
    fn splits_three_digit_pages() {
        // p100 若正则写死 \d{2} 会从这轮开始全崩
        for num in [100u32, 101, 190] {
            let full = format!("夏日歌单 p{num} 曲名{num}");
            let s = split_part_title(&full).unwrap_or_else(|| panic!("p{num} 拆分失败"));
            assert_eq!(s.num, num);
            assert_eq!(s.song, format!("曲名{num}"));
        }
    }

    #[test]
    fn splits_takes_last_marker_when_song_contains_p_digits() {
        // album 贪婪匹配到最后一个合法标记，"p12 鼓点" 这类歌名不被误拆
        let s = split_part_title("专辑 p100 p12 鼓点").unwrap();
        assert_eq!(s.num, 12);
        assert_eq!(s.album, "专辑 p100");
        assert_eq!(s.song, "鼓点");
    }

    #[test]
    fn rejects_title_without_marker() {
        assert!(split_part_title("没有编号的标题").is_none());
    }

    #[test]
    fn multi_part_args_contain_parse_metadata_and_archive() {
        let job = DownloadJob {
            bvid: "BV1Zj411f7gF".into(),
            pages: vec![1, 2, 3],
            out_dir: "D:\\Music\\夏日歌单".into(),
            album_title: "夏日歌单".into(),
            multi_part: true,
        };
        let args = build_yt_dlp_args(&job);
        let joined = args.join(" ");
        assert!(joined.contains("-f 30280/ba"));
        assert!(joined.contains(r#"p(?<num>\d+)"#) || joined.contains(r"p(?P<num>\d+)"));
        assert!(joined.contains(r"%(playlist_index)03d-%(song)s.%(ext)s"));
        assert!(joined.contains("archive.txt"));
        assert!(joined.contains("-I 1-3"));
        assert!(joined.contains("https://www.bilibili.com/video/BV1Zj411f7gF"));
    }

    #[test]
    fn single_part_args_skip_parse_metadata() {
        let job = DownloadJob {
            bvid: "BV1Zj411f7gF".into(),
            pages: vec![1],
            out_dir: "D:\\Music\\单曲".into(),
            album_title: "单曲".into(),
            multi_part: false,
        };
        let args = build_yt_dlp_args(&job);
        let joined = args.join(" ");
        assert!(!joined.contains("--parse-metadata"));
        assert!(joined.contains(r"%(playlist_index)03d-%(title)s.%(ext)s"));
    }
}
```

```rust
// archive.rs 底部
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_page_and_bare_lines() {
        let dir = std::env::temp_dir().join("bilimd-archive-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.txt");
        std::fs::write(&path, "bilibili BV1Zj411f7gF_p57\nbilibili BV1AAAA\n\n").unwrap();
        let set = read_archive_set(&path);
        assert!(set.contains(&("BV1Zj411f7gF".to_string(), 57u32)));
        assert!(set.contains(&("BV1AAAA".to_string(), 1u32)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn formats_page_line() {
        assert_eq!(archive_line("BV1Zj411f7gF", 57), "bilibili BV1Zj411f7gF_p57");
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

```bash
cd /d/Code/bilimd/src-tauri && cargo test engine::
```

预期：编译失败。

- [ ] **Step 3: 实现 `engine/args.rs`**

```rust
use std::path::{Path, PathBuf};

use regex::Regex;
use std::sync::OnceLock;

/// 一次 yt-dlp 运行的完整输入：一个视频 + 勾选的分P集合 + 专辑目录。
#[derive(Debug, Clone)]
pub struct DownloadJob {
    pub bvid: String,
    pub pages: Vec<u32>,
    pub out_dir: PathBuf,
    pub album_title: String,
    pub multi_part: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartSplit {
    pub album: String,
    pub num: u32,
    pub song: String,
}

fn part_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // 数字位宽必须是 \d+：写死 \d{2} 时 p100 起拆分全失败
    RE.get_or_init(|| Regex::new(r"^(?P<album>.+) p(?P<num>\d+) (?P<song>.+)$").unwrap())
}

/// 按 yt-dlp `--parse-metadata` 同款规则拆分多分P标题 `专辑 pNN 曲名`。
///
/// @param full 拼装后的完整标题
/// @return 拆分结果；不含标记时返回 None（单P视频走 %(title)s 不需要拆）
pub fn split_part_title(full: &str) -> Option<PartSplit> {
    let cap = part_re().captures(full)?;
    Some(PartSplit {
        album: cap["album"].to_string(),
        num: cap["num"].parse().ok()?,
        song: cap["song"].to_string(),
    })
}

/// 把勾选页码压缩成 yt-dlp `-I` 接受的选择器，如 `1-3,7,9-10`。
///
/// @param pages 页码集合，内部先排序去重
/// @return 选择器字符串；空集合返回 `*`（全量）
pub fn format_page_ranges(pages: &[u32]) -> String {
    let mut sorted: Vec<u32> = pages.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return "*".to_string();
    }
    let mut out = String::new();
    let mut start = sorted[0];
    let mut prev = sorted[0];
    for &p in &sorted[1..] {
        if p == prev + 1 {
            prev = p;
            continue;
        }
        push_range(&mut out, start, prev);
        start = p;
        prev = p;
    }
    push_range(&mut out, start, prev);
    out
}

fn push_range(out: &mut String, start: u32, end: u32) {
    if !out.is_empty() {
        out.push(',');
    }
    if start == end {
        out.push_str(&start.to_string());
    } else {
        out.push_str(&format!("{start}-{end}"));
    }
}

/// 装配与手工命令一致的 yt-dlp 参数序列（不含可执行文件本身）。
///
/// @param job 下载任务输入
/// @return 参数列表；archive 恒为 `<out_dir>\archive.txt`
pub fn build_yt_dlp_args(job: &DownloadJob) -> Vec<String> {
    let archive = job.out_dir.join("archive.txt");
    let output = if job.multi_part {
        format!(r"{}\%(playlist_index)03d-%(song)s.%(ext)s", job.out_dir.display())
    } else {
        format!(r"{}\%(playlist_index)03d-%(title)s.%(ext)s", job.out_dir.display())
    };
    let mut args: Vec<String> = vec![
        "-f".into(),
        "30280/ba".into(),
    ];
    if job.multi_part {
        args.push("--parse-metadata".into());
        args.push(r"title:(?P<album>.+) p(?P<num>\d+) (?P<song>.+)".into());
    }
    args.extend([
        "-o".into(),
        output,
        "--download-archive".into(),
        archive.display().to_string(),
        "-I".into(),
        format_page_ranges(&job.pages),
        "--ignore-errors".into(),
        "--retries".into(),
        "3".into(),
        "--fragment-retries".into(),
        "3".into(),
        "--sleep-requests".into(),
        "0.5".into(),
        "--no-write-playlist-metafiles".into(),
        "--no-write-info-json".into(),
        format!("https://www.bilibili.com/video/{}", job.bvid),
    ]);
    args
}
```

- [ ] **Step 4: 实现 `engine/archive.rs`**

```rust
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// 拼 yt-dlp archive 行；单P条目历史行无 `_p` 后缀，页码按 1 记。
///
/// @param bvid 视频号
/// @param page 分P页码（从 1 起）
/// @return 形如 `bilibili BV1Zj411f7gF_p57` 的一行（不含换行）
pub fn archive_line(bvid: &str, page: u32) -> String {
    format!("bilibili {bvid}_p{page}")
}

/// 读取 archive.txt 成 (bvid, page) 集合，文件不存在返回空集。
///
/// @param path archive 文件路径
/// @return 已下载记录集合；畸形行静默跳过
pub fn read_archive_set(path: &Path) -> HashSet<(String, u32)> {
    let mut set = HashSet::new();
    let Ok(content) = fs::read_to_string(path) else {
        return set;
    };
    for line in content.lines() {
        let mut it = line.split_whitespace();
        let Some("bilibili") = it.next() else { continue };
        let Some(id) = it.next() else { continue };
        if let Some((bvid, page)) = id.split_once('_') {
            let page = page.strip_prefix('p').and_then(|p| p.parse().ok()).unwrap_or(1);
            set.insert((bvid.to_string(), page));
        } else {
            set.insert((id.to_string(), 1));
        }
    }
    set
}
```

- [ ] **Step 5: `engine/mod.rs` 与 `lib.rs`**

```rust
// src-tauri/src/engine/mod.rs
pub mod archive;
pub mod args;
```

`lib.rs` 加 `mod engine;`。

- [ ] **Step 6: 跑测试确认通过**

```bash
cd /d/Code/bilimd/src-tauri && cargo test engine::
```

预期：8 个测试全 PASS。

- [ ] **Step 7: 检查点（用户提交）**

建议提交说明：`feat: yt-dlp 参数装配与 archive 解析`。

---

### Task 5: engine 进度解析（TDD）

**Files:**
- Create: `src-tauri/src/engine/progress.rs`
- Modify: `src-tauri/src/engine/mod.rs`

**Interfaces:**
- Consumes: 无
- Produces: `engine::progress::{DownloadProgress, parse_download_line}`——Task 6 runner 与 Task 7 队列都依赖 `DownloadProgress { percent: f64, speed_bps: Option<f64>, eta_s: Option<u64> }`。

- [ ] **Step 1: 写失败测试（固定文本 fixture，来自 yt-dlp 实测输出格式）**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tilde_estimate_line() {
        let p = parse_download_line("[download]  42.3% of ~  12.34MiB at   512.00KiB/s ETA 00:25").unwrap();
        assert!((p.percent - 42.3).abs() < 1e-9);
        assert!((p.speed_bps.unwrap() - 512.0 * 1024.0).abs() < 1.0);
        assert_eq!(p.eta_s, Some(25));
    }

    #[test]
    fn parses_mebibyte_speed_and_zero_eta() {
        let p = parse_download_line("[download] 100.0% of   123.45MiB at     5.00MiB/s ETA 00:00").unwrap();
        assert!((p.percent - 100.0).abs() < 1e-9);
        assert!((p.speed_bps.unwrap() - 5.0 * 1048576.0).abs() < 1.0);
        assert_eq!(p.eta_s, Some(0));
    }

    #[test]
    fn unknown_eta_is_none() {
        let p = parse_download_line("[download]   3.1% of ~  20.00MiB at  1024.00B/s ETA Unknown").unwrap();
        assert_eq!(p.eta_s, None);
    }

    #[test]
    fn ignores_non_progress_lines() {
        assert!(parse_download_line("[download] Destination: D:\\Music\\x.m4a").is_none());
        assert!(parse_download_line("[info] writing language info").is_none());
    }
}
```

- [ ] **Step 2: 跑测试确认失败** — `cargo test engine::progress`（编译失败即红）。

- [ ] **Step 3: 实现 `progress.rs`**

```rust
use regex::Regex;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadProgress {
    pub percent: f64,
    pub speed_bps: Option<f64>,
    pub eta_s: Option<u64>,
}

fn line_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"^\[download\]\s+(?P<pct>[\d.]+)%\s+of\s+~?\s+\S+\s+at\s+(?P<speed>\S+)\s+ETA\s+(?P<eta>\S+)$",
        )
        .unwrap()
    })
}

/// 解析 yt-dlp 单行进度（`[download] xx.x% of ... at ... ETA ...`）。
///
/// @param line stdout 按行切出的文本（已去尾部换行）
/// @return 进度三元组；非进度行返回 None
pub fn parse_download_line(line: &str) -> Option<DownloadProgress> {
    let cap = line_re().captures(line.trim_end())?;
    Some(DownloadProgress {
        percent: cap["pct"].parse().ok()?,
        speed_bps: parse_rate(&cap["speed"]),
        eta_s: parse_eta(&cap["eta"]),
    })
}

/// 把 `512.00KiB/s` / `5.00MiB/s` / `1024.00B/s` 转成字节每秒。
fn parse_rate(s: &str) -> Option<f64> {
    let num_part = s.strip_suffix("/s")?;
    let (num, unit) = if let Some(v) = num_part.strip_suffix("GiB") {
        (v, 1073741824.0)
    } else if let Some(v) = num_part.strip_suffix("MiB") {
        (v, 1048576.0)
    } else if let Some(v) = num_part.strip_suffix("KiB") {
        (v, 1024.0)
    } else if let Some(v) = num_part.strip_suffix("B") {
        (v, 1.0)
    } else {
        return None;
    };
    num.trim().parse::<f64>().ok().map(|n| n * unit)
}

/// `00:25` → 25；`1:02:03` → 3723；`Unknown` → None。
fn parse_eta(s: &str) -> Option<u64> {
    if s.eq_ignore_ascii_case("unknown") {
        return None;
    }
    let mut total = 0u64;
    for seg in s.split(':') {
        total = total * 60 + seg.parse().ok()?;
    }
    Some(total)
}
```

`engine/mod.rs` 加 `pub mod progress;`。

- [ ] **Step 4: 跑测试确认通过** — `cargo test engine::progress`，预期 4 PASS。

- [ ] **Step 5: 检查点（用户提交）**

建议提交说明：`feat: yt-dlp 进度行解析`。

---

### Task 6: engine 子进程运行器——单进程、可取消、清理残留（集成测试用假 yt-dlp）

**Files:**
- Create: `src-tauri/src/engine/runner.rs`、`src-tauri/tests/fixtures/fake_ytdlp.ps1`
- Modify: `src-tauri/src/engine/mod.rs`

**Interfaces:**
- Consumes: Task 4 `build_yt_dlp_args`/`DownloadJob`、Task 5 `parse_download_line`/`DownloadProgress`
- Produces:
  - `engine::runner::EngineConfig { program: String, prefix_args: Vec<String> }`（Default = `yt-dlp` 空前缀）
  - `engine::runner::RunnerEvent::{Progress { task_id, progress }, Finished { task_id, result: Result<(), String> } }`
  - `engine::runner::run(task_id: i64, job: &DownloadJob, cfg: &EngineConfig, cancel: Arc<AtomicBool>, tx: tokio::sync::mpsc::UnboundedSender<RunnerEvent>)`
  - Task 7 队列靠 `RunnerEvent::Finished` 收敛任务状态。

- [ ] **Step 1: 写假 yt-dlp fixture `src-tauri/tests/fixtures/fake_ytdlp.ps1`**

```powershell
# 模拟 yt-dlp：打印进度行，成功退出；被 kill 时退出码非 0
foreach ($i in 1..4) {
    $pct = $i * 25.0
    Write-Output "[download] $pct% of ~  10.00MiB at  512.00KiB/s ETA 00:0$((5 - $i))"
    Start-Sleep -Milliseconds 400
}
exit 0
```

- [ ] **Step 2: 写失败集成测试 `src-tauri/tests/runner_test.rs`**

```rust
use std::path::PathBuf;
use std::process::Command as StdCommand;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bilimd_app::engine::args::DownloadJob;
use bilimd_app::engine::runner::{run, EngineConfig, RunnerEvent};
use tokio::sync::mpsc;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[test]
fn fake_script_runs() {
    // 前置校验：本机 PowerShell 能跑 fixture，否则集成测试没有意义
    let out = StdCommand::new("powershell")
        .args(["-ExecutionPolicy", "Bypass", "-File", &fixture_dir().join("fake_ytdlp.ps1").display().to_string()])
        .output()
        .unwrap();
    assert!(out.status.success());
}

#[tokio::test]
async fn run_emits_progress_then_finished_ok() {
    let dir = std::env::temp_dir().join("bilimd-runner-ok");
    std::fs::create_dir_all(&dir).unwrap();
    let script = fixture_dir().join("fake_ytdlp.ps1").display().to_string();
    let cfg = EngineConfig {
        program: "powershell".into(),
        prefix_args: vec!["-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script],
    };
    let job = DownloadJob {
        bvid: "BV1Zj411f7gF".into(),
        pages: vec![1],
        out_dir: dir.clone(),
        album_title: "t".into(),
        multi_part: false,
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    run(1, &job, &cfg, Arc::new(AtomicBool::new(false)), tx).await;
    let mut saw_progress = false;
    let mut finished = None;
    while let Some(ev) = rx.recv().await {
        match ev {
            RunnerEvent::Progress { .. } => saw_progress = true,
            RunnerEvent::Finished { result, .. } => { finished = Some(result); break; }
        }
    }
    assert!(saw_progress, "未收到进度事件");
    assert!(matches!(finished, Some(Ok(()))));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn run_reports_cancelled_when_flag_set() {
    let dir = std::env::temp_dir().join("bilimd-runner-cancel");
    std::fs::create_dir_all(&dir).unwrap();
    let script = fixture_dir().join("fake_ytdlp_slow.ps1").display().to_string();
    let cfg = EngineConfig {
        program: "powershell".into(),
        prefix_args: vec!["-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script],
    };
    let job = DownloadJob {
        bvid: "BV1Zj411f7gF".into(),
        pages: vec![1],
        out_dir: dir.clone(),
        album_title: "t".into(),
        multi_part: false,
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        c2.store(true, Ordering::SeqCst);
    });
    run(2, &job, &cfg, cancel, tx).await;
    let mut err = None;
    while let Some(ev) = rx.recv().await {
        if let RunnerEvent::Finished { result, .. } = ev { err = Some(result); break; }
    }
    let msg = err.unwrap().unwrap_err();
    assert!(msg.contains("取消"), "期望取消文案，实际：{msg}");
    std::fs::remove_dir_all(&dir).ok();
}
```

另建 `src-tauri/tests/fixtures/fake_ytdlp_slow.ps1`（供取消用例）：

```powershell
# 长跑模拟：每 1s 打一行进度，共 30 行
foreach ($i in 1..30) {
    Write-Output "[download] $i% of ~  100.00MiB at  512.00KiB/s ETA 00:30"
    Start-Sleep -Seconds 1
}
exit 0
```

- [ ] **Step 3: 跑测试确认失败** — `cargo test --test runner_test`（编译失败即红）。

- [ ] **Step 4: 实现 `engine/runner.rs`**

```rust
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc::UnboundedSender;

use super::args::{build_yt_dlp_args, DownloadJob};
use super::progress::{parse_download_line, DownloadProgress};

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub program: String,
    pub prefix_args: Vec<String>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self { program: "yt-dlp".into(), prefix_args: vec![] }
    }
}

pub enum RunnerEvent {
    Progress { task_id: i64, progress: DownloadProgress },
    Finished { task_id: i64, result: Result<(), String> },
}

/// 启动唯一 yt-dlp 子进程并把进度事件推给队列；调用方保证全局只有一个 run 在飞。
/// 启动前主动清理本专辑目录的 `*.part` 残留，避免同 id 重下互相干扰。
///
/// @param task_id 队列任务号，原样回写在事件里
/// @param job 下载输入
/// @param cfg 可执行与前置参数（测试注入假脚本用）
/// @param cancel 置 true 后杀掉子进程并以 Err("已取消 …") 收尾
/// @param tx 事件出口，接收端断开只停止转发不中断下载
pub async fn run(
    task_id: i64,
    job: &DownloadJob,
    cfg: &EngineConfig,
    cancel: Arc<AtomicBool>,
    tx: UnboundedSender<RunnerEvent>,
) {
    clean_part_files(&job.out_dir);
    let mut cmd = tokio::process::Command::new(&cfg.program);
    cmd.args(&cfg.prefix_args)
        .args(build_yt_dlp_args(job))
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = tx.send(RunnerEvent::Finished { task_id, result: Err(format!("启动失败：{e}")) });
            return;
        }
    };

    let stdout = child.stdout.take().expect("piped stdout");
    let mut lines = BufReader::new(stdout).lines();
    let finish = loop {
        tokio::select! {
            maybe = lines.next_line() => match maybe {
                Ok(Some(line)) => {
                    if let Some(p) = parse_download_line(&line) {
                        let _ = tx.send(RunnerEvent::Progress { task_id, progress: p });
                    }
                }
                Ok(None) => break child.wait().await.ok(),
                Err(_) => break None,
            },
            _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {
                if cancel.load(Ordering::SeqCst) {
                    let _ = child.start_kill();
                    let _ = tx.send(RunnerEvent::Finished {
                        task_id,
                        result: Err("已取消（子进程终止）".into()),
                    });
                    return;
                }
            }
        }
    };

    match finish {
        Some(status) if status.success() => {
            let _ = tx.send(RunnerEvent::Finished { task_id, result: Ok(()) });
        }
        _ if cancel.load(Ordering::SeqCst) => {
            let _ = tx.send(RunnerEvent::Finished {
                task_id,
                result: Err("已取消（子进程终止）".into()),
            });
        }
        Some(status) => {
            let _ = tx.send(RunnerEvent::Finished {
                task_id,
                result: Err(format!("yt-dlp 退出码 {:?}", status.code())),
            });
        }
        None => {
            let _ = tx.send(RunnerEvent::Finished { task_id, result: Err("读取子进程输出失败".into()) });
        }
    }
}

/// 删掉专辑目录里所有 `*.part` 残留（同目录任务已全局串行，不存在误删在途文件）。
fn clean_part_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.path().extension().is_some_and(|x| x == "part") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}
```

注意：集成测试走 `bilimd_app::engine::...` 公开路径——把 `engine` 及子模块全部 `pub`，并在 `lib.rs` 用 `pub mod engine; pub mod bili;`。

- [ ] **Step 5: 跑测试确认通过**

```bash
cd /d/Code/bilimd/src-tauri && cargo test
```

预期：单测 + 2 个集成测试 PASS。

- [ ] **Step 6: 检查点（用户提交）**

建议提交说明：`feat: yt-dlp 子进程运行器与假引擎集成测试`。

---

### Task 7: 内存任务队列 + Tauri 命令与事件（含 §7.1 状态机）

**Files:**
- Create: `src-tauri/src/queue.rs`、`src-tauri/src/commands.rs`
- Modify: `src-tauri/src/lib.rs`（AppState、setup、invoke_handler、事件 emit）

**Interfaces:**
- Consumes: Task 3 `BiliClient`、Task 4 `archive_line`/`read_archive_set`、Task 6 `run`/`RunnerEvent`/`EngineConfig`
- Produces:
  - `queue::{Task, TaskState, Queue}`，序列化为 camelCase（前端 TaskView 即 `Task`）
  - Tauri 命令：`probe_source(url) / list_pages(bvid) / enqueue(bvid, albumTitle, outDir, pages) / cancel_task(taskId) / list_tasks()`
  - 事件：`task://progress {taskId, percent, speedBps, etaS}`、`task://state {taskId, state, error?}`、`queue://changed`

- [ ] **Step 1: 写队列纯逻辑失败测试（状态机 + archive 跳过）**

`queue.rs` 底部：

```rust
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
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &archived, true);
        assert_eq!(ids.len(), 1);
        let t = q.get(ids[0]);
        assert_eq!(t.state, TaskState::Skipped);
    }

    #[test]
    fn partial_archive_pages_narrow_the_job() {
        let q = Queue::new_for_test();
        let mut archived = std::collections::HashSet::new();
        archived.insert(("BV1X".to_string(), 2u32));
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &archived, true);
        let t = q.get(ids[0]);
        assert_eq!(t.pages, vec![1, 3]);
        assert_eq!(t.state, TaskState::Pending);
    }

    #[test]
    fn cancel_pending_marks_failed_cancelled() {
        let q = Queue::new_for_test();
        let ids = q.enqueue("BV1X", "专辑", std::path::Path::new("D:\\tmp\\x"), &job_pages(), &Default::default(), true);
        q.cancel(ids[0]);
        let t = q.get(ids[0]);
        assert_eq!(t.state, TaskState::Failed);
        assert!(t.error.unwrap().contains("取消"));
    }
}
```

- [ ] **Step 2: 跑测试确认失败** — `cargo test queue::`。

- [ ] **Step 3: 实现 `queue.rs`**

```rust
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::Emitter;
use tokio::sync::mpsc;

use crate::engine::args::DownloadJob;
use crate::engine::runner::{run, EngineConfig, RunnerEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Pending,
    Downloading,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: i64,
    pub bvid: String,
    pub album_title: String,
    pub pages: Vec<u32>,
    pub out_dir: PathBuf,
    pub multi_part: bool,
    pub state: TaskState,
    pub percent: f64,
    pub speed_bps: Option<f64>,
    pub error: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    task_id: i64,
    percent: f64,
    speed_bps: Option<f64>,
    eta_s: Option<u64>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StateEvent {
    task_id: i64,
    state: TaskState,
    error: Option<String>,
}

/// 进程内任务队列：全局串行执行（同时最多 1 个 yt-dlp），SQLite 版在 M2 替换。
pub struct Queue {
    next_id: AtomicI64,
    tasks: Mutex<Vec<Task>>,
    cancel_flags: Mutex<HashMap<i64, Arc<AtomicBool>>>,
    tx: Mutex<Option<mpsc::UnboundedSender<i64>>>,
}

impl Queue {
    pub fn new(tx: mpsc::UnboundedSender<i64>) -> Arc<Self> {
        Arc::new(Self {
            next_id: AtomicI64::new(1),
            tasks: Mutex::new(Vec::new()),
            cancel_flags: Mutex::new(HashMap::new()),
            tx: Mutex::new(Some(tx)),
        })
    }

    #[cfg(test)]
    pub(crate) fn new_for_test() -> Arc<Self> {
        let (tx, _rx) = mpsc::unbounded_channel();
        Self::new(tx)
    }

    /// 入队一个视频的分P下载：archive 已覆盖的页被剔除，全部覆盖则直接 Skipped。
    ///
    /// @param bvid 视频号
    /// @param album_title 专辑名（同时是目录名的来源展示）
    /// @param out_dir 专辑目录
    /// @param pages 勾选页码
    /// @param archived 启动时从 archive.txt 读出的已下集合
    /// @param multi_part 视频本身是否多分P（决定命令行 parse-metadata，与勾选数量无关）
    /// @return 新任务 id（M1 恒为单任务）
    pub fn enqueue(
        &self,
        bvid: &str,
        album_title: &str,
        out_dir: &Path,
        pages: &[u32],
        archived: &HashSet<(String, u32)>,
        multi_part: bool,
    ) -> Vec<i64> {
        let kept: Vec<u32> = pages
            .iter()
            .copied()
            .filter(|p| !archived.contains(&(bvid.to_string(), *p)))
            .collect();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let all_skipped = kept.is_empty();
        let task = Task {
            id,
            bvid: bvid.to_string(),
            album_title: album_title.to_string(),
            pages: if all_skipped { pages.to_vec() } else { kept },
            out_dir: out_dir.to_path_buf(),
            multi_part,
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

    pub fn list(&self) -> Vec<Task> {
        self.tasks.lock().unwrap().clone()
    }

    pub fn get(&self, id: i64) -> Task {
        self.tasks.lock().unwrap().iter().find(|t| t.id == id).cloned().expect("task not found")
    }

    /// 取消任务：排队中直接置 Failed(取消)；执行中通过标志位杀子进程。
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

    fn set_state(&self, id: i64, state: TaskState, error: Option<String>) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
            t.state = state;
            t.error = error;
        }
    }

    fn set_progress(&self, id: i64, percent: f64, speed: Option<f64>) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(t) = tasks.iter_mut().find(|t| t.id == id) {
            t.percent = percent;
            t.speed_bps = speed;
        }
    }
}

/// 消费队列 id 的工作协程：同一时刻只 run 一个子进程（spec §7.2）。
pub fn spawn_worker(app: tauri::AppHandle, q: Arc<Queue>, mut rx: mpsc::UnboundedReceiver<i64>) {
    tauri::async_runtime::spawn(async move {
        while let Some(id) = rx.recv().await {
            if q.get(id).state != TaskState::Pending {
                continue; // 排队中已被取消
            }
            let task = q.get(id);
            q.set_state(id, TaskState::Downloading, None);
            emit_state(&app, id, TaskState::Downloading, None);
            let cancel = Arc::new(AtomicBool::new(false));
            q.cancel_flags.lock().unwrap().insert(id, cancel.clone());
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RunnerEvent>();
            let job = DownloadJob {
                bvid: task.bvid.clone(),
                pages: task.pages.clone(),
                out_dir: task.out_dir.clone(),
                album_title: task.album_title.clone(),
                multi_part: task.multi_part,
            };
            let handle = tokio::spawn(run(id, &job, &EngineConfig::default(), cancel, ev_tx));
            let mut result = Ok(());
            while let Some(ev) = ev_rx.recv().await {
                match ev {
                    RunnerEvent::Progress { progress, .. } => {
                        q.set_progress(id, progress.percent, progress.speed_bps);
                        let _ = app.emit(
                            "task://progress",
                            ProgressEvent {
                                task_id: id,
                                percent: progress.percent,
                                speed_bps: progress.speed_bps,
                                eta_s: progress.eta_s,
                            },
                        );
                    }
                    RunnerEvent::Finished { result: r, .. } => {
                        result = r;
                        break;
                    }
                }
            }
            handle.await.ok();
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

fn emit_state(app: &tauri::AppHandle, id: i64, state: TaskState, error: Option<String>) {
    let _ = app.emit("task://state", StateEvent { task_id: id, state, error });
    let _ = app.emit("queue://changed", ());
}
```

说明：`read_archive_set` 在 commands 层读取集合时使用，队列只收现成的 `archived` 集合，便于单测；worker 循环体内不得并发起第二个 `run`（spec §7.2）。

- [ ] **Step 4: 实现 `commands.rs`**

```rust
use std::path::PathBuf;

use serde::Serialize;
use tauri::State;

use crate::bili::types::{PageInfo, ProbeResult, SourceItem, SourceKind, ItemKind};
use crate::bili::parse_source_url;
use crate::engine::archive::read_archive_set;
use crate::queue::{Queue, Task};
use crate::AppState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueResult {
    pub task_ids: Vec<i64>,
}

/// 探测来源。M1 只放行视频 URL；收藏夹返回明确的不支持文案（M4 开放）。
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

#[tauri::command]
pub async fn list_pages(state: State<'_, AppState>, bvid: String) -> Result<Vec<PageInfo>, String> {
    state.bili.pagelist(&bvid).await.map_err(|e| e.to_string())
}

/// 勾选分P入队：先读目录内 archive.txt 做「只下新增」判定（spec §4.1）。
///
/// @param multi_part 视频是否多分P（前端按探测到的总页数传，非勾选数）
#[tauri::command]
pub async fn enqueue(
    state: State<'_, AppState>,
    bvid: String,
    album_title: String,
    out_dir: String,
    pages: Vec<u32>,
    multi_part: bool,
) -> Result<EnqueueResult, String> {
    if pages.is_empty() {
        return Err("至少勾选一个分P".into());
    }
    let dir = PathBuf::from(&out_dir);
    let archived = read_archive_set(&dir.join("archive.txt"));
    let ids = state.queue.enqueue(&bvid, &album_title, &dir, &pages, &archived, multi_part);
    Ok(EnqueueResult { task_ids: ids })
}

#[tauri::command]
pub async fn cancel_task(state: State<'_, AppState>, task_id: i64) -> Result<(), String> {
    state.queue.cancel(task_id);
    Ok(())
}

#[tauri::command]
pub fn list_tasks(state: State<'_, AppState>) -> Vec<Task> {
    state.queue.list()
}
```

- [ ] **Step 5: 接线 `lib.rs`**

```rust
use std::sync::Arc;

pub mod bili;
pub mod commands;
pub mod engine;
mod queue;

use bili::client::BiliClient;
use queue::{spawn_worker, Queue};

pub struct AppState {
    pub bili: BiliClient,
    pub queue: Arc<Queue>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let queue = Queue::new(tx);
    let q2 = queue.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            spawn_worker(handle, q2.clone(), rx);
            app.manage(AppState {
                bili: BiliClient::new().expect("BiliClient 初始化失败"),
                queue: q2,
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::probe_source,
            commands::list_pages,
            commands::enqueue,
            commands::cancel_task,
            commands::list_tasks
        ])
        .run(tauri::generate_context!())
        .expect("error while running bilimd");
}
```

（模板若有其他 plugin 初始化保持原样。）

- [ ] **Step 6: 跑全部测试**

```bash
cd /d/Code/bilimd/src-tauri && cargo test && cargo check
```

预期：队列 3 个测试 + 此前全部 PASS。

- [ ] **Step 7: 检查点（用户提交）**

建议提交说明：`feat: 内存任务队列与 Tauri 命令事件`。

---

### Task 8: Vue 单页 UI（导入 → 分P勾选 → 队列进度）

**Files:**
- Create: `src/api.ts`、`src/App.vue`（覆盖模板默认）、删除模板演示组件 `src/components/TheWelcome.vue`、`src/components/HelloWorld.vue`（保留 `src/components/` 空目录即可）
- Modify: `index.html` 标题改 `bilimd`

**Interfaces:**
- Consumes: Task 7 的全部命令与 `task://progress`、`task://state`、`queue://changed` 事件
- Produces: 可直接手工验收的窗口

- [ ] **Step 1: `src/api.ts`**

```ts
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface PageInfo {
	page: number;
	part: string;
	duration: number;
}

export interface ProbeResult {
	kind: string;
	id: string;
	title: string;
	cover: string;
	items: { bvid: string; title: string; itemKind: string; pageCount: number }[];
}

export interface TaskView {
	id: number;
	bvid: string;
	albumTitle: string;
	pages: number[];
	outDir: string;
	multiPart: boolean;
	state: 'pending' | 'downloading' | 'done' | 'failed' | 'skipped';
	percent: number;
	speedBps: number | null;
	error: string | null;
}

export interface ProgressPayload {
	taskId: number;
	percent: number;
	speedBps: number | null;
	etaS: number | null;
}

export function probeSource(url: string): Promise<ProbeResult> {
	return invoke<ProbeResult>('probe_source', { url });
}

export function listPages(bvid: string): Promise<PageInfo[]> {
	return invoke<PageInfo[]>('list_pages', { bvid });
}

export function enqueue(
	bvid: string,
	albumTitle: string,
	outDir: string,
	pages: number[],
	multiPart: boolean,
): Promise<{ taskIds: number[] }> {
	return invoke('enqueue', { bvid, albumTitle, outDir, pages, multiPart });
}

export function cancelTask(taskId: number): Promise<void> {
	return invoke('cancel_task', { taskId });
}

export function listTasks(): Promise<TaskView[]> {
	return invoke<TaskView[]>('list_tasks');
}

export function onProgress(cb: (p: ProgressPayload) => void): Promise<() => void> {
	return listen<ProgressPayload>('task://progress', (e) => cb(e.payload));
}

export function onQueueChanged(cb: () => void): Promise<() => void> {
	return listen('queue://changed', () => cb());
}

export function formatSpeed(bps: number | null): string {
	if (!bps) {
		return '-';
	}
	if (bps >= 1048576) {
		return (bps / 1048576).toFixed(2) + ' MiB/s';
	}
	return (bps / 1024).toFixed(1) + ' KiB/s';
}
```

- [ ] **Step 2: `src/App.vue`**

```vue
<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref } from 'vue';
import {
	cancelTask,
	enqueue,
	formatSpeed,
	listPages,
	listTasks,
	onProgress,
	onQueueChanged,
	probeSource,
	type PageInfo,
	type ProbeResult,
	type TaskView,
} from './api';

const url = ref('');
const albumTitle = ref('');
const outRoot = ref('D:\\Music');
const probing = ref(false);
const probeError = ref('');
const pages = ref<PageInfo[]>([]);
const checked = ref<Set<number>>(new Set());
const tasks = ref<TaskView[]>([]);
let unsubs: (() => void)[] = [];

async function refresh() {
	tasks.value = await listTasks();
}

async function probe() {
	probing.value = true;
	probeError.value = '';
	pages.value = [];
	checked.value = new Set();
	try {
		const res: ProbeResult = await probeSource(url.value.trim());
		albumTitle.value = res.title;
		pages.value = await listPages(res.id);
		checked.value = new Set(pages.value.map((p) => p.page));
	} catch (e) {
		probeError.value = String(e);
	} finally {
		probing.value = false;
	}
}

async function start() {
	if (!albumTitle.value || checked.value.size === 0) {
		return;
	}
	const bvid = url.value.match(/BV[0-9A-Za-z]{10}/)?.[0] ?? '';
	const dir = `${outRoot.value.replace(/\\+$/, '')}\\${sanitize(albumTitle.value)}`;
	await enqueue(bvid, albumTitle.value, dir, [...checked.value], pages.value.length > 1);
	await refresh();
}

function sanitize(name: string): string {
	return name.replace(/[<>:"/\\|?*]/g, '_');
}

function toggle(page: number) {
	const s = new Set(checked.value);
	if (s.has(page)) {
		s.delete(page);
	} else {
		s.add(page);
	}
	checked.value = s;
}

onMounted(async () => {
	const u1 = await onProgress((p) => {
		const t = tasks.value.find((x) => x.id === p.taskId);
		if (t) {
			t.percent = p.percent;
			t.speedBps = p.speedBps;
		}
	});
	const u2 = await onQueueChanged(() => refresh());
	unsubs = [u1, u2];
	await refresh();
});

onBeforeUnmount(() => {
	unsubs.forEach((f) => f());
});
</script>

<template>
	<div class="layout">
		<section class="panel">
			<h2>导入</h2>
			<input v-model="url" placeholder="粘贴 B 站视频链接" />
			<div class="row">
				<input v-model="outRoot" placeholder="输出根目录" />
				<button :disabled="probing || !url" @click="probe">{{ probing ? '解析中…' : '解析' }}</button>
			</div>
			<p v-if="probeError" class="err">{{ probeError }}</p>
		</section>

		<section class="panel">
			<h2>分P（{{ pages.length }}）</h2>
			<ul class="pages">
				<li v-for="p in pages" :key="p.page">
					<label>
						<input type="checkbox" :checked="checked.has(p.page)" @change="toggle(p.page)" />
						<span class="no">{{ p.page }}</span>
						<span class="part">{{ p.part }}</span>
					</label>
				</li>
			</ul>
			<button :disabled="checked.size === 0" @click="start">下载 {{ checked.size }} 首</button>
		</section>

		<section class="panel">
			<h2>任务队列</h2>
			<ul class="tasks">
				<li v-for="t in tasks" :key="t.id">
					<span class="state">{{ t.state }}</span>
					<span class="name">{{ t.albumTitle }}（{{ t.pages.length }} 页）</span>
					<span class="bar"><i :style="{ width: t.percent + '%' }" /></span>
					<span class="speed">{{ t.state === 'downloading' ? formatSpeed(t.speedBps) : '' }}</span>
					<button v-if="t.state === 'pending' || t.state === 'downloading'" @click="cancelTask(t.id).then(refresh)">
						取消
					</button>
					<span v-if="t.error" class="err">{{ t.error }}</span>
				</li>
			</ul>
		</section>
	</div>
</template>

<style scoped>
.layout {
	display: grid;
	grid-template-columns: 1.1fr 1.2fr 1.2fr;
	gap: 12px;
	padding: 12px;
	font-size: 13px;
}
.panel {
	border: 1px solid #ddd;
	border-radius: 8px;
	padding: 10px;
	min-height: 70vh;
}
.row {
	display: flex;
	gap: 6px;
	margin-top: 6px;
}
input[type='text'],
section input:not([type='checkbox']) {
	width: 100%;
	box-sizing: border-box;
}
.pages,
.tasks {
	list-style: none;
	margin: 8px 0;
	padding: 0;
	max-height: 55vh;
	overflow: auto;
}
.pages li,
.tasks li {
	display: flex;
	align-items: center;
	gap: 6px;
	padding: 3px 0;
}
.no {
	width: 3em;
	color: #888;
}
.part {
	flex: 1;
}
.bar {
	flex: 1;
	height: 6px;
	background: #eee;
	border-radius: 3px;
	overflow: hidden;
}
.bar i {
	display: block;
	height: 100%;
	background: #27bd51;
}
.state {
	width: 6em;
	text-transform: uppercase;
	font-size: 11px;
	color: #666;
}
.err {
	color: #d33;
}
button {
	cursor: pointer;
}
</style>
```

- [ ] **Step 3: 改 `index.html` 标题**

```html
<title>bilimd</title>
```

- [ ] **Step 4: 构建验证**

```bash
cd /d/Code/bilimd && pnpm build && cd src-tauri && cargo check
```

预期：前端产物生成、Rust 侧无编译错误。

- [ ] **Step 5: 检查点（用户提交）**

建议提交说明：`feat: M1 单页 UI（导入/分P/队列）`。

---

### Task 9: 手工验收（对应用户，不打自动化网络请求）

**Files:** 无新文件；验收记录追加到 `docs/superpowers/plans/2026-12-27-bilimd-m1-acceptance.md`（新建）。

**Interfaces:**
- Consumes: 全部前置任务
- Produces: M1 验收结论，决定 M2 计划是否展开

- [ ] **Step 1: 启动应用**

```bash
cd /d/Code/bilimd && pnpm tauri dev
```

- [ ] **Step 2: 逐项验收（请用户操作确认）**

1. 粘贴一个多分P音乐视频链接 → 3 秒内列出全部分P名。
2. 勾 2~3 个分P → 下载 → 产物命名 `NNN-曲名.m4a`，无 infojson/描述文件。
3. 再点同一批分P「下载」→ 任务直接显示 `skipped`，不产生新文件（archive 命中判定）。
4. 勾一个未下过的分P混着已下过的 → 只下新增。
5. 下载中点「取消」→ 子进程结束、状态 `failed(已取消)`；重跑能续（`.part` 已清理）。
6. 队列串行：连续入队两个任务，第二个始终 `pending` 直到第一个结束。

- [ ] **Step 3: 记录结果**

把每项「通过/失败 + 现象」写进 `docs/superpowers/plans/2026-12-27-bilimd-m1-acceptance.md`；失败项回到对应 Task 修复后重跑验收。

- [ ] **Step 4: 检查点（用户提交）**

建议提交说明：`docs: M1 手工验收记录`。
