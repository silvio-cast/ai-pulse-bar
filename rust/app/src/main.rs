//! AI Pulse Bar (casca Tauri): barra, painel, bandeja e IPC sobre o núcleo `aipulse-core`.
//! Reaproveita `src/renderer` sem reescrever; a ponte `bridge.js` recria o `window.pulseApi` do Electron.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod autostart;
mod ipc;
mod shell;

use aipulse_core::config::app_data_dir;
use aipulse_core::hook_server::OnCommand;
use aipulse_core::hooks_installer::HooksInstaller;
use aipulse_core::Core;
use shell::Shell;
use std::sync::Arc;
use std::time::Duration;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, RunEvent};

fn warn(msg: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        // SAFETY: duas strings UTF-16 terminadas em zero que vivem até o fim da chamada.
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(msg).as_ptr(), wide("AI Pulse Bar").as_ptr(), MB_OK | MB_ICONWARNING) };
    }
    #[cfg(not(windows))]
    eprintln!("{msg}");
}

/// Mesmo desenho da bandeja do app Node: círculo com degradê.
fn tray_icon() -> Image<'static> {
    const N: usize = 32;
    let (c, radius) = (15.5_f64, 13.6_f64);
    let mut rgba = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f64 - c).powi(2) + (y as f64 - c).powi(2)).sqrt();
            if d <= radius {
                let (t, i) = (d / radius, (y * N + x) * 4);
                rgba[i] = (56.0 + t * 80.0).round() as u8;
                rgba[i + 1] = (189.0 - t * 40.0).round() as u8;
                rgba[i + 2] = 248;
                rgba[i + 3] = if d > radius - 2.0 { ((radius - d) * 127.0).round() as u8 } else { 255 };
            }
        }
    }
    Image::new_owned(rgba, N as u32, N as u32)
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str, label: &str| MenuItem::with_id(app, id, label, true, None::<&str>);
    let menu = Menu::with_items(
        app,
        &[
            &item("panel", "Abrir Painel AI Pulse")?,
            &item("settings", "Configurar Telegram & Hooks")?,
            &PredefinedMenuItem::separator(app)?,
            &item("toggle_bar", "Mostrar / ocultar a barra")?,
            &item("refresh", "Atualizar cotas agora")?,
            &item("reload", "Recarregar")?,
            &item("reset", "Redefinir posição da barra")?,
            &PredefinedMenuItem::separator(app)?,
            &item("quit", "Sair")?,
        ],
    )?;
    TrayIconBuilder::new()
        .icon(tray_icon())
        .tooltip("AI Pulse Bar — Antigravity & Claude Code")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| {
            let Some(sh) = app.try_state::<Arc<Shell>>() else { return };
            match ev.id().as_ref() {
                "panel" => drop(shell::toggle_panel(app, &sh, Some("live"))),
                "settings" => drop(shell::toggle_panel(app, &sh, Some("settings"))),
                "toggle_bar" => {
                    if let Some(bar) = app.get_webview_window("bar") {
                        let _ = if bar.is_visible().unwrap_or(false) { bar.hide() } else { bar.show() };
                    }
                }
                "refresh" => {
                    let p = sh.core.pollers.clone();
                    tauri::async_runtime::spawn(async move { tokio::join!(p.refresh_antigravity(), p.refresh_claude()) });
                }
                "reload" => shell::reload(app, &sh.core.config()),
                "reset" => drop(ipc::reset_bar(app, &sh.core)),
                "quit" => app.exit(0),
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                let app = tray.app_handle();
                if let Some(sh) = app.try_state::<Arc<Shell>>() {
                    shell::toggle_panel(app, &sh, None);
                }
            }
        })
        .build(app)?;
    Ok(())
}

fn startup(app: &mut App, silent: bool) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let core = Arc::new(Core::new(&app_data_dir(), None));
    let cfg = core.config();
    let port = cfg["hookPort"].as_u64().and_then(|p| u16::try_from(p).ok()).unwrap_or(47891);

    let on_command: OnCommand = {
        let (h, c) = (handle.clone(), core.clone());
        Arc::new(move |cmd| {
            if cmd == "reload" {
                shell::reload(&h, &c.config());
            }
        })
    };
    // 1º a porta: ela e o polling do Telegram são exclusivos. Se outro AI Pulse Bar (Node ou Rust) já está rodando, sai sem tocar em nada.
    let tasks = tauri::async_runtime::block_on(async {
        let (_, server) = core.start_hook_server(port, on_command).await?;
        let mut tasks = vec![server];
        tasks.extend(core.start_background());
        tasks.extend(core.start_pollers());
        tasks.extend(core.start_telegram_polling());
        std::io::Result::Ok(tasks)
    });
    let tasks = match tasks {
        Ok(t) => t,
        Err(e) => {
            if !silent {
                warn(&format!("Não consegui abrir a porta {port} (outro AI Pulse Bar já está rodando?).\n\nFeche o outro app e abra este de novo.\n\n{e}"));
            }
            std::process::exit(0);
        }
    };

    // só instala se faltar (e se o ai-pulse-bar-hook.exe estiver ao lado): não reescreve os hooks de quem já tem o app Node
    let hooks = HooksInstaller::for_current_user();
    let st = hooks.status();
    if (!st.antigravity || !st.claude) && hooks.sender.exists() {
        if let Err(e) = hooks.install_all(port) {
            eprintln!("[hooks] não instalou: {e}");
        }
    }

    // o autostart só muda quando o usuário muda a opção (config_save): não grava o caminho do exe de desenvolvimento no Run
    let shell = Arc::new(Shell::new(core.clone(), tasks));
    app.manage(shell);
    shell::create_windows(&handle, &cfg)?;
    setup_tray(&handle)?;

    // estado -> interface: junta rajadas de eventos numa só atualização
    let mut rx = core.store.lock().unwrap().subscribe();
    let (h, c) = (handle.clone(), core.clone());
    tauri::async_runtime::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        // sai só quando o canal fecha; "atrasado" (Lagged) também pede uma atualização
        while let Ok(_) | Err(RecvError::Lagged(_)) = rx.recv().await {
            tokio::time::sleep(Duration::from_millis(60)).await;
            while rx.try_recv().is_ok() {}
            ipc::broadcast(&h, &c);
        }
    });
    shell::spawn_watcher(handle, core);
    Ok(())
}

fn main() {
    let silent = std::env::args().any(|a| a == "--autostart");
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            ipc::state_get,
            ipc::config_get,
            ipc::config_save,
            ipc::quotas_refresh,
            ipc::provider_test,
            ipc::panel_toggle,
            ipc::panel_close,
            ipc::bar_move_by,
            ipc::bar_save_pos,
            ipc::bar_reset_pos,
            ipc::hooks_status,
            ipc::hooks_install,
            ipc::hooks_uninstall,
            ipc::telegram_detect_chat,
            ipc::telegram_test,
            ipc::provider_select,
            ipc::demo_simulate,
            ipc::app_quit,
            ipc::app_version,
        ])
        .setup(move |app| startup(app, silent))
        .build(tauri::generate_context!())
        .expect("falha ao iniciar o AI Pulse Bar")
        .run(|app, ev| {
            if let RunEvent::Exit = ev {
                if let Some(sh) = app.try_state::<Arc<Shell>>() {
                    sh.shutdown();
                }
            }
        });
}
