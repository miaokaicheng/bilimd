# bilimd 视频模式 + cookies 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development。步骤用 checkbox 跟踪。

**Goal:** 在 M1 基础上新增「下载视频」模式（DASH 合并 mp4）与 cookies 支持（手动选 cookies.txt + 登录态显示），登录后可取 1080P。

**Architecture:** 复用 engine 装配层：DownloadJob 加 `mode` 与 `cookies_path`；新增轻量设置存储（JSON 文件，M2 换 SQLite）；bili 客户端加 nav 登录检测（带 cookie 头）；UI 加模式切换与 cookies 区。

**Spec:** 原 spec §1 非目标「不做视频下载」由用户 2026-12-27 指示覆盖；cookies 口径遵循 §8.3（仅手动选择 cookies.txt，不做浏览器自动提取）。

## Global Constraints

- 音频模式行为完全不变（默认模式，`-f 30280/ba`，产物 m4a）。
- 视频模式：`-f "bv*+ba/b" --merge-output-format mp4`，产物 `NNN-曲名.mp4`；匿名最高约 480P，登录后 1080P（不承诺大会员专属）。
- archive 去重按格式分档：音频 `archive.txt`（与命令行脚本共用口径不变），视频 `archive_video.txt`；同一分P音频/视频互不影响（用户 2026-12-27 指示，覆盖上一稿的互斥取舍）。yt-dlp `--download-archive` 按模式指向对应文件，enqueue 过滤读对应文件。
- cookies 仅透传给 yt-dlp `--cookies <path>`；nav 检测需解析 Netscape 格式拼 Cookie 头。
- 设置持久化：`<config_dir>/bilimd/settings.json`（dirs::config_dir），字段 `cookie_path: Option<String>`；损坏/缺失按空处理。
- 单进程约束、200ms 闸门、CR 切分读取等既有不变量不动。
- 本地提交、禁 push；文档注释规范照旧。

---

### Task 1: 后端——设置存储 / 视频模式装配 / nav 登录检测 / 命令扩展

**Files:**
- Create: `src-tauri/src/settings.rs`
- Modify: `src-tauri/src/engine/args.rs`（DownloadJob + build_yt_dlp_args）
- Modify: `src-tauri/src/engine/runner.rs`（透传不变，仅 job 字段）
- Modify: `src-tauri/src/bili/client.rs`（nav + cookie 头）
- Modify: `src-tauri/src/queue.rs`（Task 加 mode/cookies 字段并透传）
- Modify: `src-tauri/src/commands.rs`（enqueue 新参、get_settings/set_settings、check_login）
- Modify: `src-tauri/Cargo.toml`（加 dirs）
- Test: 各文件内联单测

**Interfaces:**
- Produces:
  - `settings::{Settings, load(), save(&Settings)}`，`Settings { cookie_path: Option<String> }`
  - `DownloadJob { ..., pub video: bool, pub cookies: Option<PathBuf> }`
  - `build_yt_dlp_args`：video=true 时格式段替换为 `-f bv*+ba/b --merge-output-format mp4`，输出模板扩展名不变 `%(ext)s`；cookies Some 时 `--cookies <path>`
  - `BiliClient::nav(&self, cookie_path: Option<&Path>) -> Result<NavInfo, BiliError>`，`NavInfo { is_login: bool, uname: Option<String> }`（纯函数 `parse_netscape_cookie_header(text) -> Option<String>` 拼 `name=value; ` 头，仅 bilibili 域行）
  - 命令：`enqueue(bvid, albumTitle, outDir, pages, multiPart, convertMp3, video)`（video Option<bool> 默认 false；cookies 从 settings 读取注入）、`get_settings() -> Settings`、`set_settings(cookiePath)`、`check_login() -> {isLogin, uname}`（cookie 文件不存在→Err 可读文案）
- Consumes: 既有 engine/queue 全链路

- [ ] A1 settings.rs 单测先行（load 缺文件→默认、save/load 往返、损坏 JSON→默认）
- [ ] A2 args.rs：video 分支 + cookies 参数装配，测试断言两种模式格式段与 `--cookies`；音频模式既有测试不改仍绿
- [ ] A3 client.rs：parse_netscape_cookie_header 纯函数测试（注释行/非 bili 域/字段数不足跳过、SESSDATA+bili_jt 拼接）+ nav()
- [ ] A4 queue.rs：Task 增 `video: bool`、`cookies: Option<PathBuf>`（camelCase serde），enqueue 参数扩展，DownloadJob 装配透传；既有队列测试同步补参
- [ ] A5 commands.rs 新命令与 enqueue 扩展；lib.rs 注册 `get_settings/set_settings/check_login`
- [ ] A6 `cargo test` 全绿 + `cargo check --all-targets` 0 警告
- [ ] A7 提交 `feat: 视频模式与cookies支持（后端）`

### Task 2: 前端——模式切换 / cookies 区 / 登录态徽标

**Files:** Modify `src/api.ts`、`src/App.vue`

**Interfaces:**
- Consumes: Task 1 命令契约
- Produces: 导入条第一行 URL+解析；第二行 输出目录+浏览+转mp3+**模式切换（音频/视频分段按钮）**；第三行 **cookies：文件路径显示 + 选择… + 检查登录 → 徽标（已登录: uname / 未登录 / 读取失败）**；enqueue 传 video；视频模式下行内状态文案不变（仅产物扩展名差异，无需 UI 区分）

- [ ] B1 api.ts 增 getSettings/setSettings/checkLogin 与 enqueue video 参数
- [ ] B2 App.vue 模式切换（默认音频；选视频时「转 mp3」自动禁用置灰——视频 mp4 无需再转）
- [ ] B3 cookies 区 + 登录态徽标 + mount 时拉 settings 回显
- [ ] B4 `pnpm build` 绿；提交 `feat: 视频模式与cookies支持（UI）`

### Task 3: 重打包与手工验收

- [ ] C1 `pnpm tauri build --bundles nsis`，拷贝新 exe 覆盖 `release/bilimd.exe`
- [ ] C2 用户验收：音频回归一单；匿名视频一单（应 ≤480P mp4）；提供 cookies.txt 后 check_login 显示用户名、视频单出现 1080P 源（可选）
- [ ] C3 验收结论追加到 acceptance 文档并提交
