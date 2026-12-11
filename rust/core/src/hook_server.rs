//! Servidor local (127.0.0.1) que recebe os hooks do Claude Code/Antigravity e as chamadas do `pulse`.
//! O protocolo é o do app Node e NÃO pode mudar: o `hook-sender.mjs` e o `pulse` já falam assim.
//!
//! - `GET /health`, `POST /reload`
//! - `POST /hook*`: qualquer content-type, até 512 KB, JSON ruim é ignorado e ainda responde 200
//! - `/router/*`: POST só com `application/json` (415 senão: um site no navegador não consegue mandar isso sem
//!   preflight, que não respondemos), até 256 KB, JSON ruim → 400
//! - `/router/permission` pode ficar aberta por minutos (o hook espera o Telegram): nenhum timeout aqui.

use crate::decisions::Decisions;
use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{header, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub type OnEvent = Arc<dyn Fn(&str, Value) + Send + Sync>;
pub type OnCommand = Arc<dyn Fn(&str) + Send + Sync>;

pub struct ServerCtx {
    pub on_event: OnEvent,
    pub on_command: OnCommand,
    pub router: Option<Arc<Decisions>>,
}

fn send(status: u16, body: Value) -> Response {
    (StatusCode::from_u16(status).unwrap(), [(header::CONTENT_TYPE, "application/json; charset=utf-8")], body.to_string()).into_response()
}

/// `/router/approval/<id>` ou `/router/approval/<id>/done`, com id `[\w-]{1,40}`.
fn approval_path(url: &str) -> Option<(&str, bool)> {
    let rest = url.strip_prefix("/router/approval/")?;
    let (id, done) = match rest.strip_suffix("/done") {
        Some(id) => (id, true),
        None => (rest, false),
    };
    let ok = !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    ok.then_some((id, done))
}

async fn read_body(req: Request<Body>, max: usize) -> Option<Vec<u8>> {
    to_bytes(req.into_body(), max).await.ok().map(|b| b.to_vec())
}

fn parse_json(bytes: &[u8]) -> Option<Value> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Some(json!({}));
    }
    serde_json::from_slice(bytes).ok()
}

async fn handle(State(ctx): State<Arc<ServerCtx>>, req: Request<Body>) -> Response {
    let method = req.method().clone();
    let url = req.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| req.uri().path().to_string());
    let is_json = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("application/json"));

    if method == Method::GET && url == "/health" {
        return send(200, json!({"ok": true, "app": "ai-pulse-bar"}));
    }
    if method == Method::POST && url == "/reload" {
        (ctx.on_command)("reload");
        return send(200, json!({"ok": true, "reloaded": true}));
    }

    if let (true, Some(api)) = (url.starts_with("/router/"), ctx.router.as_ref()) {
        if method == Method::POST && !is_json {
            return send(415, json!({"error": "use application/json"}));
        }
        let m = approval_path(&url);
        if method == Method::GET && url == "/router/context" {
            return send(200, api.context());
        }
        if let (true, Some((id, false))) = (method == Method::GET, m) {
            return send(200, api.approval_get(id));
        }
        if method == Method::POST {
            let Some(body) = read_body(req, 256 * 1024).await.and_then(|b| parse_json(&b)) else {
                return send(400, json!({"error": "JSON inválido"}));
            };
            return match (url.as_str(), m) {
                ("/router/tokens", _) => send(200, api.tokens(&body["tokens"])),
                ("/router/approval", _) => match api.approval_create(&body).await {
                    Ok(v) => send(200, v),
                    Err(e) => send(400, json!({"error": e})),
                },
                ("/router/permission", _) => send(200, api.permission_ask(&body).await),
                (_, Some((id, true))) => send(200, api.approval_done(id, &body).await),
                _ => send(404, json!({"error": "rota desconhecida"})),
            };
        }
        return send(404, json!({"error": "rota desconhecida"}));
    }

    if method == Method::POST && url.starts_with("/hook") {
        if let Some(parsed) = read_body(req, 512 * 1024).await.and_then(|b| parse_json(&b)) {
            let source = parsed["source"].as_str().filter(|s| !s.is_empty()).unwrap_or("antigravity").to_string();
            let payload = if crate::util::truthy(&parsed["payload"]) { parsed["payload"].clone() } else { parsed };
            (ctx.on_event)(&source, payload);
        }
        return send(200, json!({"ok": true}));
    }

    StatusCode::NOT_FOUND.into_response()
}

/// Abre a porta só em 127.0.0.1 (`0` = qualquer porta livre, para os testes).
pub async fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port))).await
}

pub fn serve(listener: TcpListener, ctx: ServerCtx) -> JoinHandle<()> {
    let app = Router::new().fallback(handle).with_state(Arc::new(ctx));
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("[hook-server] error: {e}");
        }
    })
}
