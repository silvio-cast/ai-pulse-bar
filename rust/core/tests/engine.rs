//! RouterEngine de ponta a ponta com repositório git temporário, Claude falso e IA free falsa.
//! `harness = false`: o mesmo executável é o teste e o `claude` falso (ver `common/fake_claude.rs`).

mod common;
#[path = "common/fake_claude.rs"]
mod fake_claude;

use aipulse_core::router::engine::RouterEngine;
use aipulse_core::usage::UsageTracker;
use aipulse_core::util::now_ms;
use fake_claude::{arg, calls};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git").args(args).current_dir(dir).output().unwrap().status.success());
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(d.path().join("a.js"), "um\n").unwrap();
    std::fs::write(d.path().join(".env"), "ORIGINAL").unwrap();
    d
}

struct Env {
    engine: RouterEngine,
    ctl: tempfile::TempDir,
    data: tempfile::TempDir,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    tokens: Arc<Mutex<Vec<i64>>>,
}

fn setup(cwd: &Path, config: Value) -> Env {
    let ctl = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    std::env::set_var(fake_claude::ENV, ctl.path()); // herdado pelo claude falso
    let mut engine = RouterEngine::new(cwd.to_path_buf(), config, Some(data.path().join("router-usage.json")), Some(data.path().join("router-cooldowns.json")));
    engine.claude_bin = std::env::current_exe().unwrap();
    engine.quotas = json!({"claude": {"status": "ok", "fiveHourPct": 10, "weeklyPct": 10}});
    let (events, tokens) = (Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])));
    let (e, t) = (events.clone(), tokens.clone());
    engine.emit = Box::new(move |p, v| e.lock().unwrap().push((p.to_string(), v)));
    engine.on_claude_tokens = Box::new(move |n| t.lock().unwrap().push(n));
    Env { engine, ctl, data, events, tokens }
}

fn edits(env: &Env, v: Value) {
    std::fs::write(env.ctl.path().join("edits.json"), v.to_string()).unwrap();
}

fn files(p: &Value) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = p["files"].as_array().unwrap().iter().map(|f| (f["status"].as_str().unwrap().into(), f["path"].as_str().unwrap().into())).collect();
    v.sort();
    v
}

async fn trabalho_pequeno_diff_sigiloso_desfeito_revisao_e_descartar() {
    let dir = repo();
    let p = dir.path();
    let mut env = setup(p, json!({"customProviders": []}));
    edits(&env, json!({"a.js": "dois\n", ".env": "VAZOU", "novo.js": "+novo\n"}));
    let r = env.engine.run("corrige o bug no a.js").await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!((r.kind, r.model.as_str()), ("code", "sonnet"));
    let pend = r.pending.clone().unwrap();
    assert_eq!(files(&pend), [("A".into(), "novo.js".into()), ("M".into(), "a.js".into())]);
    assert_eq!(r.blocked_files, [".env"]);
    assert_eq!(std::fs::read_to_string(p.join(".env")).unwrap(), "ORIGINAL"); // sigiloso voltou sozinho
    assert_eq!(pend["review"], "Revisão (opus):\nAPROVADO");
    assert_eq!(pend["blockedFiles"], json!([".env"]));
    assert!(pend["id"].as_str().unwrap().chars().all(|c| c.is_ascii_alphanumeric()));

    let c = calls(env.ctl.path());
    assert_eq!(c.len(), 2);
    assert_eq!((c[0]["mode"].as_str(), arg(&c[0], "--model"), arg(&c[0], "--tools")), (Some("code"), "sonnet".into(), "Read,Glob,Grep,Edit,Write".into()));
    assert_eq!(arg(&c[0], "--permission-mode"), "acceptEdits");
    assert!(c[0]["args"].as_array().unwrap().iter().any(|a| a == "Edit(**/.env*)"));
    assert_eq!(c[0]["prompt"], "corrige o bug no a.js");
    assert_eq!(Path::new(c[0]["cwd"].as_str().unwrap()).canonicalize().unwrap(), p.canonicalize().unwrap());
    assert_eq!((c[1]["mode"].as_str(), arg(&c[1], "--model"), arg(&c[1], "--tools")), (Some("review"), "opus".into(), String::new()));
    let review_prompt = c[1]["prompt"].as_str().unwrap();
    assert!(review_prompt.contains("Diff:") && review_prompt.contains("+novo") && !review_prompt.contains("VAZOU"));
    assert_eq!(*env.tokens.lock().unwrap(), [210, 210]); // execução + revisão: 100 + 10 + 10% de 1000
    let ev = env.events.lock().unwrap().clone();
    assert_eq!(ev.iter().map(|(_, v)| v["hookEventName"].as_str().unwrap()).collect::<Vec<_>>(), ["UserPromptSubmit", "Stop"]);
    assert_eq!((ev[0].0.as_str(), ev[0].1["action"].as_str()), ("claude", Some("Router: sonnet editando")));

    // com mudança pendente no projeto, não começa outra
    let again = env.engine.run("corrige o bug no a.js").await;
    assert!(again.error.unwrap().contains("esperando Manter/Descartar"));

    let id = pend["id"].as_str().unwrap();
    env.engine.discard(id).unwrap();
    assert_eq!(std::fs::read_to_string(p.join("a.js")).unwrap(), "um\n");
    assert!(!p.join("novo.js").exists());
    assert_eq!(env.engine.discard(id).unwrap_err(), "Essa mudança já foi decidida.");
    assert!(Command::new("git").args(["rev-parse", "--verify", "HEAD"]).current_dir(p).output().unwrap().stdout.is_empty()); // nada commitado
}

async fn descartar_recusa_se_mexeram_depois_e_manter_preserva() {
    let dir = repo();
    let p = dir.path();
    let mut env = setup(p, json!({"customProviders": []}));
    edits(&env, json!({"a.js": "dois\n"}));
    let r = env.engine.run("corrige o bug no a.js").await;
    let id = r.pending.unwrap()["id"].as_str().unwrap().to_string();
    std::fs::write(p.join("a.js"), "minha edição\n").unwrap();
    assert!(env.engine.discard(&id).unwrap_err().starts_with("Os arquivos mudaram depois da tarefa"));
    env.engine.keep(&id).unwrap();
    assert_eq!(std::fs::read_to_string(p.join("a.js")).unwrap(), "minha edição\n");

    // sem mudança nenhuma: não pede aprovação
    edits(&env, json!({}));
    let r = env.engine.run("corrige o bug no a.js").await;
    assert!(r.ok && r.no_changes && r.pending.is_none());
}

async fn pasta_sem_git_pede_git_init() {
    let dir = tempfile::tempdir().unwrap();
    let mut env = setup(dir.path(), json!({"customProviders": []}));
    let r = env.engine.run("corrige o bug no a.js").await;
    assert_eq!((r.ok, r.code), (false, Some("no_git")));
    assert!(calls(env.ctl.path()).is_empty());
}

async fn limite_do_claude_poe_em_espera_e_grava_no_arquivo() {
    let dir = tempfile::tempdir().unwrap();
    let mut env = setup(dir.path(), json!({"customProviders": []}));
    std::fs::write(env.ctl.path().join("fail"), "API Error: 429 rate limit").unwrap();
    let r = env.engine.run("qual a capital da França?").await;
    assert!(!r.ok);
    assert_eq!(r.fallbacks, [("haiku".to_string(), "API Error: 429 rate limit".to_string())]);
    assert!(r.error.unwrap().contains("nenhuma IA com margem")); // haiku em espera: a 2ª volta não acha ninguém
    assert_eq!(calls(env.ctl.path()).len(), 1);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(env.data.path().join("router-cooldowns.json")).unwrap()).unwrap();
    assert!(saved["claude:haiku"].as_i64().unwrap() > now_ms() + 4 * 60_000);
    let ev = env.events.lock().unwrap().clone();
    assert_eq!(ev[1].1["error"], "API Error: 429 rate limit");
}

async fn pergunta_vai_para_a_free_e_conta_o_uso() {
    let (_mock, base) = common::start_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut env = setup(dir.path(), json!({"customProviders": [{"id": "groq", "apiKey": "k", "baseUrl": format!("{base}/v1"), "model": "m"}]}));
    let r = env.engine.run("qual a capital da França?").await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!((r.provider.as_str(), r.model.as_str(), r.answer.as_str(), r.usage), ("groq", "m", "- **item** com `código`", Some((7, 3))));
    assert!(calls(env.ctl.path()).is_empty());
    let s = UsageTracker::new(Some(env.data.path().join("router-usage.json"))).summary("groq", None, now_ms());
    assert_eq!((s.today_req, s.today_tokens), (1, 10));
    assert_eq!(env.events.lock().unwrap()[0].0, "groq");
}

async fn pergunta_sobre_o_projeto_le_sem_editar() {
    let dir = repo();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src").join("telegram.js"), "").unwrap();
    let mut env = setup(dir.path(), json!({"customProviders": [{"id": "groq", "apiKey": "k"}]}));
    let r = env.engine.run("como funciona o telegram?").await;
    assert!(r.ok, "{:?}", r.error);
    let d = r.decision.unwrap();
    assert_eq!(d.attempts[0].note, "precisa ler o projeto");
    let c = calls(env.ctl.path());
    assert_eq!((arg(&c[0], "--model"), arg(&c[0], "--tools")), ("haiku".into(), "Read,Glob,Grep".into()));
    assert!(arg(&c[0], "--system-prompt").contains("A pergunta é sobre o projeto"));
    assert!(c[0]["args"].as_array().unwrap().iter().any(|a| a == "Read(**/.env*)"));
    assert_eq!(*env.tokens.lock().unwrap(), [210]);
}

async fn ia_do_pool_com_api_anthropic_roda_pelo_claude_cli() {
    let dir = tempfile::tempdir().unwrap();
    let pool = json!({"id": "ds", "tier": "PRO", "api": "anthropic", "apiKey": "k", "model": "deepseek-chat", "baseUrl": "https://x.test/anthropic/"});
    let mut env = setup(dir.path(), json!({"customProviders": [pool]}));
    let r = env.engine.run("qual a capital da França?").await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(r.provider, "ds");
    let c = calls(env.ctl.path());
    assert_eq!((arg(&c[0], "--model"), c[0]["baseUrl"].as_str()), ("deepseek-chat".into(), Some("https://x.test/anthropic")));
    assert!(env.tokens.lock().unwrap().is_empty()); // não é a assinatura: vai para o contador de uso
    let s = UsageTracker::new(Some(env.data.path().join("router-usage.json"))).summary("ds", None, now_ms());
    assert_eq!((s.today_req, s.today_tokens), (1, 1110));
}

async fn claude_que_demora_estoura_o_prazo() {
    use aipulse_core::router::claude_cli::{run_claude, ClaudeReq};
    let dir = tempfile::tempdir().unwrap();
    let env = setup(dir.path(), json!({}));
    std::fs::write(env.ctl.path().join("sleep"), "5000").unwrap();
    let mut r = ClaudeReq::new("oi", "haiku");
    r.timeout = std::time::Duration::from_millis(300);
    let t = std::time::Instant::now();
    let e = run_claude(&env.engine.claude_bin, &r).await.unwrap_err();
    assert_eq!((e.code, e.message.as_str()), ("timeout", "Timeout do Claude"));
    assert!(t.elapsed().as_millis() < 3000);
}

fn main() {
    if fake_claude::run_if_fake() {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    macro_rules! run {
        ($($t:ident),*) => {{
            let mut n = 0;
            $( print!("test {} ... ", stringify!($t)); rt.block_on($t()); println!("ok"); n += 1; )*
            println!("\ntest result: ok. {n} passed");
        }};
    }
    run!(
        trabalho_pequeno_diff_sigiloso_desfeito_revisao_e_descartar,
        descartar_recusa_se_mexeram_depois_e_manter_preserva,
        pasta_sem_git_pede_git_init,
        limite_do_claude_poe_em_espera_e_grava_no_arquivo,
        pergunta_vai_para_a_free_e_conta_o_uso,
        pergunta_sobre_o_projeto_le_sem_editar,
        ia_do_pool_com_api_anthropic_roda_pelo_claude_cli,
        claude_que_demora_estoura_o_prazo
    );
}
