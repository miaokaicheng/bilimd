# bilimd 分辨率选择 + 弹幕下载 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development。

**Goal:** 视频模式增加分辨率下拉（自动/1080/720/480）；新增「下载弹幕」可选开关（仅视频模式），按分P拉弹幕存为 XML 放在媒体文件旁。

**Architecture:** 分辨率走 yt-dlp 格式串高度限制；弹幕由 bili 模块调 `x/v1/dm_list.so` 接口、flate 解压后落盘，队列在媒体下载成功后逐页抓取（与转码同型的后置步骤）。

**Spec:** 原 spec §1 非目标已由用户逐轮指示覆盖；本计划是视频/cookies 切片的追加。

## Global Constraints

- 音频模式行为不变；视频模式默认「自动」= 现有 `bv*+ba/b`。
- 分辨率下拉仅视频模式显示；选档 N → `-f "bv*[height<=N]+ba/b[height<=N]"`，登录态不足时 yt-dlp 自动回退可用最高档（不报错）。
- 弹幕开关仅视频模式显示，默认关；产物 `<out_dir>\NNN-<part清洗后>.xml`（NNN 与媒体文件同序号规则）。
- 弹幕接口：`https://api.bilibili.com/x/v1/dm_list.so?oid=<cid>&type=1`，响应体为 deflate 压缩的 XML（先试 zlib 再退 raw deflate）；cid 来自 `x/player/pagelist`（每页含 cid 字段，PageInfo 需补 cid）。
- 弹幕请求与既有 BiliClient 共用 200ms 串行闸门；单页失败 → 任务 Failed（弹幕文案），已下载媒体保留（与转码同口径）。
- 取消在弹幕逐页间生效（与转码同型）。
- 依赖新增：`flate2`（解压）。
- 本地提交、禁 push；文档注释规范照旧。

---

### Task 1: 后端——分辨率参数 + cid 透传 + 弹幕抓取

**Files:**
- Modify: `src-tauri/src/bili/types.rs`（PageInfo 加 `cid: u64`，serde 兼容）
- Modify: `src-tauri/src/bili/client.rs`（`danmaku_xml(&self, cid: u64) -> Result<String, BiliError>`）
- Create: `src-tauri/src/bili/danmaku.rs`（纯函数：`sanitize_xml_name(part)->String`、`decode_dm_body(bytes)->Result<String,String>`（zlib→raw deflate 回退），单测用 fixture）
- Modify: `src-tauri/src/engine/args.rs`（DownloadJob 加 `height: Option<u32>`；视频分支格式串按档生成；音频分支不变）
- Modify: `src-tauri/src/queue.rs`（Task 加 `height: Option<u32>`、`danmaku: bool`；enqueue 扩参；worker 成功后置步骤：转码(音频)与弹幕(视频)互斥分支；弹幕需先 `bili.pagelist(bvid)` 建 page→cid 映射）
- Modify: `src-tauri/src/commands.rs`（enqueue 加 `height: Option<u32>`、`danmaku: Option<bool>`；视频守卫区联动：非视频时 danmaku 强制 false）
- Modify: `src-tauri/Cargo.toml`（flate2）

**Interfaces:**
- Produces: `enqueue(bvid, albumTitle, outDir, pages, multiPart, convertMp3, video, height, danmaku)`（后三个 Option 化，旧调用不破）；Task serde 新字段 `height`/`danmaku`
- Consumes: BiliClient 既有闸门

- [ ] 1.1 danmaku.rs 纯函数 TDD（名称清洗：非法字符→_、剥尾点空格，与前端 sanitize 口径一致；解压回退：zlib fixture + raw deflate fixture + 明文回退）
- [ ] 1.2 PageInfo.cid + client.danmaku_xml（URL 参数、闸门复用；错误走既有 BiliError）
- [ ] 1.3 args 高度分支测试（1080→`bv*[height<=1080]+ba/b[height<=1080]`；None→原串；音频不受影响）
- [ ] 1.4 queue 后置步骤：video&&danmaku → pagelist 建映射 → 逐页 fetch+写文件（`{:03}-{name}.xml`）；页间查 cancel；失败 Failed 保留媒体；测试注入假映射（不发网络）
- [ ] 1.5 commands 参数与守卫；lib.rs 无需新命令
- [ ] 1.6 `cargo test` 全绿、0 警告；提交 `feat: 分辨率参数与弹幕抓取`

### Task 2: 前端——分辨率下拉 + 弹幕勾选

**Files:** Modify `src/api.ts`、`src/App.vue`

- [ ] 2.1 api.ts：enqueue 加 height/danmaku 参数；PageInfo 类型加 cid
- [ ] 2.2 App.vue：视频模式行显示下拉（自动/1080P/720P/480P，默认自动，切回音频隐藏并重置）+「下载弹幕」勾选（默认关，仅视频模式可用）；enqueue 透传（非视频时 danmaku=false、height=null）
- [ ] 2.3 `pnpm build` 绿；提交 `feat: 分辨率下拉与弹幕勾选`

### Task 3: 重打包与验收

- [ ] 3.1 `cargo test` + `pnpm build` 终回归
- [ ] 3.2 `pnpm tauri build --bundles nsis`，更新 `release\bilimd.exe` 与 README（分辨率/弹幕段）
- [ ] 3.3 用户验收：视频+弹幕一单（出 mp4+xml）；1080P 下拉（有 cookies）；音频回归一单
