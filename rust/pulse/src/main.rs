//! pulse: roteador de IAs no terminal. Trabalha na pasta atual e usa o Pool de IAs cadastrado no painel do AI Pulse Bar.
//! `pulse` sozinho abre o modo interativo; `pulse "pedido"` executa um pedido e sai. Porta de `bin/pulse.js`.
//! Com o app aberto (Node ou Rust, porta `hookPort`): a tarefa aparece na barra e a aprovação de código também vai
//! para o Telegram. O pulse não abre porta nem lê o Telegram: pode rodar junto com qualquer um dos dois apps.

use aipulse_core::antigravity::{self, default_brain_dir};
use aipulse_core::calibrate::QuotaCalibrator;
use aipulse_core::claude::{default_claude_dir, ClaudeUsage};
use aipulse_core::config::{app_data_dir, load_config};
use aipulse_core::router::engine::RouterEngine;
use aipulse_core::router::policy::{kind_label, Decision, ReviewBy};
use aipulse_core::util::now_ms;
use regex::Regex;
use serde_json::{json, Value};
use std::io::{IsTerminal, Write};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = r#"pulse: manda o pedido para a IA certa (grátis primeiro, Claude quando precisa)

  pulse                                    modo interativo
  pulse "como funciona o hook-server?"     pergunta (lê o projeto da pasta atual)
  pulse "corrige o bug do login"           trabalho de código: edita, revisa e pergunta Manter/Descartar
  pulse --dry "pedido"                     só mostra quem executaria, sem executar

Prefixos: !grande !pequena !rapida !free
Código precisa de Git na pasta (nada é commitado)."#;

const REPL_HELP: &str = "  /dry pedido   só mostra quem executaria
  /cota         atualiza e mostra as cotas
  /limpar       limpa a tela
  /sair         sai (ou Ctrl+C)
  Prefixos: !grande !pequena !rapida !free · cada pedido é independente (sem memória da conversa)";

/// mascote do pulse
const PET: [&str; 3] = [" ▄▄▄▄▄ ", "█ • • █", " ▀▄▄▄▀ "];

// ------------------------------------------------------------------ terminal

#[derive(Clone, Copy)]
struct Ui {
    tty: bool,
}

impl Ui {
    fn paint(&self, code: &str, s: &str) -> String {
        if self.tty {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    /// ciano da barra
    fn accent(&self, s: &str) -> String {
        self.paint("38;5;81", s)
    }
    fn warn(&self, s: &str) -> String {
        self.paint("38;5;214", s)
    }
}

fn flush() {
    let _ = std::io::stdout().flush();
}

/// Liga as sequências ANSI no console do Windows (o Node fazia isso sozinho). Falhou = sem cores.
#[cfg(windows)]
fn enable_vt() -> bool {
    use windows_sys::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_OUTPUT_HANDLE};
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0;
        GetConsoleMode(h, &mut mode) != 0 && SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}
#[cfg(not(windows))]
fn enable_vt() -> bool {
    true
}

fn cols() -> usize {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{GetConsoleScreenBufferInfo, GetStdHandle, CONSOLE_SCREEN_BUFFER_INFO, STD_OUTPUT_HANDLE};
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        if GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &mut info) != 0 {
            return ((info.srWindow.Right - info.srWindow.Left + 1) as usize).max(20);
        }
    }
    80
}

/// markdown básico das respostas: **negrito**, `código`, # títulos
fn md(ui: Ui, text: &str) -> String {
    static H: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^#{1,6}\s+(.*)$").unwrap());
    static B: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*(.+?)\*\*").unwrap());
    static C: LazyLock<Regex> = LazyLock::new(|| Regex::new("`([^`\n]+)`").unwrap());
    if !ui.tty {
        return text.to_string();
    }
    let t = H.replace_all(text, |c: &regex::Captures| ui.bold(&c[1]));
    let t = B.replace_all(&t, |c: &regex::Captures| ui.bold(&c[1]));
    C.replace_all(&t, |c: &regex::Captures| ui.accent(&c[1])).into_owned()
}

fn print_answer(ui: Ui, text: &str) {
    let body = md(ui, text.trim());
    let lines: Vec<String> = body.split('\n').enumerate().map(|(i, l)| if i == 0 { format!("{} {l}", ui.accent("●")) } else { format!("  {l}") }).collect();
    println!("{}", lines.join("\n"));
}

fn print_meta(ui: Ui, text: &str) {
    let time = chrono::Local::now().format("%H:%M");
    println!("\n{} {}", ui.accent("✦"), ui.dim(&format!("{text} · {time}")));
}

fn print_decision(ui: Ui, d: &Decision) {
    let size = if d.kind == "code_work" { if d.size == "large" { " (grande)" } else { " (pequena)" } } else { "" };
    println!("{} {}{size} · ~{} tokens", ui.bold("Tipo:"), kind_label(d.kind), d.est_tokens);
    let ex = d.executor.as_ref().map(|e| format!("{} ({})", e.model, e.provider)).unwrap_or_else(|| "nenhuma IA com margem".into());
    println!("{} {ex}", ui.bold("Executa:"));
    if d.kind == "code_work" {
        let r = match &d.review.by {
            ReviewBy::Itself => "o próprio executor".to_string(),
            ReviewBy::Model { model, .. } => model.clone(),
            ReviewBy::Nobody => "ninguém".into(),
        };
        println!("{} {r}{}", ui.bold("Revisa:"), if d.review.pending { " (adiada)" } else { "" });
    }
    println!("{}", ui.dim(&d.reason));
    for a in &d.attempts {
        println!("{}", ui.dim(&format!("  {} {}: {}", if a.ok { "✓" } else { "✕" }, a.model, a.note)));
    }
}

fn spinner(ui: Ui, label: String) -> Option<JoinHandle<()>> {
    if !ui.tty {
        println!("{}", ui.dim(&label));
        return None;
    }
    Some(tokio::spawn(async move {
        let frames: Vec<char> = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars().collect();
        let t0 = Instant::now();
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        for i in (0..frames.len()).cycle() {
            tick.tick().await;
            let secs = (t0.elapsed().as_millis() as f64 / 1000.0).round();
            print!("\r\x1b[2K{} {}", ui.accent(&frames[i].to_string()), ui.dim(&format!("{label} {secs}s")));
            flush();
        }
    }))
}

fn stop_spinner(h: Option<JoinHandle<()>>) {
    if let Some(h) = h {
        h.abort();
        print!("\r\x1b[2K");
        flush();
    }
}

/// Uma só leitura do stdin para o processo inteiro (REPL e Manter/Descartar consomem a mesma fila).
/// Canal fechado = stdin fechado (Ctrl+D/Ctrl+Z, pipe no fim).
fn stdin_lines() -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut buf = String::new();
        loop {
            buf.clear();
            match stdin.read_line(&mut buf) {
                Ok(1..) if tx.send(buf.trim_end_matches(['\r', '\n']).to_string()).is_ok() => {}
                _ => break,
            }
        }
    });
    rx
}

// ------------------------------------------------------------------ app da barra

/// Fala com o app da barra (Node ou Rust); app fechado → `None`.
#[derive(Clone)]
struct App {
    base: String,
    http: reqwest::Client,
    /// avisos que não precisam de resposta (barra, calibração); esperados antes de sair
    inflight: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl App {
    fn new(port: u64) -> Self {
        // sem proxy: é sempre 127.0.0.1
        let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
        Self { base: format!("http://127.0.0.1:{port}"), http, inflight: Arc::new(Mutex::new(vec![])) }
    }

    async fn call(&self, route: &str, body: Option<&Value>) -> Option<Value> {
        let url = format!("{}{route}", self.base);
        let req = match body {
            Some(b) => self.http.post(url).json(b),
            None => self.http.get(url),
        };
        let resp = req.send().await.ok().filter(|r| r.status().is_success())?;
        resp.json().await.ok()
    }

    fn notify(&self, route: &str, body: Value) {
        let (me, route) = (self.clone(), route.to_string());
        let h = tokio::spawn(async move {
            me.call(&route, Some(&body)).await;
        });
        self.inflight.lock().unwrap().push(h);
    }

    async fn flush(&self) {
        let hs = std::mem::take(&mut *self.inflight.lock().unwrap());
        for h in hs {
            let _ = h.await;
        }
    }
}

async fn load_quotas(app: &App, cfg: &Value) -> (Value, bool) {
    if let Some(q) = app.call("/router/context", None).await.and_then(|c| c.get("quotas").filter(|q| q.is_object()).cloned()) {
        return (q, true);
    }
    // app fechado: busca as cotas direto (mesmas fontes do app)
    let claude = ClaudeUsage::new(&default_claude_dir(), None).fetch(cfg, true).await;
    let c = cfg.clone();
    let agy = tokio::task::spawn_blocking(move || antigravity::scan(&c, &default_brain_dir(), now_ms()).quota).await.unwrap_or(Value::Null);
    (json!({"claude": claude, "antigravity": agy}), false)
}

fn quota_line(q: &Value, cfg: &Value) -> String {
    let c = &q["claude"];
    let pct = |v: &Value| v.as_f64().map(|x| format!("{}%", x.round())).unwrap_or_else(|| "--".into());
    let claude = if c["fiveHourPct"].is_number() { format!("Claude 5h {} · semana {}", pct(&c["fiveHourPct"]), pct(&c["weeklyPct"])) } else { "Claude: cota desconhecida".into() };
    let keys = cfg["customProviders"].as_array().into_iter().flatten().filter(|p| !p["apiKey"].as_str().unwrap_or("").trim().is_empty()).count();
    format!("{claude} · {keys} IA{} do Pool com chave", if keys == 1 { "" } else { "s" })
}

// ------------------------------------------------------------------ pulse

struct Pulse {
    ui: Ui,
    app: App,
    cfg: Value,
    engine: RouterEngine,
    lines: mpsc::UnboundedReceiver<String>,
    app_up: bool,
    /// Ctrl+C ou stdin fechado no meio da aprovação: o modo interativo termina
    closed: bool,
}

impl Pulse {
    async fn refresh_quotas(&mut self) {
        let (q, up) = load_quotas(&self.app, &self.cfg).await;
        self.engine.quotas = q;
        self.app_up = up;
    }

    async fn read_line(&mut self) -> Option<String> {
        tokio::select! {
            l = self.lines.recv() => l,
            _ = tokio::signal::ctrl_c() => None,
        }
    }

    /// Manter/Descartar: no terminal ou no Telegram (o app repassa), o que vier primeiro. Ctrl+C = sai sem decidir.
    async fn approve(&mut self, p: &Value) -> bool {
        let ui = self.ui;
        let id = p["id"].as_str().unwrap_or("").to_string();
        let reg = self.app.call("/router/approval", Some(p)).await;
        println!("\nNada foi commitado.{}", if reg.as_ref().is_some_and(|r| r["telegram"] == true) { " Decida aqui ou no Telegram." } else { "" });
        let prompt = format!("{} Manter  {} Descartar {} ", ui.accent("[m]"), ui.accent("[d]"), ui.accent("›"));
        print!("{prompt}");
        flush();
        let mut poll = tokio::time::interval(Duration::from_secs(2));
        let mut from_telegram = false;
        let action = loop {
            tokio::select! {
                line = self.lines.recv() => match line.map(|l| l.trim().to_lowercase()).as_deref() {
                    Some("m") => break Some("keep"),
                    Some("d") => break Some("discard"),
                    Some(_) => { print!("{prompt}"); flush(); }
                    None => break None,
                },
                _ = tokio::signal::ctrl_c() => break None,
                _ = poll.tick(), if reg.is_some() => {
                    let s = self.app.call(&format!("/router/approval/{id}"), None).await;
                    match s.as_ref().and_then(|s| s["decision"].as_str()) {
                        Some("keep") => { from_telegram = true; break Some("keep") }
                        Some("discard") => { from_telegram = true; break Some("discard") }
                        _ => {}
                    }
                }
            }
        };

        let done = format!("/router/approval/{id}/done");
        let Some(action) = action else {
            self.closed = true;
            if reg.is_some() {
                self.app.call(&done, Some(&json!({"ok": true, "abandoned": true}))).await;
            }
            println!("\nSaiu sem decidir: as mudanças ficaram no projeto.");
            return false;
        };
        if from_telegram {
            println!("\n{}", ui.dim("(decidido no Telegram)"));
        }
        let res = if action == "keep" { self.engine.keep(&id) } else { self.engine.discard(&id) };
        if reg.is_some() {
            let mut body = json!({"action": action, "ok": res.is_ok()});
            if let Err(e) = &res {
                body["error"] = json!(e);
            }
            self.app.call(&done, Some(&body)).await;
        }
        match res {
            Err(e) => {
                println!("{}", ui.warn(&format!("⚠️ {e}")));
                false
            }
            Ok(_) => {
                println!("{}", if action == "keep" { "✅ Mantido (sem commit)." } else { "↩️ Descartado: arquivos restaurados." });
                true
            }
        }
    }

    /// Um pedido do começo ao fim. `Some(true)` se deu certo; `None` = Ctrl+C no meio da execução.
    async fn handle(&mut self, text: &str, dry: bool) -> Option<bool> {
        let ui = self.ui;
        let (_, d) = self.engine.preview(text);
        if dry {
            print_decision(ui, &d);
            return Some(true);
        }
        let Some(ex) = d.executor.as_ref().filter(|_| !d.blocked) else {
            println!("{}", ui.warn(&format!("⚠️ {}", d.reason)));
            return Some(false);
        };
        let label = if d.kind == "code_work" { format!("{} editando o projeto (pode levar minutos)…", ex.model) } else { format!("perguntando para {}…", ex.model) };
        let spin = spinner(ui, label);
        // Ctrl+C: a execução cai e o claude filho morre junto (kill_on_drop)
        let r = tokio::select! {
            r = self.engine.run(text) => r,
            _ = tokio::signal::ctrl_c() => { stop_spinner(spin); return None; }
        };
        stop_spinner(spin);
        for (model, error) in &r.fallbacks {
            println!("{}", ui.dim(&format!("↪ {model} falhou: {error}")));
        }

        if r.kind == "handoff" {
            print_answer(ui, &r.answer);
            return Some(true);
        }
        if r.code == Some("no_git") {
            println!("{}\n   Rode: git init", ui.warn(&format!("⚠️ {}", r.error.unwrap_or_default())));
            return Some(false);
        }
        if r.kind == "code" {
            if !r.blocked_files.is_empty() {
                println!("🔒 Desfeito automaticamente (sigiloso): {}", r.blocked_files.join(", "));
            }
            let Some(p) = r.pending else {
                if r.no_changes {
                    println!("{}\n\n{}", ui.bold("Nenhum arquivo foi alterado."), r.answer);
                } else {
                    println!("{}", if r.answer.is_empty() { r.error.unwrap_or_default() } else { r.answer });
                }
                return Some(r.ok);
            };
            let files = p["files"].as_array().cloned().unwrap_or_default();
            println!("{}", ui.bold(&format!("Arquivos ({}):", files.len())));
            for f in &files {
                let st = f["status"].as_str().unwrap_or("");
                let icon = match st {
                    "A" => "+",
                    "M" => "~",
                    "D" => "-",
                    other => other,
                };
                println!("  {icon} {}", f["path"].as_str().unwrap_or(""));
            }
            println!("\n{}\n\n{}", p["summary"].as_str().unwrap_or(""), ui.bold(p["review"].as_str().unwrap_or("")));
            return Some(self.approve(&p).await);
        }
        if !r.ok {
            println!("{}", ui.warn(&format!("⚠️ {}", r.error.unwrap_or_else(|| "Falhou.".into()))));
            return Some(false);
        }
        let tok = r.usage.map(|(i, o)| format!(" · {} tokens", i + o)).unwrap_or_default();
        print_answer(ui, &r.answer);
        print_meta(ui, &format!("{} · {:.1}s{tok}", r.model, r.duration_ms as f64 / 1000.0));
        Some(true)
    }

    fn clear_screen(&self) {
        if self.ui.tty {
            print!("\x1b[2J\x1b[3J\x1b[H");
        }
    }

    fn header(&self) {
        let ui = self.ui;
        let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
        let info = [
            format!("{} {}", ui.bold("pulse"), ui.dim(&format!("v{VERSION} · roteador de IAs do AI Pulse Bar"))),
            quota_line(&self.engine.quotas, &self.cfg),
            ui.dim(&cwd),
        ];
        let lines: Vec<String> = PET.iter().zip(info).map(|(l, i)| format!(" {}   {i}", ui.accent(l))).collect();
        println!("\n{}\n", lines.join("\n"));
    }

    fn footer(&self) -> String {
        let ui = self.ui;
        let app = if self.app_up { format!("{} app conectado", ui.accent("●")) } else { ui.dim("○ app fechado: aprovação só aqui") };
        format!("  {app} {}", ui.dim("· /ajuda · Ctrl+C sai"))
    }

    /// Caixa de digitação entre duas linhas, com o status embaixo. Ao enviar, a caixa é apagada e redesenhada no próximo pedido.
    async fn ask(&mut self) -> Option<String> {
        if !self.ui.tty {
            print!("❯ ");
            flush();
            return self.read_line().await;
        }
        let rule = self.ui.dim(&"─".repeat(cols()));
        print!("{rule}\n\n{rule}\n{}\x1b[2A\r{} ", self.footer(), self.ui.accent("❯"));
        flush();
        let line = self.read_line().await?;
        // shortcut: conta 1 coluna por caractere; emoji/caracteres largos podem deixar 1 linha de sobra na tela
        let rows = (2 + line.chars().count()).div_ceil(cols()).max(1);
        print!("\x1b[{}A\r\x1b[J", rows + 1);
        flush();
        Some(line)
    }

    /// o pedido fica destacado com fundo
    fn echo_user(&self, line: &str) {
        if self.ui.tty {
            let bg = "\x1b[48;5;237m";
            println!("{bg}{}{bg} {line}\x1b[K\x1b[0m\n", self.ui.accent("❯"));
        } else {
            println!(); // sem terminal o pedido já apareceu na entrada
        }
    }

    async fn repl(&mut self) -> i32 {
        self.clear_screen();
        self.header();
        loop {
            let Some(line) = self.ask().await.map(|l| l.trim().to_string()) else { break }; // Ctrl+C / Ctrl+Z
            if line.is_empty() {
                continue;
            }
            let (cmd, rest) = line.split_once(' ').unwrap_or((line.as_str(), ""));
            match cmd {
                "/sair" | "/exit" => break,
                "/limpar" | "/clear" => {
                    self.clear_screen();
                    self.header();
                    continue;
                }
                _ => {}
            }
            self.echo_user(&line);
            if cmd == "/ajuda" || cmd == "/help" {
                println!("{REPL_HELP}\n");
                continue;
            }
            self.refresh_quotas().await; // cota fresca a cada pedido
            if cmd == "/cota" {
                print_answer(self.ui, &quota_line(&self.engine.quotas, &self.cfg));
                println!();
                continue;
            }
            let dry = cmd == "/dry";
            let text = if dry { rest.trim().to_string() } else { line.clone() };
            if text.is_empty() {
                continue;
            }
            if self.handle(&text, dry).await.is_none() {
                return 130;
            }
            if self.closed {
                break;
            }
            println!();
        }
        if self.ui.tty {
            print!("\r\x1b[J"); // apaga a caixa de digitação ao sair
            flush();
        }
        0
    }
}

async fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("-h" | "--help")) {
        println!("{HELP}");
        return 0;
    }
    let ui = Ui { tty: std::io::stdout().is_terminal() && enable_vt() };
    let dir = app_data_dir();
    let cfg = load_config(&dir);
    let app = App::new(cfg["hookPort"].as_u64().unwrap_or(47891));
    let (quotas, app_up) = load_quotas(&app, &cfg).await;

    let cwd = std::env::current_dir().unwrap_or_default();
    let mut engine = RouterEngine::new(cwd, cfg.clone(), Some(dir.join("router-usage.json")), Some(dir.join("router-cooldowns.json")));
    engine.quotas = quotas;
    // só lê: quem grava a calibração é o app
    engine.calibration = QuotaCalibrator::new(Some(dir.join("quota-calibration.json")), default_claude_dir().join("projects")).ratios();
    let a = app.clone();
    engine.emit = Box::new(move |provider, payload| a.notify("/hook", json!({"source": provider, "payload": payload})));
    // shortcut: com o app fechado os tokens do Claude não entram na calibração (ela vive no app); ok enquanto o app fica aberto
    let a = app.clone();
    engine.on_claude_tokens = Box::new(move |n| a.notify("/router/tokens", json!({"tokens": n})));

    let mut p = Pulse { ui, app: app.clone(), cfg, engine, lines: stdin_lines(), app_up, closed: false };
    let code = if args.is_empty() {
        p.repl().await
    } else {
        let dry = args[0] == "--dry";
        let text = args[usize::from(dry)..].join(" ").trim().to_string();
        if text.is_empty() {
            println!("{HELP}");
            0
        } else {
            match p.handle(&text, dry).await {
                None => 130,
                Some(true) => 0,
                Some(false) => 1,
            }
        }
    };
    app.flush().await;
    code
}

#[tokio::main]
async fn main() {
    std::process::exit(run().await);
}
