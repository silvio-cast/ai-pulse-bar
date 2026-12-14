//! Comandos do Tauri = o contrato do `src/preload.js` (a ponte `bridge.js` os expõe como `window.pulseApi`).

use crate::shell::{self, Shell};
use crate::autostart;
use aipulse_core::hooks_installer::HooksInstaller;
use aipulse_core::layout::Saved;
use aipulse_core::openai_compat::run_openai_compat;
use aipulse_core::usage::UsageTracker;
use aipulse_core::util::{cut_chars, now_ms};
use aipulse_core::Core;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, State};

type Sh<'a> = State<'a, Arc<Shell>>;

/// Uso das IAs free por provedor. Lê o arquivo a cada envio: quem grava é o `pulse`, em outro processo.
fn usage_summaries(core: &Core, cfg: &Value) -> Value {
    let tracker = UsageTracker::new(Some(core.dir.join("router-usage.json")));
    let mut out = Map::new();
    for p in cfg["customProviders"].as_array().into_iter().flatten() {
        if let Some(id) = p["id"].as_str() {
            out.insert(id.into(), serde_json::to_value(tracker.summary(id, p["dailyLimit"].as_f64(), now_ms())).unwrap_or(Value::Null));
        }
    }
    Value::Object(out)
}

pub fn payload(core: &Core) -> Value {
    let cfg = core.config();
    json!({
        "snapshot": core.store.lock().unwrap().snapshot(),
        "usage": usage_summaries(core, &cfg),
        "hooks": HooksInstaller::for_current_user().status(),
        "config": cfg,
    })
}

pub fn broadcast(app: &AppHandle, core: &Core) {
    let _ = app.emit("state:update", payload(core));
}

fn hook_port(cfg: &Value) -> u16 {
    cfg["hookPort"].as_u64().and_then(|p| u16::try_from(p).ok()).unwrap_or(47891)
}

#[tauri::command]
pub fn state_get(sh: Sh) -> Value {
    payload(&sh.core)
}

#[tauri::command]
pub fn config_get(sh: Sh) -> Value {
    sh.core.config()
}

/// Mesma semântica do Node: `{...config, ...patch}` (cada chave do topo é substituída) e o salvar completa com o padrão.
#[tauri::command]
pub fn config_save(app: AppHandle, sh: Sh, patch: Value) -> Result<Value, String> {
    let cur = sh.core.config();
    let mut next = cur.clone();
    if let (Some(n), Some(p)) = (next.as_object_mut(), patch.as_object()) {
        n.extend(p.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let saved = sh.core.set_config(&next).map_err(|e| e.to_string())?;
    if saved["startWithWindows"] != cur["startWithWindows"] {
        autostart::apply(saved["startWithWindows"] == true);
    }
    let pollers = sh.core.pollers.clone();
    tauri::async_runtime::spawn(async move { pollers.refresh_antigravity().await });
    broadcast(&app, &sh.core);
    Ok(saved)
}

#[tauri::command]
pub async fn quotas_refresh(sh: Sh<'_>) -> Result<Value, String> {
    let p = sh.core.pollers.clone();
    tokio::join!(p.refresh_antigravity(), p.refresh_claude());
    Ok(sh.core.store.lock().unwrap().snapshot())
}

#[tauri::command]
pub async fn provider_test(provider: Value) -> Value {
    let started = Instant::now();
    // shortcut: provedor `api: "anthropic"` roda pelo Claude CLI (fase 4); aqui só o compatível com OpenAI
    if provider["api"] == "anthropic" {
        return json!({"ok": false, "error": "O teste de provedor Anthropic (Claude CLI) chega na fase 4."});
    }
    match run_openai_compat(&reqwest::Client::new(), &provider, "Responda apenas: ok", Duration::from_secs(30)).await {
        Ok(r) => json!({"ok": true, "text": cut_chars(&r.text, 200), "ms": started.elapsed().as_millis() as u64}),
        Err(e) => json!({"ok": false, "error": e.message}),
    }
}

#[tauri::command]
pub fn panel_toggle(app: AppHandle, sh: Sh, tab: Option<String>) -> Value {
    json!({"open": shell::toggle_panel(&app, &sh, tab.as_deref())})
}

#[tauri::command]
pub fn panel_close(app: AppHandle) -> Value {
    shell::hide_panel(&app);
    json!({"open": false})
}

/// `dx`/`dy` em px da interface (lógicos); `set_position` não redimensiona.
#[tauri::command]
pub fn bar_move_by(app: AppHandle, dx: f64, dy: f64) {
    if let Some(w) = app.get_webview_window("bar") {
        if let (Ok(p), Ok(s)) = (w.outer_position(), w.scale_factor()) {
            let _ = w.set_position(PhysicalPosition::new(p.x + (dx * s).round() as i32, p.y + (dy * s).round() as i32));
        }
    }
}

#[tauri::command]
pub fn bar_save_pos(app: AppHandle, sh: Sh) -> Result<Value, String> {
    let cfg = sh.core.config();
    let Some(bar) = app.get_webview_window("bar").and_then(|w| shell::current_rect(&w)) else { return Ok(cfg) };
    let (mons, primary) = shell::monitors(&app);
    let (cx, cy) = (bar.x + bar.w / 2, bar.y + bar.h / 2);
    let mon = mons.iter().find(|m| m.rect.x <= cx && cx < m.rect.right() && m.rect.y <= cy && cy < m.rect.bottom()).or(mons.get(primary));
    let Some(mon) = mon else { return Ok(cfg) };
    let mut next = cfg;
    next["barPosition"] = Saved::from_bar(bar, mon);
    sh.core.set_config(&next).map_err(|e| e.to_string())
}

pub fn reset_bar(app: &AppHandle, core: &Core) -> Result<Value, String> {
    let mut next = core.config();
    next["barPosition"] = Value::Null;
    let saved = core.set_config(&next).map_err(|e| e.to_string())?;
    shell::place_bar(app, &saved);
    broadcast(app, core);
    Ok(saved)
}

#[tauri::command]
pub fn bar_reset_pos(app: AppHandle, sh: Sh) -> Result<Value, String> {
    reset_bar(&app, &sh.core)
}

#[tauri::command]
pub fn hooks_status() -> Value {
    json!(HooksInstaller::for_current_user().status())
}

fn hooks_result(app: &AppHandle, core: &Core, res: std::io::Result<aipulse_core::hooks_installer::HooksStatus>) -> Value {
    broadcast(app, core);
    match res {
        Ok(st) => json!({"ok": true, "status": st}),
        Err(e) => json!({"ok": false, "error": e.to_string()}),
    }
}

#[tauri::command]
pub fn hooks_install(app: AppHandle, sh: Sh) -> Value {
    let port = hook_port(&sh.core.config());
    hooks_result(&app, &sh.core, HooksInstaller::for_current_user().install_all(port))
}

#[tauri::command]
pub fn hooks_uninstall(app: AppHandle, sh: Sh) -> Value {
    hooks_result(&app, &sh.core, HooksInstaller::for_current_user().uninstall_all())
}

#[tauri::command]
pub async fn telegram_detect_chat(sh: Sh<'_>, bot_token: String) -> Result<Value, String> {
    Ok(sh.core.telegram.detect_chat_id(&bot_token).await)
}

#[tauri::command]
pub async fn telegram_test(sh: Sh<'_>, bot_token: String, chat_id: String) -> Result<Value, String> {
    let text = "🚀 <b>AI Pulse Bar conectado!</b>\nVocê vai receber notificações aqui quando o <b>Antigravity</b> ou o <b>Claude Code</b> terminar uma tarefa ou precisar da sua aprovação.";
    let r = sh.core.telegram.send_message_to(text, Some(&bot_token), Some(&chat_id), None).await;
    Ok(json!({"ok": r.ok, "error": r.error}))
}

#[tauri::command]
pub fn provider_select(app: AppHandle, sh: Sh, id: Option<String>) -> Value {
    if let Some(id) = id.filter(|s| !s.is_empty()) {
        sh.core.store.lock().unwrap().last_active_provider = id.to_lowercase();
        broadcast(&app, &sh.core);
    }
    json!({"ok": true})
}

/// Sessões de mentira para ver a barra animar (igual ao `demo:simulate` do Node).
#[tauri::command]
pub fn demo_simulate(sh: Sh) -> Value {
    let store = sh.core.store.clone();
    let send = move |src: &str, ev: Value| store.lock().unwrap().handle_hook_event(src, &ev);
    let proj = "C:\\Projetos\\meu-projeto";
    tauri::async_runtime::spawn(async move {
        let wait = |ms| tokio::time::sleep(Duration::from_millis(ms));
        send("claude", json!({"conversationId": "demo-claude", "hookEventName": "PreToolUse", "cwd": proj, "modelName": "claude-opus",
            "toolCall": {"name": "edit_file", "args": {"Path": "C:\\Projetos\\meu-projeto\\auth.ts"}}}));
        wait(2200).await;
        send("claude", json!({"conversationId": "demo-claude", "hookEventName": "Stop", "cwd": proj}));
        send("groq", json!({"conversationId": "demo-groq", "hookEventName": "SessionStart", "cwd": proj, "action": "Gerando testes rápidos...",
            "quota": {"fiveHourPct": 38, "weeklyPct": 16}}));
        wait(2300).await;
        send("groq", json!({"conversationId": "demo-groq", "hookEventName": "Stop", "cwd": proj}));
        send("antigravity", json!({"conversationId": "demo-agy", "hookEventName": "PreToolUse", "cwd": "C:\\Projetos\\ai-pulse-bar",
            "toolCall": {"name": "run_command", "args": {"toolSummary": "Validando build final"}}}));
        wait(2300).await;
        send("antigravity", json!({"conversationId": "demo-agy", "hookEventName": "Stop", "cwd": "C:\\Projetos\\ai-pulse-bar"}));
    });
    json!({"ok": true})
}

#[tauri::command]
pub fn app_quit(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
pub fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}
