//! `pulse.exe` de verdade, de ponta a ponta, sem tocar nos dados reais: APPDATA/USERPROFILE/HOME temporários,
//! repositório git temporário, servidor do app (o `Core` real ou um falso), IA free falsa e Claude falso
//! (este mesmo executável, copiado para `<home>/.local/bin/claude.exe`; `harness = false`).

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/fake_claude.rs"]
mod fake_claude;

use aipulse_core::core::{Core, Sources};
use axum::{body::Bytes, extract::State, http::HeaderMap, routing::any, Json, Router};
use fake_claude::calls;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct World {
    home: tempfile::TempDir,
    appdata: tempfile::TempDir,
    ctl: tempfile::TempDir,
    repo: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git").args(args).current_dir(dir).output().unwrap().status.success());
}

fn world(port: u16, providers: Value) -> World {
    let w = World { home: tempfile::tempdir().unwrap(), appdata: tempfile::tempdir().unwrap(), ctl: tempfile::tempdir().unwrap(), repo: tempfile::tempdir().unwrap() };
    let bin = w.home.path().join(".local").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), bin.join("claude.exe")).unwrap();
    assert!(bin.join("claude.exe").exists(), "sem o claude falso o pulse cairia no claude real");
    let cfg_dir = w.appdata.path().join("ai-pulse-bar");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(cfg_dir.join("config.json"), json!({"hookPort": port, "customProviders": providers}).to_string()).unwrap();
    git(w.repo.path(), &["init", "-q"]);
    git(w.repo.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(w.repo.path().join("a.js"), "um\n").unwrap();
    w
}

/// Roda o pulse. `stdin`: `None` = mantém aberto até o fim (decisão vem do "Telegram").
fn pulse_in(w: &World, cwd: &Path, args: &[&str], stdin: Option<&str>) -> (i32, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pulse"))
        .args(args)
        .current_dir(cwd)
        .env("APPDATA", w.appdata.path())
        .env("USERPROFILE", w.home.path())
        .env("HOME", w.home.path())
        .env(fake_claude::ENV, w.ctl.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let keep_open = match stdin {
        Some(s) => {
            input.write_all(s.as_bytes()).unwrap();
            drop(input); // EOF
            None
        }
        None => Some(input),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output().unwrap()));
    let out = rx.recv_timeout(Duration::from_secs(60)).expect("pulse travou");
    drop(keep_open);
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap_or(-1), text)
}

fn pulse(w: &World, args: &[&str], stdin: &str) -> (i32, String) {
    pulse_in(w, w.repo.path(), args, Some(stdin))
}

fn read(p: PathBuf) -> String {
    std::fs::read_to_string(p).unwrap()
}

/// App real (o `Core` do Rust) numa pasta temporária, com a cota do Claude boa.
fn real_app(rt: &tokio::runtime::Runtime) -> (Core, u16, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let src = Sources { brain_dir: dir.path().join("brain"), claude_dir: dir.path().join("claude"), usage_url: None };
    let core = Core::with_sources(dir.path(), None, src);
    let (addr, _) = rt.block_on(core.start_hook_server(0, Arc::new(|_| {}))).unwrap();
    core.store.lock().unwrap().update_quota("claude", &json!({"status": "ok", "fiveHourPct": 10, "weeklyPct": 10}));
    (core, addr.port(), dir)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn ajuda_e_dry_com_o_app_aberto(rt: &tokio::runtime::Runtime) {
    let (_core, port, _d) = real_app(rt);
    let w = world(port, json!([]));
    let (code, out) = pulse(&w, &["--help"], "");
    assert_eq!(code, 0);
    assert!(out.contains("pulse --dry \"pedido\""));
    let (code, out) = pulse(&w, &["--dry", "corrige", "o", "bug", "no", "a.js"], "");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Tipo: trabalho de código (pequena)") && out.contains("Executa: sonnet (claude)") && out.contains("Revisa: opus"), "{out}");
    assert!(!out.contains("\x1b["), "sem terminal não pinta");
    assert!(calls(w.ctl.path()).is_empty());
}

fn pergunta_free_avisa_a_barra_e_conta_o_uso(rt: &tokio::runtime::Runtime) {
    let (core, port, _d) = real_app(rt);
    let (_mock, base) = rt.block_on(common::start_mock());
    let w = world(port, json!([{"id": "groq", "apiKey": "k", "baseUrl": format!("{base}/v1"), "model": "m"}]));
    let (code, out) = pulse(&w, &["!free qual a capital da França?"], "");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("● - **item** com `código`") && out.contains("m · ") && out.contains("10 tokens"), "{out}");
    assert!(core.store.lock().unwrap().snapshot().to_string().contains("router-"), "a barra recebeu a tarefa");
    let usage: Value = serde_json::from_str(&read(w.appdata.path().join("ai-pulse-bar").join("router-usage.json"))).unwrap();
    assert!(usage["groq"]["days"].is_object());
    assert!(calls(w.ctl.path()).is_empty());
}

fn codigo_descartar_pelo_terminal_e_sair_sem_decidir(rt: &tokio::runtime::Runtime) {
    let (_core, port, _d) = real_app(rt);
    let w = world(port, json!([]));
    std::fs::write(w.ctl.path().join("edits.json"), json!({"a.js": "dois\n"}).to_string()).unwrap();
    let (code, out) = pulse(&w, &["corrige o bug no a.js"], "x\nd\n");
    assert_eq!(code, 0, "{out}");
    for s in ["Arquivos (1):", "~ a.js", "Revisão (opus):\nAPROVADO", "Nada foi commitado.", "↩️ Descartado: arquivos restaurados."] {
        assert!(out.contains(s), "faltou {s:?} em {out}");
    }
    assert_eq!(read(w.repo.path().join("a.js")), "um\n");
    assert_eq!(calls(w.ctl.path()).len(), 2); // execução + revisão, no claude falso

    // stdin fechado (como Ctrl+Z/terminal fechado): sai sem decidir e as mudanças ficam
    let (code, out) = pulse(&w, &["corrige o bug no a.js"], "");
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("Saiu sem decidir: as mudanças ficaram no projeto."), "{out}");
    assert_eq!(read(w.repo.path().join("a.js")), "dois\n");
}

#[derive(Clone, Default)]
struct FakeApp {
    posts: Arc<Mutex<Vec<(String, String, Value)>>>,
}

async fn fake_app(State(s): State<FakeApp>, uri: axum::http::Uri, headers: HeaderMap, body: Bytes) -> Json<Value> {
    let path = uri.path().to_string();
    let ctype = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    if !body.is_empty() {
        s.posts.lock().unwrap().push((path.clone(), ctype, serde_json::from_slice(&body).unwrap_or(Value::Null)));
    }
    Json(match path.as_str() {
        "/router/context" => json!({"quotas": {"claude": {"status": "ok", "fiveHourPct": 10, "weeklyPct": 10}}}),
        "/router/approval" => json!({"ok": true, "telegram": true}),
        p if p.starts_with("/router/approval/") && !p.ends_with("/done") => json!({"decision": "keep"}),
        _ => json!({"ok": true}),
    })
}

fn codigo_mantido_pelo_telegram(rt: &tokio::runtime::Runtime) {
    let state = FakeApp::default();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = Router::new().fallback(any(fake_app)).with_state(state.clone());
    rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let w = world(port, json!([]));
    std::fs::write(w.ctl.path().join("edits.json"), json!({"a.js": "dois\n", ".env.local": "x"}).to_string()).unwrap();
    let (code, out) = pulse_in(&w, w.repo.path(), &["corrige o bug no a.js"], None);
    assert_eq!(code, 0, "{out}");
    for s in ["🔒 Desfeito automaticamente (sigiloso): .env.local", "Decida aqui ou no Telegram.", "(decidido no Telegram)", "✅ Mantido (sem commit)."] {
        assert!(out.contains(s), "faltou {s:?} em {out}");
    }
    assert_eq!(read(w.repo.path().join("a.js")), "dois\n");
    assert!(!w.repo.path().join(".env.local").exists());

    let posts = state.posts.lock().unwrap().clone();
    assert!(posts.iter().all(|(_, ct, _)| ct.starts_with("application/json")), "/router/* só aceita JSON");
    let approval = &posts.iter().find(|(p, ..)| p == "/router/approval").unwrap().2;
    let id = approval["id"].as_str().unwrap();
    assert!(!id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    assert_eq!(approval["blockedFiles"], json!([".env.local"]));
    assert!(approval["createdAt"].is_i64() && approval["files"][0]["path"] == "a.js" && approval["task"] == "corrige o bug no a.js");
    let done = &posts.iter().find(|(p, ..)| p == &format!("/router/approval/{id}/done")).unwrap().2;
    assert_eq!(done, &json!({"action": "keep", "ok": true}));
    let hooks: Vec<&Value> = posts.iter().filter(|(p, ..)| p == "/hook").map(|(.., b)| b).collect();
    assert_eq!(hooks.iter().map(|h| h["payload"]["hookEventName"].as_str().unwrap()).collect::<Vec<_>>(), ["UserPromptSubmit", "Stop"]);
    assert!(posts.iter().any(|(p, _, b)| p == "/router/tokens" && b["tokens"] == 210));
}

fn app_fechado_sem_git_e_modo_interativo(rt: &tokio::runtime::Runtime) {
    let (_mock, base) = rt.block_on(common::start_mock());
    let w = world(free_port(), json!([{"id": "groq", "apiKey": "k", "baseUrl": format!("{base}/v1"), "model": "m"}]));
    // app fechado: cota do Claude lida direto (sem login na pasta temporária), free responde
    let (code, out) = pulse(&w, &["!free qual a capital da França?"], "");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("● - **item** com `código`"), "{out}");
    let (code, out) = pulse(&w, &["--dry", "corrige o bug no a.js"], "");
    assert_eq!(code, 0);
    assert!(out.contains("sonnet (sem login)"), "{out}");

    let nogit = tempfile::tempdir().unwrap();
    let (_, port, _d) = real_app(rt);
    std::fs::write(w.appdata.path().join("ai-pulse-bar").join("config.json"), json!({"hookPort": port}).to_string()).unwrap();
    let (code, out) = pulse_in(&w, nogit.path(), &["corrige o bug no a.js"], Some(""));
    assert_eq!(code, 1);
    assert!(out.contains("Essa pasta não usa Git") && out.contains("Rode: git init"), "{out}");

    let (code, out) = pulse(&w, &[], "/ajuda\n/dry corrige o bug no a.js\n/cota\n/sair\n");
    assert_eq!(code, 0, "{out}");
    for s in [format!("pulse v{}", env!("CARGO_PKG_VERSION")).as_str(), "Claude 5h 10% · semana 10%", "/dry pedido", "Executa: sonnet (claude)", "● Claude 5h 10%"] {
        assert!(out.contains(s), "faltou {s:?} em {out}");
    }
    assert!(calls(w.ctl.path()).is_empty());
}

fn main() {
    if fake_claude::run_if_fake() {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    macro_rules! run {
        ($($t:ident),*) => {{
            let mut n = 0;
            $( print!("test {} ... ", stringify!($t)); $t(&rt); println!("ok"); n += 1; )*
            println!("\ntest result: ok. {n} passed");
        }};
    }
    run!(
        ajuda_e_dry_com_o_app_aberto,
        pergunta_free_avisa_a_barra_e_conta_o_uso,
        codigo_descartar_pelo_terminal_e_sair_sem_decidir,
        codigo_mantido_pelo_telegram,
        app_fechado_sem_git_e_modo_interativo
    );
}
