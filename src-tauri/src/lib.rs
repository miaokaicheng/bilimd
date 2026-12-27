// 集成测试与后续 command 层通过 bilimd_app::{bili, engine} 公开路径消费
use std::sync::Arc;

pub mod bili;
pub mod commands;
pub mod engine;
mod queue;
pub mod store;

use bili::client::BiliClient;
use queue::{spawn_worker, Scheduler};
use store::Store;
use tauri::Manager;

/// Tauri 托管的应用共享状态：B 站客户端、DB 调度器与存储层。
/// 客户端用 Arc 共享：worker 弹幕抓取与命令层走同一实例，串行闸门才全局有效。
///
/// @author mkc
/// @date 2026-12-27 11:23:40
/// @update mkc
/// @updateDate 2026-12-27 17:54:30
/// @update mkc
/// @updateDate 2026-12-27 16:12:00
pub struct AppState {
    pub bili: Arc<BiliClient>,
    pub sched: Arc<Scheduler>,
    pub store: Arc<Store>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let bili = Arc::new(BiliClient::new().expect("BiliClient 初始化失败"));
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let config_dir = dirs::config_dir().ok_or("无法定位系统配置目录")?;
            let base = config_dir.join("bilimd");
            let store = Arc::new(Store::open(&base.join("bilimd.db"))?);
            // 启动序：旧设置文件迁移 → archive 对账 → running 残亏重置 → 调度器接管并唤醒 queued
            store.migrate_settings_json(&base.join("settings.json"))?;
            store.reconcile()?;
            store.reset_running_to_queued()?;
            let (sched, rx) = Scheduler::new(store.clone());
            let handle = app.handle().clone();
            spawn_worker(handle, sched.clone(), bili.clone(), rx);
            sched.wake_all_queued();
            app.manage(AppState { bili, sched, store });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::probe_source,
            commands::list_pages,
            commands::enqueue,
            commands::cancel_task,
            commands::list_tasks,
            commands::list_albums,
            commands::list_tracks,
            commands::retry_failed,
            commands::get_settings,
            commands::set_settings,
            commands::check_login,
            commands::probe_resolutions
        ])
        .run(tauri::generate_context!())
        .expect("error while running bilimd");
}
