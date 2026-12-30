// ServerDesk 桌面应用 Rust 后端入口。
// Windows release 构建使用 GUI 子系统，避免启动时弹出控制台窗口；
// debug（tauri dev）下保留控制台以便查看日志输出。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod approvals;
mod backup;
mod commands;
mod crypto;
mod fbackups;
mod float;
mod guard;
mod health;
mod ipc;
#[cfg(target_os = "linux")]
mod linux_instance;
mod notify;
mod observe;
mod ops;
mod pelican_icon;
mod review;
mod ssh;
mod state;
mod store;
mod task_trace;
mod text;
mod tool_error;
mod vault;
mod workbench;

#[cfg(not(windows))]
use tauri::menu::SubmenuBuilder;
#[cfg(not(windows))]
use tauri::menu::MenuBuilder;
#[cfg(not(windows))]
use tauri::menu::MenuItem;
use state::AppState;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, Manager};

/// Windows release（GUI 子系统）下 stdout/stderr 句柄为 NULL，
/// 任何 println!/eprintln! 都会因写失败而 panic 导致应用崩溃。
/// 启动时把标准输出/错误重定向到 NUL 设备，日志安全丢弃。
#[cfg(all(windows, not(debug_assertions)))]
mod win_stdio {
    // Win32 标准句柄常量：STD_OUTPUT_HANDLE = (DWORD)-11，STD_ERROR_HANDLE = (DWORD)-12
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;

    extern "system" {
        fn SetStdHandle(nStdHandle: u32, hHandle: *mut core::ffi::c_void) -> i32;
    }

    pub fn redirect_to_nul() {
        use std::os::windows::io::IntoRawHandle;
        let Ok(nul) = std::fs::OpenOptions::new().write(true).open("NUL") else {
            return;
        };
        // 句柄所有权移交给系统：进程生命周期内保持有效
        let handle = nul.into_raw_handle();
        unsafe {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

fn main() {
    // 音频子进程不初始化 GTK、单实例插件或保险库。
    #[cfg(target_os = "linux")]
    notify::linux::run_audio_worker_if_requested();

    #[cfg(all(windows, not(debug_assertions)))]
    win_stdio::redirect_to_nul();

    // Linux（deepin/UOS 等国产系统常见）：WebKitGTK 的 DMABUF 渲染器在部分
    // GPU/驱动组合（含虚拟机）下渲染黑屏。禁用后走备用合成路径，界面恢复正常，
    // 代价仅为少量合成性能，对管理工具界面无感知。用户已显式设置时不覆盖。
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    let builder = tauri::Builder::default();
    #[cfg(target_os = "linux")]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        let handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || float::show_main_window(handle, None));
    }));
    #[cfg(windows)]
    let builder = {
        if let Some(page) = notify::windows::destination(&std::env::args().collect::<Vec<_>>()) {
            notify::remember(page);
        }
        builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if let Some(page) = notify::windows::destination(&args) {
                notify::open(app, page);
            } else {
                let handle = app.clone();
                tauri::async_runtime::spawn_blocking(move || float::show_main_window(handle, None));
            }
        }))
    };

    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            // 尽早安装通知委托，以接收通知唤起应用时的点击。
            #[cfg(any(target_os = "macos", windows))]
            notify::init_clicks(app.handle());
            let dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("无法解析应用数据目录: {e}"))?;
            std::fs::create_dir_all(&dir)?;
            #[cfg(target_os = "linux")]
            linux_instance::protect_data_dir(app.handle(), &dir)?;
            let store = Arc::new(store::Store::open(&dir.join("servers.db"))?);
            let vault = Arc::new(vault::Vault::open(&dir, &dir.join("servers.db"))?);
            match vault.try_keychain_auto_unlock() {
                Ok(true) => eprintln!("保险库：已通过系统钥匙串自动解锁"),
                Ok(false) => {}
                Err(e) => eprintln!("保险库：钥匙串自动解锁失败（{e}），需要手动解锁"),
            }
            let guard = guard::Guard::load(&store);
            // AI 智能审查（R8）：未配置时审查关闭，行为与之前完全一致
            let reviewer = review::Reviewer::load(&store);
            // AI 下载目录里的明文文件 7 天后自动清理（配置文件常带口令/令牌）
            ops::cleanup_downloads_on_startup(&dir);

            // Windows 使用工作区内的菜单，保留系统标题栏的贴靠与窗口控制。
            #[cfg(not(windows))]
            {
                let check_item = MenuItem::with_id(
                    app,
                    "menu-check-update",
                    "检查更新…",
                    true,
                    if cfg!(target_os = "macos") { Some("Cmd+U") } else { Some("Ctrl+U") },
                )?;
                let lock_item = MenuItem::with_id(
                    app,
                    "menu-lock-vault",
                    "锁定保险库",
                    true,
                    if cfg!(target_os = "macos") { Some("Cmd+L") } else { Some("Ctrl+L") },
                )?;
                #[cfg(target_os = "macos")]
                {
                    let sub = SubmenuBuilder::new(app, "ServerDesk")
                        .about(None)
                        .separator()
                        .item(&check_item)
                        .separator()
                        .item(&lock_item)
                        .separator()
                        .quit()
                        .build()?;
                    // 自定义菜单会替换 macOS 默认菜单。保留原生编辑命令，让 WebView
                    // 按当前焦点和输入框类型处理快捷键，应用无需直接读取剪贴板。
                    let edit = SubmenuBuilder::new(app, "编辑")
                        .undo_with_text("撤销")
                        .redo_with_text("重做")
                        .separator()
                        .cut_with_text("剪切")
                        .copy_with_text("复制")
                        .paste_with_text("粘贴")
                        .select_all_with_text("全选")
                        .build()?;
                    app.set_menu(MenuBuilder::new(app).items(&[&sub, &edit]).build()?)?;
                }
                #[cfg(not(target_os = "macos"))]
                if let Some(main) = app.get_window("main") {
                    // GTK 菜单栏默认透明。让原生窗口跟随主题，WebView 保留自己的深色底。
                    #[cfg(target_os = "linux")]
                    main.set_background_color(None)?;
                    // 应用级菜单会被后续创建的悬浮窗继承，占用它的绘制区域。
                    // GNOME 未启用托盘宿主时也要能真正退出，GTK 不提供预定义 Quit。
                    let quit_item = MenuItem::with_id(
                        app, "menu-quit", "退出 ServerDesk", true, Some("Ctrl+Q"),
                    )?;
                    let app_menu = SubmenuBuilder::new(app, "ServerDesk")
                        .item(&check_item)
                        .item(&lock_item)
                        .separator()
                        .item(&quit_item)
                        .build()?;
                    let menu = MenuBuilder::new(app).item(&app_menu).build()?;
                    main.set_menu(menu)?;
                }
            }
            app.on_menu_event(move |handle, event| {
                let _ = match event.id().as_ref() {
                    "menu-check-update" => handle.emit("menu-check-update", ()),
                    "menu-lock-vault" => handle.emit("menu-lock-vault", ()),
                    #[cfg(target_os = "linux")]
                    "menu-quit" => { handle.exit(0); Ok(()) }
                    id if id.starts_with("float-mode-") => {
                        float::tray::report(handle, float::handle_menu_event(handle, id));
                        Ok(())
                    }
                    id if id.starts_with("float-") => match float::handle_menu_event(handle, id) {
                        Ok(()) => Ok(()),
                        Err(error) => {
                            eprintln!("悬浮窗菜单操作失败：{error}");
                            handle.emit("float-preferences-error", error)
                        }
                    },
                    _ => Ok(()),
                };
            });

            // 过期后的首次取密钥和定时巡检都能及时锁定两个窗口。
            let vault_for_lock = vault.clone();
            let handle = app.handle().clone();
            let workbench = Arc::new(workbench::Runtime::default());
            let desk_on_lock = workbench.clone();
            vault.on_expired(move || {
                desk_on_lock.invalidate();
                let _ = handle.emit("vault-locked", ());
            });
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    vault_for_lock.check_auto_lock();
                }
            });

            // AI 调用日志保留策略：启动时清理一次，之后每 6 小时巡检
            // （audit_log 中 source=ai 的记录仅保留最近 7 天）
            let store_for_audit = store.clone();
            tauri::async_runtime::spawn(async move {
                const RETENTION_DAYS: i64 = 7;
                let purge = |store: &store::Store| {
                    let cutoff = (chrono::Utc::now() - chrono::Duration::days(RETENTION_DAYS))
                        .to_rfc3339();
                    match store.purge_audit_before(&cutoff, Some("ai")) {
                        Ok(0) => {}
                        Ok(n) => eprintln!("审计清理：已删除 {n} 条超过 {RETENTION_DAYS} 天的 AI 调用记录"),
                        Err(e) => eprintln!("审计清理失败: {e}"),
                    }
                };
                purge(&store_for_audit);
                loop {
                    tokio::time::sleep(Duration::from_secs(6 * 3600)).await;
                    purge(&store_for_audit);
                }
            });

            // 自动备份巡检：每 10 分钟检查是否到期（到期且保险库解锁才执行）
            let store_for_bk = store.clone();
            let vault_for_bk = vault.clone();
            let dir_for_bk = dir.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(600)).await;
                    let enabled = store_for_bk
                        .get_meta("auto_backup_enabled")
                        .ok()
                        .flatten()
                        .map(|s| s == "1")
                        .unwrap_or(false);
                    if !enabled {
                        continue;
                    }
                    let interval: i64 = store_for_bk
                        .get_meta("auto_backup_interval_hours")
                        .ok()
                        .flatten()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(24);
                    let due = match store_for_bk.get_meta("auto_backup_last").ok().flatten() {
                        None => true,
                        Some(t) => chrono::DateTime::parse_from_rfc3339(&t)
                            .map(|d| {
                                d < chrono::Utc::now() - chrono::Duration::hours(interval)
                            })
                            .unwrap_or(true),
                    };
                    if !due {
                        continue;
                    }
                    let keep: usize = store_for_bk
                        .get_meta("auto_backup_keep")
                        .ok()
                        .flatten()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(7);
                    match backup::run_auto_backup(&store_for_bk, &vault_for_bk, &dir_for_bk, keep) {
                        Ok(p) => {
                            let _ = store_for_bk.set_meta("auto_backup_last", &chrono::Utc::now().to_rfc3339());
                            eprintln!("自动备份完成: {}", p.display());
                        }
                        Err(e) => eprintln!("自动备份跳过/失败: {e}"),
                    }
                }
            });

            let state = Arc::new(AppState {
                store,
                vault,
                ssh: ssh::SshPool::new(),
                guard,
                reviewer,
                approvals: approvals::Approvals::default(),
                health: health::Runtime::default(),
                workbench,
                ai_rate: guard::AiRate::new(),
                review_rate: guard::AiRate::new(),
                handle: app.handle().clone(),
                dir: dir.clone(),
                audit_failures: std::sync::atomic::AtomicU64::new(0),
            });
            app.manage(state.clone());
            app.manage(notify::RoutineAlerts::default());
            tauri::async_runtime::spawn(health::watch_loop(state.clone()));
            notify::chime::install(app.handle());
            if let Some(error) = state.guard.access_error() {
                ops::audit(&state, "system", None, "guard_load", &error, "failed");
            }
            notify::check_startup_permission(app.handle());

            // 一个托盘、一个鹈鹕窗口。托盘不可用时仍可从主界面查看活动。
            let tray = float::tray::install(app.handle());
            float::observe_activity(app.handle());
            if let Err(error) = &tray {
                ops::audit(&state, "user", None, "tray_icon", &format!("托盘创建失败：{error}"), "failed");
            }
            let float_result = float::create(app.handle())
                .map_err(|e| e.to_string())
                .and_then(|_| float::show_on_start(app.handle()));
            let (detail, outcome) = match float_result {
                Ok(()) => ("鹈鹕活动窗口已就绪".to_string(), "ok"),
                Err(error) => (format!("鹈鹕活动窗口初始化失败：{error}"), "failed"),
            };
            ops::audit(&state, "user", None, "float_window", &detail, outcome);
            if let Some(main) = app.get_webview_window("main") {
                let win = main.clone();
                let tray_available = tray.is_ok();
                main.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        if tray_available {
                            api.prevent_close();
                            // Linux 创建指示器成功不保证桌面有托盘宿主，保留任务栏入口。
                            #[cfg(target_os = "linux")]
                            let _ = win.minimize();
                            #[cfg(not(target_os = "linux"))]
                            let _ = win.hide();
                        } else {
                            win.app_handle().exit(0);
                        }
                    }
                });
            }

            // 本地 IPC（MCP sidecar 桥）：token 文件 0600，端口随机
            let state_for_ipc = state.clone();
            let dir_for_ipc = dir.clone();
            tauri::async_runtime::spawn(async move {
                ipc::serve(state_for_ipc, dir_for_ipc).await;
            });

            eprintln!("ServerDesk 数据目录: {}", dir.display());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            health::health_overview,
            health::health_check,
            health::health_set_watch,
            health::health_diagnose,
            workbench::desktop::workbench_overview,
            workbench::desktop::workbench_attention,
            workbench::desktop::workbench_history,
            workbench::desktop::workbench_run,
            workbench::desktop::workbench_cancel,
            workbench::desktop::workbench_annotate,
            workbench::desktop::workbench_save_service,
            workbench::desktop::workbench_remove_service,
            workbench::desktop::workbench_duty,
            workbench::desktop::workbench_preview,
            workbench::desktop::workbench_apply,
            // 保险库
            commands::vault_status,
            commands::vault_setup,
            commands::vault_unlock,
            commands::vault_change_password,
            commands::vault_lock,
            commands::vault_set_settings,
            commands::vault_reset,
            // 服务器资产
            commands::list_servers,
            commands::save_server,
            commands::delete_server,
            // 列表拖拽排序 / 分组重命名
            commands::apply_server_layout,
            commands::rename_server_group,
            // 连接测试
            commands::test_connection,
            commands::test_ssh_params,
            commands::ssh_test,
            // SSH 连接池
            commands::ssh_connect,
            commands::ssh_connect_cancel,
            commands::ssh_disconnect,
            commands::ssh_status,
            commands::ssh_exec,
            commands::ssh_reset_hostkey,
            // AI 安全管线
            commands::guard_info,
            commands::guard_set_rules,
            commands::mcp_set_enabled,
            // AI 智能审查（R8）
            commands::ai_review_info,
            commands::ai_review_save,
            commands::ai_review_test,
            commands::ai_review_recent,
            commands::ai_review_by_request,
            // 悬浮窗 ↔ 主窗口
            float::show_main_window,
            float::panel::toggle_float_panel,
            float::panel::dismiss_float_panel,
            float::panel::float_panel_open,
            float::panel::pelican_approvals,
            float::panel::pelican_decide,
            float::layout::float_layout,
            float::panel::float_pet_near,
            float::tray::set_pelican_status,
            float::float_context_menu,
            float::float_parking,
            float::get_float_preferences,
            float::set_float_preferences,
            float::get_float_enabled,
            float::set_float_enabled,
            #[cfg(target_os = "linux")]
            notify::chime::play_pelican_sound,
            // 审批
            notify::take_notification_page,
            notify::approval_notification_permission,
            notify::approval_notification_test,
            notify::chime::get_alert_chime,
            notify::chime::get_alert_preferences,
            notify::chime::set_routine_chime,
            notify::chime::play_routine_sound,
            notify::chime::set_quiet_hours,
            notify::chime::import_alert_chime,
            notify::chime::remove_alert_chime,
            notify::chime::set_alert_chime,
            notify::chime::play_alert_sound,
            commands::approvals_pending,
            commands::approval_decide,
            commands::command_grants,
            commands::revoke_command_grant,
            // 审计
            commands::audit_list,
            commands::audit_page,
            commands::history_preview,
            commands::clear_history,
            commands::audit_sessions,
            commands::audit_failures,
            // MCP 接入信息
            commands::mcp_info,
            // 备份与恢复
            commands::backup_info,
            commands::backup_export,
            commands::backup_restore,
            commands::auto_backup_now,
            commands::auto_backup_save_settings,
            commands::auto_backup_restore,
            commands::auto_backup_delete,
            // SFTP 文件传输
            commands::sftp_upload,
            commands::sftp_download,
            commands::sftp_cancel,
            // 变更记录
            commands::file_backups_list,
            commands::file_backup_restore,
            // 私钥文件导入
            commands::read_key_file
        ])
        .build(tauri::generate_context!())
        .expect("ServerDesk 启动失败")
        .run(|_app, _event| {
            // 透明桌宠也会被算作可见窗口。点程序坞时始终恢复真正的工作区。
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                if let Err(error) = float::show_main_window(_app.clone(), None) {
                    eprintln!("从程序坞恢复主界面失败：{error}");
                }
            }
        });
}
