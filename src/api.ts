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
	page: number | null;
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

export function formatSpeed(bps: number | null): string {
	if (!bps) {
		return '-';
	}
	if (bps >= 1048576) {
		return (bps / 1048576).toFixed(2) + ' MiB/s';
	}
	return (bps / 1024).toFixed(1) + ' KiB/s';
}
