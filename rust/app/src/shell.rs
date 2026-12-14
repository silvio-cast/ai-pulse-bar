//! Janelas (barra e painel), posição e "sempre no topo". A conta da posição é pura e testada em `aipulse_core::layout`;
//! aqui só se lê o monitor, aplica e confere.

use aipulse_core::layout::{self, MonitorInfo, Rect, Saved};
use aipulse_core::Core;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tokio::task::JoinHandle;

const BRIDGE: &str = include_str!("bridge.js");
/// o clique na barra que fechou o painel (por perda de foco) não pode reabri-lo
const REOPEN_GUARD: Duration = Duration::from_millis(350);

pub struct Shell {
    pub core: Arc<Core>,
    pub tab: Mutex<String>,
    pub panel_hidden_at: Mutex<Option<Instant>>,
    pub tasks: Mutex<Vec<JoinHandle<()>>>,
    pub quitting: AtomicBool,
}

impl Shell {
    pub fn new(core: Arc<Core>, tasks: Vec<JoinHandle<()>>) -> Self {
        Self { core, tab: Mutex::new("live".into()), panel_hidden_at: Mutex::new(None), tasks: Mutex::new(tasks), quitting: AtomicBool::new(false) }
    }

    /// Fecha tudo que o núcleo ligou (hook, Telegram, temporizadores).
    pub fn shutdown(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

fn to_rect(p: PhysicalPosition<i32>, s: PhysicalSize<u32>) -> Rect {
    Rect::new(p.x, p.y, s.width as i32, s.height as i32)
}

/// Monitores com área de trabalho e escala atuais, e o índice do principal (o da barra de tarefas principal).
pub fn monitors(app: &AppHandle) -> (Vec<MonitorInfo>, usize) {
    let list = app.available_monitors().unwrap_or_default();
    let primary = app.primary_monitor().ok().flatten().map(|m| *m.position());
    let infos = list
        .iter()
        .map(|m| {
            let wa = m.work_area();
            MonitorInfo {
                name: m.name().cloned().unwrap_or_default(),
                rect: to_rect(*m.position(), *m.size()),
                work: to_rect(wa.position, wa.size),
                scale: m.scale_factor(),
            }
        })
        .collect();
    (infos, list.iter().position(|m| Some(*m.position()) == primary).unwrap_or(0))
}

pub fn bar_target(app: &AppHandle, cfg: &Value) -> Option<Rect> {
    let (mons, primary) = monitors(app);
    layout::resolve_bar(Saved::from_config(cfg).as_ref(), &mons, primary)
}

pub fn current_rect(w: &WebviewWindow) -> Option<Rect> {
    Some(to_rect(w.outer_position().ok()?, w.outer_size().ok()?))
}

/// Primeiro a posição (a janela passa a estar no monitor certo, e o Windows ajusta o DPI), depois o tamanho físico.
/// Nunca `setBounds` de uma vez: em DPI fracionado a janela "crescia" e sobrava faixa sem pintura.
pub fn set_rect(w: &WebviewWindow, r: Rect) {
    let _ = w.set_position(PhysicalPosition::new(r.x, r.y));
    let _ = w.set_size(PhysicalSize::new(r.w.max(1) as u32, r.h.max(1) as u32));
}

pub fn place_bar(app: &AppHandle, cfg: &Value) {
    if let (Some(w), Some(r)) = (app.get_webview_window("bar"), bar_target(app, cfg)) {
        set_rect(&w, r);
    }
}

/// A barra de tarefas do Windows se reergue acima de janelas topmost ao ser clicada: reafirma o topmost sem piscar.
#[cfg(windows)]
pub fn raise_topmost(w: &WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    if let Ok(h) = w.hwnd() {
        // SAFETY: HWND vivo da nossa própria janela; flags sem mover, redimensionar nem ativar.
        unsafe { SetWindowPos(h.0 as _, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }
}

#[cfg(not(windows))]
pub fn raise_topmost(_: &WebviewWindow) {}

pub fn create_windows(app: &AppHandle, cfg: &Value) -> tauri::Result<()> {
    let bar = WebviewWindowBuilder::new(app, "bar", WebviewUrl::App("bar.html".into()))
        .title("AI Pulse Bar")
        .initialization_script(BRIDGE)
        .inner_size(layout::BAR_W, layout::BAR_H)
        .decorations(false)
        .transparent(true)
        .shadow(false) // a sombra do Windows desenha moldura quadrada em volta dos cantos arredondados
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .focusable(false)
        .visible(false)
        .build()?;
    if let Some(r) = bar_target(app, cfg) {
        set_rect(&bar, r);
    }
    bar.show()?;
    raise_topmost(&bar);

    let panel = WebviewWindowBuilder::new(app, "panel", WebviewUrl::App("panel.html".into()))
        .title("AI Pulse Bar: painel")
        .initialization_script(BRIDGE)
        .inner_size(layout::PANEL_W, layout::PANEL_H)
        .decorations(false)
        .transparent(true)
        .shadow(false) // o painel já desenha a própria sombra e cantos em CSS
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .visible(false)
        .build()?;
    let (handle, p) = (app.clone(), panel.clone());
    panel.on_window_event(move |ev| match ev {
        // clicar fora fecha
        WindowEvent::Focused(false) if p.is_visible().unwrap_or(false) => {
            let _ = p.hide();
            if let Some(s) = handle.try_state::<Arc<Shell>>() {
                *s.panel_hidden_at.lock().unwrap() = Some(Instant::now());
            }
        }
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let _ = p.hide();
        }
        _ => {}
    });
    Ok(())
}

pub fn hide_panel(app: &AppHandle) {
    if let Some(p) = app.get_webview_window("panel") {
        let _ = p.hide();
    }
}

/// Abre o painel perto da barra (ou fecha, se já estava nessa aba). Devolve se ficou aberto.
pub fn toggle_panel(app: &AppHandle, shell: &Shell, tab: Option<&str>) -> bool {
    let Some(panel) = app.get_webview_window("panel") else { return false };
    let visible = panel.is_visible().unwrap_or(false);
    let same_tab = tab.is_none_or(|t| t == shell.tab.lock().unwrap().as_str());
    if visible && same_tab {
        let _ = panel.hide();
        return false;
    }
    if !visible && shell.panel_hidden_at.lock().unwrap().is_some_and(|t| t.elapsed() < REOPEN_GUARD) {
        return false;
    }
    if let Some(t) = tab {
        *shell.tab.lock().unwrap() = t.to_string();
    }
    let cfg = shell.core.config();
    let bar = app.get_webview_window("bar").and_then(|b| current_rect(&b)).or_else(|| bar_target(app, &cfg));
    if let Some(bar) = bar {
        let (mons, primary) = monitors(app);
        let cx = (bar.x + bar.w / 2, bar.y + bar.h / 2);
        let mon = mons.iter().find(|m| m.rect.x <= cx.0 && cx.0 < m.rect.right() && m.rect.y <= cx.1 && cx.1 < m.rect.bottom()).or(mons.get(primary));
        if let Some(m) = mon {
            set_rect(&panel, layout::panel_rect(bar, m.work, m.scale));
        }
    }
    if let Some(t) = tab {
        let _ = tauri::Emitter::emit_to(app, "panel", "panel:switch-tab", t);
    }
    let _ = panel.show();
    let _ = panel.set_focus();
    true
}

/// `/reload` do servidor de hooks e o item "Recarregar" da bandeja.
pub fn reload(app: &AppHandle, cfg: &Value) {
    place_bar(app, cfg);
    for label in ["bar", "panel"] {
        if let Some(w) = app.get_webview_window(label) {
            let _ = w.eval("location.reload()");
        }
    }
}

/// Cada segundo: reafirma o topmost e reancora a barra se a área de trabalho, o DPI ou a barra de tarefas mudaram.
pub fn spawn_watcher(app: AppHandle, core: Arc<Core>) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Some(bar) = app.get_webview_window("bar") else { continue };
            if !bar.is_visible().unwrap_or(false) {
                continue;
            }
            raise_topmost(&bar);
            if let Some(target) = bar_target(&app, &core.config()) {
                if current_rect(&bar) != Some(target) {
                    set_rect(&bar, target);
                }
            }
        }
    })
}
