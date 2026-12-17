//! Decisões remotas: o que o `main.js` fazia com `approvals`, `permissions`, `decideFromTelegram`, `permissionAsk` e
//! `askQuestions`. Fica no núcleo (e não na casca) para ser testável sem janela.
//!
//! - Mudanças do `pulse`: o terminal pergunta Manter/Descartar e o Telegram também; vale o primeiro.
//! - Permissões do Claude Code: o hook fica pendurado até o clique no Telegram ou o prazo (aí volta `{}` e o
//!   diálogo normal do terminal decide).
//! - Perguntas do Claude Code (AskUserQuestion): uma mensagem com botões por pergunta.

use crate::state_store::StateStore;
use crate::telegram::{Decision, GetConfig, SendResult, Telegram};
use crate::util::{basename, cut_chars, escape_html, now_ms, truthy};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

/// pulse fechado sem avisar: esquece a mudança depois de um dia
const APPROVAL_TTL_MS: i64 = 24 * 3_600_000;

type OnTokens = Arc<dyn Fn(f64) + Send + Sync>;

struct Approval {
    decision: Option<String>,
    message_id: Option<i64>,
    at: i64,
}

struct Pending {
    tx: oneshot::Sender<String>,
    labels: Vec<String>,
}

pub struct Decisions {
    telegram: Arc<Telegram>,
    get_config: GetConfig,
    store: Arc<Mutex<StateStore>>,
    approvals: Mutex<HashMap<String, Approval>>,
    pending: Mutex<HashMap<String, Pending>>,
    on_tokens: Mutex<Option<OnTokens>>,
}

/// Se o hook cair (Claude Code matou o processo porque você respondeu no terminal), limpa a pendência
/// e troca os botões da mensagem em vez de deixá-los vivos até o prazo.
struct Guard {
    dec: Arc<Decisions>,
    key: String,
    message_id: Option<i64>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.dec.pending.lock().unwrap().remove(&self.key).is_some() {
            let (tg, mid) = (self.dec.telegram.clone(), self.message_id);
            if let Ok(h) = tokio::runtime::Handle::try_current() {
                h.spawn(async move { tg.mark_decided(mid, "💻 Respondido no terminal").await });
            }
        }
    }
}

fn random_id() -> String {
    // RandomState usa chaves aleatórias por processo: serve de fonte de aleatoriedade sem dependência extra
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_i64(now_ms());
    format!("{:010x}", h.finish() & 0xff_ffff_ffff)
}

impl Decisions {
    pub fn new(telegram: Arc<Telegram>, get_config: GetConfig, store: Arc<Mutex<StateStore>>) -> Arc<Self> {
        Arc::new(Self { telegram, get_config, store, approvals: Mutex::new(HashMap::new()), pending: Mutex::new(HashMap::new()), on_tokens: Mutex::new(None) })
    }

    /// Quem calibra a cota (fase 3) assina aqui os tokens que o `pulse` gastou.
    pub fn set_on_tokens(&self, f: OnTokens) {
        *self.on_tokens.lock().unwrap() = Some(f);
    }

    fn tg_cfg(&self) -> Value {
        (self.get_config)().get("telegram").cloned().unwrap_or_else(|| json!({}))
    }

    /// Clique num botão do Telegram.
    pub fn decide(&self, action: &str, id: &str, rest: &[&str]) -> Decision {
        match action {
            "ask" => {
                let (qi, oi) = (rest.first().copied().unwrap_or(""), rest.get(1).copied().unwrap_or(""));
                let Some(p) = self.pending.lock().unwrap().remove(&format!("{id}.{qi}")) else {
                    return Decision::err("Essa pergunta já expirou ou foi respondida.");
                };
                if oi == "x" {
                    // resposta escrita ("✏️ Outra resposta")
                    let text = rest.get(2).copied().unwrap_or("");
                    let _ = p.tx.send(format!("x:{text}"));
                    return Decision::ok(Some(&format!("✅ {}", cut_chars(text, 60))));
                }
                let label = if oi == "t" {
                    "💻 Respondida no terminal".to_string()
                } else {
                    format!("✅ {}", oi.parse::<usize>().ok().and_then(|n| p.labels.get(n).cloned()).unwrap_or_else(|| "Respondida".into()))
                };
                let _ = p.tx.send(oi.to_string());
                Decision::ok(Some(&label))
            }
            "perm_allow" | "perm_deny" => {
                let Some(p) = self.pending.lock().unwrap().remove(id) else {
                    return Decision::err("Essa permissão já expirou ou foi decidida.");
                };
                let _ = p.tx.send(action.to_string());
                Decision::ok(Some(if action == "perm_allow" { "✅ Permitido" } else { "⛔ Negado" }))
            }
            _ => {
                let mut approvals = self.approvals.lock().unwrap();
                match approvals.get_mut(id) {
                    Some(a) if a.decision.is_none() => {
                        if action != "keep" && action != "discard" {
                            return Decision::err("Ação desconhecida.");
                        }
                        a.decision = Some(action.to_string());
                        Decision::ok(None)
                    }
                    _ => Decision::err("Essa mudança já foi decidida."),
                }
            }
        }
    }

    // ---------------------------------------------------------------- API do `pulse` (rotas /router/*)

    pub fn context(&self) -> Value {
        json!({"quotas": self.store.lock().unwrap().quotas})
    }

    pub fn tokens(&self, n: &Value) -> Value {
        if let Some(f) = self.on_tokens.lock().unwrap().as_ref() {
            f(n.as_f64().unwrap_or(0.0));
        }
        json!({"ok": true})
    }

    pub async fn approval_create(&self, p: &Value) -> Result<Value, String> {
        if !p["id"].is_string() || !p["files"].is_array() {
            return Err("mudança inválida".into());
        }
        let sent = self.telegram.send_approval(p).await;
        let now = now_ms();
        let mut approvals = self.approvals.lock().unwrap();
        approvals.retain(|_, a| now - a.at <= APPROVAL_TTL_MS);
        approvals.insert(p["id"].as_str().unwrap().to_string(), Approval { decision: None, message_id: sent.message_id, at: now });
        Ok(json!({"ok": true, "telegram": sent.ok}))
    }

    pub fn approval_get(&self, id: &str) -> Value {
        json!({"decision": self.approvals.lock().unwrap().get(id).and_then(|a| a.decision.clone())})
    }

    /// O pulse aplicou (ou desistiu): fecha a mensagem e avisa se o Descartar falhou.
    pub async fn approval_done(&self, id: &str, r: &Value) -> Value {
        let Some(a) = self.approvals.lock().unwrap().remove(id) else { return json!({"ok": true}) };
        let ok = truthy(&r["ok"]);
        if a.decision.is_none() {
            let status = if truthy(&r["abandoned"]) {
                "⏹ pulse fechado: mudanças ficaram"
            } else if r["action"] == "discard" {
                "↩️ Descartado no terminal"
            } else {
                "✅ Mantido no terminal"
            };
            self.telegram.mark_decided(a.message_id, if ok { status } else { "⚠️ Não aplicado" }).await;
        }
        if !ok {
            if let Some(e) = r["error"].as_str().filter(|e| !e.is_empty()) {
                self.telegram.send_message(&format!("⚠️ Não deu para aplicar: {}", escape_html(&cut_chars(e, 300))), None).await;
            }
        }
        json!({"ok": true})
    }

    // ---------------------------------------------------------------- permissões e perguntas do Claude Code

    /// Resposta do hook `PermissionRequest`: `{behavior}` / `{behavior, updatedInput}` ou `{}` (decide o terminal).
    pub async fn permission_ask(self: &Arc<Self>, p: &Value) -> Value {
        let cfg = self.tg_cfg();
        if !truthy(&cfg["enabled"]) || cfg["remotePermissions"] == false {
            return json!({});
        }
        let secs = cfg["permissionWaitSecs"].as_f64().unwrap_or(30.0).clamp(5.0, 35.0);
        if p["tool_name"] == "AskUserQuestion" {
            let total = cfg["questionWaitSecs"].as_f64().unwrap_or(300.0).clamp(30.0, 600.0);
            return self.ask_questions(p, Duration::from_secs_f64(total)).await;
        }
        self.permission_with(p, Duration::from_secs_f64(secs)).await
    }

    async fn permission_with(self: &Arc<Self>, p: &Value, wait: Duration) -> Value {
        let id = random_id();
        let sent = self.telegram.send_permission(p, &id).await;
        if !sent.ok {
            return self.not_sent("o pedido de permissão", &sent).await;
        }
        let rx = self.park(&id, vec![]);
        let _guard = Guard { dec: self.clone(), key: id.clone(), message_id: sent.message_id };
        match tokio::time::timeout(wait, rx).await {
            Ok(Ok(action)) => json!({"behavior": if action == "perm_allow" { "allow" } else { "deny" }}),
            _ => {
                // prazo: o diálogo normal do terminal segue
                if self.pending.lock().unwrap().remove(&id).is_some() {
                    self.telegram.mark_decided(sent.message_id, "⌛ Sem resposta: decida no terminal").await;
                }
                json!({})
            }
        }
    }

    /// Envio falhou: avisa no chat (antes sumia calado) e devolve `{}` para o terminal decidir.
    async fn not_sent(&self, what: &str, sent: &SendResult) -> Value {
        if let Some(e) = &sent.error {
            let e = e.replace(['<', '>', '&'], "");
            self.telegram.send_message(&format!("⚠️ Não consegui mandar {what} do Claude Code ({e}): responda no terminal."), None).await;
        }
        json!({})
    }

    fn park(&self, key: &str, labels: Vec<String>) -> oneshot::Receiver<String> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(key.to_string(), Pending { tx, labels });
        rx
    }

    /// Perguntas de múltipla escolha (AskUserQuestion), uma mensagem com botões por pergunta.
    /// shortcut: multiSelect e resposta em texto livre ("Other") não passam pelo Telegram; caem no terminal.
    pub async fn ask_questions(self: &Arc<Self>, p: &Value, total_wait: Duration) -> Value {
        let qs = p["tool_input"]["questions"].as_array().cloned().unwrap_or_default();
        self.telegram.note_question(p["session_id"].as_str().unwrap_or("default"));
        if qs.is_empty() || qs.iter().any(|q| truthy(&q["multiSelect"]) || q["options"].as_array().is_none_or(|o| o.is_empty())) {
            // sem os avisos, esta é a única mensagem dessa pergunta
            let project = basename(p["cwd"].as_str().unwrap_or("")).replace(['<', '>', '&'], "");
            let project = if project.is_empty() { "Workspace".into() } else { project };
            self.telegram.send_message(&format!("❓ <b>Claude Code pergunta</b> (múltipla escolha): responda no terminal.\n📁 {project}"), None).await;
            return json!({});
        }
        let id = random_id();
        let deadline = tokio::time::Instant::now() + total_wait;
        let mut answers = serde_json::Map::new();
        for (i, q) in qs.iter().enumerate() {
            let sent = self.telegram.send_question(&id, i, q, qs.len()).await;
            if !sent.ok {
                return self.not_sent("a pergunta", &sent).await;
            }
            let options = q["options"].as_array().unwrap();
            let key = format!("{id}.{i}");
            let rx = self.park(&key, options.iter().map(|o| o["label"].as_str().unwrap_or("").to_string()).collect());
            let _guard = Guard { dec: self.clone(), key: key.clone(), message_id: sent.message_id };
            let choice = match tokio::time::timeout_at(deadline, rx).await {
                Ok(Ok(c)) => c,
                _ => {
                    if self.pending.lock().unwrap().remove(&key).is_some() {
                        self.telegram.mark_decided(sent.message_id, "⌛ Sem resposta: responda no terminal").await;
                    }
                    return json!({});
                }
            };
            let picked = match choice.strip_prefix("x:") {
                Some(text) => Value::String(text.into()),
                None => match choice.parse::<usize>().ok().and_then(|n| options.get(n)) {
                    Some(o) => o["label"].clone(),
                    None => return json!({}), // "t": terminal
                },
            };
            answers.insert(q["question"].as_str().unwrap_or("").to_string(), picked);
        }
        let mut input = p["tool_input"].clone();
        input["answers"] = Value::Object(answers);
        json!({"behavior": "allow", "updatedInput": input})
    }

    /// Para os testes: prazo de permissão curto.
    pub async fn permission_ask_with_wait(self: &Arc<Self>, p: &Value, wait: Duration) -> Value {
        self.permission_with(p, wait).await
    }
}
