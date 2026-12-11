//! Ponte rápida e sem bloqueio para os hooks do Antigravity e do Claude Code. Mesmo comportamento de `scripts/hook-sender.mjs`:
//! lê o JSON do hook no stdin (esperando no máximo 250 ms), repassa ao AI Pulse Bar em 127.0.0.1 e SEMPRE imprime um JSON
//! válido que não trava a IA (app fechado, porta errada, lixo no stdin: tudo vira `{}`).
//! Uso: `ai-pulse-bar-hook --claude|--antigravity --port=47891`

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const DEFAULT_PORT: u16 = 47891;

/// POST em 127.0.0.1 e devolve o corpo da resposta (JSON) ou `None` em qualquer falha ou prazo estourado.
fn post(port: u16, path: &str, body: &str, timeout: Duration) -> Option<Value> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), timeout.min(Duration::from_secs(2))).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    let req = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).ok()?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).ok()?;
    let text = String::from_utf8_lossy(&out);
    serde_json::from_str(text.split_once("\r\n\r\n")?.1).ok()
}

fn read_stdin(limit: Duration) -> String {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    let b = buf.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        let mut stdin = std::io::stdin().lock();
        while let Ok(n @ 1..) = stdin.read(&mut chunk) {
            b.lock().unwrap().extend_from_slice(&chunk[..n]);
        }
        let _ = tx.send(());
    });
    let _ = rx.recv_timeout(limit); // estourou: segue com o que já chegou
    let raw = buf.lock().unwrap();
    String::from_utf8_lossy(&raw).into_owned()
}

fn run(args: &[String]) -> String {
    let source = if args.iter().any(|a| a == "--claude") { "claude" } else { "antigravity" };
    let port = args.iter().find_map(|a| a.strip_prefix("--port=")).and_then(|p| p.parse::<u16>().ok()).filter(|p| *p != 0).unwrap_or(DEFAULT_PORT);

    let input = read_stdin(Duration::from_millis(250));
    let payload: Value = if input.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(&input).unwrap_or_else(|_| json!({"raw": input.chars().take(500).collect::<String>()}))
    };

    // Permissão do Claude Code: espera o Telegram decidir; sem resposta/app fechado → `{}` e o diálogo normal segue
    if source == "claude" && payload["hook_event_name"] == "PermissionRequest" {
        // o app decide o prazo (permissão ~30 s, pergunta até 10 min)
        let d = post(port, "/router/permission", &payload.to_string(), Duration::from_secs(650));
        return match d.as_ref().and_then(|d| d["behavior"].as_str()).filter(|b| !b.is_empty()) {
            Some(b) => {
                let mut decision = json!({"behavior": b});
                if b == "deny" {
                    decision["message"] = json!("Negado pelo Telegram");
                }
                if let Some(u) = d.as_ref().map(|d| &d["updatedInput"]).filter(|u| u.is_object()) {
                    decision["updatedInput"] = u.clone();
                }
                json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}}).to_string()
            }
            None => "{}".into(),
        };
    }

    post(port, "/hook", &json!({"source": source, "payload": payload}).to_string(), Duration::from_millis(350));

    if source == "antigravity" && matches!(payload["hookEventName"].as_str(), Some("PreToolUse" | "Stop")) {
        return r#"{"decision":"allow"}"#.into();
    }
    "{}".into()
}

fn main() {
    std::panic::set_hook(Box::new(|_| {})); // nunca polui o stdout/stderr da IA
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out = std::panic::catch_unwind(|| run(&args)).unwrap_or_else(|_| "{}".into());
    let mut so = std::io::stdout();
    let _ = so.write_all(out.as_bytes());
    let _ = so.flush();
    std::process::exit(0); // encerra a thread do stdin mesmo que ele nunca feche
}
