//! Uso por IA do Pool: requisições e tokens por dia, média por requisição e limite diário.
//! Mesmo arquivo e formato do app Node (`router-usage.json`): app e `pulse` gravam nele ao mesmo tempo,
//! então toda gravação relê o arquivo antes (um processo não apaga o que o outro anotou).
//! Limite, em ordem de confiança: o que o provedor informa nos cabeçalhos (Groq) → o que o usuário digitou
//! → o aprendido no último 429 "diário" (nº de requisições feitas no dia até bater no limite).

use crate::json_file::{read_json, write_json};
use chrono::{Datelike, Local, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

const KEEP_DAYS: usize = 14;
/// 429 com espera curta é limite por minuto, não diz nada sobre a cota do dia.
const LEARN_MIN_RETRY_MS: u64 = 10 * 60_000;

/// shortcut: dia local; Gemini zera à meia-noite do Pacífico e a Groq é janela móvel. Trocar se o estimado errar muito.
pub fn day_key(ms: i64) -> String {
    let d = Local.timestamp_millis_opt(ms).single().unwrap_or_else(Local::now);
    format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub limit_req: f64,
    pub remaining_req: f64,
    pub limit_tok: Option<f64>,
    pub remaining_tok: Option<f64>,
    #[serde(default)]
    pub at: i64,
}

/// Cabeçalhos `x-ratelimit-*` (Groq, OpenRouter e outros compatíveis com OpenAI).
pub fn parse_rate_headers(h: &reqwest::header::HeaderMap) -> Option<RateLimit> {
    let num = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).filter(|s| !s.is_empty()).and_then(|s| s.parse::<f64>().ok());
    Some(RateLimit {
        limit_req: num("x-ratelimit-limit-requests")?,
        remaining_req: num("x-ratelimit-remaining-requests")?,
        limit_tok: num("x-ratelimit-limit-tokens"),
        remaining_tok: num("x-ratelimit-remaining-tokens"),
        at: 0,
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Day {
    req: u64,
    tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderUsage {
    #[serde(default)]
    days: BTreeMap<String, Day>,
    #[serde(default)]
    learned_limit: Option<u64>,
    #[serde(default)]
    rl: Option<RateLimit>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub today_req: u64,
    pub today_tokens: u64,
    pub avg_tokens: Option<u64>,
    pub avg_req_per_day: u64,
    pub limit: Option<f64>,
    pub used: f64,
    pub remaining: Option<f64>,
    /// "provedor" | "manual" | "estimado"
    pub source: Option<&'static str>,
}

pub struct UsageTracker {
    file: Option<PathBuf>,
    data: BTreeMap<String, ProviderUsage>,
}

impl UsageTracker {
    pub fn new(file: Option<PathBuf>) -> Self {
        let data = read_json(file.as_deref(), BTreeMap::new());
        Self { file, data }
    }

    fn fresh(&mut self) {
        if self.file.is_some() {
            self.data = read_json(self.file.as_deref(), std::mem::take(&mut self.data));
        }
    }

    fn save(&self) {
        write_json(self.file.as_deref(), &self.data);
    }

    pub fn record(&mut self, id: &str, tokens: u64, rate_limit: Option<RateLimit>, now: i64) {
        self.fresh();
        let p = self.data.entry(id.to_string()).or_default();
        let d = p.days.entry(day_key(now)).or_default();
        d.req += 1;
        d.tokens += tokens;
        if let Some(rl) = rate_limit {
            p.rl = Some(RateLimit { at: now, ..rl });
        }
        while p.days.len() > KEEP_DAYS {
            let first = p.days.keys().next().cloned().unwrap_or_default();
            p.days.remove(&first);
        }
        self.save();
    }

    /// Bateu no limite (429): se não for limite por minuto, as requisições de hoje são a cota do dia.
    pub fn hit(&mut self, id: &str, retry_after_ms: Option<u64>, now: i64) {
        if retry_after_ms.is_some_and(|r| r < LEARN_MIN_RETRY_MS) {
            return;
        }
        self.fresh();
        let p = self.data.entry(id.to_string()).or_default();
        let req = p.days.get(&day_key(now)).map(|d| d.req).unwrap_or(0);
        if req > 0 {
            p.learned_limit = Some(req);
            self.save();
        }
    }

    pub fn summary(&self, id: &str, manual_limit: Option<f64>, now: i64) -> Summary {
        let empty = ProviderUsage::default();
        let p = self.data.get(id).unwrap_or(&empty);
        let today = p.days.get(&day_key(now)).cloned().unwrap_or_default();
        let tot_req: u64 = p.days.values().map(|d| d.req).sum();
        let tot_tok: u64 = p.days.values().map(|d| d.tokens).sum();
        let manual = manual_limit.filter(|m| *m > 0.0);

        let mut limit = None;
        let mut used = today.req as f64;
        let mut source = None;
        if let Some(rl) = p.rl.as_ref().filter(|rl| day_key(rl.at) == day_key(now)) {
            limit = Some(rl.limit_req);
            used = rl.limit_req - rl.remaining_req; // inclui o que foi gasto fora do app com a mesma chave
            source = Some("provedor");
        } else if let Some(m) = manual {
            limit = Some(m);
            source = Some("manual");
        } else if let Some(l) = p.learned_limit {
            limit = Some(l as f64);
            source = Some("estimado");
        }
        Summary {
            today_req: today.req,
            today_tokens: today.tokens,
            avg_tokens: (tot_req > 0).then(|| (tot_tok as f64 / tot_req as f64).round() as u64),
            avg_req_per_day: if p.days.is_empty() { 0 } else { (tot_req as f64 / p.days.len() as f64).round() as u64 },
            limit,
            used,
            remaining: limit.map(|l| (l - used).max(0.0)),
            source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    fn at(y: i32, m: u32, d: u32, h: u32) -> i64 {
        Local.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap().timestamp_millis()
    }

    fn headers(limit: &str, remaining: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-ratelimit-limit-requests", HeaderValue::from_str(limit).unwrap());
        h.insert("x-ratelimit-remaining-requests", HeaderValue::from_str(remaining).unwrap());
        h
    }

    #[test]
    fn media_limite_do_provedor_aprendido_no_429_e_virada_do_dia() {
        let now = at(2026, 12, 4, 12);
        let mut u = UsageTracker::new(None);
        u.record("groq", 100, None, now);
        u.record("groq", 300, parse_rate_headers(&headers("1000", "990")), now);
        let g = u.summary("groq", None, now);
        assert_eq!((g.today_req, g.avg_tokens, g.limit, g.used, g.remaining, g.source), (2, Some(200), Some(1000.0), 10.0, Some(990.0), Some("provedor")));

        u.record("gem", 50, None, now);
        u.record("gem", 50, None, now);
        u.hit("gem", Some(30_000), now); // 429 por minuto: não aprende
        assert_eq!(u.summary("gem", None, now).limit, None);
        assert_eq!(u.summary("gem", Some(20.0), now).remaining, Some(18.0)); // limite digitado
        u.hit("gem", None, now); // 429 diário: aprende 2/dia
        let s = u.summary("gem", None, now);
        assert_eq!((s.limit, s.remaining, s.source), (Some(2.0), Some(0.0), Some("estimado")));
        assert_eq!(u.summary("gem", None, now + 86_400_000).remaining, Some(2.0)); // dia seguinte zera
    }

    #[test]
    fn dois_processos_nao_se_apagam() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("u.json");
        let mut app = UsageTracker::new(Some(file.clone()));
        let mut pulse = UsageTracker::new(Some(file.clone())); // outro processo, com cópia própria na memória
        let now = at(2026, 12, 4, 12);
        app.record("groq", 100, None, now);
        pulse.record("groq", 50, None, now);
        let s = UsageTracker::new(Some(file)).summary("groq", None, now);
        assert_eq!((s.today_req, s.today_tokens), (2, 150));
    }

    #[test]
    fn le_o_arquivo_que_o_app_node_grava() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("u.json");
        let now = at(2026, 12, 4, 12);
        let node = serde_json::json!({"groq": {"days": {day_key(now): {"req": 3, "tokens": 90}}, "learnedLimit": null, "rl": null}});
        std::fs::write(&file, node.to_string()).unwrap();
        assert_eq!(UsageTracker::new(Some(file)).summary("groq", None, now).today_tokens, 90);
    }
}
