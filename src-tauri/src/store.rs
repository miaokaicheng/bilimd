//! SQLite 持久化存储层：唯一 SQL 出口，承载专辑/曲目/track_file/下载任务/设置。
//! 库文件是可丢弃重建的缓存，去重真相仍是 archive 文件；本模块只写 DB，不碰 archive。

use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{params, Connection, Row};
use serde::{Deserialize, Serialize};

use crate::engine::archive::read_archive_set;
use crate::engine::args::archive_file_name;
use crate::engine::post::{find_media_by_prefix, AUDIO_EXTS, VIDEO_EXTS};

/// 建库 schema：五条表 + 任务状态索引，全部 IF NOT EXISTS 保证 open 幂等。
/// created_at/updated_at 一律由 SQL 侧 datetime('now') 生成，Rust 不造时间字符串。
const SCHEMA: &str = "
PRAGMA journal_mode=WAL;
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS album (
  id           INTEGER PRIMARY KEY,
  bvid         TEXT NOT NULL UNIQUE,
  title        TEXT NOT NULL,
  dir          TEXT NOT NULL,
  page_count   INTEGER NOT NULL,
  created_at   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS track (
  id        INTEGER PRIMARY KEY,
  album_id  INTEGER NOT NULL REFERENCES album(id) ON DELETE CASCADE,
  page      INTEGER NOT NULL,
  part      TEXT NOT NULL,
  cid       INTEGER NOT NULL DEFAULT 0,
  duration  REAL NOT NULL DEFAULT 0,
  UNIQUE (album_id, page)
);
CREATE TABLE IF NOT EXISTS track_file (
  track_id  INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  kind      TEXT NOT NULL CHECK (kind IN ('audio','video')),
  state     TEXT NOT NULL,
  file_path TEXT,
  error     TEXT,
  height    INTEGER,
  PRIMARY KEY (track_id, kind)
);
CREATE TABLE IF NOT EXISTS download_task (
  id         INTEGER PRIMARY KEY,
  track_id   INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
  kind       TEXT NOT NULL CHECK (kind IN ('audio','video')),
  opts_json  TEXT NOT NULL,
  state      TEXT NOT NULL,
  progress   REAL NOT NULL DEFAULT 0,
  speed_bps  REAL,
  attempts   INTEGER NOT NULL DEFAULT 0,
  error      TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_task_state ON download_task(state);
CREATE TABLE IF NOT EXISTS settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
";

/// 任务列读取顺序统一入口，map_task_row 与各查询共用。
const TASK_COLUMNS: &str =
    "id, track_id, kind, opts_json, state, progress, speed_bps, attempts, error";

/// 下载模式：音频 / 视频。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Audio,
    Video,
}

impl Kind {
    /// 转库内存储字符串。
    ///
    /// @return 'audio' / 'video'
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn as_str(self) -> &'static str {
        match self {
            Kind::Audio => "audio",
            Kind::Video => "video",
        }
    }

    /// 从库内字符串还原模式。
    ///
    /// @param s 库中 kind 列的值（也接受命令层传入的 mode 字符串）
    /// @return 对应模式；未知值返回 Err（中文可读文案）
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    /// @update mkc
    /// @updateDate 2026-12-27 16:32:31
    pub fn parse(s: &str) -> Result<Kind, String> {
        match s {
            "audio" => Ok(Kind::Audio),
            "video" => Ok(Kind::Video),
            other => Err(format!("未知模式：{other}")),
        }
    }
}

/// 曲目产物持久终态；下载中/转码中等瞬时阶段由在途任务提供，不入库。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileState {
    Pending,
    Done,
    Failed,
    Skipped,
}

impl FileState {
    /// 转库内存储字符串。
    ///
    /// @return pending / done / failed / skipped
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn as_str(self) -> &'static str {
        match self {
            FileState::Pending => "pending",
            FileState::Done => "done",
            FileState::Failed => "failed",
            FileState::Skipped => "skipped",
        }
    }

    /// 从库内字符串还原状态。
    ///
    /// @param s 库中 state 列的值
    /// @return 对应状态；未知值返回 Err
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn parse(s: &str) -> Result<FileState, String> {
        match s {
            "pending" => Ok(FileState::Pending),
            "done" => Ok(FileState::Done),
            "failed" => Ok(FileState::Failed),
            "skipped" => Ok(FileState::Skipped),
            other => Err(format!("未知文件状态：{other}")),
        }
    }
}

/// 任务生命周期状态。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl TaskState {
    /// 转库内存储字符串。
    ///
    /// @return queued / running / done / failed / cancelled
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn as_str(self) -> &'static str {
        match self {
            TaskState::Queued => "queued",
            TaskState::Running => "running",
            TaskState::Done => "done",
            TaskState::Failed => "failed",
            TaskState::Cancelled => "cancelled",
        }
    }

    /// 从库内字符串还原状态。
    ///
    /// @param s 库中 state 列的值
    /// @return 对应状态；未知值返回 Err
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn parse(s: &str) -> Result<TaskState, String> {
        match s {
            "queued" => Ok(TaskState::Queued),
            "running" => Ok(TaskState::Running),
            "done" => Ok(TaskState::Done),
            "failed" => Ok(TaskState::Failed),
            "cancelled" => Ok(TaskState::Cancelled),
            other => Err(format!("未知任务状态：{other}")),
        }
    }
}

/// 入队时快照的任务选项，随任务存 opts_json；字段缺省走 serde default。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskOpts {
    pub convert_mp3: bool,
    pub danmaku: bool,
    /// 弹幕 XML 之外是否另存 ASS（仅 danmaku 为 true 时有意义）；旧 opts_json 缺字段按 false
    pub danmaku_ass: bool,
    pub height: Option<u32>,
    pub cookies: Option<String>,
    pub album_title: String,
    pub out_dir: String,
}

/// album 表整行。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumRow {
    pub id: i64,
    pub bvid: String,
    pub title: String,
    pub dir: String,
    pub page_count: i64,
    pub created_at: String,
}

/// 专辑统计行：album 行 + 曲目数 + 各模式 done 文件数（list_albums 进度列消费）。
/// done 只统计 state=done 的 track_file 行；行缺失不计 done，总数按曲目行数。
///
/// @author mkc
/// @date 2026-12-27 16:32:31
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumStat {
    pub id: i64,
    pub bvid: String,
    pub title: String,
    pub dir: String,
    pub page_count: i64,
    pub track_count: i64,
    pub audio_done: i64,
    pub video_done: i64,
}

/// 旧 settings.json 的反序列化结构：仅供 migrate_settings_json 导入使用。
///
/// @author mkc
/// @date 2026-12-27 16:32:31
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SettingsFile {
    cookie_path: Option<String>,
}

/// track 表整行。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, PartialEq)]
pub struct TrackRow {
    pub id: i64,
    pub album_id: i64,
    pub page: u32,
    pub part: String,
    pub cid: u64,
    pub duration: f64,
}

/// track_file 表整行。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackFileRow {
    pub track_id: i64,
    pub kind: Kind,
    pub state: FileState,
    pub file_path: Option<String>,
    pub error: Option<String>,
    pub height: Option<u32>,
}

/// download_task 表整行（opts_json 已反序列化为 TaskOpts）。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, PartialEq)]
pub struct TaskRow {
    pub id: i64,
    pub track_id: i64,
    pub kind: Kind,
    pub opts: TaskOpts,
    pub state: TaskState,
    pub progress: f64,
    pub speed_bps: Option<f64>,
    pub attempts: i64,
    pub error: Option<String>,
}

/// 分P元数据（来自 pagelist 接口），upsert_tracks 入参。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
#[derive(Debug, Clone, PartialEq)]
pub struct PageMeta {
    pub page: u32,
    pub part: String,
    pub cid: u64,
    pub duration: f64,
}

/// 启动对账统计：扫描专辑数、回填 Done 的曲目文件数、产物缺失置 Failed 数。
///
/// @author mkc
/// @date 2026-12-27 16:02:18
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileReport {
    pub albums: usize,
    pub backfilled_done: usize,
    pub missing_marked_failed: usize,
}

/// 单连接存储网关：SQL 全走互斥锁后的短事务，worker 与命令层共用。
///
/// @author mkc
/// @date 2026-12-27 15:47:04
pub struct Store {
    pub conn: Mutex<Connection>,
}

/// 把 rusqlite 错误统一转成可读 String。
///
/// @param res rusqlite 结果
/// @return 原值或错误文案
/// @author mkc
/// @date 2026-12-27 15:47:04
fn r<T>(res: rusqlite::Result<T>) -> Result<T, String> {
    res.map_err(|e| e.to_string())
}

impl Store {
    /// 打开（或创建）库文件并建表；重复 open 同一路径幂等。
    ///
    /// @param db_path 库文件绝对路径，父目录缺失先创建
    /// @return 已建表的 Store；打开/建表失败返回错误文案
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn open(db_path: &Path) -> Result<Store, String> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败：{e}"))?;
        }
        let conn = Connection::open(db_path).map_err(|e| format!("打开数据库失败：{e}"))?;
        conn.execute_batch(SCHEMA).map_err(|e| format!("建表失败：{e}"))?;
        Ok(Store { conn: Mutex::new(conn) })
    }

    /// 取连接锁；持锁期间 panic 导致的中毒直接取回内层值继续用。
    ///
    /// @return 连接守卫
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 按 bvid 插入或更新专辑：已有行覆盖 title/dir/page_count，保留原 id 与 created_at。
    ///
    /// @param bvid       BV 号（唯一键）
    /// @param title      专辑标题
    /// @param dir        专辑目录绝对路径
    /// @param page_count 分P总数
    /// @return 专辑 id（新建或已存在均返回同一 id）
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn upsert_album(&self, bvid: &str, title: &str, dir: &Path, page_count: u32) -> Result<i64, String> {
        let conn = self.lock();
        let dir_text = dir.to_string_lossy().to_string();
        r(conn.execute(
            "INSERT INTO album (bvid, title, dir, page_count, created_at)
             VALUES (?1, ?2, ?3, ?4, datetime('now'))
             ON CONFLICT(bvid) DO UPDATE SET
               title = excluded.title, dir = excluded.dir, page_count = excluded.page_count",
            params![bvid, title, dir_text, page_count as i64],
        ))?;
        r(conn.query_row("SELECT id FROM album WHERE bvid = ?1", params![bvid], |row| row.get(0)))
    }

    /// 批量插入或更新曲目：已有 (album_id, page) 行覆盖 part/cid/duration。
    ///
    /// @param album_id 所属专辑 id
    /// @param pages    分P元数据列表
    /// @return Ok 表示全部落库（单事务，失败整体回滚）
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn upsert_tracks(&self, album_id: i64, pages: &[PageMeta]) -> Result<(), String> {
        let conn = self.lock();
        let tx = r(conn.unchecked_transaction())?;
        for p in pages {
            r(tx.execute(
                "INSERT INTO track (album_id, page, part, cid, duration)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(album_id, page) DO UPDATE SET
                   part = excluded.part, cid = excluded.cid, duration = excluded.duration",
                params![album_id, p.page as i64, p.part, p.cid as i64, p.duration],
            ))?;
        }
        r(tx.commit())
    }

    /// 确保 (track_id, kind) 的 track_file 行存在：已存在原样保留，绝不重置状态。
    ///
    /// @param track_id 曲目 id
    /// @param kind     模式
    /// @return Ok 表示行已存在或已插入 pending
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn ensure_track_file(&self, track_id: i64, kind: Kind) -> Result<(), String> {
        let conn = self.lock();
        r(conn.execute(
            "INSERT OR IGNORE INTO track_file (track_id, kind, state) VALUES (?1, ?2, 'pending')",
            params![track_id, kind.as_str()],
        ))?;
        Ok(())
    }

    /// 写入（或补建）track_file 终态行。
    ///
    /// @param track_id  曲目 id
    /// @param kind      模式
    /// @param state     持久终态
    /// @param file_path 产物绝对路径；未完成传 None
    /// @param error     失败原因；无错误传 None
    /// @param height    仅 video：探测到的真实高度 px
    /// @return Ok 表示已落库
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn set_track_file(
        &self,
        track_id: i64,
        kind: Kind,
        state: FileState,
        file_path: Option<&Path>,
        error: Option<&str>,
        height: Option<u32>,
    ) -> Result<(), String> {
        let conn = self.lock();
        let path_text = file_path.map(|p| p.to_string_lossy().to_string());
        r(conn.execute(
            "INSERT INTO track_file (track_id, kind, state, file_path, error, height)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(track_id, kind) DO UPDATE SET
               state = excluded.state, file_path = excluded.file_path,
               error = excluded.error, height = excluded.height",
            params![track_id, kind.as_str(), state.as_str(), path_text, error, height.map(|h| h as i64)],
        ))?;
        Ok(())
    }

    /// 列出某曲目的 track_file 行（最多 audio/video 两行）。
    ///
    /// @param track_id 曲目 id
    /// @return 该行集合；无记录返回空 Vec
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn get_track_files(&self, track_id: i64) -> Result<Vec<TrackFileRow>, String> {
        let conn = self.lock();
        Self::query_track_files(&conn, track_id)
    }

    /// 新建一条 queued 任务，opts 以 JSON 快照入库。
    ///
    /// @param track_id 曲目 id
    /// @param kind     模式
    /// @param opts     入队时的选项快照
    /// @return 新任务 id
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn insert_task(&self, track_id: i64, kind: Kind, opts: &TaskOpts) -> Result<i64, String> {
        let opts_json = serde_json::to_string(opts).map_err(|e| e.to_string())?;
        let conn = self.lock();
        r(conn.execute(
            "INSERT INTO download_task (track_id, kind, opts_json, state, progress, speed_bps, attempts, error, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'queued', 0, NULL, 0, NULL, datetime('now'), datetime('now'))",
            params![track_id, kind.as_str(), opts_json],
        ))?;
        Ok(conn.last_insert_rowid())
    }

    /// 取最早入队的 queued 任务（id 最小），不改动状态。
    ///
    /// @return 队首任务；队列空返回 None
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn next_queued_task(&self) -> Result<Option<TaskRow>, String> {
        let conn = self.lock();
        let sql = format!("SELECT {TASK_COLUMNS} FROM download_task WHERE state = 'queued' ORDER BY id LIMIT 1");
        let mut stmt = r(conn.prepare(&sql))?;
        let mut rows = r(stmt.query([]))?;
        match r(rows.next())? {
            Some(row) => Ok(Some(Self::map_task_row(row)?)),
            None => Ok(None),
        }
    }

    /// 更新任务状态与错误信息，刷新 updated_at。
    ///
    /// @param id    任务 id
    /// @param state 新状态
    /// @param error 失败原因；无错误传 None
    /// @return Ok 表示已更新
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn set_task_state(&self, id: i64, state: TaskState, error: Option<&str>) -> Result<(), String> {
        let conn = self.lock();
        r(conn.execute(
            "UPDATE download_task SET state = ?2, error = ?3, updated_at = datetime('now') WHERE id = ?1",
            params![id, state.as_str(), error],
        ))?;
        Ok(())
    }

    /// 刷新任务进度与速度，刷新 updated_at。
    ///
    /// @param id        任务 id
    /// @param progress  进度 0~1
    /// @param speed_bps 下载速度 bytes/s；未知传 None
    /// @return Ok 表示已更新
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn set_task_progress(&self, id: i64, progress: f64, speed_bps: Option<f64>) -> Result<(), String> {
        let conn = self.lock();
        r(conn.execute(
            "UPDATE download_task SET progress = ?2, speed_bps = ?3, updated_at = datetime('now') WHERE id = ?1",
            params![id, progress, speed_bps],
        ))?;
        Ok(())
    }

    /// 任务重试次数 +1，刷新 updated_at。
    ///
    /// @param id 任务 id
    /// @return Ok 表示已更新
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn bump_task_attempts(&self, id: i64) -> Result<(), String> {
        let conn = self.lock();
        r(conn.execute(
            "UPDATE download_task SET attempts = attempts + 1, updated_at = datetime('now') WHERE id = ?1",
            params![id],
        ))?;
        Ok(())
    }

    /// 开工迁移：单条 UPDATE 原子完成 queued→running，同时 attempts+1、清空上轮错误与进度。
    /// 与 cancel_queued 的落库取消天然互斥——两者都只动 queued 行，后到者改动数为 0。
    ///
    /// @param id 任务 id
    /// @return true 表示本调用完成了迁移；false 表示任务已不在 queued（已取消/已终态）
    /// @author mkc
    /// @date 2026-12-27 16:12:00
    pub fn begin_task(&self, id: i64) -> Result<bool, String> {
        let conn = self.lock();
        let n = r(conn.execute(
            "UPDATE download_task SET state = 'running', error = NULL, progress = 0, speed_bps = NULL,
                    attempts = attempts + 1, updated_at = datetime('now')
             WHERE id = ?1 AND state = 'queued'",
            params![id],
        ))?;
        Ok(n > 0)
    }

    /// 取消落库：仅 queued 行翻 cancelled 的条件更新；running/终态行一律不动，历史不重写。
    /// 与 begin_task 互斥——两者都只动 queued 行，后到者改动数为 0。
    ///
    /// @param id 任务 id
    /// @return true 表示本调用完成了取消；false 表示任务已不在 queued（已开跑/已终态）
    /// @author mkc
    /// @date 2026-12-27 16:26:06
    pub fn cancel_queued(&self, id: i64) -> Result<bool, String> {
        let conn = self.lock();
        let n = r(conn.execute(
            "UPDATE download_task SET state = 'cancelled', updated_at = datetime('now')
             WHERE id = ?1 AND state = 'queued'",
            params![id],
        ))?;
        Ok(n > 0)
    }

    /// 按 id 取单条任务行。
    ///
    /// @param id 任务 id
    /// @return 任务行；不存在返回 None
    /// @author mkc
    /// @date 2026-12-27 16:12:00
    pub fn task_by_id(&self, id: i64) -> Result<Option<TaskRow>, String> {
        let conn = self.lock();
        let sql = format!("SELECT {TASK_COLUMNS} FROM download_task WHERE id = ?1");
        let mut stmt = r(conn.prepare(&sql))?;
        let mut rows = r(stmt.query(params![id]))?;
        match r(rows.next())? {
            Some(row) => Ok(Some(Self::map_task_row(row)?)),
            None => Ok(None),
        }
    }

    /// 列出全部 queued 任务 id（唤醒通道补投用）。
    ///
    /// @return id 升序列表
    /// @author mkc
    /// @date 2026-12-27 16:12:00
    pub fn queued_task_ids(&self) -> Result<Vec<i64>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT id FROM download_task WHERE state = 'queued' ORDER BY id",
        ))?;
        let mut rows = r(stmt.query([]))?;
        let mut out = Vec::new();
        while let Some(row) = r(rows.next())? {
            out.push(r(row.get::<_, i64>(0))?);
        }
        Ok(out)
    }

    /// 启动恢复：把所有 running 重置回 queued（进程已死，无残留子进程）。
    ///
    /// @return 被重置的行数
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn reset_running_to_queued(&self) -> Result<usize, String> {
        let conn = self.lock();
        let n = r(conn.execute(
            "UPDATE download_task SET state = 'queued', updated_at = datetime('now') WHERE state = 'running'",
            [],
        ))?;
        Ok(n)
    }

    /// 按 id 倒序列出任务（含 done/failed 历史）。
    ///
    /// @param limit 最多返回条数
    /// @return 任务列表，最新在前
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn list_tasks(&self, limit: i64) -> Result<Vec<TaskRow>, String> {
        let conn = self.lock();
        let sql = format!("SELECT {TASK_COLUMNS} FROM download_task ORDER BY id DESC LIMIT ?1");
        let mut stmt = r(conn.prepare(&sql))?;
        let mut rows = r(stmt.query(params![limit]))?;
        let mut out = Vec::new();
        while let Some(row) = r(rows.next())? {
            out.push(Self::map_task_row(row)?);
        }
        Ok(out)
    }

    /// download_task 行映射（列序同 TASK_COLUMNS）。
    ///
    /// @param row 当前结果行
    /// @return TaskRow；opts_json 损坏或枚举值未知返回 Err
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn map_task_row(row: &Row) -> Result<TaskRow, String> {
        let opts_json: String = r(row.get(3))?;
        Ok(TaskRow {
            id: r(row.get(0))?,
            track_id: r(row.get(1))?,
            kind: Kind::parse(&r(row.get::<_, String>(2))?)?,
            opts: serde_json::from_str(&opts_json).map_err(|e| format!("任务选项反序列化失败：{e}"))?,
            state: TaskState::parse(&r(row.get::<_, String>(4))?)?,
            progress: r(row.get(5))?,
            speed_bps: r(row.get(6))?,
            attempts: r(row.get(7))?,
            error: r(row.get(8))?,
        })
    }

    /// 列出全部专辑，按 id 升序（即建档先后）。
    ///
    /// @return 专辑列表
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn list_albums(&self) -> Result<Vec<AlbumRow>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT id, bvid, title, dir, page_count, created_at FROM album ORDER BY id",
        ))?;
        let mut rows = r(stmt.query([]))?;
        let mut out = Vec::new();
        while let Some(row) = r(rows.next())? {
            out.push(Self::map_album_row(row)?);
        }
        Ok(out)
    }

    /// 按 BV 号查专辑。
    ///
    /// @param bvid BV 号
    /// @return 命中返回整行；未建档返回 None
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn album_by_bvid(&self, bvid: &str) -> Result<Option<AlbumRow>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT id, bvid, title, dir, page_count, created_at FROM album WHERE bvid = ?1",
        ))?;
        let mut rows = r(stmt.query(params![bvid]))?;
        match r(rows.next())? {
            Some(row) => Ok(Some(Self::map_album_row(row)?)),
            None => Ok(None),
        }
    }

    /// 按主键查专辑。
    ///
    /// @param id 专辑 id
    /// @return 命中返回整行；不存在返回 None
    /// @author mkc
    /// @date 2026-12-27 16:12:00
    pub fn album_by_id(&self, id: i64) -> Result<Option<AlbumRow>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT id, bvid, title, dir, page_count, created_at FROM album WHERE id = ?1",
        ))?;
        let mut rows = r(stmt.query(params![id]))?;
        match r(rows.next())? {
            Some(row) => Ok(Some(Self::map_album_row(row)?)),
            None => Ok(None),
        }
    }

    /// album 行映射（列序：id, bvid, title, dir, page_count, created_at）。
    ///
    /// @param row 当前结果行
    /// @return AlbumRow
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn map_album_row(row: &Row) -> Result<AlbumRow, String> {
        Ok(AlbumRow {
            id: r(row.get(0))?,
            bvid: r(row.get(1))?,
            title: r(row.get(2))?,
            dir: r(row.get(3))?,
            page_count: r(row.get(4))?,
            created_at: r(row.get(5))?,
        })
    }

    /// 全部专辑的统计行（id 升序）：一条 SQL 聚合曲目数与音/视频 done 数。
    ///
    /// @return 统计列表，无专辑返回空 Vec
    /// @author mkc
    /// @date 2026-12-27 16:32:31
    pub fn album_stats(&self) -> Result<Vec<AlbumStat>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT a.id, a.bvid, a.title, a.dir, a.page_count,
                    (SELECT COUNT(*) FROM track t WHERE t.album_id = a.id),
                    (SELECT COUNT(*) FROM track_file f JOIN track t ON t.id = f.track_id
                      WHERE t.album_id = a.id AND f.kind = 'audio' AND f.state = 'done'),
                    (SELECT COUNT(*) FROM track_file f JOIN track t ON t.id = f.track_id
                      WHERE t.album_id = a.id AND f.kind = 'video' AND f.state = 'done')
             FROM album a ORDER BY a.id",
        ))?;
        let mut rows = r(stmt.query([]))?;
        let mut out = Vec::new();
        while let Some(row) = r(rows.next())? {
            out.push(AlbumStat {
                id: r(row.get(0))?,
                bvid: r(row.get(1))?,
                title: r(row.get(2))?,
                dir: r(row.get(3))?,
                page_count: r(row.get(4))?,
                track_count: r(row.get(5))?,
                audio_done: r(row.get(6))?,
                video_done: r(row.get(7))?,
            });
        }
        Ok(out)
    }

    /// 列出某专辑的全部曲目及各自的 track_file 行，按页码升序。
    ///
    /// @param album_id 专辑 id
    /// @return (曲目行, 该曲目的文件行列表) 集合
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn list_tracks(&self, album_id: i64) -> Result<Vec<(TrackRow, Vec<TrackFileRow>)>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT id, album_id, page, part, cid, duration FROM track WHERE album_id = ?1 ORDER BY page",
        ))?;
        let mut rows = r(stmt.query(params![album_id]))?;
        let mut tracks = Vec::new();
        while let Some(row) = r(rows.next())? {
            tracks.push(Self::map_track_row_cols(row)?);
        }
        drop(rows);
        drop(stmt);
        let mut out = Vec::with_capacity(tracks.len());
        for t in tracks {
            let files = Self::query_track_files(&conn, t.id)?;
            out.push((t, files));
        }
        Ok(out)
    }

    /// 按主键查曲目行。
    ///
    /// @param id 曲目 id
    /// @return 命中返回整行；不存在返回 None
    /// @author mkc
    /// @date 2026-12-27 16:12:00
    pub fn track_by_id(&self, id: i64) -> Result<Option<TrackRow>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT id, album_id, page, part, cid, duration FROM track WHERE id = ?1",
        ))?;
        let mut rows = r(stmt.query(params![id]))?;
        match r(rows.next())? {
            Some(row) => Ok(Some(Self::map_track_row_cols(row)?)),
            None => Ok(None),
        }
    }

    /// 列出某专辑下所有 failed 的 track_file（retry_failed 的取数入口）。
    ///
    /// @param album_id 专辑 id
    /// @return (曲目行, 失败的单个文件行) 对，按页码排序
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn failed_track_files(&self, album_id: i64) -> Result<Vec<(TrackRow, TrackFileRow)>, String> {
        let conn = self.lock();
        let mut stmt = r(conn.prepare(
            "SELECT t.id, t.album_id, t.page, t.part, t.cid, t.duration,
                    f.kind, f.state, f.file_path, f.error, f.height
             FROM track_file f JOIN track t ON t.id = f.track_id
             WHERE t.album_id = ?1 AND f.state = 'failed'
             ORDER BY t.page, f.kind",
        ))?;
        let mut rows = r(stmt.query(params![album_id]))?;
        let mut out = Vec::new();
        while let Some(row) = r(rows.next())? {
            let track_id: i64 = r(row.get(0))?;
            let track = Self::map_track_row_cols(row)?;
            let file = Self::map_track_file_cols(row, 6, track_id)?;
            out.push((track, file));
        }
        Ok(out)
    }

    /// 读取某曲目的全部 track_file 行（按 kind 排序）。
    ///
    /// @param conn     已加锁连接
    /// @param track_id 曲目 id
    /// @return 文件行列表
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn query_track_files(conn: &Connection, track_id: i64) -> Result<Vec<TrackFileRow>, String> {
        let mut stmt = r(conn.prepare(
            "SELECT kind, state, file_path, error, height FROM track_file WHERE track_id = ?1 ORDER BY kind",
        ))?;
        let mut rows = r(stmt.query(params![track_id]))?;
        let mut out = Vec::new();
        while let Some(row) = r(rows.next())? {
            out.push(Self::map_track_file_cols(row, 0, track_id)?);
        }
        Ok(out)
    }

    /// track 行映射（列序：id, album_id, page, part, cid, duration）。
    ///
    /// @param row 当前结果行
    /// @return TrackRow
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn map_track_row_cols(row: &Row) -> Result<TrackRow, String> {
        Ok(TrackRow {
            id: r(row.get(0))?,
            album_id: r(row.get(1))?,
            page: r(row.get::<_, i64>(2))? as u32,
            part: r(row.get(3))?,
            cid: r(row.get::<_, i64>(4))? as u64,
            duration: r(row.get(5))?,
        })
    }

    /// track_file 行映射，列起点偏移可配（JOIN 场景接在 track 列之后）。
    ///
    /// @param row      当前结果行
    /// @param offset   kind 列的下标
    /// @param track_id 所属曲目 id
    /// @return TrackFileRow
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn map_track_file_cols(row: &Row, offset: usize, track_id: i64) -> Result<TrackFileRow, String> {
        Ok(TrackFileRow {
            track_id,
            kind: Kind::parse(&r(row.get::<_, String>(offset))?)?,
            state: FileState::parse(&r(row.get::<_, String>(offset + 1))?)?,
            file_path: r(row.get(offset + 2))?,
            error: r(row.get(offset + 3))?,
            height: r(row.get::<_, Option<i64>>(offset + 4))?.map(|h| h as u32),
        })
    }

    /// 读设置项。
    ///
    /// @param key 设置键（如 cookie_path）
    /// @return 已保存的值；键不存在返回 None
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, String> {
        let conn = self.lock();
        let res = conn.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |row| row.get::<_, String>(0));
        match res {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    /// 写设置项：已有键覆盖。
    ///
    /// @param key   设置键
    /// @param value 设置值
    /// @return Ok 表示已落库
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), String> {
        let conn = self.lock();
        r(conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        ))?;
        Ok(())
    }

    /// 一次性导入旧 settings.json：解析成功则写入 settings 表并把原文件改名为 <name>.json.bak；
    /// 文件缺失或 JSON 损坏一律返回 false 且不动原文件（损坏文件留盘便于人工排查）。
    ///
    /// @param json_path 旧 settings.json 路径
    /// @return true 表示已导入并完成改名；false 表示无需迁移（缺失/损坏）
    /// @throws 无：所有 IO/SQL 失败均以 Err(String) 返回
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    pub fn migrate_settings_json(&self, json_path: &Path) -> Result<bool, String> {
        if !json_path.is_file() {
            return Ok(false);
        }
        let text = match fs::read_to_string(json_path) {
            Ok(t) => t,
            Err(_) => return Ok(false),
        };
        let settings: SettingsFile = match serde_json::from_str(&text) {
            Ok(s) => s,
            Err(_) => return Ok(false),
        };
        if let Some(path) = &settings.cookie_path {
            self.set_setting("cookie_path", path)?;
        }
        let file_name = json_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let bak_path = json_path.with_file_name(format!("{file_name}.bak"));
        if bak_path.exists() {
            fs::remove_file(&bak_path).map_err(|e| format!("删除旧备份失败：{e}"))?;
        }
        fs::rename(json_path, &bak_path).map_err(|e| format!("改名旧设置文件失败：{e}"))?;
        Ok(true)
    }

    /// 启动对账：逐专辑从目录内两份 archive 回填曲目产物终态。每曲目每模式：
    /// archive 命中且产物在盘 → Done（写 file_path）；命中但文件缺失 → Failed("产物文件缺失")；未命中不动。
    /// 可重复执行：同目录重跑结果一致；已探测的视频高度在改写时原样保留。
    ///
    /// @return 对账统计；任一查询或写入失败返回错误文案
    /// @author mkc
    /// @date 2026-12-27 16:02:18
    pub fn reconcile(&self) -> Result<ReconcileReport, String> {
        let mut report = ReconcileReport::default();
        for album in self.list_albums()? {
            report.albums += 1;
            let dir = Path::new(&album.dir);
            let audio_set = read_archive_set(&dir.join(archive_file_name(false)));
            let video_set = read_archive_set(&dir.join(archive_file_name(true)));
            let by_kind = [
                (Kind::Audio, &audio_set, AUDIO_EXTS.as_slice()),
                (Kind::Video, &video_set, VIDEO_EXTS.as_slice()),
            ];
            for (track, files) in self.list_tracks(album.id)? {
                for (kind, set, exts) in by_kind {
                    if !set.contains(&(album.bvid.clone(), track.page)) {
                        continue;
                    }
                    let height = files.iter().find(|f| f.kind == kind).and_then(|f| f.height);
                    match find_media_by_prefix(dir, track.page, exts) {
                        Some(path) => {
                            self.set_track_file(track.id, kind, FileState::Done, Some(&path), None, height)?;
                            report.backfilled_done += 1;
                        }
                        None => {
                            self.set_track_file(track.id, kind, FileState::Failed, None, Some("产物文件缺失"), height)?;
                            report.missing_marked_failed += 1;
                        }
                    }
                }
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    /// 每测试独立临时库文件（系统临时目录 + 测试名 + 纳秒随机后缀）。
    ///
    /// @param name 测试名，用于拼唯一路径
    /// @return 该测试专属的 .db 路径
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn tmp_db(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        std::env::temp_dir().join(format!("bilimd-store-{name}-{nanos}.db"))
    }

    /// 删除临时库及其 WAL 附属文件。
    ///
    /// @param path 库文件路径
    /// @author mkc
    /// @date 2026-12-27 15:47:04
    fn cleanup_db(path: &Path) {
        fs::remove_file(path).ok();
        fs::remove_file(path.with_extension("db-wal")).ok();
        fs::remove_file(path.with_extension("db-shm")).ok();
    }

    #[test]
    fn open_is_idempotent() {
        let path = tmp_db("open-idempotent");
        let s1 = Store::open(&path).unwrap();
        assert_eq!(s1.list_albums().unwrap().len(), 0);
        drop(s1);
        let s2 = Store::open(&path).unwrap();
        assert_eq!(s2.list_albums().unwrap().len(), 0);
        drop(s2);
        cleanup_db(&path);
    }

    #[test]
    fn upsert_album_dedups_by_bvid() {
        let path = tmp_db("album-dedup");
        let store = Store::open(&path).unwrap();
        let id1 = store
            .upsert_album("BV1xx", "标题A", Path::new("D:/a/old"), 3)
            .unwrap();
        let id2 = store
            .upsert_album("BV1xx", "标题B", Path::new("D:/a/new"), 5)
            .unwrap();
        assert_eq!(id1, id2);
        let album = store.album_by_bvid("BV1xx").unwrap().unwrap();
        assert_eq!(album.dir, "D:/a/new");
        assert_eq!(album.title, "标题B");
        assert_eq!(album.page_count, 5);
        assert_eq!(store.list_albums().unwrap().len(), 1);
        drop(store);
        cleanup_db(&path);
    }

    #[test]
    fn track_file_ignore_keeps_state() {
        let path = tmp_db("track-file-ignore");
        let store = Store::open(&path).unwrap();
        let album_id = store
            .upsert_album("BV1tf", "t", Path::new("D:/tf"), 1)
            .unwrap();
        let pages = [PageMeta { page: 1, part: "P1".into(), cid: 111, duration: 12.5 }];
        store.upsert_tracks(album_id, &pages).unwrap();
        let track_id = store.list_tracks(album_id).unwrap()[0].0.id;
        store.ensure_track_file(track_id, Kind::Audio).unwrap();
        store.ensure_track_file(track_id, Kind::Audio).unwrap();
        store
            .set_track_file(track_id, Kind::Audio, FileState::Done, Some(Path::new("D:/tf/001.mp3")), None, None)
            .unwrap();
        store.ensure_track_file(track_id, Kind::Audio).unwrap();
        let files = store.get_track_files(track_id).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].state, FileState::Done);
        assert_eq!(files[0].file_path.as_deref(), Some("D:/tf/001.mp3"));
        drop(store);
        cleanup_db(&path);
    }

    #[test]
    fn task_roundtrip_and_reset() {        let path = tmp_db("task-roundtrip");
        let store = Store::open(&path).unwrap();
        let album_id = store
            .upsert_album("BV1q", "q", Path::new("D:/q"), 1)
            .unwrap();
        let pages = [PageMeta { page: 1, part: "P1".into(), cid: 1, duration: 0.0 }];
        store.upsert_tracks(album_id, &pages).unwrap();
        let track_id = store.list_tracks(album_id).unwrap()[0].0.id;
        let opts = TaskOpts {
            convert_mp3: true,
            danmaku: false,
            danmaku_ass: true,
            height: Some(1080),
            cookies: Some("D:/cookies.txt".into()),
            album_title: "q".into(),
            out_dir: "D:/q".into(),
        };
        let id = store.insert_task(track_id, Kind::Video, &opts).unwrap();
        let task = store.next_queued_task().unwrap().unwrap();
        assert_eq!(task.id, id);
        assert_eq!(task.state, TaskState::Queued);
        assert_eq!(task.kind, Kind::Video);
        assert_eq!(task.opts.convert_mp3, true);
        assert_eq!(task.opts.danmaku_ass, true);
        assert_eq!(task.opts.height, Some(1080));
        assert_eq!(task.opts.cookies.as_deref(), Some("D:/cookies.txt"));
        store.set_task_state(id, TaskState::Running, None).unwrap();
        assert!(store.next_queued_task().unwrap().is_none());
        assert_eq!(store.reset_running_to_queued().unwrap(), 1);
        let back = store.next_queued_task().unwrap().unwrap();
        assert_eq!(back.id, id);
        assert_eq!(back.state, TaskState::Queued);
        store.set_task_progress(id, 0.5, Some(1024.0)).unwrap();
        store.bump_task_attempts(id).unwrap();
        let tasks = store.list_tasks(10).unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].progress, 0.5);
        assert_eq!(tasks[0].speed_bps, Some(1024.0));
        assert_eq!(tasks[0].attempts, 1);
        drop(store);
        cleanup_db(&path);
    }

    /// 旧 opts_json 缺 danmakuAss 字段：serde default 兜底为 false，历史任务行可正常反序列化。
    ///
    /// @author mkc
    /// @date 2026-12-27 19:12:00
    #[test]
    fn legacy_opts_json_defaults_danmaku_ass_false() {
        let legacy = r#"{"convertMp3":true,"danmaku":true,"height":720,"cookies":null,"albumTitle":"旧","outDir":"D:/old"}"#;
        let opts: TaskOpts = serde_json::from_str(legacy).unwrap();
        assert!(opts.danmaku);
        assert!(!opts.danmaku_ass);
    }

    #[test]
    fn begin_task_atomic_and_rejects_non_queued() {
        let path = tmp_db("begin-task");
        let store = Store::open(&path).unwrap();
        let album_id = store
            .upsert_album("BV1Bg", "b", Path::new("D:/b"), 1)
            .unwrap();
        let pages = [PageMeta { page: 1, part: "P1".into(), cid: 1, duration: 0.0 }];
        store.upsert_tracks(album_id, &pages).unwrap();
        let track_id = store.list_tracks(album_id).unwrap()[0].0.id;
        let id = store.insert_task(track_id, Kind::Audio, &TaskOpts::default()).unwrap();
        store.set_task_progress(id, 0.4, Some(1.0)).unwrap();
        assert!(store.begin_task(id).unwrap());
        let row = store.task_by_id(id).unwrap().unwrap();
        assert_eq!(row.state, TaskState::Running);
        assert_eq!(row.attempts, 1);
        assert_eq!(row.progress, 0.0, "开工必须清零上轮进度");
        assert_eq!(row.speed_bps, None);
        // 二次开工（已 running）与取消后开工均为 no-op，attempts 不再累加
        assert!(!store.begin_task(id).unwrap());
        store.set_task_state(id, TaskState::Cancelled, Some("已取消")).unwrap();
        assert!(!store.begin_task(id).unwrap());
        assert_eq!(store.task_by_id(id).unwrap().unwrap().attempts, 1);
        assert_eq!(store.queued_task_ids().unwrap(), Vec::<i64>::new());
        drop(store);
        cleanup_db(&path);
    }

    #[test]
    fn cancel_queued_guarded() {
        // 取消只吃 queued 行：一次成功后二次为 no-op；running/done 行不动、状态不改写
        let path = tmp_db("cancel-queued");
        let store = Store::open(&path).unwrap();
        let album_id = store
            .upsert_album("BV1Cq", "c", Path::new("D:/cq"), 3)
            .unwrap();
        let pages = [
            PageMeta { page: 1, part: "P1".into(), cid: 1, duration: 0.0 },
            PageMeta { page: 2, part: "P2".into(), cid: 2, duration: 0.0 },
            PageMeta { page: 3, part: "P3".into(), cid: 3, duration: 0.0 },
        ];
        store.upsert_tracks(album_id, &pages).unwrap();
        let tracks = store.list_tracks(album_id).unwrap();
        let queued = store.insert_task(tracks[0].0.id, Kind::Audio, &TaskOpts::default()).unwrap();
        let running = store.insert_task(tracks[1].0.id, Kind::Audio, &TaskOpts::default()).unwrap();
        let done = store.insert_task(tracks[2].0.id, Kind::Audio, &TaskOpts::default()).unwrap();
        assert!(store.begin_task(running).unwrap());
        store.set_task_state(done, TaskState::Done, None).unwrap();
        assert!(store.cancel_queued(queued).unwrap());
        assert_eq!(store.task_by_id(queued).unwrap().unwrap().state, TaskState::Cancelled);
        assert!(!store.cancel_queued(queued).unwrap());
        assert!(!store.cancel_queued(running).unwrap());
        assert_eq!(store.task_by_id(running).unwrap().unwrap().state, TaskState::Running);
        assert!(!store.cancel_queued(done).unwrap());
        assert_eq!(store.task_by_id(done).unwrap().unwrap().state, TaskState::Done);
        drop(store);
        cleanup_db(&path);
    }

    #[test]
    fn settings_roundtrip_and_json_migration() {
        let path = tmp_db("settings");
        let store = Store::open(&path).unwrap();
        assert_eq!(store.get_setting("missing_key").unwrap(), None);
        store.set_setting("k1", "v1").unwrap();
        store.set_setting("k1", "v2").unwrap();
        assert_eq!(store.get_setting("k1").unwrap().as_deref(), Some("v2"));

        // 正常 json：导入 cookie_path 并改名 .bak
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let json_path = std::env::temp_dir().join(format!("bilimd-store-settings-{nanos}.json"));
        fs::write(&json_path, "{\"cookiePath\":\"C:/x\"}").unwrap();
        assert_eq!(store.migrate_settings_json(&json_path).unwrap(), true);
        assert_eq!(store.get_setting("cookie_path").unwrap().as_deref(), Some("C:/x"));
        assert!(!json_path.exists());
        let bak_path = json_path.with_extension("json.bak");
        assert!(bak_path.exists());
        fs::remove_file(&bak_path).ok();

        // 损坏 json：返回 false 且原文件保留
        fs::write(&json_path, "{ not json !!!").unwrap();
        assert_eq!(store.migrate_settings_json(&json_path).unwrap(), false);
        assert!(json_path.exists());
        assert!(!bak_path.exists());
        fs::remove_file(&json_path).ok();

        // 文件不存在：返回 false
        assert_eq!(store.migrate_settings_json(&json_path).unwrap(), false);
        drop(store);
        cleanup_db(&path);
    }

    /// 每测试独立临时专辑目录（系统临时目录 + 测试名 + 纳秒随机后缀）。
    ///
    /// @param name 测试名，用于拼唯一路径
    /// @return 已创建的目录路径
    /// @author mkc
    /// @date 2026-12-27 15:57:14
    fn tmp_album_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let dir = std::env::temp_dir().join(format!("bilimd-reconcile-{name}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reconcile_marks_hit_without_file_failed_then_backfills_done() {
        let db = tmp_db("reconcile-backfill");
        let dir = tmp_album_dir("backfill");
        let store = Store::open(&db).unwrap();
        let album_id = store.upsert_album("BV1Rc", "对账", &dir, 2).unwrap();
        let pages = [
            PageMeta { page: 1, part: "P1".into(), cid: 1, duration: 0.0 },
            PageMeta { page: 2, part: "P2".into(), cid: 2, duration: 0.0 },
        ];
        store.upsert_tracks(album_id, &pages).unwrap();
        // 两页音频均已在 archive，但只有 p2 的产物文件在盘上
        fs::write(dir.join("archive.txt"), "bilibili BV1Rc_p1\nbilibili BV1Rc_p2\n").unwrap();
        let p2_file = dir.join("002-第二P.m4a");
        fs::write(&p2_file, b"fake").unwrap();
        let report = store.reconcile().unwrap();
        assert_eq!(report.albums, 1);
        assert_eq!(report.backfilled_done, 1);
        assert_eq!(report.missing_marked_failed, 1);
        let tracks = store.list_tracks(album_id).unwrap();
        let files1 = &tracks[0].1;
        assert_eq!(files1.len(), 1);
        assert_eq!(files1[0].kind, Kind::Audio);
        assert_eq!(files1[0].state, FileState::Failed);
        assert_eq!(files1[0].error.as_deref(), Some("产物文件缺失"));
        let files2 = &tracks[1].1;
        assert_eq!(files2[0].state, FileState::Done);
        assert_eq!(files2[0].file_path.as_deref(), Some(p2_file.to_string_lossy().as_ref()));
        // 补放 p1 产物后再对账：Failed 翻回 Done
        fs::write(dir.join("001-第一P.mp3"), b"fake").unwrap();
        let report2 = store.reconcile().unwrap();
        assert_eq!(report2.backfilled_done, 2);
        assert_eq!(report2.missing_marked_failed, 0);
        let tracks = store.list_tracks(album_id).unwrap();
        assert_eq!(tracks[0].1[0].state, FileState::Done);
        assert_eq!(
            tracks[0].1[0].file_path.as_deref(),
            Some(dir.join("001-第一P.mp3").to_string_lossy().as_ref())
        );
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reconcile_splits_audio_video_archives_and_leaves_miss_pending() {
        let db = tmp_db("reconcile-split");
        let dir = tmp_album_dir("split");
        let store = Store::open(&db).unwrap();
        let album_id = store.upsert_album("BV1Sp", "分档", &dir, 1).unwrap();
        let pages = [PageMeta { page: 1, part: "P1".into(), cid: 1, duration: 0.0 }];
        store.upsert_tracks(album_id, &pages).unwrap();
        let track_id = store.list_tracks(album_id).unwrap()[0].0.id;
        store.ensure_track_file(track_id, Kind::Audio).unwrap();
        store.ensure_track_file(track_id, Kind::Video).unwrap();
        // 档文件都不存在：全部保持 pending、零计数
        let report = store.reconcile().unwrap();
        assert_eq!((report.albums, report.backfilled_done, report.missing_marked_failed), (1, 0, 0));
        // 仅视频档命中且产物在盘：video Done，audio 仍 Pending
        fs::write(dir.join("archive_video.txt"), "bilibili BV1Sp_p1\n").unwrap();
        fs::write(dir.join("001-x.mp4"), b"fake").unwrap();
        let report = store.reconcile().unwrap();
        assert_eq!(report.backfilled_done, 1);
        let files = store.get_track_files(track_id).unwrap();
        let audio = files.iter().find(|f| f.kind == Kind::Audio).unwrap();
        let video = files.iter().find(|f| f.kind == Kind::Video).unwrap();
        assert_eq!(audio.state, FileState::Pending);
        assert_eq!(video.state, FileState::Done);
        assert_eq!(video.file_path.as_deref(), Some(dir.join("001-x.mp4").to_string_lossy().as_ref()));
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reconcile_keeps_existing_video_height() {
        let db = tmp_db("reconcile-height");
        let dir = tmp_album_dir("height");
        let store = Store::open(&db).unwrap();
        let album_id = store.upsert_album("BV1Ht", "档位", &dir, 1).unwrap();
        let pages = [PageMeta { page: 1, part: "P1".into(), cid: 1, duration: 0.0 }];
        store.upsert_tracks(album_id, &pages).unwrap();
        let track_id = store.list_tracks(album_id).unwrap()[0].0.id;
        let video_file = dir.join("001-h.mp4");
        store
            .set_track_file(track_id, Kind::Video, FileState::Done, Some(&video_file), None, Some(720))
            .unwrap();
        fs::write(dir.join("archive_video.txt"), "bilibili BV1Ht_p1\n").unwrap();
        // 产物被手动删除：置 failed 但保留已探测高度
        let report = store.reconcile().unwrap();
        assert_eq!(report.missing_marked_failed, 1);
        let files = store.get_track_files(track_id).unwrap();
        assert_eq!(files[0].state, FileState::Failed);
        assert_eq!(files[0].height, Some(720));
        // 产物恢复：回填 done 后高度仍在
        fs::write(&video_file, b"fake").unwrap();
        store.reconcile().unwrap();
        let files = store.get_track_files(track_id).unwrap();
        assert_eq!(files[0].state, FileState::Done);
        assert_eq!(files[0].height, Some(720));
        drop(store);
        cleanup_db(&db);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn album_stats_counts_tracks_and_done_by_kind() {
        let path = tmp_db("album-stats");
        let store = Store::open(&path).unwrap();
        let album_id = store.upsert_album("BV1St", "统计", Path::new("D:/st"), 3).unwrap();
        let pages = [
            PageMeta { page: 1, part: "P1".into(), cid: 1, duration: 0.0 },
            PageMeta { page: 2, part: "P2".into(), cid: 2, duration: 0.0 },
            PageMeta { page: 3, part: "P3".into(), cid: 3, duration: 0.0 },
        ];
        store.upsert_tracks(album_id, &pages).unwrap();
        let tracks = store.list_tracks(album_id).unwrap();
        // 音频：1 done、2 pending（行存在）、3 无行——done 只数 done 行
        store
            .set_track_file(tracks[0].0.id, Kind::Audio, FileState::Done, Some(Path::new("D:/st/001.mp3")), None, None)
            .unwrap();
        store.ensure_track_file(tracks[1].0.id, Kind::Audio).unwrap();
        // 视频：1、2 done
        store
            .set_track_file(tracks[0].0.id, Kind::Video, FileState::Done, Some(Path::new("D:/st/001.mp4")), None, Some(1080))
            .unwrap();
        store
            .set_track_file(tracks[1].0.id, Kind::Video, FileState::Done, Some(Path::new("D:/st/002.mp4")), None, None)
            .unwrap();
        let stats = store.album_stats().unwrap();
        assert_eq!(stats.len(), 1);
        let s = &stats[0];
        assert_eq!(s.id, album_id);
        assert_eq!(s.track_count, 3);
        assert_eq!(s.audio_done, 1);
        assert_eq!(s.video_done, 2);
        assert_eq!(s.bvid, "BV1St");
        assert_eq!(s.page_count, 3);
        drop(store);
        cleanup_db(&path);
    }

    /// failed_track_files 取数口径：同页音/视频两行 failed 各成一对（页码+模式排序），
    /// done 行与别专辑行不混入；视频行的 height 随文件行带出，供重试档位沿用。
    ///
    /// @author mkc
    /// @date 2026-12-27 16:43:56
    #[test]
    fn failed_track_files_returns_pairs_sorted() {
        let path = tmp_db("failed-pairs");
        let store = Store::open(&path).unwrap();
        let album_id = store.upsert_album("BV1Fp", "失败取样", Path::new("D:/fp"), 2).unwrap();
        let other_id = store.upsert_album("BV1Ot", "别专辑", Path::new("D:/ot"), 1).unwrap();
        let pages = [
            PageMeta { page: 1, part: "P1".into(), cid: 11, duration: 10.0 },
            PageMeta { page: 2, part: "P2".into(), cid: 22, duration: 20.0 },
        ];
        store.upsert_tracks(album_id, &pages).unwrap();
        store
            .upsert_tracks(other_id, &[PageMeta { page: 1, part: "X".into(), cid: 33, duration: 5.0 }])
            .unwrap();
        let tracks = store.list_tracks(album_id).unwrap();
        // 页1：音频 failed（无档位）+ 视频 failed（带 720 档）
        store
            .set_track_file(tracks[0].0.id, Kind::Audio, FileState::Failed, None, Some("网络中断"), None)
            .unwrap();
        store
            .set_track_file(tracks[0].0.id, Kind::Video, FileState::Failed, None, Some(" ffmpeg 退出"), Some(720))
            .unwrap();
        // 页2：done 与无行都不该出现；别专辑的 failed 也不该混入
        store.ensure_track_file(tracks[1].0.id, Kind::Audio).unwrap();
        store
            .set_track_file(tracks[1].0.id, Kind::Audio, FileState::Done, Some(Path::new("D:/fp/002.m4a")), None, None)
            .unwrap();
        let other_track = store.list_tracks(other_id).unwrap()[0].0.id;
        store
            .set_track_file(other_track, Kind::Audio, FileState::Failed, None, Some("别专辑"), None)
            .unwrap();

        let failed = store.failed_track_files(album_id).unwrap();
        assert_eq!(failed.len(), 2, "failed = {failed:?}");
        let (t1, f1) = &failed[0];
        let (t2, f2) = &failed[1];
        assert_eq!((t1.page, f1.kind, t2.page, f2.kind), (1, Kind::Audio, 1, Kind::Video));
        assert_eq!(t1.id, tracks[0].0.id);
        assert_eq!(t1.part, "P1");
        assert_eq!(f1.error.as_deref(), Some("网络中断"));
        assert_eq!(f1.height, None);
        assert_eq!(f2.error.as_deref(), Some(" ffmpeg 退出"));
        assert_eq!(f2.height, Some(720));
        assert_eq!(store.failed_track_files(other_id).unwrap().len(), 1);
        drop(store);
        cleanup_db(&path);
    }
}
