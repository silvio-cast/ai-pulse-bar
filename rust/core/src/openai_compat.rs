//! Provedores free com API compatível com OpenAI (`/chat/completions`): Groq, Gemini free, OpenRouter e outros.
//! shortcut: modelos padrão fixos; podem sair do ar, então sobrescreva com `baseUrl`/`model` no customProviders do config.json.

use crate::usage::{parse_rate_headers, RateLimit};
use serde_json::{json, Value};
use std::time::Duration;

const SYSTEM_PROMPT: &str = "Você é um assistente técnico conciso. Responda em português do Brasil, direto ao ponto.";

fn defaults(id: &str) -> (&'static str, &'static str) {
    match id {
        "groq" => ("https://api.groq.com/openai/v1", "llama-3.3-70b-versatile"),
        "gemini-free" => ("https://generativelanguage.googleapis.com/v1beta/openai", "gemini-2.5-flash"),
        "openrouter" => ("https://openrouter.ai/api/v1", "meta-llama/llama-3.3-70b-instruct:free"),
        _ => ("", ""),
    }
}

#[derive(Debug, Clone)]
pub struct AiReply {
    pub text: String,
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub rate_limit: Option<RateLimit>,
}

#[derive(Debug, Clone)]
pub struct AiError {
    /// "config" | "rate_limit" | "error" | "timeout"
    pub code: &'static str,
    pub message: String,
    pub retry_after_ms: Option<u64>,
}

fn err(code: &'static str, message: impl Into<String>) -> AiError {
    AiError { code, message: message.into(), retry_after_ms: None }
}

fn str_of<'a>(p: &'a Value, k: &str) -> &'a str {
    p.get(k).and_then(Value::as_str).unwrap_or("")
}

pub async fn run_openai_compat(http: &reqwest::Client, provider: &Value, prompt: &str, timeout: Duration) -> Result<AiReply, AiError> {
    let id = str_of(provider, "id");
    let (def_url, def_model) = defaults(id);
    let base_url = Some(str_of(provider, "baseUrl")).filter(|s| !s.is_empty()).unwrap_or(def_url).trim_end_matches('/').to_string();
    let model = Some(str_of(provider, "model")).filter(|s| !s.is_empty()).unwrap_or(def_model).to_string();
    if base_url.is_empty() || model.is_empty() {
        let name = Some(str_of(provider, "name")).filter(|s| !s.is_empty()).unwrap_or(id);
        return Err(err("config", format!("{name}: defina baseUrl e model no config")));
    }

    let resp = http
        .post(format!("{base_url}/chat/completions"))
        .bearer_auth(str_of(provider, "apiKey"))
        .timeout(timeout)
        .json(&json!({
            "model": model,
            "messages": [{"role": "system", "content": SYSTEM_PROMPT}, {"role": "user", "content": prompt}]
        }))
        .send()
        .await
        .map_err(|e| if e.is_timeout() { err("timeout", "Timeout do provedor free") } else { err("error", e.to_string()) })?;

    let status = resp.status();
    let headers = resp.headers().clone();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if status.as_u16() == 429 {
        let retry = headers.get("retry-after").and_then(|v| v.to_str().ok()).and_then(|s| s.parse::<f64>().ok()).filter(|r| *r > 0.0);
        return Err(AiError { code: "rate_limit", message: "Limite do plano free (429)".into(), retry_after_ms: retry.map(|r| (r * 1000.0) as u64) });
    }
    if !status.is_success() {
        let msg = body["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        return Err(err("error", crate::util::cut_chars(&msg, 300)));
    }
    Ok(AiReply {
        text: body["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string(),
        model,
        input: body["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
        output: body["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        rate_limit: parse_rate_headers(&headers),
    })
}
