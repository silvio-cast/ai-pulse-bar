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

#[tokio::test]
async fn erro_429_pausa_as_consultas() {
    let (c, f, _d) = setup(true).await;
    *f.replies.lock().unwrap() = vec![(429, json!({}))];
    let cfg = json!({});
    assert_eq!(c.fetch(&cfg, true).await["error"], "HTTP 429");
    assert_eq!(c.fetch(&cfg, true).await["error"], "HTTP 429");
    assert_eq!(f.auth.lock().unwrap().len(), 1, "a segunda consulta nem sai enquanto pausado");
}

#[tokio::test]
async fn cota_velha_some_e_janela_resetada_tambem() {
    let (c, f, dir) = setup(true).await;
    *f.replies.lock().unwrap() = vec![(200, json!({"five_hour": {"utilization": 10, "resets_at": future(3600)}, "seven_day": {"utilization": 5, "resets_at": future(86400)}})), (500, json!({}))];
    c.fetch(&json!({}), true).await;
    assert_eq!(c.fetch(&json!({}), true).await["fiveHourPct"], 10.0); // recente: mostra
    // cache de 20 min atrás: some; janela de 5h já resetada: some só ela
    let now = aipulse_core::util::now_ms() as f64 / 1000.0;
    let cache = |fetched: f64, r5: f64| json!({"fiveHourPct": 10, "weeklyPct": 5, "fiveHourResetsAt": r5, "weeklyResetsAt": now + 86400.0, "status": "ok", "fetchedAt": fetched});
    let put = |v: Value| std::fs::write(dir.path().join(".ai-pulse-quota-cache.json"), v.to_string()).unwrap();
    put(cache(now - 1200.0, now + 3600.0));
    let q = ClaudeUsage::new(dir.path(), None).stale_or("x", Value::Null);
    assert!(q["fiveHourPct"].is_null() && q["weeklyPct"].is_null());
    put(cache(now - 60.0, now - 5.0));
    let q = ClaudeUsage::new(dir.path(), None).stale_or("x", Value::Null);
    assert!(q["fiveHourPct"].is_null());
    assert_eq!(q["weeklyPct"], 5);
}

#[tokio::test]
async fn token_vencido_nem_chama_a_api() {
    let (c, f, dir) = setup(true).await;
    std::fs::write(dir.path().join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"FAKE-TOKEN","expiresAt":1000}}"#).unwrap();
    let q = c.fetch(&json!({}), true).await;
    assert_eq!(q["status"], "expired");
    assert!(f.auth.lock().unwrap().is_empty());
}

async fn custom_server(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

fn with_login() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".credentials.json"), r#"{"claudeAiOauth":{"accessToken":"FAKE-TOKEN"}}"#).unwrap();
    dir
}

#[tokio::test]
async fn nao_segue_redirecionamento() {
    let hits = Arc::new(Mutex::new(0));
    let h = hits.clone();
    let app = Router::new()
        .route("/usage", get(|| async { (axum::http::StatusCode::FOUND, [("location", "/alvo")], "") }))
        .route("/alvo", get(move || async move { *h.lock().unwrap() += 1; "{}" }));
    let base = custom_server(app).await;
    let dir = with_login();
    let q = ClaudeUsage::new(dir.path(), Some(format!("{base}/usage"))).fetch(&json!({}), true).await;
    assert_eq!(q["error"], "HTTP 302");
    assert_eq!(*hits.lock().unwrap(), 0);
}

#[tokio::test]
async fn resposta_gigante_e_descartada() {
    let app = Router::new().route("/usage", get(|| async { "x".repeat(2 << 20) }));
    let base = custom_server(app).await;
    let dir = with_login();
    let q = ClaudeUsage::new(dir.path(), Some(format!("{base}/usage"))).fetch(&json!({}), true).await;
    assert_eq!(q["error"], "Resposta grande demais");
}

#[tokio::test]
async fn url_sem_https_nao_recebe_o_token() {
    let dir = with_login();
    let q = ClaudeUsage::new(dir.path(), Some("http://example.com/usage".into())).fetch(&json!({}), true).await;
    assert_eq!(q["error"], "URL da cota insegura");
}

#[tokio::test]
async fn guarda_semanal_por_modelo_e_uso_extra() {
    let (c, f, _d) = setup(true).await;
    *f.replies.lock().unwrap() = vec![(
        200,
        json!({"five_hour": {"utilization": 10, "resets_at": future(3600)}, "seven_day": {"utilization": 5, "resets_at": future(86400)},
               "seven_day_opus": {"utilization": 8.4, "resets_at": future(86400)}, "extra_usage": {"is_enabled": true}}),
    )];
    let q = c.fetch(&json!({}), true).await;
    assert_eq!((q["weeklyOpusPct"].clone(), q["extraUsage"].clone()), (json!(8.4), json!(true)));
    assert!(q["weeklySonnetPct"].is_null()); // ausente na resposta
}
