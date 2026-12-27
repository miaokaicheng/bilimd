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
const probedBvid = ref('');
const tasks = ref<TaskView[]>([]);
let unsubs: (() => void)[] = [];

async function refresh() {
	tasks.value = await listTasks();
}

async function probe() {
	probing.value = true;
	probeError.value = '';
	pages.value = [];
	probedBvid.value = '';
	checked.value = new Set();
	try {
		const res: ProbeResult = await probeSource(url.value.trim());
		albumTitle.value = res.title;
		probedBvid.value = res.id;
		pages.value = await listPages(res.id);
		checked.value = new Set(pages.value.map((p) => p.page));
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
		await enqueue(probedBvid.value, albumTitle.value, dir, [...checked.value], pages.value.length > 1);
		await refresh();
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
			<div class="pages-head">
				<h2>分P（{{ pages.length }}）</h2>
				<button :disabled="pages.length === 0" @click="toggleAll">
					{{ checked.size === pages.length ? '取消全选' : '全选' }}
				</button>
			</div>
			<ul class="pages">
				<li v-for="p in pages" :key="p.page">
					<label>
						<input type="checkbox" :checked="checked.has(p.page)" @change="toggle(p.page)" />
						<span class="no">{{ p.page }}</span>
						<span class="part">{{ p.part }}</span>
					</label>
				</li>
			</ul>
			<button :disabled="checked.size === 0 || !probedBvid" @click="start">下载 {{ checked.size }} 首</button>
		</section>

		<section class="panel">
			<h2>任务队列</h2>
			<ul class="tasks">
				<li v-for="t in tasks" :key="t.id">
					<span class="state">{{ t.state }}</span>
					<span class="name">{{ t.albumTitle }}（{{ t.pages.length }} 页）</span>
					<span class="bar"><i :style="{ width: Math.min(t.percent, 100) + '%' }" /></span>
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
.pages-head {
	display: flex;
	align-items: baseline;
	justify-content: space-between;
	gap: 8px;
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
