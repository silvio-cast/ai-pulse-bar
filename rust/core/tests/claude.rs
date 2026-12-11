//! Cota do Claude contra um servidor falso (token falso numa pasta temporária; nunca a API nem ~/.claude reais).

use aipulse_core::claude::ClaudeUsage;
use axum::{extract::State, http::HeaderMap, routing::get, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Fake {
    /// (status, corpo) a devolver; a lista é consumida, o último vale para sempre
    replies: Arc<Mutex<Vec<(u16, Value)>>>,
    auth: Arc<Mutex<Vec<String>>>,
}

async fn usage(State(f): State<Fake>, h: HeaderMap) -> (axum::http::StatusCode, String) {
    f.auth.lock().unwrap().push(h["authorization"].to_str().unwrap().to_string());
    let mut r = f.replies.lock().unwrap();
    let (s, b) = if r.len() > 1 { r.remove(0) } else { r[0].clone() };
    (axum::http::StatusCode::from_u16(s).unwrap(), b.to_string())
}

async fn setup(login: bool) -> (ClaudeUsage, Fake, tempfile::TempDir) {
    let f = Fake::default();
    let app = Router::new().route("/usage", get(usage)).with_state(f.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/usage", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    if login {
        std::fs::write(dir.path().join(".credentials.json"), "\u{feff}{\"claudeAiOauth\":{\"accessToken\":\"FAKE-TOKEN\"}}").unwrap();
    }
    let mut c = ClaudeUsage::new(dir.path(), Some(url));
    c.renew = None;
    (c, f, dir)
}

fn future(secs: i64) -> String {
    chrono::DateTime::from_timestamp(aipulse_core::util::now_ms() / 1000 + secs, 0).unwrap().to_rfc3339()
}

#[tokio::test]
async fn le_a_cota_e_guarda_cache() {
    let (c, f, dir) = setup(true).await;
    *f.replies.lock().unwrap() = vec![(200, json!({"five_hour": {"utilization": 37.46, "resets_at": future(3600)}, "seven_day": {"utilization": 120.0, "resets_at": future(86400)}}))];
    let q = c.fetch(&json!({}), true).await;
    assert_eq!(q["status"], "ok");
    assert_eq!(q["fiveHourPct"], 37.5);
    assert_eq!(q["weeklyPct"], 100.0); // limitado a 100
    assert_eq!(q["stale"], false);
    assert_eq!(f.auth.lock().unwrap()[0], "Bearer FAKE-TOKEN");
    assert!(!q.to_string().contains("FAKE-TOKEN"));
    // o cache em disco volta a valer num app novo
    let again = ClaudeUsage::new(dir.path(), None);
    assert_eq!(again.last().unwrap()["fiveHourPct"], 37.5);
}

#[tokio::test]
async fn falhas_mantem_o_ultimo_valor_bom() {
    let (c, f, _d) = setup(true).await;
    *f.replies.lock().unwrap() = vec![(200, json!({"five_hour": {"utilization": 10, "resets_at": future(3600)}, "seven_day": {"utilization": 5, "resets_at": future(86400)}})), (500, json!({}))];
    c.fetch(&json!({}), true).await;
    let q = c.fetch(&json!({}), true).await;
    assert_eq!(q["stale"], true);
    assert_eq!(q["lastError"], "HTTP 500");
    assert_eq!(q["fiveHourPct"], 10.0);
    *f.replies.lock().unwrap() = vec![(401, json!({}))];
    assert_eq!(c.fetch(&json!({}), true).await["lastError"], "Login expirado");
    // resposta sem janelas também não apaga
    *f.replies.lock().unwrap() = vec![(200, json!({}))];
    assert_eq!(c.fetch(&json!({}), true).await["lastError"], "Resposta sem dados de cota");
}

#[tokio::test]
async fn sem_login_e_sem_cache_avisa() {
    let (c, _f, _d) = setup(false).await;
    let q = c.fetch(&json!({}), true).await;
    assert_eq!(q["status"], "no_login");
    assert!(q["fiveHourPct"].is_null());
}

#[tokio::test]
async fn janela_ausente_mantem_valor_ate_resetar() {
    let (c, f, _d) = setup(true).await;
    *f.replies.lock().unwrap() = vec![(200, json!({"five_hour": {"utilization": 40, "resets_at": future(3600)}, "seven_day": {"utilization": 20, "resets_at": future(86400)}})), (200, json!({"five_hour": {"utilization": 41, "resets_at": future(3600)}}))];
    c.fetch(&json!({}), true).await;
    let q = c.fetch(&json!({}), true).await;
    assert_eq!(q["status"], "ok");
    assert_eq!(q["weeklyPct"], 20.0); // semanal sumiu da resposta, janela anterior ainda vale
    assert!(q["weeklyResetsAt"].as_i64().unwrap() > 0);
}

#[tokio::test]
async fn token_expirado_tenta_renovar_so_se_configurado() {
    let (mut c, f, _d) = setup(true).await;
    *f.replies.lock().unwrap() = vec![(401, json!({}))];
    c.renew = Some(if cfg!(windows) { ("cmd".into(), vec!["/C".into(), "exit".into(), "0".into()]) } else { ("true".into(), vec![]) });
    let q = c.fetch(&json!({"claude": {"keepLoginAlive": false}}), true).await;
    assert_eq!(q["status"], "expired");
    assert_eq!(f.auth.lock().unwrap().len(), 1); // sem keepLoginAlive: uma tentativa só
    c.fetch(&json!({"claude": {"keepLoginAlive": true}}), true).await;
    assert_eq!(f.auth.lock().unwrap().len(), 3); // renovou e tentou de novo
}
