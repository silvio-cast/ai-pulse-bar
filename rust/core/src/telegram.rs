//! Telegram: avisos (terminou/precisa de você), resumo da resposta por IA free, `/ask` e `/ia`, aprovação de
//! mudanças do `pulse`, permissões e perguntas do Claude Code. Porta fiel de `telegram.js`.
//! A URL da API é injetável (`api_base`): os testes usam um servidor falso e NUNCA falam com o bot de verdade.

use crate::json_file::{read_json, write_json};
use crate::openai_compat::run_openai_compat;
use crate::state_store::{NotifyEv, NotifyKind};
use crate::usage::UsageTracker;
use crate::util::{cut_chars, escape_html, now_ms, tail_chars, truthy};
use chrono::{Datelike, Local, TimeZone, Timelike};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;

pub const DEFAULT_API_BASE: &str = "https://api.telegram.org";
/// Abaixo disso a resposta do agente vai inteira (a IA free só distorceria).
pub const SHORT_REPLY: usize = 600;

pub type GetConfig = Arc<dyn Fn() -> Value + Send + Sync>;
/// (ação, id, resto) do `callback_data` → decisão. Ex.: ("perm_allow", "ab12", []).
pub type DecideFn = Arc<dyn Fn(&str, &str, &[&str]) -> Decision + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct Decision {
    pub ok: bool,
    pub error: String,
    pub label: Option<String>,
}

impl Decision {
    pub fn ok(label: Option<&str>) -> Self {
        Self { ok: true, error: String::new(), label: label.map(str::to_string) }
    }
    pub fn err(msg: &str) -> Self {
        Self { ok: false, error: msg.into(), label: None }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SendResult {
    pub ok: bool,
    pub error: Option<String>,
    pub message_id: Option<i64>,
}

fn format_duration(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        return format!("{s}s");
    }
    let (m, rem) = (s / 60, s % 60);
    if rem > 0 { format!("{m}m {rem}s") } else { format!("{m}m") }
}

fn st<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Corta no último item/linha inteira em vez de no meio da frase.
pub fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: Vec<char> = text.chars().take(max).collect();
    let last_nl = head.iter().rposition(|c| *c == '\n').map(|i| i as f64).unwrap_or(-1.0);
    let at = last_nl.max(max as f64 / 2.0) as usize;
    let s: String = head.iter().take(at).collect();
    format!("{}\n…", s.trim_end())
}

static RE_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`\n]+)`").unwrap());
static RE_BOLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*([^*\n]+)\*\*").unwrap());
static RE_BULLET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*[-*•]\s+").unwrap());
static RE_NL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n+").unwrap());
static RE_PASTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?pasted_content[^>]*>").unwrap());

/// Markdown simples da IA → HTML do Telegram: `código`, **negrito** e "- item" viram bullets com respiro.
pub fn md_to_html(text: &str) -> String {
    let s = escape_html(text);
    let s = RE_CODE.replace_all(&s, "<code>$1</code>");
    let s = RE_BOLD.replace_all(&s, "<b>$1</b>");
    let s = RE_BULLET.replace_all(&s, "▫️ ");
    RE_NL.replace_all(&s, "\n\n").into_owned()
}

/// Última resposta do assistente no transcript `.jsonl` (só o final do arquivo, que pode ser grande).
pub fn last_assistant_text(file: &str) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<String> {
        let mut f = std::fs::File::open(file)?;
        let size = f.metadata()?.len();
        let len = size.min(512 * 1024);
        f.seek(SeekFrom::Start(size - len))?;
        let mut buf = vec![0u8; len as usize];
        f.read_exact(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    };
    let Ok(tail) = read() else { return String::new() }; // sem transcript: segue sem resumo
    for line in tail.split('\n').rev() {
        let Ok(o) = serde_json::from_str::<Value>(line) else { continue };
        if o["type"] != "assistant" {
            continue;
        }
        let text = o["message"]["content"]
            .as_array()
            .map(|a| a.iter().filter(|c| c["type"] == "text").filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        let text = text.trim();
        if !text.is_empty() {
            return text.to_string();
        }
    }
    String::new()
}

fn fmt_reset(secs: f64) -> String {
    const DIAS: [&str; 7] = ["seg.", "ter.", "qua.", "qui.", "sex.", "sáb.", "dom."];
    let d = Local.timestamp_opt(secs as i64, 0).single().unwrap_or_else(Local::now);
    format!("{}, {:02}/{:02}, {:02}:{:02}", DIAS[d.weekday().num_days_from_monday() as usize], d.day(), d.month(), d.hour(), d.minute())
}

fn telegram_cfg(cfg: &Value) -> Value {
    cfg.get("telegram").cloned().unwrap_or_else(|| json!({}))
}

fn is_configured(t: &Value) -> bool {
    truthy(&t["enabled"]) && truthy(&t["botToken"]) && truthy(&t["chatId"])
}

pub struct Telegram {
    get_config: GetConfig,
    http: reqwest::Client,
    api_base: String,
    state_file: Option<PathBuf>,
    /// janela já avisada → quando ela reseta (s); em arquivo para o reinício não repetir o alerta
    quota_warned: Mutex<BTreeMap<String, f64>>,
    last_sent: Mutex<HashMap<String, i64>>,
    /// sessão do Claude → quando a última pergunta passou pelo app
    question_at: Mutex<HashMap<String, i64>>,
    /// pergunta esperando a resposta escrita ("✏️ Outra resposta"): (id, índice, mensagem da pergunta)
    writing: Mutex<Option<(String, String, Option<i64>)>>,
    usage: Option<Arc<Mutex<UsageTracker>>>,
    ask_provider: Mutex<Option<String>>,
    update_offset: Mutex<Option<i64>>,
    polling: AtomicBool,
}

/// Segundo aviso de cota (o primeiro é `quotaWarningThreshold`).
const CRITICAL_PCT: f64 = 95.0;

impl Telegram {
    pub fn new(get_config: GetConfig, state_file: Option<PathBuf>, usage: Option<Arc<Mutex<UsageTracker>>>, api_base: Option<String>) -> Arc<Self> {
        let quota_warned = read_json(state_file.as_deref(), BTreeMap::new());
        Arc::new(Self {
            get_config,
            http: crate::util::http_client(Duration::from_secs(30)),
            api_base: api_base.unwrap_or_else(|| DEFAULT_API_BASE.into()).trim_end_matches('/').to_string(),
            state_file,
            quota_warned: Mutex::new(quota_warned),
            last_sent: Mutex::new(HashMap::new()),
            question_at: Mutex::new(HashMap::new()),
            writing: Mutex::new(None),
            usage,
            ask_provider: Mutex::new(None),
            update_offset: Mutex::new(None),
            polling: AtomicBool::new(false),
        })
    }

    fn cfg(&self) -> Value {
        telegram_cfg(&(self.get_config)())
    }

    /// IAs do Pool com chave e API OpenAI-compat (as `anthropic` rodam pelo Claude Code, não aqui).
    fn free_providers(&self) -> Vec<Value> {
        (self.get_config)()["customProviders"]
            .as_array()
            .map(|a| a.iter().filter(|p| truthy(&p["apiKey"]) && p["api"] != "anthropic").cloned().collect())
            .unwrap_or_default()
    }

    /// Nome amigável do provedor: Claude, Antigravity ou a IA cadastrada no Pool.
    fn label_for(&self, provider: &str) -> String {
        match provider {
            "claude" => "🟠 Claude Code".into(),
            "antigravity" => "🔵 Antigravity".into(),
            _ => {
                let cfg = (self.get_config)();
                let name = cfg["customProviders"].as_array().and_then(|a| a.iter().find(|p| p["id"] == provider)).map(|p| st(p, "name").to_string()).filter(|n| !n.is_empty());
                format!("🟢 {}", escape_html(&name.unwrap_or_else(|| provider.into())))
            }
        }
    }

    // ---------------------------------------------------------------- IA free

    /// Pergunta a uma IA free cadastrada: a preferida primeiro, depois as outras. Falhou tudo → None.
    pub async fn ask_free(&self, prompt: &str, prefer: Option<&str>, timeout: Duration) -> Option<(String, String)> {
        let all = self.free_providers();
        let mut ordered: Vec<&Value> = all.iter().filter(|p| Some(st(p, "id")) == prefer).collect();
        ordered.extend(all.iter().filter(|p| Some(st(p, "id")) != prefer));
        for p in ordered {
            let id = st(p, "id");
            match run_openai_compat(&self.http, p, prompt, timeout).await {
                Ok(r) => {
                    if let Some(u) = &self.usage {
                        u.lock().unwrap().record(id, r.input + r.output, r.rate_limit.clone(), now_ms());
                    }
                    if !r.text.trim().is_empty() {
                        let name = Some(st(p, "name")).filter(|n| !n.is_empty()).unwrap_or(id);
                        return Some((r.text.trim().to_string(), name.to_string()));
                    }
                }
                Err(e) => {
                    if e.code == "rate_limit" {
                        if let Some(u) = &self.usage {
                            u.lock().unwrap().hit(id, e.retry_after_ms, now_ms());
                        }
                    } // tenta a próxima IA free
                }
            }
        }
        None
    }

    pub async fn summarize(&self, text: &str) -> Option<String> {
        let prompt = format!(
            "Resuma em português o texto abaixo, escrito por um assistente de código, em uma lista de 5 a 8 itens curtos. \
             Cubra o que mudou ou foi explicado, onde (arquivos/trechos), riscos e pendências. \
             Use SOMENTE o que está no texto: nunca invente testes, verificações ou resultados que ele não cite; \
             se algo não foi dito, não mencione. Sem introdução, só a lista.\n\n{}",
            tail_chars(text, 6000)
        );
        self.ask_free(&prompt, None, Duration::from_secs(20)).await.map(|(t, _)| t)
    }

    /// Comandos do chat configurado: `/ask <pergunta>` e `/ia [id|auto]`. Devolve o texto (HTML) da resposta.
    /// shortcut: sem memória de conversa; a IA escolhida em /ia volta ao automático ao reiniciar.
    pub async fn handle_command(&self, text: &str) -> String {
        let mut parts = text.split_whitespace();
        let cmd = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.collect::<Vec<_>>().join(" ");
        // "/ask@meubot" → "/ask"
        let name = match cmd.rsplit_once('@') {
            Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_alphanumeric() || c == '_') => head.to_string(),
            _ => cmd.clone(),
        };
        let free = self.free_providers();
        let ids: Vec<&str> = free.iter().map(|p| st(p, "id")).collect();
        if name == "/ia" {
            if !arg.is_empty() && ids.contains(&arg.as_str()) {
                *self.ask_provider.lock().unwrap() = Some(arg.clone());
            } else if arg == "auto" {
                *self.ask_provider.lock().unwrap() = None;
            } else if !arg.is_empty() {
                let lista = if ids.is_empty() { "(nenhuma com chave)".to_string() } else { ids.join(", ") };
                return format!("IA desconhecida. Use: {lista} ou auto.");
            }
            let atual = self.ask_provider.lock().unwrap().clone().unwrap_or_else(|| "automática".into());
            let disp = if ids.is_empty() { "nenhuma com chave".to_string() } else { ids.iter().map(|i| escape_html(i)).collect::<Vec<_>>().join(", ") };
            return format!("🤖 IA do /ask: <b>{}</b>\nDisponíveis: {disp}", escape_html(&atual));
        }
        if name == "/ask" {
            if arg.is_empty() {
                return "Use: /ask sua pergunta".into();
            }
            let prefer = self.ask_provider.lock().unwrap().clone();
            return match self.ask_free(&cut_chars(&arg, 6000), prefer.as_deref(), Duration::from_secs(60)).await {
                None => "⚠️ Nenhuma IA free respondeu (sem chave cadastrada, limite ou erro).".into(),
                Some((text, name)) => format!("🟢 <b>{}</b>\n\n{}", escape_html(&name), md_to_html(&cut(&text, 3500))),
            };
        }
        "Comandos:\n/ask pergunta — pergunta a uma IA free\n/ia [id|auto] — escolhe qual IA free responde".into()
    }

    /// Uma pergunta do Claude chegou ao app: cala os avisos repetidos dela.
    pub fn note_question(&self, session_id: &str) {
        self.question_at.lock().unwrap().insert(session_id.to_string(), now_ms());
    }

    // ---------------------------------------------------------------- API do Telegram

    pub async fn send_message(&self, text: &str, extra: Option<Value>) -> SendResult {
        self.send_message_to(text, None, None, extra).await
    }

    /// `token`/`chat_id` sobrescrevem a config (botão "Testar" do painel, ainda sem salvar).
    pub async fn send_message_to(&self, text: &str, token: Option<&str>, chat_id: Option<&str>, extra: Option<Value>) -> SendResult {
        let cfg = self.cfg();
        let token = token.map(str::to_string).unwrap_or_else(|| st(&cfg, "botToken").to_string());
        let chat = chat_id.map(str::to_string).unwrap_or_else(|| match &cfg["chatId"] {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        });
        let (token, chat) = (token.trim().to_string(), chat.trim().to_string());
        if token.is_empty() || chat.is_empty() {
            return SendResult { ok: false, error: Some("Preencha o Bot Token e o Chat ID primeiro.".into()), message_id: None };
        }
        let mut body = json!({"chat_id": chat, "text": text, "parse_mode": "HTML", "disable_web_page_preview": true});
        if let (Some(Value::Object(e)), Some(b)) = (extra, body.as_object_mut()) {
            b.extend(e);
        }
        let url = format!("{}/bot{token}/sendMessage", self.api_base);
        // Uma nova tentativa em 429 (retry_after) ou falha de rede: sem ela a pergunta some calada.
        let (r, retry) = self.send_once(&url, &body).await;
        let Some(secs) = retry else { return r };
        tokio::time::sleep(Duration::from_secs(secs.min(10))).await;
        self.send_once(&url, &body).await.0
    }

    /// Resultado + segundos para tentar de novo (só em 429 ou erro de rede).
    async fn send_once(&self, url: &str, body: &Value) -> (SendResult, Option<u64>) {
        match self.http.post(url).timeout(Duration::from_secs(10)).json(body).send().await {
            // sem a URL: ela carrega o token do bot
            Err(e) => (SendResult { ok: false, error: Some(e.without_url().to_string()), message_id: None }, Some(1)),
            Ok(resp) => {
                let status = resp.status();
                let json: Value = resp.json().await.unwrap_or(Value::Null);
                if !status.is_success() || json["ok"] != true {
                    let msg = json["description"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
                    return (SendResult { ok: false, error: Some(msg), message_id: None }, json["parameters"]["retry_after"].as_u64());
                }
                (SendResult { ok: true, error: None, message_id: json["result"]["message_id"].as_i64() }, None)
            }
        }
    }

    /// Qualquer método da Bot API com o token da config. Erro de rede/timeout → Err.
    pub async fn api(&self, method: &str, body: Value, timeout: Duration) -> Result<Value, String> {
        let cfg = self.cfg();
        let url = format!("{}/bot{}/{method}", self.api_base, st(&cfg, "botToken"));
        let resp = self.http.post(url).timeout(timeout).json(&body).send().await.map_err(|e| e.without_url().to_string())?;
        Ok(resp.json().await.unwrap_or(Value::Null))
    }

    async fn api_quiet(&self, method: &str, body: Value) {
        let _ = self.api(method, body, Duration::from_secs(10)).await;
    }

    fn buttons(rows: Vec<Vec<(String, String)>>) -> Value {
        json!({"reply_markup": {"inline_keyboard": rows.into_iter().map(|r| r.into_iter().map(|(t, d)| json!({"text": t, "callback_data": d})).collect::<Vec<_>>()).collect::<Vec<_>>()}})
    }

    /// Mudança de código do roteador esperando decisão: resumo + botões Manter/Descartar.
    pub async fn send_approval(&self, p: &Value) -> SendResult {
        if !is_configured(&self.cfg()) {
            return SendResult { ok: false, error: Some("Telegram desligado".into()), message_id: None };
        }
        let files = p["files"].as_array().cloned().unwrap_or_default();
        let list: Vec<String> = files
            .iter()
            .take(12)
            .map(|f| {
                let icon = match st(f, "status") { "A" => "＋", "M" => "✎", "D" => "✕", other => other };
                format!("{icon} {}", escape_html(st(f, "path")))
            })
            .collect();
        let more = if files.len() > 12 { format!("\n… +{} arquivos", files.len() - 12) } else { String::new() };
        let cwd = st(p, "cwd");
        let project = escape_html(Some(cwd.split(['\\', '/']).rfind(|s| !s.is_empty()).unwrap_or("")).filter(|s| !s.is_empty()).unwrap_or(cwd));
        let mut text = format!(
            "🛠 <b>Mudança pronta para aprovar</b>\n📁 <b>Projeto:</b> {project}\n🤖 <b>Executou:</b> {}\n📝 <i>{}</i>\n\n<b>Arquivos ({}):</b>\n<code>{}{more}</code>\n\n{}",
            escape_html(st(p, "model")),
            escape_html(&cut_chars(st(p, "task"), 140)),
            files.len(),
            list.join("\n"),
            escape_html(&cut_chars(st(p, "review"), 1500)),
        );
        if let Some(b) = p["blockedFiles"].as_array().filter(|b| !b.is_empty()) {
            let nomes: Vec<&str> = b.iter().filter_map(Value::as_str).collect();
            text += &format!("\n\n🔒 Desfeito automaticamente (sigiloso): {}", escape_html(&nomes.join(", ")));
        }
        text += "\n\nNada foi commitado.";
        let id = st(p, "id");
        self.send_message(&cut_chars(&text, 4000), Some(Self::buttons(vec![vec![("✅ Manter".into(), format!("keep:{id}")), ("↩️ Descartar".into(), format!("discard:{id}"))]]))).await
    }

    /// Claude Code pedindo permissão: ferramenta + o que ela vai fazer, com Permitir/Negar.
    pub async fn send_permission(&self, p: &Value, id: &str) -> SendResult {
        let input = &p["tool_input"];
        let detail = ["command", "file_path", "url", "pattern"].iter().map(|k| st(input, k)).find(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| input.to_string());
        let cwd = st(p, "cwd");
        let project = cwd.split(['\\', '/']).rfind(|s| !s.is_empty()).unwrap_or("Workspace");
        let tool = Some(st(p, "tool_name")).filter(|t| !t.is_empty()).unwrap_or("ferramenta");
        let text = format!(
            "🔐 <b>Claude Code pede permissão</b>\n📁 <b>Projeto:</b> {}\n🛠 <b>{}</b>\n<code>{}</code>",
            escape_html(project),
            escape_html(tool),
            escape_html(&cut_chars(&detail, 800))
        );
        self.send_message(&text, Some(Self::buttons(vec![vec![("✅ Permitir".into(), format!("perm_allow:{id}")), ("⛔ Negar".into(), format!("perm_deny:{id}"))]]))).await
    }

    /// Uma pergunta do AskUserQuestion: opções como botões (a descrição vai no texto) + saída para o terminal.
    pub async fn send_question(&self, id: &str, i: usize, q: &Value, total: usize) -> SendResult {
        let options = q["options"].as_array().cloned().unwrap_or_default();
        let opts: Vec<String> = options
            .iter()
            .enumerate()
            .map(|(n, o)| {
                let desc = st(o, "description");
                format!("{}. <b>{}</b>{}", n + 1, escape_html(st(o, "label")), if desc.is_empty() { String::new() } else { format!(" — {}", escape_html(desc)) })
            })
            .collect();
        let header = st(q, "header");
        let text = format!(
            "❓ <b>Claude Code pergunta</b>{}\n{}\n<b>{}</b>\n\n{}",
            if total > 1 { format!(" ({}/{total})", i + 1) } else { String::new() },
            if header.is_empty() { String::new() } else { format!("🏷 {}\n", escape_html(header)) },
            escape_html(st(q, "question")),
            opts.join("\n")
        );
        let mut rows: Vec<Vec<(String, String)>> = options.iter().enumerate().map(|(n, o)| vec![(format!("{}. {}", n + 1, cut_chars(st(o, "label"), 50)), format!("ask:{id}:{i}:{n}"))]).collect();
        rows.push(vec![("✏️ Outra resposta".into(), format!("ask:{id}:{i}:w"))]);
        self.send_message(&cut_chars(&text, 4000), Some(Self::buttons(rows))).await
    }

    /// Decidido no terminal: troca os botões da mensagem pelo resultado.
    pub async fn mark_decided(&self, message_id: Option<i64>, status: &str) {
        let cfg = self.cfg();
        let Some(mid) = message_id.filter(|m| *m != 0) else { return };
        if !truthy(&cfg["botToken"]) || !truthy(&cfg["chatId"]) {
            return;
        }
        self.api_quiet("editMessageReplyMarkup", json!({"chat_id": cfg["chatId"], "message_id": mid, "reply_markup": {"inline_keyboard": [[{"text": status, "callback_data": "noop:0"}]]}})).await;
    }

    // ---------------------------------------------------------------- escuta (long polling)

    /// Escuta botões e comandos do chat configurado enquanto o app roda. Devolve o handle para parar a tarefa.
    pub fn start_polling(self: &Arc<Self>, decide: DecideFn) -> Option<JoinHandle<()>> {
        if self.polling.swap(true, Ordering::SeqCst) {
            return None;
        }
        let this = self.clone();
        Some(tokio::spawn(async move {
            let mut first = true;
            loop {
                let cfg = this.cfg();
                if !is_configured(&cfg) {
                    first = true;
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }
                let body = if first {
                    json!({"offset": -1, "timeout": 0})
                } else {
                    json!({"offset": *this.update_offset.lock().unwrap(), "timeout": 25, "allowed_updates": ["callback_query", "message"]})
                };
                let json = match this.api("getUpdates", body, Duration::from_secs(35)).await {
                    Ok(j) if j["ok"] == true => j,
                    // rede ou erro da API (ex.: 409, outro app lendo o mesmo bot)
                    _ => {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let updates = json["result"].as_array().cloned().unwrap_or_default();
                if first {
                    // 1ª volta: só marca o ponto de partida; o -1 devolve a última pendente, que NÃO deve ser executada
                    first = false;
                    if let Some(id) = updates.last().and_then(|u| u["update_id"].as_i64()) {
                        *this.update_offset.lock().unwrap() = Some(id + 1);
                    }
                    continue;
                }
                for u in updates {
                    if let Some(id) = u["update_id"].as_i64() {
                        *this.update_offset.lock().unwrap() = Some(id + 1);
                    }
                    if u.get("message").is_some() {
                        this.on_message(&u["message"], &cfg, &decide).await;
                    }
                    if u.get("callback_query").is_some() {
                        this.on_callback(&u["callback_query"], &cfg, &decide).await;
                    }
                }
            }
        }))
    }

    async fn on_message(&self, msg: &Value, cfg: &Value, decide: &DecideFn) {
        let text = st(msg, "text").trim();
        // só o chat configurado manda comando
        if msg["chat"]["id"].to_string().trim_matches('"') != value_text(&cfg["chatId"]) {
            return;
        }
        if !text.starts_with('/') {
            // texto solto só vale depois do "✏️ Outra resposta": vira a resposta daquela pergunta
            let Some((id, qi, mid)) = (if text.is_empty() { None } else { self.writing.lock().unwrap().take() }) else { return };
            let res = decide("ask", &id, &[qi.as_str(), "x", text]);
            if res.ok {
                self.mark_decided(mid, res.label.as_deref().unwrap_or("✅ Respondida")).await;
            }
            let reply = if res.ok { "✅ Resposta enviada ao Claude Code".to_string() } else { format!("⚠️ {}", res.error) };
            self.send_message(&reply, None).await;
            return;
        }
        if cfg["chatCommands"] == false {
            return;
        }
        let reply = self.handle_command(text).await;
        self.send_message(&reply, None).await;
    }

    async fn on_callback(&self, cq: &Value, cfg: &Value, decide: &DecideFn) {
        let answer = |text: String| json!({"callback_query_id": cq["id"], "text": text});
        // só aceita cliques do chat configurado
        if cq["message"]["chat"]["id"].to_string().trim_matches('"') != value_text(&cfg["chatId"]) {
            self.api_quiet("answerCallbackQuery", answer("Não autorizado".into())).await;
            return;
        }
        let data = st(cq, "data");
        let parts: Vec<&str> = data.split(':').collect();
        let (action, id) = (parts.first().copied().unwrap_or(""), parts.get(1).copied().unwrap_or(""));
        if action == "ask" && parts.get(3) == Some(&"w") {
            // botões ficam: dá para desistir e tocar numa opção
            *self.writing.lock().unwrap() = Some((id.into(), parts.get(2).copied().unwrap_or("").into(), cq["message"]["message_id"].as_i64()));
            self.api_quiet("answerCallbackQuery", answer("✏️ Escreva sua resposta".into())).await;
            self.send_message("✏️ Escreva sua resposta e mande aqui no chat.", Some(json!({"reply_markup": {"force_reply": true, "input_field_placeholder": "Sua resposta"}}))).await;
            return;
        }
        let res = decide(action, id, parts.get(2..).unwrap_or(&[]));
        let status = if res.ok {
            res.label.clone().unwrap_or_else(|| if action == "keep" { "✅ Mantido (sem commit)".into() } else { "↩️ Descartado: arquivos restaurados".into() })
        } else {
            format!("⚠️ {}", res.error)
        };
        self.api_quiet("answerCallbackQuery", answer(cut_chars(&status, 190))).await;
        if res.ok {
            self.api_quiet(
                "editMessageReplyMarkup",
                json!({"chat_id": cq["message"]["chat"]["id"], "message_id": cq["message"]["message_id"], "reply_markup": {"inline_keyboard": [[{"text": status, "callback_data": "noop:0"}]]}}),
            )
            .await;
        }
    }

    /// Descobre o Chat ID a partir da última mensagem que o bot recebeu (botão "Detectar" do painel).
    pub async fn detect_chat_id(&self, bot_token: &str) -> Value {
        let token = bot_token.trim();
        if token.is_empty() {
            return json!({"ok": false, "error": "Cole o Bot Token do @BotFather primeiro."});
        }
        let url = format!("{}/bot{token}/getUpdates?limit=10", self.api_base);
        let resp = match self.http.get(url).timeout(Duration::from_secs(10)).send().await {
            Ok(r) => r,
            Err(e) => return json!({"ok": false, "error": e.without_url().to_string()}),
        };
        let status = resp.status();
        let json: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() || json["ok"] != true {
            return json!({"ok": false, "error": json["description"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP {}", status.as_u16()))});
        }
        for u in json["result"].as_array().map(|a| a.iter().rev()).into_iter().flatten() {
            let msg = ["message", "edited_message", "channel_post"].iter().map(|k| &u[*k]).find(|m| !m["chat"]["id"].is_null());
            if let Some(m) = msg {
                let chat = &m["chat"];
                let full = [st(chat, "first_name"), st(chat, "last_name")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
                let name = if full.is_empty() { st(chat, "username").to_string() } else { full };
                return json!({"ok": true, "chatId": value_text(&chat["id"]), "name": name});
            }
        }
        json!({"ok": false, "error": "Nenhuma mensagem encontrada ainda. Abra seu bot no Telegram, mande /start e clique aqui de novo!"})
    }

    // ---------------------------------------------------------------- avisos

    pub async fn handle_notification_event(&self, ev: &NotifyEv) {
        let cfg = self.cfg();
        if !is_configured(&cfg) {
            return;
        }
        let provider_label = self.label_for(&ev.provider);
        let project = escape_html(Some(ev.session.project.as_str()).filter(|p| !p.is_empty()).unwrap_or("Workspace"));
        let kind = match ev.kind { NotifyKind::Waiting => "waiting", NotifyKind::Done => "done", NotifyKind::Error => "error" };
        let dedupe_key = format!("{}:{}:{kind}", ev.provider, ev.session.session_id);
        let now = now_ms();
        if now - self.last_sent.lock().unwrap().get(&dedupe_key).copied().unwrap_or(0) < 5000 {
            return;
        }

        // Pergunta do Claude indo pelo Telegram: estes 2 avisos só repetem a mensagem da pergunta.
        // O de permissão só some se a pergunta passou mesmo pelo app (hook que não dispara ainda avisa).
        if ev.kind == NotifyKind::Waiting && ev.provider == "claude" && cfg["remotePermissions"] != false {
            let asked = self.question_at.lock().unwrap().get(&ev.session.session_id).is_some_and(|t| now - t < 60_000);
            if ev.reason == "Esperando sua resposta" || (asked && ev.reason.contains("AskUserQuestion")) {
                return;
            }
        }

        if ev.kind == NotifyKind::Waiting {
            if !truthy(&cfg["notifyOnWaiting"]) {
                return;
            }
            self.last_sent.lock().unwrap().insert(dedupe_key, now);
            let reason = escape_html(Some(ev.reason.as_str()).filter(|r| !r.is_empty()).unwrap_or("Precisa de aprovação ou resposta"));
            self.send_message(&format!("⏳ <b>{provider_label} precisa de você!</b>\n📁 <b>Projeto:</b> {project}\n💬 {reason}"), None).await;
            return;
        }

        if !truthy(&cfg["notifyOnDone"]) {
            return;
        }
        let min_dur = cfg["minDurationSecs"].as_f64().unwrap_or(8.0);
        if ev.kind == NotifyKind::Done && (ev.duration_secs as f64) < min_dur {
            return;
        }
        self.last_sent.lock().unwrap().insert(dedupe_key, now);

        let header = if ev.kind == NotifyKind::Error { format!("❌ <b>{provider_label} parou com erro</b>") } else { format!("✅ <b>{provider_label} terminou!</b>") };
        let mut lines = vec![header, format!("📁 <b>Projeto:</b> {project}")];
        if ev.duration_secs > 0 {
            lines.push(format!("⏱ <b>Duração:</b> {}", format_duration(ev.duration_secs)));
        }
        if !ev.session.model.is_empty() {
            lines.push(format!("🤖 <b>Modelo:</b> {}", escape_html(&ev.session.model)));
        }
        if !ev.session.last_prompt.is_empty() {
            let cleaned = RE_PASTE.replace_all(&ev.session.last_prompt, "");
            let prompt = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
            lines.push(format!("📝 <i>\"{}\"</i>", escape_html(&cut_chars(&prompt, 90))));
        }
        if !ev.error.is_empty() {
            lines.push(format!("⚠️ {}", escape_html(&cut_chars(&ev.error, 140))));
        }
        if ev.kind == NotifyKind::Done && cfg["summarizeReply"] != false {
            let reply = if !ev.last_message.is_empty() { ev.last_message.clone() } else if !ev.transcript_path.is_empty() { last_assistant_text(&ev.transcript_path) } else { String::new() };
            if !reply.is_empty() {
                // resposta curta: o original já é o resumo, e a IA free só distorce
                let summary = if reply.chars().count() < SHORT_REPLY { None } else { self.summarize(&reply).await };
                // curta ou sem IA free disponível: manda a resposta crua
                lines.push(format!("\n💡 <b>{}</b>\n\n{}", if summary.is_some() { "Resumo" } else { "Resposta" }, md_to_html(&cut(summary.as_deref().unwrap_or(&reply), 2800))));
            }
        }
        self.send_message(&lines.join("\n"), None).await;
    }

    pub async fn check_quota_warning(&self, provider: &str, quota: &Value) {
        let cfg = self.cfg();
        if !is_configured(&cfg) || !truthy(&cfg["notifyOnQuotaWarning"]) {
            return;
        }
        let threshold = cfg["quotaWarningThreshold"].as_f64().unwrap_or(85.0);
        let label = self.label_for(provider);
        for (name, pct, resets_at, id) in [
            ("Janela de 5h", &quota["fiveHourPct"], &quota["fiveHourResetsAt"], "5h"),
            ("Cota semanal", &quota["weeklyPct"], &quota["weeklyResetsAt"], "week"),
        ] {
            let Some(pct) = pct.as_f64().filter(|p| *p >= threshold) else { continue };
            let reset = resets_at.as_f64().filter(|r| *r != 0.0);
            let window_key = format!("{provider}:{id}:{}", reset.map(|r| r.to_string()).unwrap_or_else(|| "win".into()));
            // 2º nível: quem pula direto para 95% recebe só o aviso crítico
            let critical = pct >= CRITICAL_PCT && threshold < CRITICAL_PCT;
            let crit_key = format!("{window_key}:crit");
            {
                let mut warned = self.quota_warned.lock().unwrap();
                if warned.contains_key(if critical { &crit_key } else { &window_key }) {
                    continue;
                }
                let now_s = now_ms() as f64 / 1000.0;
                warned.retain(|_, until| *until >= now_s);
                // sem horário de reset: esquece em 7 dias
                let until = reset.unwrap_or(now_s + 7.0 * 86_400.0);
                warned.insert(window_key, until);
                if critical {
                    warned.insert(crit_key, until);
                }
                write_json(self.state_file.as_deref(), &*warned);
            }
            let reset_txt = reset.map(|r| format!("\n🔄 Reseta em {}", fmt_reset(r))).unwrap_or_default();
            let (icon, head) = if critical { ("🚨", "Cota quase no fim") } else { ("⚠️", "Alerta de Cota") };
            self.send_message(&format!("{icon} <b>{head} — {label}</b>\n📊 {name} atingiu <b>{}%</b>!{reset_txt}", pct.round() as i64), None).await;
        }
    }
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}
