//! Utilitários pequenos. Todo limite de tamanho passa por `cut_chars`: o JS conta unidades UTF-16 e o Rust
//! entra em pânico se fatiar no meio de um caractere (ç, ã, emoji), então nunca use `&s[..n]` em texto de usuário.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

/// Cliente HTTP para destinos fixos (Claude, Telegram): não segue redirecionamento, assim um 3xx vira erro em vez de levar
/// o pedido (e o token na URL do Telegram) para outro lugar. Os cookies já ficam desligados (feature não habilitada).
pub fn http_client(timeout: std::time::Duration) -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(timeout).build().unwrap()
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Primeiros `n` caracteres (não bytes).
pub fn cut_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Últimos `n` caracteres.
pub fn tail_chars(s: &str, n: usize) -> String {
    let total = s.chars().count();
    s.chars().skip(total.saturating_sub(n)).collect()
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Último trecho de um caminho Windows ou Unix, ignorando barras no fim.
pub fn basename(p: &str) -> String {
    let cleaned = p.trim_matches(|c| c == '"' || c == '\'').trim().trim_end_matches(['\\', '/']);
    cleaned.rsplit(['\\', '/']).next().unwrap_or(cleaned).to_string()
}

/// Como o `||` do JS: o primeiro valor "verdadeiro" (string não vazia, número ≠ 0, objeto, array).
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Primeira chave de `keys` com valor verdadeiro, como texto.
pub fn first_str(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        match v.get(*k) {
            Some(Value::String(s)) if !s.is_empty() => return s.clone(),
            Some(Value::Number(n)) if truthy(&Value::Number(n.clone())) => return n.to_string(),
            _ => {}
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corta_por_caractere_sem_quebrar_acento_nem_emoji() {
        let s = "ação 🟢 ã";
        for n in 0..=s.chars().count() + 2 {
            let c = cut_chars(s, n);
            assert!(c.chars().count() <= n); // não entra em pânico em nenhum limite
            let t = tail_chars(s, n);
            assert!(t.chars().count() <= n);
        }
        assert_eq!(cut_chars(s, 5), "ação ");
        assert_eq!(tail_chars(s, 3), "🟢 ã");
    }

    #[test]
    fn basename_de_caminho_windows_e_unix() {
        assert_eq!(basename("C:\\Projetos\\demo\\"), "demo");
        assert_eq!(basename("/a/b/c.rs"), "c.rs");
        assert_eq!(basename("\"x.js\""), "x.js");
    }
}
