<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { open } from '@tauri-apps/plugin-dialog';
import {
	cancelTask,
	checkLogin,
	enqueue,
	formatSpeed,
	getSettings,
	listAlbums,
	listPages,
	listTasks,
	listTracks,
	onProgress,
	onQueueChanged,
	onResolution,
	probeResolutions,
	probeSource,
	retryFailed,
	setSettings,
	type AlbumView,
	type DownloadPhase,
	type PageInfo,
	type ProbeResult,
	type TaskState,
	type TaskView,
	type TrackFileView,
	type TrackView,
} from './api';

const url = ref('');
const albumTitle = ref('');
const outRoot = ref('D:\\Music');
const convertMp3 = ref(false);
/** false=音频（m4a），true=视频（DASH 合并 mp4） */
const video = ref(false);
/** 视频分辨率上限：null=自动（不限制档），仅视频模式生效 */
const videoHeight = ref<number | null>(null);
/** 下载弹幕开关：仅视频模式生效，产物 XML 放在媒体文件旁 */
const danmaku = ref(false);
/** 导出 ASS 开关：弹幕勾选时生效，默认开启，与 XML 同名同目录另存 .ass */
const danmakuAss = ref(true);
/** 已配置的 cookies.txt 绝对路径；null 表示未选择（匿名） */
const cookiePath = ref<string | null>(null);
/** 登录态检测流程：idle=未检测（无 cookies 文件），checking=请求中 */
const loginState = ref<'idle' | 'checking' | 'logged' | 'anon' | 'error'>('idle');
const loginUname = ref<string | null>(null);
const pageKeyword = ref('');
const probing = ref(false);
const probeError = ref('');
const pages = ref<PageInfo[]>([]);
const checked = ref<Set<number>>(new Set());
const probedBvid = ref('');
const tasks = ref<TaskView[]>([]);
/** 专辑键(bvid:page) → 最近一次进度百分比，仅下载中当前页展示用；按专辑隔离避免不同 bvid 同页码互相覆盖 */
const pageProgress = ref<Map<string, number>>(new Map());
/** 任务 id → 当前正在下载的分P页码（来自进度事件的 page 字段） */
const downloadingPage = ref<Map<number, number>>(new Map());
/** 视频+页码 → 产物实际视频高度（px），来自分辨率事件与任务快照合并；按视频隔离避免不同 bvid 同页码互相覆盖 */
const heightMap = ref<Map<string, number>>(new Map());
/** 已发起过按需分辨率探测的跳过任务 id，防止每次刷新重复探测 */
const probedTaskIds = new Set<number>();
/** 顶层视图：download=下载工作台，library=媒体库 */
const currentView = ref<'download' | 'library'>('download');
const albums = ref<AlbumView[]>([]);
const selectedAlbumId = ref<number | null>(null);
const libraryTracks = ref<TrackView[]>([]);
const libraryLoading = ref(false);
const libError = ref('');
const libKeyword = ref('');
/** 库中曲目行恢复结果：页码 → track（含音/视频文件状态），重启后分P行状态的兜底数据源 */
const trackByPage = ref<Map<number, TrackView>>(new Map());
let unsubs: (() => void)[] = [];

/** 任务状态徽标文案；cancelled 与 skipped 分列，取消不再显示成「已下载」 */
const stateText: Record<TaskState, string> = {
	pending: '等待',
	downloading: '下载中',
	done: '已完成',
	failed: '失败',
	skipped: '已跳过',
	cancelled: '已取消',
};

/**
 * 分辨率映射的复合键：同一页码在不同视频下高度不同，只用页码会互相覆盖。
 *
 * @param bvid 视频 BV 号
 * @param page 分P页码
 * @return heightMap 使用的键字符串
 * @author mkc
 * @date 2026-12-27 14:13:24
 */
function hkey(bvid: string, page: number): string {
	return `${bvid}:${page}`;
}

/**
 * 分P行内状态：先按当前模式取库中曲目文件态做持久兜底（重启后不丢），
 * 再用当前模式的任务行覆盖；list_tasks 为 id 倒序，反序遍历使最新一条任务的状态胜出。
 * 下载中任务按页码数值比较推导：活跃页之前的页已下完归为已完成，之后仍为等待；
 * 单页任务收不到分P进度事件时回退把该唯一页视为活跃页，百分比取任务整体进度。
 *
 * @return 页码 → { 行底色类, 右侧状态文案 }；无任何数据覆盖的页码不在表内
 * @author mkc
 * @date 2026-12-27 12:36:35
 * @update mkc
 * @updateDate 2026-12-27 12:43:09
 * @update mkc
 * @updateDate 2026-12-27 14:11:22
 * @update mkc
 * @updateDate 2026-12-27 14:13:24
 * @update mkc
 * @updateDate 2026-12-27 16:43:56
 * @update mkc
 * @updateDate 2026-12-27 17:06:28
 */
const pageStatus = computed(() => {
	const m = new Map<number, { cls: string; text: string }>();
	/** 已完成类状态附带实际分辨率后缀，如「已完成 · 720P」；未探到高度则不加 */
	const withRes = (text: string, p: number) => {
		const h = heightMap.value.get(hkey(probedBvid.value, p));
		return h != null ? `${text} · ${h}P` : text;
	};
	const isVideo = video.value;
	// 持久兜底：库中该模式的终态文件行（pending 交给任务流表达，避免盖掉下载中进度）
	for (const [p, t] of trackByPage.value) {
		const f = isVideo ? t.video : t.audio;
		if (!f) {
			continue;
		}
		if (f.state === 'done') {
			m.set(p, { cls: 'st-done', text: withRes('已完成', p) });
		} else if (f.state === 'failed') {
			m.set(p, { cls: 'st-failed', text: '失败' });
		} else if (f.state === 'skipped') {
			m.set(p, { cls: 'st-skip', text: withRes('已下载', p) });
		}
	}
	// 任务流覆盖：仅当前专辑当前模式的任务行参与（历史含其他专辑同页码任务，不按 bvid 过滤会互相串页），反序遍历使新行盖旧行
	for (let i = tasks.value.length - 1; i >= 0; i--) {
		const t = tasks.value[i];
		if (t.bvid !== probedBvid.value) {
			continue;
		}
		if ((t.kind === 'video') !== isVideo) {
			continue;
		}
		let active = downloadingPage.value.get(t.id);
		// 单P任务 yt-dlp 不发 "Downloading item" 事件，活跃页未知时回退为该唯一页
		const singleFallback = active == null && t.state === 'downloading' && t.pages.length === 1;
		if (singleFallback) {
			active = t.pages[0];
		}
		// 行状态按页码数值比较得出，与数组存储顺序无关
		for (const p of t.pages) {
			if (t.state === 'downloading') {
				if (active != null && p < active) {
					m.set(p, { cls: 'st-done', text: withRes('已完成', p) });
				} else if (p === active) {
					const pct = singleFallback ? t.percent : pageProgress.value.get(hkey(t.bvid, p));
					m.set(p, { cls: 'st-downloading', text: pct != null ? `下载中 ${pct.toFixed(0)}%` : '下载中' });
				} else {
					m.set(p, { cls: 'st-queued', text: '等待' });
				}
			} else if (t.state === 'pending') {
				m.set(p, { cls: 'st-queued', text: '等待' });
			} else if (t.state === 'done') {
				m.set(p, { cls: 'st-done', text: withRes('已完成', p) });
			} else if (t.state === 'failed') {
				m.set(p, { cls: 'st-failed', text: '失败' });
			} else if (t.state === 'skipped') {
				m.set(p, { cls: 'st-skip', text: withRes('已下载', p) });
			} else {
				m.set(p, { cls: 'st-cancel', text: '已取消' });
			}
		}
	}
	return m;
});

/**
 * 分P检索结果：对分P标题做大小写不敏感的子串匹配，也匹配页码字符串；
 * 关键词为空返回全量。仅影响展示，勾选状态仍记在完整 pages 上。
 *
 * @return 当前应渲染的分P列表；无命中时为空数组
 * @author mkc
 * @date 2026-12-27 15:10:24
 */
const filteredPages = computed(() => {
	const kw = pageKeyword.value.trim().toLowerCase();
	if (!kw) {
		return pages.value;
	}
	return pages.value.filter((p) => p.part.toLowerCase().includes(kw) || String(p.page).includes(kw));
});

/**
 * 全选复选框勾选态：有分P且全部分P均已勾选。
 *
 * @author mkc
 * @date 2026-12-27 12:28:02
 */
const allChecked = computed(() => pages.value.length > 0 && checked.value.size === pages.value.length);

async function refresh() {
	tasks.value = await listTasks();
	// 分辨率映射重建保留现有条目：按需探测结果不在后端快照里，直接重建会丢失；快照条目后写覆盖，以下载回填为准
	const hm = new Map<string, number>(heightMap.value);
	for (const t of tasks.value) {
		for (const [p, h] of t.pageHeights) {
			hm.set(hkey(t.bvid, p), h);
		}
	}
	heightMap.value = hm;
	// 已跳过且无分辨率数据的视频任务：按需探测一次补显，探测失败的静默忽略
	for (const t of tasks.value) {
		if (t.state === 'skipped' && t.video && t.pageHeights.length === 0 && !probedTaskIds.has(t.id)) {
			probedTaskIds.add(t.id);
			probeResolutions(t.bvid, t.outDir, t.pages)
				.then((pairs) => {
					t.pageHeights = pairs;
					for (const [p, h] of pairs) {
						heightMap.value.set(hkey(t.bvid, p), h);
					}
				})
				.catch(() => {});
		}
	}
	// 任务离开下载中（完成/失败/取消或已删除）时清掉活跃页与页级进度记录，避免状态推导用到过期页码
	const stillDownloading = new Set<string>();
	for (const t of tasks.value) {
		if (t.state === 'downloading') {
			for (const p of t.pages) {
				stillDownloading.add(hkey(t.bvid, p));
			}
		}
	}
	for (const id of downloadingPage.value.keys()) {
		const t = tasks.value.find((x) => x.id === id);
		if (!t || t.state !== 'downloading') {
			downloadingPage.value.delete(id);
		}
	}
	for (const key of pageProgress.value.keys()) {
		if (!stillDownloading.has(key)) {
			pageProgress.value.delete(key);
		}
	}
	await hydrateTracks();
	if (currentView.value === 'library') {
		await loadAlbums();
		if (selectedAlbumId.value != null) {
			await loadLibraryTracks();
		}
	}
}

/**
 * 用库中曲目行恢复当前专辑的分P持久状态：probedBvid 命中已建档专辑时拉 list_tracks，
 * 同时把视频行的持久档位并入 heightMap；未建档或接口失败按空表处理（展示退回任务流）。
 *
 * @return 无返回值；结果写入 trackByPage / heightMap
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
async function hydrateTracks() {
	const bvid = probedBvid.value;
	if (!bvid) {
		trackByPage.value = new Map();
		return;
	}
	try {
		const albumList = await listAlbums();
		const album = albumList.find((a) => a.bvid === bvid);
		if (!album) {
			trackByPage.value = new Map();
			return;
		}
		const list = await listTracks(album.id);
		const next = new Map<number, TrackView>();
		const hm = new Map<string, number>(heightMap.value);
		for (const t of list) {
			next.set(t.page, t);
			if (t.video?.height != null) {
				hm.set(hkey(bvid, t.page), t.video.height);
			}
		}
		trackByPage.value = next;
		heightMap.value = hm;
	} catch {
		trackByPage.value = new Map();
	}
}

/**
 * 切换顶层视图；进入媒体库时拉取专辑列表并默认选中首个（已有选中则刷新曲目表）。
 *
 * @param v 目标视图：download / library
 * @return 无返回值；数据经 albums / libraryTracks 呈现
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
async function switchView(v: 'download' | 'library') {
	if (currentView.value === v) {
		return;
	}
	currentView.value = v;
	if (v === 'library') {
		await loadAlbums();
		if (selectedAlbumId.value == null && albums.value.length > 0) {
			await selectAlbum(albums.value[0].id);
		} else if (selectedAlbumId.value != null) {
			await loadLibraryTracks();
		}
	}
}

/**
 * 拉取媒体库专辑列表；失败写入 libError，不抛出（库视图独立报错区）。
 *
 * @return 无返回值
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
async function loadAlbums() {
	try {
		albums.value = await listAlbums();
	} catch (e) {
		libError.value = String(e);
	}
}

/**
 * 选中专辑并加载其曲目表。
 *
 * @param albumId 专辑 id
 * @return 无返回值
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
async function selectAlbum(albumId: number) {
	selectedAlbumId.value = albumId;
	await loadLibraryTracks();
}

/**
 * 加载当前选中专辑的曲目表（后端全量返回，关键字过滤在前端做）。
 *
 * @return 无返回值
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
async function loadLibraryTracks() {
	if (selectedAlbumId.value == null) {
		libraryTracks.value = [];
		return;
	}
	libraryLoading.value = true;
	try {
		libraryTracks.value = await listTracks(selectedAlbumId.value);
		libError.value = '';
	} catch (e) {
		libError.value = String(e);
		libraryTracks.value = [];
	} finally {
		libraryLoading.value = false;
	}
}

/**
 * 重试当前专辑全部失败曲目文件：后端逐行重建 queued 任务，前端刷新曲目表与任务队列。
 *
 * @return 无返回值
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
async function retryAlbumFailed() {
	if (selectedAlbumId.value == null) {
		return;
	}
	try {
		await retryFailed(selectedAlbumId.value);
		await loadLibraryTracks();
		await refresh();
	} catch (e) {
		libError.value = String(e);
	}
}

/**
 * 媒体库曲目表关键字过滤：分段名小写包含或页码字符串包含，与后端过滤口径一致。
 *
 * @return 当前应渲染的曲目列表
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
const filteredLibraryTracks = computed(() => {
	const kw = libKeyword.value.trim().toLowerCase();
	if (!kw) {
		return libraryTracks.value;
	}
	return libraryTracks.value.filter((t) => t.part.toLowerCase().includes(kw) || String(t.page).includes(kw));
});

/**
 * 媒体库文件状态单元格：未建档显示「-」，失败附带原始报错作悬浮提示。
 *
 * @param f 该模式的文件状态行；未建档为 null
 * @return { 色标类, 文案, 悬浮提示 }
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
function trackFileCell(f: TrackFileView | null): { cls: string; text: string; title: string } {
	if (!f) {
		return { cls: 'f-none', text: '-', title: '' };
	}
	if (f.state === 'done') {
		return { cls: 'f-done', text: '已完成', title: '' };
	}
	if (f.state === 'failed') {
		return { cls: 'f-failed', text: '失败', title: f.error ?? '' };
	}
	if (f.state === 'skipped') {
		return { cls: 'f-skip', text: '已下载', title: f.filePath ?? '' };
	}
	return { cls: 'f-pending', text: '等待', title: '' };
}

async function probe() {
	if (probing.value || !url.value.trim()) {
		return;
	}
	probing.value = true;
	probeError.value = '';
	pages.value = [];
	probedBvid.value = '';
	checked.value = new Set();
	pageKeyword.value = '';
	try {
		const res: ProbeResult = await probeSource(url.value.trim());
		albumTitle.value = res.title;
		probedBvid.value = res.id;
		pages.value = await listPages(res.id);
		checked.value = new Set(pages.value.map((p) => p.page));
		await hydrateTracks();
	} catch (e) {
		probeError.value = String(e);
	} finally {
		probing.value = false;
	}
}

async function start() {
	if (!albumTitle.value || !probedBvid.value || checked.value.size === 0) {
		return;
	}
	const dir = `${outRoot.value.replace(/\\+$/, '')}\\${sanitize(albumTitle.value)}`;
	try {
		await enqueue(
			probedBvid.value,
			albumTitle.value,
			dir,
			[...checked.value],
			video.value ? 'video' : 'audio',
			convertMp3.value && !video.value,
			video.value && danmaku.value,
			video.value && danmaku.value && danmakuAss.value,
			video.value ? videoHeight.value : null,
		);
		await refresh();
	} catch (e) {
		probeError.value = String(e);
	}
}

/**
 * 切换音频/视频下载模式：切回音频时清空视频专属选项（分辨率、弹幕），
 * 防止隐藏的勾选状态被带进后续音频任务。
 *
 * @param v true=视频（mp4），false=音频（m4a）
 * @author mkc
 * @date 2026-12-27 13:56:00
 */
function switchMode(v: boolean) {
	video.value = v;
	if (!v) {
		videoHeight.value = null;
		danmaku.value = false;
		danmakuAss.value = true;
	}
}

/**
 * 打开系统目录选择器更新输出根目录；选择器报错时写入 probeError 展示。
 *
 * @return 无返回值；取消选择时保持当前目录不变
 * @author mkc
 * @date 2026-12-27 12:28:02
 */
async function pickDir() {
	try {
		const dir = await open({ directory: true });
		if (dir) {
			outRoot.value = dir;
		}
	} catch (e) {
		probeError.value = String(e);
	}
}

/**
 * 用设置里的 cookies 文件调后端检测 B 站登录态，结果写入徽标状态。
 * 检测失败（文件丢失 / 接口错误）置为 error，徽标显示「读取失败」。
 *
 * @return 无返回值；结果经 loginState / loginUname 呈现
 * @author mkc
 * @date 2026-12-27 16:05:00
 */
async function refreshLogin() {
	loginState.value = 'checking';
	try {
		const res = await checkLogin();
		loginUname.value = res.uname;
		loginState.value = res.isLogin ? 'logged' : 'anon';
	} catch {
		loginUname.value = null;
		loginState.value = 'error';
	}
}

/**
 * 打开文件选择器挑 cookies.txt，选中后持久化到设置并立即检测登录态；取消选择保持原状。
 *
 * @return 无返回值；选择器报错时写入 probeError 展示
 * @author mkc
 * @date 2026-12-27 16:05:00
 */
async function pickCookies() {
	try {
		const path = await open({ multiple: false, filters: [{ name: 'cookies.txt', extensions: ['txt'] }] });
		if (typeof path === 'string' && path) {
			await setSettings(path);
			cookiePath.value = path;
			await refreshLogin();
		}
	} catch (e) {
		probeError.value = String(e);
	}
}

function sanitize(name: string): string {
	return name.replace(/[<>:"/\\|?*]/g, '_').replace(/[. ]+$/, '');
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

/**
 * 全选开关：已全选则清空，否则勾选全部分P；整体赋新 Set 保持响应式惯例。
 *
 * @author mkc
 * @date 2026-12-27 11:44:32
 */
function toggleAll() {
	if (checked.value.size === pages.value.length) {
		checked.value = new Set();
	} else {
		checked.value = new Set(pages.value.map((p) => p.page));
	}
}

/** 下载阶段的界面文案：双轨两遍进度靠阶段前缀区分，避免误读为进度回退 */
const phaseLabel: Record<DownloadPhase, string> = { video: '视频轨', audio: '音频轨', merge: '合并中' };

/**
 * 任务队列行速率列文案：视频模式带阶段时显示「阶段 百分比 · 速率」，
 * 音频模式与后置步骤维持原有仅速率展示。
 *
 * @param t 队列任务
 * @return 该行的速率列文本；非下载中为空串
 * @author mkc
 * @date 2026-12-27 14:37:46
 */
function queueCellText(t: TaskView): string {
	if (t.state !== 'downloading') {
		return '';
	}
	if (t.video && t.phase) {
		return `${phaseLabel[t.phase]} ${t.percent.toFixed(0)}% · ${formatSpeed(t.speedBps)}`;
	}
	return formatSpeed(t.speedBps);
}

onMounted(async () => {
	const u1 = await onProgress((p) => {
		const t = tasks.value.find((x) => x.id === p.taskId);
		if (!t) {
			return;
		}
		t.percent = p.percent;
		t.speedBps = p.speedBps;
		t.phase = p.phase;
		// 进度按任务行解析 bvid 后再入表：事件只带 taskId，未解析到任务时丢弃等下次 refresh
		if (p.page != null) {
			downloadingPage.value.set(p.taskId, p.page);
			pageProgress.value.set(hkey(t.bvid, p.page), p.percent);
		}
	});
	const u2 = await onQueueChanged(() => refresh());
	const u3 = await onResolution((p) => {
		// 事件只带 taskId：先在当前任务列表解析出 bvid 再合并；任务不在列表时不合并，等下次 refresh 从快照重建
		const t = tasks.value.find((x) => x.id === p.taskId);
		if (!t) {
			return;
		}
		for (const [page, h] of p.pageHeights) {
			heightMap.value.set(hkey(t.bvid, page), h);
		}
		t.pageHeights = p.pageHeights;
	});
	unsubs = [u1, u2, u3];
	await refresh();
	try {
		const s = await getSettings();
		cookiePath.value = s.cookiePath;
		if (s.cookiePath) {
			await refreshLogin();
		}
	} catch {
		// 设置读取失败不阻塞主流程，cookies 区保持未选择展示
	}
});

onBeforeUnmount(() => {
	unsubs.forEach((f) => f());
});
</script>

<template>
	<div class="app">
		<section class="panel top-bar">
			<h2 class="section-title">bilimd</h2>
			<div class="seg" role="group" aria-label="顶层视图">
				<button class="seg-btn" :class="{ active: currentView === 'download' }" @click="switchView('download')">下载</button>
				<button class="seg-btn" :class="{ active: currentView === 'library' }" @click="switchView('library')">媒体库</button>
			</div>
		</section>

		<template v-if="currentView === 'download'">
			<section class="panel import-bar">
				<div class="import-row">
					<h2 class="section-title">导入</h2>
					<input v-model="url" class="grow" placeholder="粘贴 B 站视频链接" @keyup.enter="probe" />
					<button class="btn-primary" :disabled="probing || !url" @click="probe">{{ probing ? '解析中…' : '解析' }}</button>
				</div>
				<div class="import-row">
					<input v-model="outRoot" class="out-dir" placeholder="输出根目录" />
					<button class="btn-ghost" @click="pickDir">浏览…</button>
					<label class="mp3" :title="video ? '视频模式产物为 mp4，无需转码' : undefined">
						<input v-model="convertMp3" type="checkbox" :disabled="video" />
						<span>转 mp3</span>
					</label>
					<select v-if="video" v-model="videoHeight" class="res-select" title="限制视频分辨率上限；登录态不足时自动回退可用最高档">
						<option :value="null">自动</option>
						<option :value="1080">1080P</option>
						<option :value="720">720P</option>
						<option :value="480">480P</option>
					</select>
					<label v-if="video" class="mp3" title="按分P抓取弹幕，存为 XML 放在媒体文件旁">
						<input v-model="danmaku" type="checkbox" />
						<span>下载弹幕</span>
					</label>
					<label v-if="video && danmaku" class="mp3" title="XML 之外另存同名 ASS，PotPlayer 等播放器自动加载">
						<input v-model="danmakuAss" type="checkbox" />
						<span>导出 ASS</span>
					</label>
					<div class="seg" role="group" aria-label="下载模式">
						<button class="seg-btn" :class="{ active: !video }" @click="switchMode(false)">音频</button>
						<button class="seg-btn" :class="{ active: video }" @click="switchMode(true)">视频</button>
					</div>
				</div>
				<div class="import-row">
					<span class="ck-label">cookies</span>
					<span class="ck-path" :title="cookiePath ?? ''">{{ cookiePath ?? '未选择（匿名下载）' }}</span>
					<button class="btn-ghost" @click="pickCookies">选择…</button>
					<button class="btn-ghost" :disabled="!cookiePath || loginState === 'checking'" @click="refreshLogin">检查登录</button>
					<span v-if="loginState === 'checking'" class="login-badge">检测中…</span>
					<span v-else-if="loginState === 'logged'" class="login-badge ok">已登录: {{ loginUname }}</span>
					<span v-else-if="loginState === 'anon'" class="login-badge">未登录</span>
					<span v-else-if="loginState === 'error'" class="login-badge fail">读取失败</span>
				</div>
				<p v-if="probeError" class="err">{{ probeError }}</p>
			</section>

			<section class="panel pages-panel">
				<div class="pages-head">
					<label class="select-all">
						<input type="checkbox" :checked="allChecked" :disabled="pages.length === 0" @change="toggleAll" />
					</label>
					<h2 class="section-title">分P<span class="badge">{{ pageKeyword ? filteredPages.length + '/' + pages.length : pages.length }}</span></h2>
					<input v-model="pageKeyword" class="search" placeholder="搜索分P名 / 页码" :disabled="pages.length === 0" />
					<button class="btn-primary" :disabled="checked.size === 0 || !probedBvid" @click="start">下载 {{ checked.size }} {{ video ? '个' : '首' }}</button>
				</div>
				<ul class="pages">
					<li v-for="p in filteredPages" :key="p.page">
						<label :class="pageStatus.get(p.page)?.cls">
							<input type="checkbox" :checked="checked.has(p.page)" @change="toggle(p.page)" />
							<span class="no">{{ p.page }}</span>
							<span class="part">{{ p.part }}</span>
							<span class="pstat">{{ pageStatus.get(p.page)?.text ?? '' }}</span>
						</label>
					</li>
					<li v-if="pages.length > 0 && filteredPages.length === 0" class="empty">无匹配分P</li>
				</ul>
			</section>

			<section class="panel queue-panel">
				<h2 class="section-title">任务队列<span class="badge">{{ tasks.length }}</span></h2>
				<ul class="tasks">
					<li v-for="t in tasks" :key="t.id" :class="{ dim: t.state !== 'pending' && t.state !== 'downloading' }">
						<span class="state" :data-state="t.state">{{ stateText[t.state] }}</span>
						<span class="kind-tag">{{ t.kind === 'video' ? '视频' : '音频' }}</span>
						<span class="name" :title="t.albumTitle">{{ t.albumTitle }} · P{{ t.pages[0] }}</span>
						<span class="bar"><i :style="{ width: Math.min(t.percent, 100) + '%' }" /></span>
						<span class="speed">{{ queueCellText(t) }}</span>
						<button v-if="t.state === 'pending' || t.state === 'downloading'" class="btn-danger-text" @click="cancelTask(t.id).then(refresh)">
							取消
						</button>
						<span v-if="t.error" class="err" :title="t.error">{{ t.error }}</span>
					</li>
					<li v-if="tasks.length === 0" class="empty">暂无任务</li>
				</ul>
			</section>
		</template>

		<section v-else class="panel library-panel">
			<div class="lib-head">
				<h2 class="section-title">专辑<span class="badge">{{ albums.length }}</span></h2>
				<button class="btn-ghost" @click="loadAlbums">刷新</button>
				<p v-if="libError" class="err">{{ libError }}</p>
			</div>
			<div class="lib-body">
				<ul class="albums">
					<li v-for="a in albums" :key="a.id">
						<button class="album-btn" :class="{ active: a.id === selectedAlbumId }" @click="selectAlbum(a.id)">
							<span class="album-title" :title="a.bvid">{{ a.title }}</span>
							<span class="album-count">音 {{ a.audioDone }}/{{ a.audioTotal }} · 视 {{ a.videoDone }}/{{ a.videoTotal }}</span>
						</button>
					</li>
					<li v-if="albums.length === 0" class="empty">暂无专辑，先去下载一单</li>
				</ul>
				<div class="lib-tracks">
					<div class="lib-filter">
						<input v-model="libKeyword" class="search" placeholder="搜索曲名 / 页码" :disabled="libraryTracks.length === 0" />
						<span v-if="libraryLoading" class="login-badge">加载中…</span>
					</div>
					<table class="tracks-table">
						<thead>
							<tr>
								<th class="c-page">页码</th>
								<th>曲名</th>
								<th class="c-state">音频态</th>
								<th class="c-state">视频态</th>
								<th class="c-res">档位</th>
								<th class="c-act"></th>
							</tr>
						</thead>
						<tbody>
							<tr v-for="t in filteredLibraryTracks" :key="t.id">
								<td class="c-page">{{ t.page }}</td>
								<td class="c-part" :title="t.part">{{ t.part }}</td>
								<td><span :class="trackFileCell(t.audio).cls" :title="trackFileCell(t.audio).title">{{ trackFileCell(t.audio).text }}</span></td>
								<td><span :class="trackFileCell(t.video).cls" :title="trackFileCell(t.video).title">{{ trackFileCell(t.video).text }}</span></td>
								<td class="c-res">{{ t.video?.height != null ? t.video.height + 'P' : '-' }}</td>
								<td class="c-act">
									<button v-if="t.audio?.state === 'failed' || t.video?.state === 'failed'" class="btn-danger-text" @click="retryAlbumFailed">
										重试
									</button>
								</td>
							</tr>
							<tr v-if="selectedAlbumId == null || (libraryTracks.length > 0 && filteredLibraryTracks.length === 0)">
								<td colspan="6" class="empty">{{ selectedAlbumId == null ? '选择左侧专辑查看曲目' : '无匹配曲目' }}</td>
							</tr>
							<tr v-if="selectedAlbumId != null && !libraryLoading && libraryTracks.length === 0">
								<td colspan="6" class="empty">该专辑暂无曲目</td>
							</tr>
						</tbody>
					</table>
				</div>
			</div>
		</section>
	</div>
</template>

<style>
:root {
	--primary: #27bd51;
	--primary-hover: #20a345;
	--primary-active: #1c8f3c;
	--danger: #d64541;
	--text: #22262b;
	--muted: #7a828c;
	--border: #d9dde3;
	--bg: #f4f5f7;
	--card: #ffffff;
	--radius: 8px;
	--shadow-sm: 0 1px 2px rgb(16 24 40 / 6%);
}

body {
	margin: 0;
	background: var(--bg);
	color: var(--text);
	font-family: system-ui, 'Segoe UI', 'Microsoft YaHei', sans-serif;
	font-size: 13px;
}
</style>

<style scoped>
.app {
	display: flex;
	flex-direction: column;
	gap: 10px;
	padding: 12px;
	height: 100vh;
	box-sizing: border-box;
}
.panel {
	background: var(--card);
	border: 1px solid var(--border);
	border-radius: var(--radius);
	box-shadow: var(--shadow-sm);
	padding: 10px 12px;
}
.section-title {
	margin: 0;
	font-size: 13px;
	font-weight: 600;
	display: inline-flex;
	align-items: center;
	gap: 6px;
	white-space: nowrap;
}
.badge {
	font-size: 11px;
	font-weight: 400;
	color: var(--muted);
	background: var(--bg);
	border: 1px solid var(--border);
	border-radius: 10px;
	padding: 0 7px;
	line-height: 16px;
}
button {
	font: inherit;
	padding: 6px 14px;
	border-radius: var(--radius);
	cursor: pointer;
	transition: background-color 0.15s, border-color 0.15s, color 0.15s;
	white-space: nowrap;
}
button:active:not(:disabled) {
	transform: translateY(1px);
}
button:disabled {
	opacity: 0.5;
	cursor: not-allowed;
}
.btn-primary {
	border: 1px solid var(--primary);
	background: var(--primary);
	color: #fff;
}
.btn-primary:hover:not(:disabled) {
	background: var(--primary-hover);
	border-color: var(--primary-hover);
}
.btn-primary:active:not(:disabled) {
	background: var(--primary-active);
}
.btn-ghost {
	border: 1px solid var(--border);
	background: transparent;
	color: var(--text);
}
.btn-ghost:hover:not(:disabled) {
	border-color: var(--primary);
	color: var(--primary-hover);
	background: rgb(39 189 81 / 6%);
}
.btn-danger-text {
	border: none;
	background: transparent;
	color: var(--danger);
	padding: 6px 8px;
	flex: 0 0 auto;
}
.btn-danger-text:hover:not(:disabled) {
	background: rgb(214 69 65 / 8%);
}
input:not([type='checkbox']) {
	font: inherit;
	height: 30px;
	box-sizing: border-box;
	padding: 0 10px;
	border: 1px solid var(--border);
	border-radius: var(--radius);
	background: var(--card);
	color: var(--text);
	transition: border-color 0.15s, box-shadow 0.15s;
}
input:not([type='checkbox']):focus {
	outline: none;
	border-color: var(--primary);
	box-shadow: 0 0 0 2px rgb(39 189 81 / 18%);
}
input[type='checkbox'] {
	accent-color: var(--primary);
	margin: 0;
}
/* 分辨率下拉：与输入框同款边框与焦点环 */
.res-select {
	font: inherit;
	flex: 0 0 auto;
	height: 30px;
	box-sizing: border-box;
	padding: 0 6px;
	border: 1px solid var(--border);
	border-radius: var(--radius);
	background: var(--card);
	color: var(--text);
	cursor: pointer;
	transition: border-color 0.15s, box-shadow 0.15s;
}
.res-select:focus {
	outline: none;
	border-color: var(--primary);
	box-shadow: 0 0 0 2px rgb(39 189 81 / 18%);
}

/* 上：顶层视图切换条 */
.top-bar {
	display: flex;
	align-items: center;
	justify-content: space-between;
	gap: 8px;
	padding: 8px 12px;
}

/* 上：导入条 */
.import-bar .import-row + .import-row {
	margin-top: 8px;
}
.import-row {
	display: flex;
	align-items: center;
	gap: 8px;
}
.import-row .grow {
	flex: 1;
	min-width: 200px;
}
.import-row .out-dir {
	flex: 1;
	min-width: 200px;
}
.mp3 {
	display: inline-flex;
	align-items: center;
	gap: 5px;
	color: var(--muted);
	cursor: pointer;
	white-space: nowrap;
}
.mp3:has(input:disabled) {
	cursor: not-allowed;
	opacity: 0.5;
}
/* 模式分段控件：选中实心 primary，未选 ghost */
.seg {
	display: inline-flex;
	flex: 0 0 auto;
	border: 1px solid var(--border);
	border-radius: var(--radius);
	overflow: hidden;
}
.seg-btn {
	border: none;
	border-radius: 0;
	background: transparent;
	color: var(--muted);
	padding: 5px 12px;
}
.seg-btn + .seg-btn {
	border-left: 1px solid var(--border);
}
.seg-btn:hover:not(.active) {
	color: var(--primary-hover);
	background: rgb(39 189 81 / 6%);
}
.seg-btn.active {
	background: var(--primary);
	color: #fff;
}
.ck-label {
	flex: 0 0 auto;
	color: var(--muted);
	white-space: nowrap;
}
.ck-path {
	flex: 1;
	min-width: 120px;
	overflow: hidden;
	text-overflow: ellipsis;
	white-space: nowrap;
	color: var(--muted);
}
/* 登录态徽标：默认灰（未登录/检测中），ok 绿，fail 红 */
.login-badge {
	flex: 0 0 auto;
	font-size: 11px;
	line-height: 16px;
	padding: 1px 8px;
	border-radius: 10px;
	border: 1px solid var(--border);
	background: var(--bg);
	color: var(--muted);
	white-space: nowrap;
}
.login-badge.ok {
	color: var(--primary);
	border-color: var(--primary);
	background: rgb(39 189 81 / 8%);
}
.login-badge.fail {
	color: var(--danger);
	border-color: var(--danger);
	background: rgb(214 69 65 / 8%);
}

/* 中：分P主区 */
.pages-panel {
	flex: 1;
	min-height: 0;
	display: flex;
	flex-direction: column;
}
.pages-head {
	display: flex;
	align-items: center;
	gap: 8px;
	margin-bottom: 6px;
}
.pages-head .search {
	width: 180px;
	margin-left: auto;
}
.select-all {
	display: inline-flex;
	align-items: center;
	cursor: pointer;
	white-space: nowrap;
	color: var(--text);
	user-select: none;
}
.select-all:has(input:disabled) {
	color: var(--muted);
	cursor: not-allowed;
}
.pages {
	list-style: none;
	margin: 0;
	padding: 0;
	flex: 1;
	min-height: 0;
	overflow: auto;
}
.pages li label {
	display: flex;
	align-items: center;
	gap: 8px;
	padding: 4px 6px;
	border-radius: 6px;
	cursor: pointer;
}
.pages li label:hover {
	background: var(--bg);
}
.no {
	width: 3em;
	color: var(--muted);
	text-align: right;
	flex-shrink: 0;
}
.part {
	flex: 1;
	min-width: 0;
	overflow: hidden;
	text-overflow: ellipsis;
	white-space: nowrap;
}
.pstat {
	flex: 0 0 auto;
	min-width: 6.5em;
	text-align: right;
	font-size: 11px;
	color: var(--muted);
	font-variant-numeric: tabular-nums;
	white-space: nowrap;
}
/* 行内状态底色：一律浅色，文字保持完全可读 */
.pages li label.st-downloading {
	background: rgba(39, 189, 81, 0.08);
}
.pages li label.st-done {
	background: rgba(39, 189, 81, 0.04);
}
.pages li label.st-failed {
	background: rgba(211, 51, 51, 0.06);
}
.pages li label.st-queued {
	background: rgba(122, 130, 140, 0.05);
}
.pages li label.st-skip {
	background: rgba(122, 130, 140, 0.07);
}
.pages li label.st-cancel {
	background: rgba(122, 130, 140, 0.05);
}
.pages li label.st-downloading .pstat {
	color: var(--primary-hover);
}
.pages li label.st-done .pstat,
.pages li label.st-skip .pstat {
	color: var(--primary);
}
.pages li label.st-failed .pstat {
	color: var(--danger);
}

/* 下：任务队列 */
.queue-panel .section-title {
	margin-bottom: 6px;
}
.tasks {
	list-style: none;
	margin: 0;
	padding: 0;
	max-height: 180px;
	overflow: auto;
}
.tasks li {
	display: flex;
	align-items: center;
	gap: 8px;
	padding: 4px 0;
	border-top: 1px solid var(--bg);
}
.tasks li:first-child {
	border-top: none;
}
.state {
	flex: 0 0 auto;
	min-width: 7.5em;
	font-size: 11px;
	text-transform: uppercase;
	color: var(--muted);
}
.state[data-state='done'] {
	color: var(--primary);
}
.state[data-state='failed'] {
	color: var(--danger);
}
.name {
	flex: 2 1 0;
	min-width: 0;
	overflow: hidden;
	text-overflow: ellipsis;
	white-space: nowrap;
}
.bar {
	flex: 1.5 1 0;
	min-width: 60px;
	height: 6px;
	background: var(--bg);
	border-radius: 3px;
	overflow: hidden;
}
.bar i {
	display: block;
	height: 100%;
	background: var(--primary);
	border-radius: 3px;
	transition: width 0.2s;
}
.speed {
	flex: 0 0 auto;
	min-width: 5em;
	font-size: 11px;
	color: var(--muted);
	text-align: right;
}
.err {
	color: var(--danger);
	margin: 4px 0 0;
	word-break: break-all;
}
.tasks .err {
	margin: 0;
	flex: 1 1 auto;
	min-width: 0;
	font-size: 11px;
	overflow: hidden;
	text-overflow: ellipsis;
	white-space: nowrap;
}
.empty {
	color: var(--muted);
	padding: 8px 6px;
}
/* 历史任务行淡化：仅活动行保持全亮 */
.tasks li.dim {
	opacity: 0.55;
}
.kind-tag {
	flex: 0 0 auto;
	font-size: 10px;
	line-height: 15px;
	padding: 0 6px;
	border-radius: 8px;
	border: 1px solid var(--border);
	background: var(--bg);
	color: var(--muted);
	white-space: nowrap;
}

/* 媒体库：左列专辑 + 右列曲目表 */
.library-panel {
	flex: 1;
	min-height: 0;
	display: flex;
	flex-direction: column;
}
.lib-head {
	display: flex;
	align-items: center;
	gap: 8px;
	margin-bottom: 6px;
}
.lib-head .err {
	margin: 0;
}
.lib-body {
	flex: 1;
	min-height: 0;
	display: flex;
	gap: 10px;
}
.albums {
	list-style: none;
	margin: 0;
	padding: 0;
	flex: 0 0 230px;
	overflow: auto;
	border-right: 1px solid var(--bg);
	padding-right: 8px;
}
.album-btn {
	display: flex;
	flex-direction: column;
	align-items: flex-start;
	gap: 2px;
	width: 100%;
	border: 1px solid transparent;
	border-radius: 6px;
	background: transparent;
	padding: 6px 8px;
	text-align: left;
}
.album-btn:hover {
	background: var(--bg);
}
.album-btn.active {
	border-color: var(--primary);
	background: rgb(39 189 81 / 6%);
}
.album-title {
	max-width: 100%;
	overflow: hidden;
	text-overflow: ellipsis;
	white-space: nowrap;
	color: var(--text);
}
.album-count {
	font-size: 11px;
	color: var(--muted);
	font-variant-numeric: tabular-nums;
}
.lib-tracks {
	flex: 1;
	min-width: 0;
	display: flex;
	flex-direction: column;
	overflow: auto;
}
.lib-filter {
	display: flex;
	align-items: center;
	gap: 8px;
	margin-bottom: 6px;
}
.lib-filter .search {
	width: 220px;
}
.tracks-table {
	border-collapse: collapse;
	width: 100%;
	table-layout: fixed;
}
.tracks-table th,
.tracks-table td {
	text-align: left;
	padding: 4px 8px;
	border-bottom: 1px solid var(--bg);
	overflow: hidden;
	text-overflow: ellipsis;
	white-space: nowrap;
}
.tracks-table th {
	font-weight: 600;
	color: var(--muted);
	font-size: 11px;
}
.tracks-table .c-page {
	width: 4em;
}
.tracks-table .c-state {
	width: 6em;
}
.tracks-table .c-res {
	width: 4.5em;
}
.tracks-table .c-act {
	width: 4.5em;
}
.tracks-table .c-part {
	width: auto;
}
.f-done {
	color: var(--primary);
}
.f-failed {
	color: var(--danger);
}
.f-skip {
	color: var(--primary);
}
.f-pending,
.f-none {
	color: var(--muted);
}
</style>
