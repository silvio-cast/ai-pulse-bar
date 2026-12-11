//! O executável de verdade (`ai-pulse-bar-hook`) contra o servidor de hooks real do núcleo (porta 0) e o Telegram falso.

#[path = "../../core/tests/common/mod.rs"]
mod common;

use aipulse_core::Core;
use common::{start_mock, Mock};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Env {
    core: Core,
    mock: Mock,
    port: u16,
    _dir: tempfile::TempDir,
}

async fn env(telegram: bool) -> Env {
    let (mock, base) = start_mock().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.json"), json!({"telegram": {"enabled": telegram, "botToken": "T", "chatId": "1", "permissionWaitSecs": 30}}).to_string()).unwrap();
    let core = Core::new(dir.path(), Some(base));
    let (addr, _h) = core.start_hook_server(0, Arc::new(|_| {})).await.unwrap();
    Env { core, mock, port: addr.port(), _dir: dir }
}

/// Roda o sender, entrega `stdin` e (se `close`) fecha; devolve (stdout, tempo).
fn run_sender(args: &[&str], stdin: &str, close: bool) -> (String, Duration) {
    let t = Instant::now();
    let mut c = Command::new(env!("CARGO_BIN_EXE_ai-pulse-bar-hook")).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut si = c.stdin.take().unwrap();
    si.write_all(stdin.as_bytes()).unwrap();
    if close {
        drop(si);
        let out = c.wait_with_output().unwrap();
        return (String::from_utf8(out.stdout).unwrap(), t.elapsed());
    }
    let out = c.wait_with_output().unwrap(); // stdin aberto: o sender tem que sair sozinho
    drop(si);
    (String::from_utf8(out.stdout).unwrap(), t.elapsed())
}

async fn sender(args: Vec<String>, stdin: String, close: bool) -> (Value, Duration) {
    let (out, t) = tokio::task::spawn_blocking(move || run_sender(&args.iter().map(String::as_str).collect::<Vec<_>>(), &stdin, close)).await.unwrap();
    (serde_json::from_str(&out).unwrap_or_else(|_| panic!("stdout não é JSON: {out:?}")), t)
}

fn args(source: &str, port: u16) -> Vec<String> {
    vec![format!("--{source}"), format!("--port={port}")]
}

async fn wait_until(mut f: impl FnMut() -> bool) {
    for _ in 0..300 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("condição não aconteceu a tempo");
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_repassa_o_evento_e_libera_pre_tool_use_e_stop() {
    let e = env(false).await;
    for ev in ["PreToolUse", "Stop"] {
        let (v, _) = sender(args("antigravity", e.port), json!({"hookEventName": ev, "conversationId": "c1", "toolName": "run_command"}).to_string(), true).await;
        assert_eq!(v, json!({"decision": "allow"}), "{ev}");
    }
    let (v, _) = sender(args("antigravity", e.port), json!({"hookEventName": "PostToolUse", "conversationId": "c1"}).to_string(), true).await;
    assert_eq!(v, json!({}));
    // o servidor real recebeu e criou a sessão
    wait_until(|| e.core.store.lock().unwrap().snapshot()["allSessions"].as_array().is_some_and(|a| a.iter().any(|s| s["provider"] == "antigravity"))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_repassa_o_evento_e_responde_vazio() {
    let e = env(false).await;
    let payload = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": "C:\\x\\demo", "prompt": "olá ção"});
    let (v, _) = sender(args("claude", e.port), payload.to_string(), true).await;
    assert_eq!(v, json!({}));
    wait_until(|| e.core.store.lock().unwrap().snapshot()["allSessions"].as_array().is_some_and(|a| a.iter().any(|s| s["provider"] == "claude" && s["status"] == "working"))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn app_fechado_ou_stdin_ruim_nunca_trava_e_sempre_json() {
    // porta sem ninguém: abre e fecha
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (v, t) = sender(args("claude", port), json!({"hook_event_name": "Stop"}).to_string(), true).await;
    assert_eq!(v, json!({}));
    assert!(t < Duration::from_secs(3), "demorou {t:?}");
    let (v, _) = sender(args("antigravity", port), json!({"hookEventName": "Stop"}).to_string(), true).await;
    assert_eq!(v, json!({"decision": "allow"})); // sem app, a IA segue
    // permissão sem app: {} e o diálogo normal do terminal segue
    let (v, _) = sender(args("claude", port), json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash"}).to_string(), true).await;
    assert_eq!(v, json!({}));
    // lixo, vazio e porta inválida
    let (v, _) = sender(args("claude", port), "isto não é json {".into(), true).await;
    assert_eq!(v, json!({}));
    let (v, _) = sender(vec!["--antigravity".into(), "--port=abc".into()], String::new(), true).await;
    assert_eq!(v, json!({}));
}

#[tokio::test(flavor = "multi_thread")]
async fn stdin_que_nunca_fecha_nao_prende_a_ia() {
    let e = env(false).await;
    // stdin aberto e parado: o limite de 250 ms vale e o que já chegou é usado
    let (v, t) = sender(args("antigravity", e.port), json!({"hookEventName": "Stop"}).to_string(), false).await;
    assert_eq!(v, json!({"decision": "allow"}));
    assert!(t < Duration::from_secs(3), "demorou {t:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn permissao_do_claude_espera_o_telegram_e_imprime_a_decisao() {
    let e = env(true).await;
    let ask = json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "ls"}, "cwd": "C:\\x\\demo"});

    for (button_col, expected) in [(0usize, json!({"behavior": "allow"})), (1, json!({"behavior": "deny", "message": "Negado pelo Telegram"}))] {
        let before = e.mock.calls_of("sendMessage").len();
        let h = tokio::spawn({
            let (a, s) = (args("claude", e.port), ask.to_string());
            async move { sender(a, s, true).await }
        });
        wait_until(|| e.mock.calls_of("sendMessage").len() > before).await;
        let data = {
            let calls = e.mock.calls_of("sendMessage");
            calls.last().unwrap()["reply_markup"]["inline_keyboard"][0][button_col]["callback_data"].as_str().unwrap().to_string()
        };
        let p: Vec<&str> = data.split(':').collect();
        e.core.decisions.decide(p[0], p[1], &p[2..]);
        let (v, _) = h.await.unwrap();
        assert_eq!(v, json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": expected}}));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pergunta_do_claude_devolve_updated_input() {
    let e = env(true).await;
    let input = json!({"questions": [{"question": "Qual?", "header": "h", "multiSelect": false, "options": [{"label": "A", "description": ""}, {"label": "B", "description": ""}]}]});
    let ask = json!({"hook_event_name": "PermissionRequest", "tool_name": "AskUserQuestion", "tool_input": input});
    let h = tokio::spawn({
        let (a, s) = (args("claude", e.port), ask.to_string());
        async move { sender(a, s, true).await }
    });
    wait_until(|| !e.mock.calls_of("sendMessage").is_empty()).await;
    let data = e.mock.calls_of("sendMessage").last().unwrap()["reply_markup"]["inline_keyboard"][1][0]["callback_data"].as_str().unwrap().to_string();
    let p: Vec<&str> = data.split(':').collect();
    e.core.decisions.decide(p[0], p[1], &p[2..]);
    let (v, _) = h.await.unwrap();
    let d = &v["hookSpecificOutput"]["decision"];
    assert_eq!(d["behavior"], "allow");
    assert_eq!(d["updatedInput"]["answers"]["Qual?"], "B");
}
