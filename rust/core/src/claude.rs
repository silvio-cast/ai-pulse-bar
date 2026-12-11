//! Cota do Claude (5h e semanal) pela API OAuth que o próprio `claude` usa. Porta de `services/claude.js`.
//! O token vem de `<claude_dir>/.credentials.json` (claudeAiOauth.accessToken) e só vai no cabeçalho
//! Authorization: nunca é logado, devolvido nem gravado. O último valor bom fica em `.ai-pulse-quota-cache.json`.

use crate::json_file::{read_json, write_json};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

pub struct ClaudeUsage {
    creds: PathBuf,
    cache: PathBuf,
    url: String,
    /// comando que renova o login (`claude auth status`); `None` = não renova
    pub renew: Option<(String, Vec<String>)>,
    last: Mutex<Option<Value>>,
    http: reqwest::Client,
}

/// `~/.claude` do usuário.
pub fn default_claude_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    home.join(".claude")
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
        let last = last["fiveHourPct"].is_number().then_some(last);
        Self {
            creds: claude_dir.join(".credentials.json"),
            cache,
            url: url.unwrap_or_else(|| USAGE_URL.into()),
            renew: Some(("claude.cmd".into(), vec!["auth".into(), "status".into()])),
            last: Mutex::new(last),
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build().unwrap(),
        }
    }

    pub fn last(&self) -> Option<Value> {
        self.last.lock().unwrap().clone()
    }

    fn read_token(&self) -> Option<String> {
        let raw = std::fs::read_to_string(&self.creds).ok()?;
        let v: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
        v["claudeAiOauth"]["accessToken"].as_str().filter(|t| !t.is_empty()).map(String::from)
    }

    /// Último valor bom marcado como velho, ou `fallback` se ainda não há nenhum.
    fn stale_or(&self, err: &str, fallback: Value) -> Value {
        match self.last() {
            Some(mut l) => {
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
        let Some(token) = self.read_token() else {
            // credenciais podem estar sendo regravadas pelo `claude`: não apaga a cota conhecida
            return self.stale_or(
                "Sem login",
                json!({"fiveHourPct": null, "weeklyPct": null, "fiveHourResetsAt": null, "weeklyResetsAt": null, "status": "no_login", "error": "Faça login rodando `claude` no terminal"}),
            );
        };
        let mut resp = match self.request(&token).await {
            Ok(r) => r,
            Err(e) => return self.net_error(e),
        };
        let denied = |s: u16| s == 401 || s == 403;
        if denied(resp.status().as_u16()) && allow_renew && cfg["claude"]["keepLoginAlive"] == true {
            self.renew_login().await;
            if let Some(t) = self.read_token() {
                resp = match self.request(&t).await {
                    Ok(r) => r,
                    Err(e) => return self.net_error(e),
                };
            }
        }
        let status = resp.status().as_u16();
        if denied(status) {
            return self.stale_or("Login expirado", json!({"status": "expired", "error": "Login do Claude expirado — abra `claude` no terminal"}));
        }
        if !resp.status().is_success() {
            let m = format!("HTTP {status}");
            return self.stale_or(&m, json!({"status": "error", "error": m}));
        }
        let data: Value = match resp.json().await {
            Ok(d) => d,
            Err(e) => return self.net_error(e),
        };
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
            "status": "ok", "error": null, "stale": false, "lastError": null,
        });
        *self.last.lock().unwrap() = Some(ok.clone());
        write_json(Some(&self.cache), &ok);
        ok
    }
}
