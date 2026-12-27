// 集成测试与后续 command 层通过 bilimd_app::{bili, engine} 公开路径消费
use std::sync::Arc;

pub mod bili;
pub mod commands;
pub mod engine;
mod queue;
mod settings;
pub mod store;

use bili::client::BiliClient;
use queue::{spawn_worker, Queue};
use tauri::Manager;

/// Tauri 托管的应用共享状态：B 站客户端与内存任务队列。
/// 客户端用 Arc 共享：worker 弹幕抓取与命令层走同一实例，串行闸门才全局有效。
///
/// @author mkc
/// @date 2026-12-27 11:23:40
/// @update mkc
/// @updateDate 2026-12-27 17:54:30
pub struct AppState {
    pub bili: Arc<BiliClient>,
    pub queue: Arc<Queue>,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let queue = Queue::new(tx);
    let q2 = queue.clone();
    let bili = Arc::new(BiliClient::new().expect("BiliClient 初始化失败"));
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            spawn_worker(handle, q2.clone(), bili.clone(), rx);
            app.manage(AppState { bili, queue: q2 });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::probe_source,
            commands::list_pages,
            commands::enqueue,
            commands::cancel_task,
            commands::list_tasks,
            commands::get_settings,
            commands::set_settings,
            commands::check_login,
            commands::probe_resolutions
        ])
        .run(tauri::generate_context!())
        .expect("error while running bilimd");
}
