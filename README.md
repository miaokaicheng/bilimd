# bilimd · B 站音乐/视频下载管理器

一个 Windows 桌面小工具：把「B 站视频/收藏夹 → 按分P勾选 → 批量抽音频或下载视频 → 可选转 mp3 / 写弹幕」变成纯图形界面操作，底层由 [yt-dlp](https://github.com/yt-dlp/yt-dlp) 驱动，**同一条目重复操作永不重复下载**。

适合人群：想批量保存 B 站音乐合集 / 视频合集，但不想记 yt-dlp 命令行参数的人。

## 功能特性

- **两种模式**
  - 音频：抽取音轨存 `NNN-曲名.m4a`（319kbps AAC，匿名可得的最高音质档），可选转 `mp3`（VBR ≈245kbps）
  - 视频：DASH 双轨合并存 `NNN-曲名.mp4`，可选分辨率上限（自动 / 1080P / 720P / 480P）
- **分P 批量操作**：粘贴视频链接秒列全部分P，支持关键字搜索、全选、任意勾选
- **断点续传**：单分P中断后重跑从 `.part` 断点继续
- **去重续传**：每个专辑目录一份 `archive.txt`（音频）/ `archive_video.txt`（视频），重跑只下新增，取消后可续传，不覆盖已完成文件
- **cookies 登录态**：手动选择 `cookies.txt` 后解锁 720P/1080P 视频源，界面实时显示登录状态
- **弹幕下载**：视频模式可选，每分P存为 `NNN-曲名.xml`（通用格式，弹弹play / Aerys 等可直接读取）；可再勾选「导出 ASS」，同名同目录另存 `NNN-曲名.ass`，PotPlayer 打开媒体文件即自动加载渲染
- **进度回显**：队列显示 视频轨 → 音频轨 → 合并中 阶段与实时速率；下载完成后分P行自动标注真实分辨率
- **任务持久化（M2）**：SQLite 落库任务与媒体库，重启自动续队未完成任务；任务历史跨专辑保留，支持行级取消与失败重试；内置最简媒体库浏览（专辑/曲目/产物状态）
- **绿色分发**：`bilimd.exe + yt-dlp.exe + ffmpeg.exe` 同目录即用，无需安装、无需配置 PATH

## 快速开始

### 直接使用

到 Releases 下载压缩包，解压后双击 `bilimd.exe`（详见包内 README.txt）。

### 从源码构建

环境要求：

| 组件 | 版本 |
| --- | --- |
| Rust (MSVC 工具链) | ≥ 1.87 |
| Node.js / pnpm | 24.x / 11.x |
| WebView2 运行时 | Win10/11 一般自带 |

```bash
pnpm install
pnpm tauri build --bundles nsis   # 产物在 src-tauri/target/release/ 与 bundle/nsis/
```

开发调试：`pnpm tauri dev`（前端改动热更新，Rust 改动自动重链）。

## 使用说明

1. **导入**：粘贴形如 `https://www.bilibili.com/video/BVxxxxxxxxxx` 的链接，点「解析」（或回车）
2. **选择**：在分P列表勾选想要的条目（可搜索、可全选）
3. **配置**：输出目录（默认 `D:\Music`，可浏览选择）；音频模式可勾「转 mp3」；视频模式可选分辨率、勾「下载弹幕」（勾选后可再选「导出 ASS」，默认开）
4. **下载**：点「下载 N 首/个」，队列全局串行执行（有意设计，见下文），可随时取消
5. 产物按 `输出目录\专辑名\NNN-曲名.m4a|mp4` 组织，同级放 archive 文件

### cookies 获取（可选，解锁高清）

**方式一：浏览器扩展（推荐）**

安装 [Get cookies.txt LOCALLY](https://github.com/kairi003/Get-cookies.txt-LOCALLY)（100% 本地处理、数据零外传、开源可审查）：

- Chrome：在 [Chrome Web Store](https://chromewebstore.google.com/) 搜索 `Get cookies.txt LOCALLY` 安装
- Edge：先在 `edge://settings/extensions` 打开「允许来自其他应用商店的扩展」，再从 Chrome Web Store 安装
- Firefox：在 Add-ons 商店搜索同名安装

登录后停在 bilibili 页面 → 点扩展图标 → Export（Netscape 格式）保存为 `cookies.txt`。

**方式二：离线安装（release 包已内置）**

包内附带 `Get cookies.txt LOCALLY (Multi-Site) 0.8.14.crx`。Chrome/Edge 出于安全策略禁止直接拖入 crx，需解包加载：

1. 把 `.crx` 改后缀为 `.zip` 并解压到任意固定目录（删除后扩展会失效）
2. 打开 `edge://extensions`（或 `chrome://extensions`）→ 开启右上角「开发者模式」
3. 点「加载解压缩的扩展」→ 选中解压出的文件夹

**方式三：F12 手拼（不装任何东西）**

F12 → 应用 → Cookie → 复制 `SESSDATA` 值，新建 `cookies.txt`（列间为 Tab）：

```text
# Netscape HTTP Cookie File
.bilibili.com	TRUE	/	FALSE	0	SESSDATA	<你的值>
```

三种方式产物相同：界面「选择…」指向该文件即可，登录状态实时显示。`cookies.txt` 等同登录凭证，**切勿外发**。

## 工作原理与取舍

- **引擎**：装配 yt-dlp 命令（`-f 30280/ba` 音频 / `bv*[height<=N]+ba/b` 视频），解析其 stdout 进度流（注意 yt-dlp 管道输出以 `\r` 分隔且跟随系统 ANSI 码页，本项目已处理）
- **去重真相在磁盘**：archive 文件与 yt-dlp 命令行共用同一格式，工具删库不丢历史
- **单进程 + 200ms 请求间隔**：B 站 412 风控由请求频率触发；且两个 yt-dlp 进程并发追加写同一 archive 文件存在覆盖竞态（实测复现过），故全局串行
- **不做的事**：不自动读浏览器 cookie（各通道实测均被系统级保护阻断）、不下 1080P 之外的会员专属规格、不做视频以外的站点承诺

## 技术架构

```
Vue 3 UI (WebView2)
   │ Tauri IPC（命令 + 事件流）
Rust 核心
  bili    → api.bilibili.com（view/pagelist/弹幕/nav）
  engine  → yt-dlp / ffmpeg 子进程装配与输出解析
  store   → SQLite 持久化（rusqlite bundled，WAL；album/track/track_file/download_task/settings 五表）
  queue   → track×kind DB 调度器（状态机 + 后置步骤 + 启动续队）
   │
D:\Music\<专辑>\NNN-曲名.m4a|mp4 + archive*.txt + %APPDATA% 下 bilimd.db
```

模块依赖单向：`commands → {bili, engine, queue} → store`。

## 开发

```bash
cd src-tauri && cargo test    # 131 个测试（参数装配/输出解析/队列状态机/SQLite 存储/cookies与弹幕协议解码/ASS 生成等）
pnpm build                    # vue-tsc 类型检查 + 前端构建
```

设计规范与验收记录见 `docs/superpowers/`（spec → plan → acceptance 全链路文档）。

## FAQ

**Q：进度条为什么跑了两次？**
视频是 DASH 双轨，先下视频轨再下音频轨，各计一次进度；队列会显示当前阶段。

**Q：明明选了 1080P 还是 480P？**
未配置 cookies 时匿名上限约 480P，属平台限制，工具会自动降档不报错。

**Q：重跑一个已下过的分P没反应？**
archive 命中直接跳过（显示 已下载），这是去重设计；想换档位重下需删对应 archive 行与文件。

**Q：弹幕怎么在 PotPlayer 里显示？**
勾选「下载弹幕」+「导出 ASS」后，同目录会生成与视频同名的 `.ass`，PotPlayer 自动加载即飘弹幕；`.xml` 是通用存档格式（弹弹play 等可用）。若需单独转换，仓库内 `bili/ass.rs` 的映射规则可参考。

**Q：提示 412 / 被风控？**
提高 cookies 质量或稍候重试；工具已内置串行限速与自动重试。

## 免责声明

本项目仅供个人学习与备份自己有权访问的内容使用。请遵守 B 站用户协议与著作权法规，勿将下载内容用于传播、商用。大会员专属内容不在本工具支持范围。

## 许可

- 本项目代码：MIT
- yt-dlp：Unlicense（公共域）
- ffmpeg（gyan.dev essentials 构建）：GPL v3
- rusqlite：MIT / SQLite：公共领域

## 路线图

- **M2**（已完成，v0.2.0）：SQLite 持久化、track 级任务与重试、重启续队、断点续传、弹幕/ASS
- **M3**（进行中）：媒体库完整版（搜索/筛选/批量操作）、音频标签写入（title/artist/album/track/年份/封面，lofty）
- **M4**：收藏夹/UP主/合集多来源入口、安装包随包携带引擎
