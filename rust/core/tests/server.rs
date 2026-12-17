//! Servidor de hooks + decisões remotas + fluxo completo hook → aviso no Telegram, tudo contra servidores falsos.

mod common;
use aipulse_core::Core;
use common::{start_mock, Mock};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

struct Env {
    core: Core,
    mock: Mock,
    url: String,
    reloaded: Arc<AtomicBool>,
    _dir: tempfile::TempDir,
}

async fn env(telegram: Value) -> Env {
    let (mock, base) = start_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut tg = json!({"enabled": true, "botToken": "TOKEN", "chatId": "1", "notifyOnDone": true, "notifyOnWaiting": true, "minDurationSecs": 0});
    tg.as_object_mut().unwrap().extend(telegram.as_object().unwrap().clone());
    std::fs::write(dir.path().join("config.json"), json!({"telegram": tg, "customProviders": [{"id": "groq", "name": "Groq", "apiKey": "k", "baseUrl": format!("{base}/v1"), "model": "m"}]}).to_string()).unwrap();
    let core = Core::new(dir.path(), Some(base));
    core.start_background();
    let reloaded = Arc::new(AtomicBool::new(false));
    let flag = reloaded.clone();
    let (addr, _h) = core.start_hook_server(0, Arc::new(move |c| flag.store(c == "reload", Ordering::SeqCst))).await.unwrap();
    Env { core, mock, url: format!("http://{addr}"), reloaded, _dir: dir }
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

fn post(url: &str, ct: &str, body: &str) -> reqwest::RequestBuilder {
    reqwest::Client::new().post(url).header("content-type", ct).body(body.to_string())
}

/// callback_data do botão [linha][coluna] da última mensagem enviada com botões.
fn button(m: &Mock, row: usize, col: usize) -> String {
    let calls = m.calls_of("sendMessage");
    let last = calls.iter().rev().find(|c| c.get("reply_markup").is_some()).expect("mensagem com botões");
    last["reply_markup"]["inline_keyboard"][row][col]["callback_data"].as_str().unwrap().to_string()
}

fn click(core: &Core, data: &str) -> aipulse_core::telegram::Decision {
    let parts: Vec<&str> = data.split(':').collect();
    core.decisions.decide(parts[0], parts[1], &parts[2..])
}

#[tokio::test]
async fn porta_do_pulse_exige_json_e_repassa_a_aprovacao() {
    let e = env(json!({})).await;
    let u = &e.url;
    assert_eq!(post(&format!("{u}/router/approval"), "text/plain", "{}").send().await.unwrap().status(), 415); // site no navegador
    assert_eq!(post(&format!("{u}/router/approval"), "application/json", "{ruim").send().await.unwrap().status(), 400);
    assert_eq!(post(&format!("{u}/router/approval"), "application/json", r#"{"id":"a1"}"#).send().await.unwrap().status(), 400); // sem files
    let r: Value = post(&format!("{u}/router/approval"), "application/json", r#"{"id":"a1","cwd":"C:\\x","files":[{"status":"M","path":"a.js"}],"task":"t","model":"m"}"#).send().await.unwrap().json().await.unwrap();
    assert_eq!(r, json!({"ok": true, "telegram": true}));
    assert_eq!(button(&e.mock, 0, 0), "keep:a1");

    let get = |p: &str| reqwest::get(format!("{u}{p}"));
    assert_eq!(get("/router/approval/a1").await.unwrap().json::<Value>().await.unwrap(), json!({"decision": null}));
    assert!(click(&e.core, "discard:a1").ok);
    assert!(!click(&e.core, "keep:a1").ok); // já decidida
    assert_eq!(get("/router/approval/a1").await.unwrap().json::<Value>().await.unwrap(), json!({"decision": "discard"}));
    let done: Value = post(&format!("{u}/router/approval/a1/done"), "application/json", r#"{"action":"discard","ok":true}"#).send().await.unwrap().json().await.unwrap();
    assert_eq!(done, json!({"ok": true}));
    assert_eq!(get("/router/approval/a1").await.unwrap().json::<Value>().await.unwrap(), json!({"decision": null})); // esquecida
    assert_eq!(get("/router/approval/../../x").await.unwrap().status(), 404);
    assert_eq!(get("/router/nada").await.unwrap().status(), 404);
    assert_eq!(get("/router/context").await.unwrap().json::<Value>().await.unwrap()["quotas"]["claude"]["status"], "loading");
    assert_eq!(post(&format!("{u}/router/tokens"), "application/json", r#"{"tokens": 5}"#).send().await.unwrap().json::<Value>().await.unwrap(), json!({"ok": true}));
}

#[tokio::test]
async fn health_reload_e_hook_aceitam_o_que_o_hook_sender_manda() {
    let e = env(json!({})).await;
    let u = &e.url;
    assert_eq!(reqwest::get(format!("{u}/health")).await.unwrap().json::<Value>().await.unwrap(), json!({"ok": true, "app": "ai-pulse-bar"}));
    assert_eq!(reqwest::get(format!("{u}/nada")).await.unwrap().status(), 404);
    post(&format!("{u}/reload"), "application/json", "").send().await.unwrap();
    assert!(e.reloaded.load(Ordering::SeqCst));

    // /hook: qualquer content-type; o payload pode vir embrulhado ({source, payload}) ou solto
    let body = json!({"source": "claude", "payload": {"session_id": "s1", "cwd": "C:\\x\\demo", "hook_event_name": "UserPromptSubmit", "prompt": "oi"}});
    assert_eq!(post(&format!("{u}/hook"), "text/plain", &body.to_string()).send().await.unwrap().status(), 200);
    assert_eq!(post(&format!("{u}/hook"), "application/json", "{ruim").send().await.unwrap().status(), 200); // ignora e segue
    post(&format!("{u}/hook"), "application/json", r#"{"conversationId":"a1","hookEventName":"PreInvocation"}"#).send().await.unwrap();
    let snap = e.core.store.lock().unwrap().snapshot();
    assert_eq!(snap["claude"]["workingCount"], 1);
    assert_eq!(snap["antigravity"]["workingCount"], 1); // sem "source": antigravity
    assert_eq!(snap["claude"]["sessions"][0]["project"], "demo");
}

#[tokio::test]
async fn do_hook_ao_telegram_com_resumo_da_resposta() {
    let e = env(json!({})).await;
    let hook = |p: Value| post(&format!("{}/hook", e.url), "application/json", &json!({"source": "claude", "payload": p}).to_string()).send();
    hook(json!({"session_id": "s", "cwd": "C:\\x\\ai-pulse-bar", "hook_event_name": "UserPromptSubmit", "prompt": "faz o resumo"})).await.unwrap();
    hook(json!({"session_id": "s", "hook_event_name": "Stop", "last_assistant_message": "y".repeat(800)})).await.unwrap();
    wait_until(|| e.mock.texts().iter().any(|t| t.contains("terminou"))).await;
    let msg = e.mock.texts().into_iter().find(|t| t.contains("terminou")).unwrap();
    assert!(msg.contains("ai-pulse-bar") && msg.contains("faz o resumo") && msg.contains("<b>Resumo</b>"), "{msg}");

    // "precisa de você"
    hook(json!({"session_id": "s", "hook_event_name": "Notification", "message": "aprova o comando?"})).await.unwrap();
    wait_until(|| e.mock.texts().iter().any(|t| t.contains("precisa de você") && t.contains("aprova o comando?"))).await;
}

#[tokio::test]
async fn permissao_do_claude_code_permitir_negar_e_prazo() {
    let e = env(json!({})).await;
    let perm = |tool: &str, input: Value| {
        let (u, body) = (format!("{}/router/permission", e.url), json!({"tool_name": tool, "tool_input": input, "cwd": "C:\\x\\demo"}));
        tokio::spawn(async move { post(&u, "application/json", &body.to_string()).send().await.unwrap().json::<Value>().await.unwrap() })
    };

    let allow = perm("Bash", json!({"command": "npm test <x>"}));
    wait_until(|| !e.mock.texts().is_empty()).await;
    let text = e.mock.texts().pop().unwrap();
    assert!(text.contains("pede permissão") && text.contains("npm test &lt;x&gt;") && text.contains("demo"), "{text}");
    let data = button(&e.mock, 0, 0);
    assert!(data.starts_with("perm_allow:") && data.len() <= 64);
    assert_eq!(click(&e.core, &data).label.as_deref(), Some("✅ Permitido"));
    assert_eq!(allow.await.unwrap(), json!({"behavior": "allow"}));
    assert!(!click(&e.core, &data).ok); // clicar de novo: já decidida

    let deny = perm("Edit", json!({"file_path": "a.rs"}));
    wait_until(|| e.mock.texts().len() == 2).await;
    click(&e.core, &button(&e.mock, 0, 1));
    assert_eq!(deny.await.unwrap(), json!({"behavior": "deny"}));

    // prazo: sem clique volta {} (o diálogo do terminal decide) e os botões viram "Sem resposta"
    let r = e.core.decisions.permission_ask_with_wait(&json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}), Duration::from_millis(150)).await;
    assert_eq!(r, json!({}));
    let edits = e.mock.calls_of("editMessageReplyMarkup");
    assert!(edits.last().unwrap()["reply_markup"]["inline_keyboard"][0][0]["text"].as_str().unwrap().contains("Sem resposta"));
}

#[tokio::test]
async fn permissao_desligada_ou_sem_telegram_cai_no_terminal_sem_esperar() {
    for tg in [json!({"remotePermissions": false}), json!({"enabled": false})] {
        let e = env(tg).await;
        let r: Value = post(&format!("{}/router/permission", e.url), "application/json", r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#).send().await.unwrap().json().await.unwrap();
        assert_eq!(r, json!({}));
        assert!(e.mock.texts().is_empty());
    }
}

#[tokio::test]
async fn perguntas_do_claude_code_respondidas_pelo_telegram() {
    let e = env(json!({})).await;
    let ask = |input: Value| {
        let (u, body) = (format!("{}/router/permission", e.url), json!({"tool_name": "AskUserQuestion", "tool_input": input}));
        tokio::spawn(async move { post(&u, "application/json", &body.to_string()).send().await.unwrap().json::<Value>().await.unwrap() })
    };
    let input = json!({"questions": [
        {"question": "Linguagem?", "header": "Lang", "options": [{"label": "Rust"}, {"label": "Go", "description": "outra"}]},
        {"question": "Zip?", "options": [{"label": "Código"}, {"label": "Instalador"}]}
    ]});
    let h = ask(input.clone());
    wait_until(|| e.mock.texts().len() == 1).await;
    assert!(e.mock.texts()[0].contains("(1/2)") && e.mock.texts()[0].contains("Linguagem?"));
    let first = button(&e.mock, 1, 0); // 2ª opção
    assert!(first.ends_with(":0:1"));
    assert_eq!(click(&e.core, &first).label.as_deref(), Some("✅ Go"));
    wait_until(|| e.mock.texts().len() == 2).await; // só manda a 2ª depois da 1ª
    assert!(e.mock.texts()[1].contains("(2/2)"));
    click(&e.core, &button(&e.mock, 0, 0));
    let out = h.await.unwrap();
    assert_eq!(out["behavior"], "allow");
    assert_eq!(out["updatedInput"]["answers"], json!({"Linguagem?": "Go", "Zip?": "Código"}));
    assert_eq!(out["updatedInput"]["questions"], input["questions"]); // o resto da entrada volta inteiro

    // "✏️ Outra resposta" (no lugar do "Responder no terminal"): o texto escrito vira a resposta
    let h = ask(input.clone());
    wait_until(|| e.mock.texts().len() == 3).await;
    let w = button(&e.mock, 2, 0);
    assert!(w.ends_with(":0:w"), "{w}");
    let id = w.split(':').nth(1).unwrap().to_string();
    assert_eq!(e.core.decisions.decide("ask", &id, &["0", "x", "Zig, por favor"]).label.as_deref(), Some("✅ Zig, por favor"));
    wait_until(|| e.mock.texts().len() == 4).await;
    click(&e.core, &button(&e.mock, 0, 0));
    assert_eq!(h.await.unwrap()["updatedInput"]["answers"], json!({"Linguagem?": "Zig, por favor", "Zip?": "Código"}));

    // multiSelect não vai pelo Telegram: só um aviso para responder no terminal, sem botões
    let n = e.mock.texts().len();
    let r = ask(json!({"questions": [{"question": "q", "multiSelect": true, "options": [{"label": "a"}]}]})).await.unwrap();
    assert_eq!(r, json!({}));
    assert_eq!(e.mock.texts().len(), n + 1);
    assert!(e.mock.texts()[n].contains("responda no terminal"));
}

#[tokio::test]
async fn se_o_hook_cair_os_botoes_viram_respondido_no_terminal() {
    let e = env(json!({})).await;
    // o Claude Code mata o hook quando você responde no terminal: a conexão cai antes do clique
    let client = reqwest::Client::builder().timeout(Duration::from_millis(250)).build().unwrap();
    let res = client.post(format!("{}/router/permission", e.url)).header("content-type", "application/json").body(r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#).send().await;
    assert!(res.is_err());
    wait_until(|| e.mock.calls_of("editMessageReplyMarkup").iter().any(|c| c["reply_markup"]["inline_keyboard"][0][0]["text"].as_str().unwrap().contains("Respondido no terminal"))).await;
    assert!(!click(&e.core, &button(&e.mock, 0, 0)).ok); // o clique tardio não vale
}
