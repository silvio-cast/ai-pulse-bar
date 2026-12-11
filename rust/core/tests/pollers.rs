//! Leitores de cota e temporizadores do núcleo, só com pastas temporárias e servidor falso (nada de ~/.claude, ~/.gemini ou API real).

use aipulse_core::core::Sources;
use aipulse_core::Core;
use axum::{extract::State, routing::get, Router};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Env {
    core: Core,
    brain: std::path::PathBuf,
    pct: Arc<Mutex<f64>>,
    _dir: tempfile::TempDir,
}

fn future(secs: i64) -> String {
    chrono::DateTime::from_timestamp(aipulse_core::util::now_ms() / 1000 + secs, 0).unwrap().to_rfc3339()
}

async fn usage(State((pct, r5)): State<(Arc<Mutex<f64>>, String)>) -> String {
    json!({"five_hour": {"utilization": *pct.lock().unwrap(), "resets_at": r5}, "seven_day": {"utilization": 20.0, "resets_at": future(86400)}}).to_string()
}

async fn env() -> Env {
    let pct = Arc::new(Mutex::new(10.0));
    let app = Router::new().route("/usage", get(usage)).with_state((pct.clone(), future(3600)));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/usage", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let (claude, brain, data) = (dir.path().join("claude"), dir.path().join("brain"), dir.path().join("data"));
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(claude.join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"FAKE"}}"#).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("config.json"), json!({"antigravity": {"enterpriseUnlimited": false, "fiveHourTokenBudget": 1000, "weeklyTokenBudget": 10000, "fiveHourAnchorIso": null, "weeklyAnchorIso": null}}).to_string()).unwrap();
    let core = Core::with_sources(&data, None, Sources { brain_dir: brain.clone(), claude_dir: claude, usage_url: Some(url) });
    Env { core, brain, pct, _dir: dir }
}

fn transcript(brain: &Path, id: &str, tokens: i64) {
    let p = brain.join(id).join(".system_generated").join("logs");
    std::fs::create_dir_all(&p).unwrap();
    let ev = json!({"created_at": future(-60), "input_tokens": tokens, "output_tokens": 0, "cache_read_tokens": 0}).to_string();
    let prompt = json!({"type": "USER_INPUT", "content": "<USER_REQUEST>fazer X</USER_REQUEST>"}).to_string();
    std::fs::write(p.join("transcript.jsonl"), format!("{ev}\n{prompt}\n")).unwrap();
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

fn quota(c: &Core, p: &str) -> Value {
    c.store.lock().unwrap().quotas.get(p).cloned().unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn pollers_leem_as_duas_cotas_e_a_sessao_viva_logo_na_partida() {
    let e = env().await;
    transcript(&e.brain, "conv1", 250);
    e.core.start_pollers();
    wait_until(|| quota(&e.core, "claude")["status"] == "ok" && quota(&e.core, "antigravity")["status"] == "ok").await;
    assert_eq!(quota(&e.core, "claude")["fiveHourPct"], 10.0);
    assert_eq!(quota(&e.core, "antigravity")["fiveHourPct"], 25.0); // 250 de 1000
    let snap = e.core.store.lock().unwrap().snapshot();
    let s = snap["allSessions"].as_array().unwrap().iter().find(|s| s["provider"] == "antigravity").expect("sessão do Antigravity");
    assert_eq!(s["lastPrompt"], "fazer X");
    // a calibração gravou o ponto de partida na pasta de dados
    wait_until(|| e.core.pollers.calibrator.lock().unwrap().ratios().samples == 0 && e._dir.path().join("data").join("quota-calibration.json").exists()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_do_antigravity_rele_a_cota_em_600ms() {
    let e = env().await;
    transcript(&e.brain, "conv1", 100);
    let (addr, _h) = e.core.start_hook_server(0, Arc::new(|_| {})).await.unwrap();
    e.core.start_pollers(); // a próxima varredura periódica só em 8 s
    wait_until(|| quota(&e.core, "antigravity")["fiveHourPct"] == 10.0).await;
    transcript(&e.brain, "conv1", 400);
    let t = std::time::Instant::now();
    reqwest::Client::new().post(format!("http://{addr}/hook")).body(json!({"source": "antigravity", "payload": {"hookEventName": "Stop", "conversationId": "conv1"}}).to_string()).send().await.unwrap();
    wait_until(|| quota(&e.core, "antigravity")["fiveHourPct"] == 40.0).await;
    assert!(t.elapsed() >= Duration::from_millis(500) && t.elapsed() < Duration::from_secs(6), "{:?}", t.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn tokens_do_pulse_entram_na_calibracao() {
    let e = env().await;
    let (addr, _h) = e.core.start_hook_server(0, Arc::new(|_| {})).await.unwrap();
    e.core.pollers.refresh_claude().await; // ponto de partida: 10%
    reqwest::Client::new().post(format!("http://{addr}/router/tokens")).header("content-type", "application/json").body(r#"{"tokens": 30000}"#).send().await.unwrap();
    *e.pct.lock().unwrap() = 13.0;
    e.core.pollers.refresh_claude().await;
    assert_eq!(e.core.pollers.calibrator.lock().unwrap().ratios().five_hour, Some(10_000));
}

#[tokio::test(flavor = "multi_thread")]
async fn sem_start_pollers_o_stop_nao_le_nada() {
    let e = env().await;
    transcript(&e.brain, "conv1", 100);
    let (addr, _h) = e.core.start_hook_server(0, Arc::new(|_| {})).await.unwrap();
    reqwest::Client::new().post(format!("http://{addr}/hook")).body(json!({"source": "antigravity", "payload": {"hookEventName": "Stop"}}).to_string()).send().await.unwrap();
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(quota(&e.core, "antigravity")["status"], "loading"); // ninguém leu
}
