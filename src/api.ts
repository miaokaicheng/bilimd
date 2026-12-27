import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface PageInfo {
	page: number;
	part: string;
	duration: number;
	cid: number;
}

export interface ProbeResult {
	kind: string;
	id: string;
	title: string;
	cover: string;
	items: { bvid: string; title: string; itemKind: string; pageCount: number }[];
}

export interface Settings {
	cookiePath: string | null;
}

export interface LoginStatus {
	isLogin: boolean;
	uname: string | null;
}

/** 下载阶段：视频（DASH）模式分视频轨/音频轨/合并三阶段，音频模式与后置步骤为 null */
export type DownloadPhase = 'video' | 'audio' | 'merge';

/** 任务视图状态：cancelled 为取消落点（在途取消或 queued 行取消） */
export type TaskState = 'pending' | 'downloading' | 'done' | 'failed' | 'skipped' | 'cancelled';

/** 下载模式字符串，与后端 track_file.kind 列同值 */
export type TrackKind = 'audio' | 'video';

export interface TaskView {
	id: number;
	trackId: number;
	kind: TrackKind;
	bvid: string;
	albumTitle: string;
	pages: number[];
	outDir: string;
	multiPart: boolean;
	convertMp3: boolean;
	video: boolean;
	height: number | null;
	danmaku: boolean;
	cookies: string | null;
	/** 页码→产物实际视频高度（px）的 (页码, 高度) 列表；音频任务恒为空 */
	pageHeights: [number, number][];
	state: TaskState;
	percent: number;
	speedBps: number | null;
	/** 当前下载阶段；音频模式与后置步骤为 null */
	phase: DownloadPhase | null;
	error: string | null;
}

/** 媒体库专辑行：audio/video 的 total 均为曲目数（未建档的模式行缺失按 0 done 计） */
export interface AlbumView {
	id: number;
	bvid: string;
	title: string;
	dir: string;
	pageCount: number;
	audioTotal: number;
	audioDone: number;
	videoTotal: number;
	videoDone: number;
}

/** 曲目文件状态行；height 仅视频已探测时有值 */
export interface TrackFileView {
	state: 'pending' | 'done' | 'failed' | 'skipped';
	filePath: string | null;
	error: string | null;
	height: number | null;
}

/** 媒体库曲目行：audio/video 两个文件状态，未建档的模式为 null */
export interface TrackView {
	id: number;
	page: number;
	part: string;
	cid: number;
	duration: number;
	audio: TrackFileView | null;
	video: TrackFileView | null;
}

export interface ResolutionPayload {
	taskId: number;
	pageHeights: [number, number][];
}

export interface ProgressPayload {
	taskId: number;
	trackId: number;
	kind: TrackKind;
	percent: number;
	speedBps: number | null;
	etaS: number | null;
	/** track 级任务恒单页，page 即本任务页码 */
	page: number;
	phase: DownloadPhase | null;
}

export function probeSource(url: string): Promise<ProbeResult> {
	return invoke<ProbeResult>('probe_source', { url });
}

export function listPages(bvid: string): Promise<PageInfo[]> {
	return invoke<PageInfo[]>('list_pages', { bvid });
}

/**
 * 勾选分P入队（track 级，一页一条任务）。后端按 kind 做选项守卫（视频不转 mp3、音频不抓弹幕）。
 *
 * @param bvid       视频 BV 号
 * @param albumTitle 专辑名
 * @param outDir     专辑目录绝对路径
 * @param pages      勾选页码（至少一个）
 * @param kind       下载模式："audio" / "video"
 * @param convertMp3 下载成功后是否转码 mp3，默认 false
 * @param danmaku    是否抓弹幕（仅视频生效），默认 false
 * @param danmakuAss 弹幕 XML 之外是否另存同名 ASS（弹幕未开时后端强制按 false），默认 false
 * @param height     视频画质上限（高度 px），null 为自动
 * @return 新任务 id 列表与对应曲目 id 列表（顺序一致）
 * @author mkc
 * @date 2026-12-27 16:43:56
 * @update mkc
 * @updateDate 2026-12-27 19:12:00
 */
export function enqueue(
	bvid: string,
	albumTitle: string,
	outDir: string,
	pages: number[],
	kind: TrackKind,
	convertMp3: boolean = false,
	danmaku: boolean = false,
	danmakuAss: boolean = false,
	height: number | null = null,
): Promise<{ taskIds: number[]; trackIds: number[] }> {
	return invoke('enqueue', { bvid, albumTitle, outDir, pages, kind, convertMp3, danmaku, danmakuAss, height });
}

export function getSettings(): Promise<Settings> {
	return invoke<Settings>('get_settings');
}

export function setSettings(cookiePath: string): Promise<void> {
	return invoke('set_settings', { cookiePath });
}

export function checkLogin(): Promise<LoginStatus> {
	return invoke<LoginStatus>('check_login');
}

export function cancelTask(taskId: number): Promise<void> {
	return invoke('cancel_task', { taskId });
}

export function listTasks(): Promise<TaskView[]> {
	return invoke<TaskView[]>('list_tasks');
}

/**
 * 媒体库专辑列表（建档顺序），含音/视频 done 进度计数。
 *
 * @return 专辑视图列表
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
export function listAlbums(): Promise<AlbumView[]> {
	return invoke<AlbumView[]>('list_albums');
}

/**
 * 某专辑的曲目列表（页码升序），含两个模式的文件状态；keyword 由后端过滤（分段名或页码包含）。
 *
 * @param albumId 专辑 id
 * @param keyword 过滤关键字；省略或空白不过滤
 * @return 曲目视图列表
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
export function listTracks(albumId: number, keyword?: string): Promise<TrackView[]> {
	return invoke<TrackView[]>('list_tracks', { albumId, keyword: keyword ?? null });
}

/**
 * 重试某专辑全部 failed 的曲目文件：后端逐行重建 queued 任务并唤醒。
 *
 * @param albumId 专辑 id
 * @return 新任务 id 列表；无失败行返回空数组
 * @author mkc
 * @date 2026-12-27 16:43:56
 */
export function retryFailed(albumId: number): Promise<number[]> {
	return invoke<number[]>('retry_failed', { albumId });
}

export function onProgress(cb: (p: ProgressPayload) => void): Promise<() => void> {
	return listen<ProgressPayload>('task://progress', (e) => cb(e.payload));
}

export function onQueueChanged(cb: () => void): Promise<() => void> {
	return listen('queue://changed', () => cb());
}

/**
 * 监听视频任务下载成功后的逐页实际分辨率回传事件。
 *
 * @param cb 每收到一次 task://resolution 事件回调一次，载荷含任务号与 (页码, 高度) 列表
 * @return 取消监听的函数
 * @author mkc
 * @date 2026-12-27 14:11:22
 */
export function onResolution(cb: (p: ResolutionPayload) => void): Promise<() => void> {
	return listen<ResolutionPayload>('task://resolution', (e) => cb(e.payload));
}

/**
 * 按需探测已跳过（本地已有产物）视频任务各分P的实际分辨率，纯读取不改任务状态。
 *
 * @param bvid   视频 BV 号
 * @param outDir 产物输出目录
 * @param pages  待探测的分P页码
 * @return (页码, 高度 px) 列表，仅含探测成功的页；目录不可读或无产物时为空
 * @author mkc
 * @date 2026-12-27 14:11:22
 */
export function probeResolutions(bvid: string, outDir: string, pages: number[]): Promise<[number, number][]> {
	return invoke<[number, number][]>('probe_resolutions', { bvid, outDir, pages });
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
