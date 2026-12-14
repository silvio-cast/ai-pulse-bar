//! Claude falso para os testes: o próprio binário de teste (com `harness = false`) vira o `claude` quando recebe
//! `FAKE_CLAUDE_DIR`. Nada chega ao Claude real nem à assinatura do usuário.
//! Na pasta de controle: `edits.json` ({caminho: conteúdo}, aplicado no trabalho de código), `fail` (texto do erro), `sleep` (ms)
//! e `log.jsonl` (uma linha por chamada: modo, argumentos, prompt, pasta, base_url do provedor).
#![allow(dead_code)]

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::PathBuf;

pub const ENV: &str = "FAKE_CLAUDE_DIR";

pub fn run_if_fake() -> bool {
    let Some(dir) = std::env::var_os(ENV).map(PathBuf::from) else { return false };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("-p") {
        return false; // é o próprio teste rodando (o filho do teste sempre recebe -p)
    }
    let mut prompt = String::new();
    let _ = std::io::stdin().read_to_string(&mut prompt);
    let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
    let mode = if args.iter().any(|a| a == "--permission-mode") {
        "code"
    } else if arg("--system-prompt").starts_with("Você revisa") {
        "review"
    } else {
        "ask"
    };
    let line = json!({
        "mode": mode, "args": args, "prompt": prompt,
        "cwd": std::env::current_dir().unwrap().to_string_lossy(),
        "baseUrl": std::env::var("ANTHROPIC_BASE_URL").unwrap_or_default(),
    });
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("log.jsonl")).unwrap();
    writeln!(log, "{line}").unwrap();

    if let Ok(ms) = std::fs::read_to_string(dir.join("sleep")) {
        std::thread::sleep(std::time::Duration::from_millis(ms.trim().parse().unwrap()));
    }
    if let Ok(msg) = std::fs::read_to_string(dir.join("fail")) {
        println!("{}", json!({"is_error": true, "result": msg}));
        return true;
    }
    if mode == "code" {
        if let Ok(raw) = std::fs::read_to_string(dir.join("edits.json")) {
            let edits: Value = serde_json::from_str(&raw).unwrap();
            for (path, content) in edits.as_object().unwrap() {
                let p = std::env::current_dir().unwrap().join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, content.as_str().unwrap()).unwrap();
            }
        }
    }
    let text = if mode == "review" { "APROVADO".to_string() } else { format!("## Resumo\nresposta {mode}") };
    println!("{}", json!({"result": text, "usage": {"input_tokens": 100, "output_tokens": 10, "cache_read_input_tokens": 1000}}));
    true
}

/// Chamadas que o Claude falso recebeu.
pub fn calls(dir: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("log.jsonl")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

pub fn arg(call: &Value, k: &str) -> String {
    let a = call["args"].as_array().unwrap();
    a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).and_then(Value::as_str).unwrap_or("").to_string()
}
