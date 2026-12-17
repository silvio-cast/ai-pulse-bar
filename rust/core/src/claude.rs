//! Cota do Claude (5h e semanal) pela API OAuth que o próprio `claude` usa. Porta de `services/claude.js`.
//! O token vem de `<claude_dir>/.credentials.json` (claudeAiOauth.accessToken) e só vai no cabeçalho
//! Authorization: nunca é logado, devolvido nem gravado. O último valor bom fica em `.ai-pulse-quota-cache.json`.

use crate::json_file::{read_json, write_json};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Resposta da API de cota maior que isso é lixo ou ataque: descarta sem ler.
const MAX_BODY: usize = 1 << 20;
pub const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
/// Cota sem leitura nova por mais que isso deixa de ser mostrada (a barra exibe "--" e o motivo).
const STALE_MAX_SECS: f64 = 15.0 * 60.0;
/// Teto da espera dobrada após 429.
const BACKOFF_MAX_SECS: f64 = 30.0 * 60.0;

pub struct ClaudeUsage {
    creds: PathBuf,
    cache: PathBuf,
    url: String,
    /// comando que renova o login (`claude auth status`); `None` = não renova
    pub renew: Option<(String, Vec<String>)>,
    last: Mutex<Option<Value>>,
    /// 429 da API: não consulta de novo antes deste instante (segundos epoch)
    pause_until: Mutex<f64>,
    /// 429 seguidos, para dobrar a espera; zera na primeira leitura boa
    fails: Mutex<u32>,
    http: reqwest::Client,
}

/// `~/.claude` do usuário.
pub fn default_claude_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    home.join(".claude")
}

/// Lê o JSON da resposta sem passar de `MAX_BODY` bytes.
async fn read_capped(mut resp: reqwest::Response) -> Result<Value, String> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
        buf.extend_from_slice(&chunk);
        if buf.len() > MAX_BODY {
            return Err("Resposta grande demais".into());
        }
    }
    serde_json::from_slice(&buf).map_err(|_| "Resposta inválida".into())
}

/// O token só viaja por HTTPS (ou por loopback, que é o servidor falso dos testes).
fn url_is_safe(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost")
}

fn parse_window(o: &Value) -> (Option<f64>, Option<i64>) {
    let pct = o["utilization"].as_f64().map(|u| ((u * 10.0).round() / 10.0).clamp(0.0, 100.0));
    let reset = o["resets_at"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.timestamp());
    (pct, reset)
}

impl ClaudeUsage {
    pub fn new(claude_dir: &Path, url: Option<String>) -> Self {
        let cache = claude_dir.join(".ai-pulse-quota-cache.json");
        let last: Value = read_json(Some(&cache), Value::Null);
        let mut last = last["fiveHourPct"].is_number().then_some(last);
        if let Some(l) = last.as_mut().filter(|l| l["fetchedAt"].is_null()) {
            // cache antigo sem carimbo: a data do arquivo é a melhor estimativa
            let m = std::fs::metadata(&cache).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            l["fetchedAt"] = json!(m.map_or(0.0, |d| d.as_secs_f64()));
        }
        Self {
            creds: claude_dir.join(".credentials.json"),
            cache,
            url: url.unwrap_or_else(|| USAGE_URL.into()),
            renew: Some(("claude.cmd".into(), vec!["auth".into(), "status".into()])),
            last: Mutex::new(last),
            pause_until: Mutex::new(0.0),
            fails: Mutex::new(0),
            http: crate::util::http_client(Duration::from_secs(10)),
        }
    }

    pub fn last(&self) -> Option<Value> {
        self.last.lock().unwrap().clone()
    }

    /// Token e `expiresAt` (ms epoch, se houver).
    fn read_creds(&self) -> Option<(String, Option<f64>)> {
        let raw = std::fs::read_to_string(&self.creds).ok()?;
        let v: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
        let o = &v["claudeAiOauth"];
        let t = o["accessToken"].as_str().filter(|t| !t.is_empty())?;
        Some((t.to_string(), o["expiresAt"].as_f64()))
    }

    /// Último valor bom marcado como velho, ou `fallback` se ainda não há nenhum.
    /// Janela cujo reset já passou perde o percentual; com mais de 15 min sem leitura nova, as duas perdem.
    pub fn stale_or(&self, err: &str, fallback: Value) -> Value {
        match self.last() {
            Some(mut l) => {
                let now = crate::util::now_ms() as f64 / 1000.0;
                let too_old = now - l["fetchedAt"].as_f64().unwrap_or(0.0) > STALE_MAX_SECS;
                for (pct, reset) in [("fiveHourPct", "fiveHourResetsAt"), ("weeklyPct", "weeklyResetsAt")] {
                    if too_old || l[reset].as_f64().is_some_and(|r| r <= now) {
                        l[pct] = Value::Null;
                        l[reset] = Value::Null;
                    }
                }
                l["stale"] = json!(true);
                l["lastError"] = json!(err);
                l
            }
            None => fallback,
        }
    }

    async fn renew_login(&self) {
        let Some((prog, args)) = &self.renew else { return };
        let mut cmd = tokio::process::Command::new(prog);
        cmd.args(args).kill_on_drop(true).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Ok(mut child) = cmd.spawn() {
            let _ = tokio::time::timeout(Duration::from_secs(12), child.wait()).await;
        }
    }

    async fn request(&self, token: &str) -> reqwest::Result<reqwest::Response> {
        self.http
            .get(&self.url)
            .bearer_auth(token)
            .header("anthropic-beta", "oauth-2025-04-20")
            .header("User-Agent", "ai-pulse-bar/1.0.0")
            .send()
            .await
    }

    pub async fn fetch(&self, cfg: &Value, allow_renew: bool) -> Value {
        if *self.pause_until.lock().unwrap() > crate::util::now_ms() as f64 / 1000.0 {
            return self.stale_or("HTTP 429", json!({"status": "error", "error": "HTTP 429"}));
        }
        if !url_is_safe(&self.url) {
            return self.stale_or("URL da cota insegura", json!({"status": "error", "error": "URL da cota insegura"}));
        }
        let Some((mut token, mut expires)) = self.read_creds() else {
            // credenciais podem estar sendo regravadas pelo `claude`: não apaga a cota conhecida
            return self.stale_or(
                "Sem login",
                json!({"fiveHourPct": null, "weeklyPct": null, "fiveHourResetsAt": null, "weeklyResetsAt": null, "status": "no_login", "error": "Faça login rodando `claude` no terminal"}),
            );
        };
        let now_ms = || crate::util::now_ms() as f64;
        if expires.is_some_and(|e| e <= now_ms()) {
            // token vencido: nem pergunta à API (só geraria 401); tenta o `claude` renovar se o usuário deixou
            if allow_renew && cfg["claude"]["keepLoginAlive"] == true {
                self.renew_login().await;
                if let Some((t, e)) = self.read_creds() {
                    (token, expires) = (t, e);
                }
            }
            if expires.is_some_and(|e| e <= now_ms()) {
                return self.stale_or("Login expirado", json!({"status": "expired", "error": "Login do Claude expirado — abra `claude` no terminal"}));
            }
        }
        let mut resp = match self.request(&token).await {
            Ok(r) => r,
            Err(e) => return self.net_error(e),
        };
        let denied = |s: u16| s == 401 || s == 403;
        if denied(resp.status().as_u16()) && allow_renew && cfg["claude"]["keepLoginAlive"] == true {
            self.renew_login().await;
            if let Some((t, _)) = self.read_creds() {
                resp = match self.request(&t).await {
                    Ok(r) => r,
                    Err(e) => return self.net_error(e),
                };
            }
        }
        let status = resp.status().as_u16();
        if status == 429 {
            // Retry-After manda; sem ele, dobra a espera a cada 429 seguido (intervalo, 2x, 4x… até 30 min)
            let mut fails = self.fails.lock().unwrap();
            let base = cfg["quotaIntervalSecs"].as_f64().filter(|s| *s > 0.0).unwrap_or(120.0).max(60.0);
            let doubled = (base * 2f64.powi(*fails as i32)).min(BACKOFF_MAX_SECS);
            *fails += 1;
            let wait = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<f64>().ok()).map_or(doubled, |r| r.clamp(30.0, 3600.0));
            *self.pause_until.lock().unwrap() = crate::util::now_ms() as f64 / 1000.0 + wait;
        }
        if denied(status) {
            return self.stale_or("Login expirado", json!({"status": "expired", "error": "Login do Claude expirado — abra `claude` no terminal"}));
        }
        if !resp.status().is_success() {
            let m = format!("HTTP {status}");
            return self.stale_or(&m, json!({"status": "error", "error": m}));
        }
        let data: Value = match read_capped(resp).await {
            Ok(d) => d,
            Err(m) => return self.stale_or(&m, json!({"status": "error", "error": m})),
        };
        *self.fails.lock().unwrap() = 0;
        self.to_quota(&data)
    }

    fn net_error(&self, e: reqwest::Error) -> Value {
        let m = if e.is_timeout() { "Timeout ao consultar Claude".to_string() } else { e.without_url().to_string() };
        self.stale_or(&m, json!({"status": "error", "error": m}))
    }

    fn to_quota(&self, data: &Value) -> Value {
        let (p5, r5) = parse_window(&data["five_hour"]);
        let (p7, r7) = parse_window(&data["seven_day"]);
        let last = self.last();
        if p5.is_none() && p7.is_none() && last.is_some() {
            return self.stale_or("Resposta sem dados de cota", Value::Null);
        }
        // janela ausente na resposta: mantém o último valor enquanto a janela anterior não resetou
        let now = crate::util::now_ms() as f64 / 1000.0;
        let l = last.unwrap_or(Value::Null);
        let keep = |pct: Option<f64>, key: &str, reset_key: &str| match pct {
            Some(p) => json!(p),
            None if l[reset_key].as_f64().is_some_and(|r| r > now) => l[key].clone(),
            None => Value::Null,
        };
        let ok = json!({
            "fiveHourPct": keep(p5, "fiveHourPct", "fiveHourResetsAt"),
            "weeklyPct": keep(p7, "weeklyPct", "weeklyResetsAt"),
            "fiveHourResetsAt": r5.map(Value::from).unwrap_or_else(|| if p5.is_none() { l["fiveHourResetsAt"].clone() } else { Value::Null }),
            "weeklyResetsAt": r7.map(Value::from).unwrap_or_else(|| if p7.is_none() { l["weeklyResetsAt"].clone() } else { Value::Null }),
            // semanal por modelo e uso extra: só informativos (dica da barra)
            "weeklyOpusPct": parse_window(&data["seven_day_opus"]).0,
            "weeklySonnetPct": parse_window(&data["seven_day_sonnet"]).0,
            "extraUsage": data["extra_usage"]["is_enabled"] == true,
            "status": "ok", "error": null, "stale": false, "lastError": null, "fetchedAt": now,
        });
        *self.last.lock().unwrap() = Some(ok.clone());
        write_json(Some(&self.cache), &ok);
        ok
    }
}
