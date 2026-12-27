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

export interface TaskView {
	id: number;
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
	state: 'pending' | 'downloading' | 'done' | 'failed' | 'skipped';
	percent: number;
	speedBps: number | null;
	/** 当前下载阶段；音频模式与后置步骤为 null */
	phase: DownloadPhase | null;
	error: string | null;
}

export interface ResolutionPayload {
	taskId: number;
	pageHeights: [number, number][];
}

export interface ProgressPayload {
	taskId: number;
	percent: number;
	speedBps: number | null;
	etaS: number | null;
	page: number | null;
	phase: DownloadPhase | null;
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
	convertMp3: boolean = false,
	video: boolean = false,
	height: number | null = null,
	danmaku: boolean = false,
): Promise<{ taskIds: number[] }> {
	return invoke('enqueue', { bvid, albumTitle, outDir, pages, multiPart, convertMp3, video, height, danmaku });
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
