//! Servidor falso da Bot API do Telegram + de uma IA free (/v1/chat/completions), para os testes.
#![allow(dead_code)]
use axum::{body::Bytes, extract::State, http::Method, routing::any, Json, Router};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
pub struct Mock {
    pub calls: Arc<Mutex<Vec<(String, Value)>>>,
    /// resposta do getUpdates com offset -1 (o que ficou parado com o app fechado)
    pub pending: Arc<Mutex<Vec<Value>>>,
    pub queue: Arc<Mutex<Vec<Value>>>,
    pub ai_reply: Arc<Mutex<String>>,
    pub next_id: Arc<AtomicI64>,
    /// quantos sendMessage seguintes respondem 429 (retry_after 1)
    pub busy: Arc<AtomicI64>,
}

impl Mock {
    pub fn calls_of(&self, method: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, b)| b.clone()).collect()
    }
    pub fn texts(&self) -> Vec<String> {
        self.calls_of("sendMessage").iter().map(|b| b["text"].as_str().unwrap_or("").to_string()).collect()
    }
}

async fn telegram_api(State(m): State<Mock>, axum::extract::Path((_bot, method)): axum::extract::Path<(String, String)>, http: Method, body: Bytes) -> Json<Value> {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    m.calls.lock().unwrap().push((method.clone(), body.clone()));
    let _ = http;
    match method.as_str() {
        "sendMessage" if m.busy.fetch_sub(1, Ordering::SeqCst) > 0 => Json(json!({"ok": false, "error_code": 429, "description": "Too Many Requests: retry after 1", "parameters": {"retry_after": 1}})),
        "sendMessage" => Json(json!({"ok": true, "result": {"message_id": m.next_id.fetch_add(1, Ordering::SeqCst) + 100}})),
        "getUpdates" if body["offset"] == -1 => Json(json!({"ok": true, "result": std::mem::take(&mut *m.pending.lock().unwrap())})),
        "getUpdates" => {
            let next = {
                let mut q = m.queue.lock().unwrap();
                if q.is_empty() { None } else { Some(q.remove(0)) }
            };
            match next {
                Some(u) => Json(json!({"ok": true, "result": [u]})),
                None => {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Json(json!({"ok": true, "result": []}))
                }
            }
        }
        _ => Json(json!({"ok": true, "result": true})),
    }
}

async fn ai_api(State(m): State<Mock>) -> Json<Value> {
    Json(json!({"choices": [{"message": {"content": *m.ai_reply.lock().unwrap()}}], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}))
}

pub async fn start_mock() -> (Mock, String) {
    let m = Mock::default();
    m.next_id.store(1, Ordering::SeqCst);
    *m.ai_reply.lock().unwrap() = "- **item** com `código`".into();
    let app = Router::new().route("/v1/chat/completions", any(ai_api)).route("/{bot}/{method}", any(telegram_api)).with_state(m.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (m, base)
}

