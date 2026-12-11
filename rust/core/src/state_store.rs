//! Estado ao vivo: sessões dos agentes (Claude Code, Antigravity...), feed de eventos e cotas.
//! Porta fiel de `state-store.js`. O JSON do `snapshot()` tem os mesmos campos que a interface (bar.js/panel.js) lê.
//! Quem escuta (Telegram, janela) assina `subscribe()`; o store nunca bloqueia.

use crate::util::{basename, cut_chars, first_str, now_ms, truthy};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use tokio::sync::broadcast;

const DONE_HIGHLIGHT_MS: i64 = 90_000;
const STALE_WORKING_MS: i64 = 3 * 60_000;
const SESSION_RETENTION_MS: i64 = 30 * 60_000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub key: String,
    pub provider: String,
    pub session_id: String,
    pub project: String,
    pub model: String,
    /// idle | working | waiting | done | error
    pub status: String,
    pub action: String,
    pub last_prompt: String,
    pub started_at: i64,
    pub updated_at: i64,
    pub finished_at: Option<i64>,
    pub subagents: i64,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyKind {
    Waiting,
    Done,
    Error,
}

#[derive(Debug, Clone)]
pub struct NotifyEv {
    pub kind: NotifyKind,
    pub provider: String,
    pub session: Session,
    pub reason: String,
    pub duration_secs: i64,
    pub error: String,
    /// Resposta final do agente (hook Stop do Claude Code), se veio.
    pub last_message: String,
    pub transcript_path: String,
}

#[derive(Debug, Clone)]
pub enum StoreEvent {
    Change,
    Notify(Box<NotifyEv>),
    Quota { provider: String, quota: Value },
}

pub struct ToolDesc {
    pub label: String,
    pub waiting: bool,
}

fn project_from_cwd(cwd: &str) -> String {
    if cwd.is_empty() {
        return "Workspace".into();
    }
    let cleaned = cwd.trim_end_matches(['\\', '/']);
    let b = basename(cleaned);
    if b.is_empty() { cleaned.to_string() } else { b }
}

/// Claude Code avisa depois de ~60s parado no prompt; isso não é pedido de aprovação.
pub fn is_idle_notice(payload: &Value) -> bool {
    payload["notification_type"] == "idle_prompt"
        || payload["message"].as_str().is_some_and(|m| m.to_lowercase().contains("waiting for your input"))
}

pub fn describe_tool(tool_name: &str, args: &Value) -> ToolDesc {
    let lower = tool_name.to_lowercase();
    let done = |label: String| ToolDesc { label, waiting: false };
    let target = || basename(&first_str(args, &["Path", "file_path", "path"]));
    let in_list = |l: &[&str]| l.contains(&lower.as_str());

    if lower == "ask_question" || lower == "askuserquestion" {
        return ToolDesc { label: "Esperando sua resposta".into(), waiting: true };
    }
    if matches!(lower.as_str(), "run_command" | "bash" | "powershell") {
        let summary = first_str(args, &["toolSummary", "description", "CommandLine", "command"]);
        let short = cut_chars(&summary.split_whitespace().collect::<Vec<_>>().join(" "), 38);
        return done(if short.is_empty() { "Rodando comando".into() } else { format!("Cmd: {short}") });
    }
    if in_list(&["edit_file", "write_file", "edit", "write", "multiedit", "notebookedit"]) {
        let t = target();
        return done(if t.is_empty() { "Editando arquivo".into() } else { format!("Editando {t}") });
    }
    if in_list(&["read_file", "read"]) {
        let t = target();
        return done(if t.is_empty() { "Lendo arquivo".into() } else { format!("Lendo {t}") });
    }
    if in_list(&["grep", "glob", "search", "find_by_name", "grep_search"]) {
        return done("Pesquisando código".into());
    }
    if in_list(&["search_web", "websearch", "webfetch"]) {
        return done("Pesquisando na web".into());
    }
    if in_list(&["invoke_subagent", "agent", "task"]) {
        let role = Some(first_str(args, &["Role", "description", "subagent_type"])).filter(|s| !s.is_empty()).unwrap_or_else(|| "subagente".into());
        return done(format!("Subagente: {}", cut_chars(&role, 26)));
    }
    if lower == "update_focus" && truthy(&args["focus"]) {
        return done(cut_chars(&first_str(args, &["focus"]), 42));
    }
    done(if tool_name.is_empty() { "Trabalhando...".into() } else { format!("Usando {tool_name}") })
}

fn default_quota(with_tokens: bool) -> Value {
    let mut q = json!({
        "fiveHourPct": null, "weeklyPct": null, "fiveHourResetsAt": null, "weeklyResetsAt": null,
        "updatedAt": null, "status": "loading", "error": null
    });
    if with_tokens {
        q["fiveHourTokens"] = json!(0);
        q["weeklyTokens"] = json!(0);
    }
    q
}

pub struct StateStore {
    pub sessions: HashMap<String, Session>,
    pub events: Vec<Value>,
    pub last_active_provider: String,
    pub quotas: HashMap<String, Value>,
    tx: broadcast::Sender<StoreEvent>,
}

impl Default for StateStore {
    fn default() -> Self {
        Self::new()
    }
}

impl StateStore {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        let quotas = HashMap::from([("antigravity".to_string(), default_quota(true)), ("claude".to_string(), default_quota(false))]);
        Self { sessions: HashMap::new(), events: vec![], last_active_provider: "antigravity".into(), quotas, tx }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StoreEvent> {
        self.tx.subscribe()
    }

    fn emit(&self, ev: StoreEvent) {
        let _ = self.tx.send(ev); // sem ouvintes não é erro
    }

    fn get_or_create(&mut self, provider: &str, session_id: &str, cwd: &str, model: &str, last_prompt: &str, source: &str) -> String {
        let key = format!("{provider}:{session_id}");
        let now = now_ms();
        let s = self.sessions.entry(key.clone()).or_insert_with(|| Session {
            key: key.clone(),
            provider: provider.into(),
            session_id: session_id.into(),
            project: project_from_cwd(cwd),
            model: model.into(),
            status: "idle".into(),
            action: "Pronto".into(),
            last_prompt: String::new(),
            started_at: now,
            updated_at: now,
            finished_at: None,
            subagents: 0,
            source: if source.is_empty() { "hook".into() } else { source.into() },
        });
        if !cwd.is_empty() {
            s.project = project_from_cwd(cwd);
        }
        if !model.is_empty() {
            s.model = model.into();
        }
        if !last_prompt.is_empty() {
            s.last_prompt = cut_chars(last_prompt.split_whitespace().collect::<Vec<_>>().join(" ").trim(), 120);
        }
        if !source.is_empty() {
            s.source = source.into();
        }
        key
    }

    fn push_feed(&mut self, provider: &str, kind: &str, title: String, detail: String) {
        let now = now_ms();
        self.events.insert(0, json!({"id": format!("{now}-{}", self.events.len()), "ts": now, "provider": provider, "type": kind, "title": title, "detail": detail}));
        self.events.truncate(35);
    }

    pub fn handle_hook_event(&mut self, source: &str, payload: &Value) {
        if !payload.is_object() {
            return;
        }
        let provider = Some(source.to_lowercase()).filter(|s| !s.is_empty()).unwrap_or_else(|| "antigravity".into());
        let now = now_ms();

        // scripts externos do roteador podem empurrar cota direto pelo /hook
        if let Some(q) = payload.get("quota").filter(|q| q.is_object()) {
            let mut q = q.clone();
            q["status"] = json!("ok");
            self.update_quota(&provider, &q);
        }

        let session_id = Some(first_str(payload, &["conversationId", "session_id", "sessionId"])).filter(|s| !s.is_empty()).unwrap_or_else(|| "default".into());
        let cwd = Some(first_str(payload, &["cwd"]))
            .filter(|s| !s.is_empty())
            .or_else(|| payload["workspacePaths"][0].as_str().map(str::to_string))
            .unwrap_or_default();
        let model = first_str(payload, &["modelName", "model"]);
        let last_prompt = first_str(payload, &["lastUserInput", "prompt"]);
        let hook = first_str(payload, &["hookEventName", "hook_event_name"]);

        if hook.is_empty() {
            self.emit(StoreEvent::Change);
            return;
        }

        self.last_active_provider = provider.clone();
        let key = self.get_or_create(&provider, &session_id, &cwd, &model, &last_prompt, "hook");
        let mut s = self.sessions[&key].clone();
        let prev = s.status.clone();
        s.updated_at = now;
        let mut feed: Vec<(&str, String, String)> = vec![];
        let mut notify: Option<NotifyEv> = None;
        let ev = |kind, s: &Session, reason: String, duration_secs, error: String, last_message, transcript_path| NotifyEv {
            kind, provider: provider.clone(), session: s.clone(), reason, duration_secs, error, last_message, transcript_path,
        };
        let busy = prev == "working" || prev == "waiting";

        match hook.as_str() {
            "SessionStart" | "UserPromptSubmit" | "PreInvocation" => {
                if !busy {
                    s.started_at = now;
                }
                s.status = "working".into();
                s.finished_at = None;
                let custom = first_str(payload, &["action"]);
                s.action = if !custom.is_empty() { custom } else if hook == "SessionStart" { "Iniciando sessão...".into() } else { "Pensando...".into() };
                if hook == "UserPromptSubmit" || hook == "SessionStart" {
                    feed.push(("start", format!("{}: iniciou tarefa", s.project), s.last_prompt.clone()));
                }
            }
            "PreToolUse" => {
                if !busy {
                    s.started_at = now;
                }
                let tool = payload["toolCall"]["name"].as_str().filter(|x| !x.is_empty()).or_else(|| payload["tool_name"].as_str().filter(|x| !x.is_empty())).or_else(|| payload["toolName"].as_str()).unwrap_or("");
                let args = [&payload["toolCall"]["args"], &payload["tool_input"], &payload["toolArgs"]].into_iter().find(|v| truthy(v)).cloned().unwrap_or_else(|| json!({}));
                let desc = describe_tool(tool, &args);
                s.action = desc.label.clone();
                s.finished_at = None;
                if desc.waiting {
                    s.status = "waiting".into();
                    feed.push(("waiting", format!("{}: esperando resposta", s.project), desc.label.clone()));
                    notify = Some(ev(NotifyKind::Waiting, &s, desc.label, 0, String::new(), String::new(), String::new()));
                } else {
                    s.status = "working".into();
                    if tool == "invoke_subagent" {
                        s.subagents = (s.subagents + 1).max(1);
                    }
                }
            }
            "PostToolUse" | "PostInvocation" => {
                if s.status == "waiting" {
                    s.status = "working".into();
                    s.action = "Continuando...".into();
                } else if s.status == "working" {
                    s.action = "Analisando resultado...".into();
                }
            }
            "SubagentStart" => {
                s.status = "working".into();
                s.subagents += 1;
                s.action = format!("Subagentes ativos ({})", s.subagents);
                feed.push(("subagent", format!("{}: subagente iniciado", s.project), format!("Total: {}", s.subagents)));
            }
            "SubagentStop" => {
                s.subagents = (s.subagents - 1).max(0);
                if s.subagents == 0 && s.status == "working" {
                    s.action = "Consolidando resultado...".into();
                }
            }
            "Notification" if is_idle_notice(payload) => {
                // "Claude is waiting for your input": só está parado no prompt, não pede aprovação
                s.status = "idle".into();
                s.action = "Pronto".into();
            }
            "Notification" => {
                let msg = Some(first_str(payload, &["message", "title"])).filter(|m| !m.is_empty()).unwrap_or_else(|| "Precisa de aprovação ou resposta".into());
                s.status = "waiting".into();
                s.action = cut_chars(&msg, 42);
                feed.push(("waiting", format!("{}: atenção necessária", s.project), msg.clone()));
                notify = Some(ev(NotifyKind::Waiting, &s, msg, 0, String::new(), String::new(), String::new()));
            }
            "Stop" => {
                let duration = ((now - if s.started_at != 0 { s.started_at } else { now }) as f64 / 1000.0).round().max(0.0) as i64;
                let err_val = &payload["error"];
                let is_error = payload["terminationReason"] == "ERROR" || truthy(err_val);
                let err_text = match err_val {
                    Value::String(t) => t.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                s.status = if is_error { "error" } else { "done" }.into();
                s.subagents = 0;
                s.finished_at = Some(now);
                s.action = if is_error {
                    format!("Erro: {}", cut_chars(&Some(err_text.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| "falha".into()), 34))
                } else if duration > 0 {
                    format!("Concluído ({duration}s)")
                } else {
                    "Terminou!".into()
                };
                feed.push((
                    if is_error { "error" } else { "done" },
                    format!("{}: {}", s.project, if is_error { "erro na execução" } else { "terminou" }),
                    if duration > 0 { format!("Duração: {duration}s") } else { String::new() },
                ));
                notify = Some(ev(
                    if is_error { NotifyKind::Error } else { NotifyKind::Done },
                    &s,
                    String::new(),
                    duration,
                    err_text,
                    first_str(payload, &["last_assistant_message", "lastAssistantMessage"]),
                    first_str(payload, &["transcript_path"]),
                ));
            }
            _ => {}
        }

        self.sessions.insert(key, s);
        for (kind, title, detail) in feed {
            self.push_feed(&provider, kind, title, detail);
        }
        if let Some(n) = notify {
            self.emit(StoreEvent::Notify(Box::new(n)));
        }
        self.emit(StoreEvent::Change);
    }

    /// Leitura por varredura (Antigravity): não sobrescreve sessão que o hook atualizou há pouco.
    pub fn merge_polled_session(&mut self, provider: &str, session_id: &str, data: &PolledSession) {
        let key = format!("{provider}:{session_id}");
        if let Some(e) = self.sessions.get_mut(&key) {
            if e.source == "hook" && e.updated_at >= data.updated_at - 2000 {
                if !data.model.is_empty() && e.model.is_empty() {
                    e.model = data.model.clone();
                }
                return;
            }
        }
        let key = self.get_or_create(provider, session_id, &data.cwd, &data.model, &data.last_prompt, "poll");
        let mut s = self.sessions[&key].clone();
        let prev = s.status.clone();
        s.status = data.status.clone();
        s.action = data.action.clone();
        s.updated_at = data.updated_at;
        if data.status == "working" || data.status == "waiting" {
            self.last_active_provider = provider.into();
        }
        if let Some(st) = data.started_at {
            s.started_at = st;
        }
        let mut notify = None;
        if data.status == "done" && prev == "working" {
            let fin = now_ms();
            s.finished_at = Some(fin);
            let duration = ((fin - if s.started_at != 0 { s.started_at } else { fin }) as f64 / 1000.0).round().max(0.0) as i64;
            let project = s.project.clone();
            self.push_feed(provider, "done", format!("{project}: terminou"), if duration > 0 { format!("{duration}s") } else { String::new() });
            notify = Some(NotifyEv { kind: NotifyKind::Done, provider: provider.into(), session: s.clone(), reason: String::new(), duration_secs: duration, error: String::new(), last_message: String::new(), transcript_path: String::new() });
        }
        self.sessions.insert(key, s);
        if let Some(n) = notify {
            self.emit(StoreEvent::Notify(Box::new(n)));
        }
        self.emit(StoreEvent::Change);
    }

    pub fn update_quota(&mut self, provider: &str, data: &Value) {
        let prev = self.quotas.get(provider).cloned().unwrap_or_else(|| json!({}));
        let mut next = prev.as_object().cloned().unwrap_or_default();
        if let Some(d) = data.as_object() {
            for (k, v) in d {
                next.insert(k.clone(), v.clone());
            }
        }
        next.insert("updatedAt".into(), json!(now_ms()));
        // falha temporária nunca apaga o último percentual válido
        if data["status"] != "ok" {
            for k in ["fiveHourPct", "weeklyPct", "fiveHourResetsAt", "weeklyResetsAt"] {
                if next.get(k).is_none_or(Value::is_null) && !prev[k].is_null() {
                    next.insert(k.into(), prev[k].clone());
                }
            }
        }
        let quota = Value::Object(next);
        self.quotas.insert(provider.into(), quota.clone());
        self.emit(StoreEvent::Quota { provider: provider.into(), quota });
        self.emit(StoreEvent::Change);
    }

    pub fn tick(&mut self) {
        self.tick_at(now_ms());
    }

    pub fn tick_at(&mut self, now: i64) {
        let mut changed = false;
        let mut drop_keys = vec![];
        for (key, s) in self.sessions.iter_mut() {
            if s.status == "working" && now - s.updated_at > STALE_WORKING_MS {
                s.status = "idle".into();
                s.action = "Inativo".into();
                s.subagents = 0;
                changed = true;
            } else if s.status == "done" && s.finished_at.is_some_and(|f| f != 0 && now - f > DONE_HIGHLIGHT_MS) {
                s.status = "idle".into();
                s.action = "Pronto".into();
                changed = true;
            } else if s.status == "idle" && now - s.updated_at > SESSION_RETENTION_MS {
                drop_keys.push(key.clone());
            }
        }
        for k in drop_keys {
            self.sessions.remove(&k);
            changed = true;
        }
        if changed {
            self.emit(StoreEvent::Change);
        }
    }

    fn summarize_provider(&self, provider: &str) -> Value {
        let mut list: Vec<&Session> = self.sessions.values().filter(|s| s.provider == provider).collect();
        list.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        let with = |st: &str| list.iter().copied().filter(|s| s.status == st).collect::<Vec<_>>();
        let (waiting, working, done, errors) = (with("waiting"), with("working"), with("done"), with("error"));
        let subagents: i64 = list.iter().filter(|s| s.status == "working").map(|s| s.subagents).sum();

        let (status, headline) = if let Some(s) = waiting.first() {
            ("waiting", if s.action.is_empty() { "Esperando você!" } else { &s.action })
        } else if let Some(s) = working.first() {
            ("working", if s.action.is_empty() { "Trabalhando..." } else { &s.action })
        } else if let Some(s) = errors.first() {
            ("error", if s.action.is_empty() { "Erro" } else { &s.action })
        } else if let Some(s) = done.first() {
            ("done", if s.action.is_empty() { "Terminou!" } else { &s.action })
        } else {
            ("idle", "Livre")
        };
        json!({
            "provider": provider,
            "status": status,
            "headline": headline,
            "activeCount": working.len() as i64 + waiting.len() as i64 + subagents,
            "workingCount": working.len(),
            "waitingCount": waiting.len(),
            "subagentCount": subagents,
            "latestUpdatedAt": list.first().map(|s| s.updated_at).unwrap_or(0),
            "sessions": list,
            "quota": self.quotas.get(provider).cloned().unwrap_or(Value::Null),
        })
    }

    pub fn snapshot(&self) -> Value {
        let mut ids: HashSet<String> = ["antigravity".to_string(), "claude".to_string()].into();
        ids.extend(self.quotas.keys().cloned());
        ids.extend(self.sessions.values().map(|s| s.provider.clone()));

        let mut providers = Map::new();
        for id in &ids {
            providers.insert(id.clone(), self.summarize_provider(id));
        }

        // prioridade: waiting > working > error > done > último provedor ativo
        let rank = |st: &str| match st { "waiting" => 5.0, "working" => 4.0, "error" => 3.0, "done" => 2.0, _ => 1.0 };
        let mut best = Some(self.last_active_provider.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| "antigravity".into());
        let mut best_score = -1.0_f64;
        for (id, summary) in &providers {
            let r = rank(summary["status"].as_str().unwrap_or("idle"));
            let score = r * 1e13 + summary["latestUpdatedAt"].as_f64().unwrap_or(0.0);
            if r > 1.0 && score > best_score {
                best_score = score;
                best = id.clone();
            }
        }
        if !providers.contains_key(&best) {
            best = "antigravity".into();
        }

        let mut all: Vec<&Session> = self.sessions.values().collect();
        all.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        json!({
            "ts": now_ms(),
            "activeProvider": best,
            "antigravity": providers["antigravity"],
            "claude": providers["claude"],
            "providers": providers,
            "allSessions": all,
            "events": self.events.iter().take(20).collect::<Vec<_>>(),
        })
    }
}

/// Sessão lida por varredura de arquivos (Antigravity), não por hook.
pub struct PolledSession {
    pub cwd: String,
    pub model: String,
    pub last_prompt: String,
    pub status: String,
    pub action: String,
    pub updated_at: i64,
    pub started_at: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(rx: &mut broadcast::Receiver<StoreEvent>) -> Vec<NotifyEv> {
        let mut out = vec![];
        while let Ok(e) = rx.try_recv() {
            if let StoreEvent::Notify(n) = e {
                out.push(*n);
            }
        }
        out
    }

    #[test]
    fn parado_no_prompt_do_claude_nao_vira_pedido_de_aprovacao() {
        let mut st = StateStore::new();
        let mut rx = st.subscribe();
        st.handle_hook_event("claude", &json!({"session_id": "s1", "hook_event_name": "Notification", "notification_type": "idle_prompt", "message": "Claude is waiting for your input"}));
        st.handle_hook_event("claude", &json!({"session_id": "s2", "hook_event_name": "Notification", "message": "Claude needs your permission to use Bash"}));
        assert_eq!(st.sessions["claude:s1"].status, "idle");
        assert_eq!(st.sessions["claude:s2"].status, "waiting");
        assert_eq!(drain(&mut rx).len(), 1);
    }

    #[test]
    fn stop_avisa_com_duracao_resposta_e_transcript() {
        let mut st = StateStore::new();
        let mut rx = st.subscribe();
        st.handle_hook_event("claude", &json!({"session_id": "s", "cwd": "C:\\Projetos\\demo\\", "hook_event_name": "UserPromptSubmit", "prompt": "  faz\n  isso  "}));
        st.sessions.get_mut("claude:s").unwrap().started_at -= 12_000;
        st.handle_hook_event("claude", &json!({"session_id": "s", "hook_event_name": "Stop", "last_assistant_message": "pronto ✅", "transcript_path": "/t.jsonl"}));
        let n = drain(&mut rx).pop().unwrap();
        assert_eq!(n.kind, NotifyKind::Done);
        assert_eq!((n.last_message.as_str(), n.transcript_path.as_str()), ("pronto ✅", "/t.jsonl"));
        assert!(n.duration_secs >= 12);
        assert_eq!((n.session.project.as_str(), n.session.last_prompt.as_str()), ("demo", "faz isso"));
        assert_eq!(st.sessions["claude:s"].status, "done");
        assert!(st.sessions["claude:s"].action.starts_with("Concluído ("));
    }

    #[test]
    fn stop_com_erro_e_pergunta_ao_usuario() {
        let mut st = StateStore::new();
        let mut rx = st.subscribe();
        st.handle_hook_event("claude", &json!({"session_id": "e", "hook_event_name": "Stop", "error": "falhou feio"}));
        assert_eq!(drain(&mut rx)[0].kind, NotifyKind::Error);
        assert_eq!(st.sessions["claude:e"].action, "Erro: falhou feio");
        st.handle_hook_event("claude", &json!({"session_id": "q", "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_input": {}}));
        assert_eq!(st.sessions["claude:q"].status, "waiting");
        assert_eq!(drain(&mut rx)[0].kind, NotifyKind::Waiting);
    }

    #[test]
    fn descricao_das_ferramentas() {
        assert_eq!(describe_tool("Bash", &json!({"command": "npm   test\n --all"})).label, "Cmd: npm test --all");
        assert_eq!(describe_tool("Edit", &json!({"file_path": "C:\\a\\b.rs"})).label, "Editando b.rs");
        assert_eq!(describe_tool("Read", &json!({})).label, "Lendo arquivo");
        assert_eq!(describe_tool("Task", &json!({"description": "x"})).label, "Subagente: x");
        assert_eq!(describe_tool("Foo", &json!({})).label, "Usando Foo");
        assert_eq!(describe_tool("", &json!({})).label, "Trabalhando...");
        assert!(describe_tool("ask_question", &json!({})).waiting);
        // 38 caracteres, sem quebrar acento
        assert_eq!(describe_tool("Bash", &json!({"command": "ç".repeat(60)})).label.chars().count(), 5 + 38);
    }

    #[test]
    fn falha_de_cota_nao_apaga_o_ultimo_percentual() {
        let mut st = StateStore::new();
        st.update_quota("claude", &json!({"fiveHourPct": 42, "weeklyPct": 10, "status": "ok"}));
        st.update_quota("claude", &json!({"fiveHourPct": null, "status": "expired", "error": "login"}));
        assert_eq!(st.quotas["claude"]["fiveHourPct"], 42);
        assert_eq!(st.quotas["claude"]["status"], "expired");
        st.update_quota("claude", &json!({"fiveHourPct": null, "status": "ok"})); // leitura boa pode zerar
        assert!(st.quotas["claude"]["fiveHourPct"].is_null());
    }

    #[test]
    fn snapshot_prioriza_quem_espera_e_tick_aposenta_sessoes() {
        let mut st = StateStore::new();
        st.handle_hook_event("antigravity", &json!({"conversationId": "a", "hookEventName": "PreInvocation"}));
        st.handle_hook_event("claude", &json!({"session_id": "c", "hook_event_name": "Notification", "message": "aprova?"}));
        st.sessions.get_mut("claude:c").unwrap().updated_at += 5; // sem empate de milissegundo
        let snap = st.snapshot();
        assert_eq!(snap["activeProvider"], "claude");
        assert_eq!(snap["claude"]["status"], "waiting");
        assert_eq!(snap["antigravity"]["workingCount"], 1);
        assert_eq!(snap["allSessions"].as_array().unwrap().len(), 2);
        assert_eq!(snap["allSessions"][0]["sessionId"], "c"); // camelCase como a interface espera
        st.tick_at(now_ms() + STALE_WORKING_MS + 1_000);
        assert_eq!(st.sessions["antigravity:a"].status, "idle");
        st.tick_at(now_ms() + SESSION_RETENTION_MS + STALE_WORKING_MS + 5_000);
        assert!(st.sessions.is_empty() || st.sessions.values().all(|s| s.status != "working"));
    }
}
