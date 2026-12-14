//! Executa o que a política decidiu: perguntas e trabalho de código com diff + revisão + aprovação.
//! Porta de `router/engine.js`. Sem janela: quem usa é o `pulse`, que passa cwd/cotas/config/avisos de fora.

use super::classify::{classify, Classification};
use super::claude_cli::{anthropic_env, project_question_prompt, run_claude, ClaudeReq};
use super::git::{self, FileChange};
use super::policy::{decide, with_calibration, Ctx, Decision, Executor, ReviewBy};
use super::sensitive::{claude_deny_rules, is_sensitive};
use crate::calibrate::{weighted_tokens, Ratios};
use crate::json_file::{read_json, write_json};
use crate::openai_compat::{run_openai_compat, AiError};
use crate::usage::{RateLimit, Summary, UsageTracker};
use crate::util::{cut_chars, now_ms};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SKIP_DIRS: [&str; 11] = ["node_modules", ".git", "dist", "build", "out", ".next", "target", "coverage", ".venv", "venv", "__pycache__"];
const TERMS_TTL_MS: i64 = 60_000;
const MAX_ATTEMPTS: usize = 4;
const CODE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const REVIEW_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const REVIEW_MAX_CHARS: usize = 60_000;

fn cooldown_ms(code: &str) -> i64 {
    match code {
        "rate_limit" => 5 * 60_000,
        "timeout" => 60_000,
        _ => 2 * 60_000,
    }
}

/// Nomes de arquivos/pastas do projeto (sem extensão), para reconhecer "telegram" ↔ telegram.js.
/// `file_type()` não segue junção/atalho: não entra em laço.
pub fn scan_project_terms(root: &Path, max_entries: usize) -> HashSet<String> {
    let mut terms = HashSet::new();
    let mut stack = vec![(root.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = stack.pop() {
        if seen >= max_entries {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > max_entries {
                break;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let base = match name.rfind('.') {
                Some(i) if i > 0 && i + 1 < name.len() => &name[..i], // `/\.[^.]+$/` do JS
                _ => name.as_str(),
            }
            .to_lowercase();
            let long = base.chars().count() >= 4;
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if long {
                    terms.insert(base);
                }
                if depth < 5 {
                    stack.push((e.path(), depth + 1));
                }
            } else if long && !["index", "readme", "license", "package", "package-lock", "changelog"].contains(&base.as_str()) {
                terms.insert(base);
            }
        }
    }
    terms
}

fn code_prompt(size: &str, cwd: &str) -> String {
    format!(
        "Você é um engenheiro de software executando uma tarefa no projeto em {cwd}. Regras obrigatórias: não faça commit nem mexa no git; não leia nem edite arquivos sigilosos (.env, chaves, certificados, credenciais); faça a menor mudança que resolve a tarefa por completo, seguindo o estilo do projeto. Ao terminar, responda em português do Brasil com a seção '## Resumo' (o que mudou e por quê, citando os arquivos){}",
        if size == "large" { " e a seção '## Revisão': revise criticamente as suas próprias mudanças (bugs, casos de borda, o que ficou faltando)." } else { "." }
    )
}

const REVIEW_PROMPT: &str = "Você revisa um diff feito por outro modelo. Responda em português do Brasil. Primeira linha: APROVADO ou RESSALVAS. Depois, no máximo 5 itens curtos, cada um com o arquivo e o problema concreto (bug, caso de borda, segurança, algo que a tarefa pedia e não foi feito). Sem elogios e sem repetir o diff.";

fn review_input(task: &str, d: &git::Diff) -> String {
    let patch = if d.patch.chars().count() > REVIEW_MAX_CHARS {
        format!("{}\n... (diff cortado para economizar tokens)", cut_chars(&d.patch, REVIEW_MAX_CHARS))
    } else {
        d.patch.clone()
    };
    format!("Tarefa pedida:\n{task}\n\nArquivos alterados:\n{}\n\nDiff:\n{patch}", d.stat)
}

/// `Date.now().toString(36)`: id da mudança, casa com o `[\w-]{1,40}` do servidor.
pub fn base36(mut n: u64) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = vec![];
    loop {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

/// Resposta de quem executou (Claude CLI ou IA compatível com OpenAI).
struct Reply {
    text: String,
    model: Option<String>,
    input: u64,
    output: u64,
    raw: Option<Value>,
    rate_limit: Option<RateLimit>,
}

/// Mudança esperando Manter/Descartar.
struct PendingChange {
    cwd: PathBuf,
    t0: String,
    t1: String,
    files: Vec<FileChange>,
    /// o que vai para o app/Telegram (sem as fotos do git)
    view: Value,
}

#[derive(Debug, Default)]
pub struct RunResult {
    pub ok: bool,
    /// "answer" | "handoff" | "code"
    pub kind: &'static str,
    pub answer: String,
    pub error: Option<String>,
    /// "no_git" quando a pasta não usa Git
    pub code: Option<&'static str>,
    pub provider: String,
    pub model: String,
    /// (entrada, saída)
    pub usage: Option<(u64, u64)>,
    pub duration_ms: u64,
    pub decision: Option<Decision>,
    /// (modelo, erro) de cada tentativa que falhou antes
    pub fallbacks: Vec<(String, String)>,
    /// `publicView` da mudança (código com arquivos alterados)
    pub pending: Option<Value>,
    pub no_changes: bool,
    pub blocked_files: Vec<String>,
}

pub type Emit = Box<dyn Fn(&str, Value) + Send + Sync>;
pub type OnTokens = Box<dyn Fn(i64) + Send + Sync>;

pub struct RouterEngine {
    /// pasta onde o pulse foi chamado
    pub cwd: PathBuf,
    /// `{claude, antigravity}`; o pulse atualiza antes de cada pedido
    pub quotas: Value,
    pub config: Value,
    /// custo medido da cota (só lido; quem grava a calibração é o app)
    pub calibration: Ratios,
    pub claude_bin: PathBuf,
    /// aviso para a barra (`/hook`), como um hook do provedor
    pub emit: Emit,
    /// tokens do Claude da assinatura → calibração do app
    pub on_claude_tokens: OnTokens,
    cooldown_file: Option<PathBuf>,
    pub cooldowns: HashMap<String, i64>,
    usage: UsageTracker,
    pending: HashMap<String, PendingChange>,
    terms: Option<(PathBuf, i64, HashSet<String>)>,
    http: reqwest::Client,
}

fn err_msg(e: &AiError) -> String {
    e.message.clone()
}

impl RouterEngine {
    pub fn new(cwd: PathBuf, config: Value, usage_file: Option<PathBuf>, cooldown_file: Option<PathBuf>) -> Self {
        Self {
            cwd,
            quotas: json!({}),
            config,
            calibration: Ratios { five_hour: None, weekly: None, samples: 0 },
            claude_bin: super::claude_cli::claude_bin(),
            emit: Box::new(|_, _| {}),
            on_claude_tokens: Box::new(|_| {}),
            // esperas sobrevivem ao reinício: não volta a bater numa IA que acabou de dar limite
            // o Node grava `Date.now() + retry * 1000`, que pode vir fracionário
            cooldowns: read_json::<HashMap<String, f64>>(cooldown_file.as_deref(), HashMap::new()).into_iter().map(|(k, v)| (k, v as i64)).collect(),
            cooldown_file,
            usage: UsageTracker::new(usage_file),
            pending: HashMap::new(),
            terms: None,
            http: reqwest::Client::new(),
        }
    }

    fn cwd_str(&self) -> String {
        self.cwd.to_string_lossy().into_owned()
    }

    /// id da IA do Pool → uso de hoje, média e limite
    pub fn usage_summaries(&self) -> HashMap<String, Summary> {
        let now = now_ms();
        self.providers().iter().filter_map(|p| p["id"].as_str().map(|id| (id.to_string(), self.usage.summary(id, p["dailyLimit"].as_f64(), now)))).collect()
    }

    fn providers(&self) -> Vec<Value> {
        self.config["customProviders"].as_array().cloned().unwrap_or_default()
    }

    pub fn cool(&mut self, key: &str, ms: i64) {
        let now = now_ms();
        self.cooldowns.insert(key.to_string(), now + ms);
        self.cooldowns.retain(|_, until| *until > now);
        write_json(self.cooldown_file.as_deref(), &self.cooldowns);
    }

    /// IA do Pool: contador de uso. Claude da assinatura: tokens vão para a calibração da cota.
    fn record_usage(&mut self, ex: &Executor, r: &Reply) {
        if ex.provider == "claude" {
            if let Some(raw) = &r.raw {
                (self.on_claude_tokens)(weighted_tokens(raw));
            }
            return;
        }
        self.usage.record(&ex.provider, r.input + r.output, r.rate_limit.clone(), now_ms());
    }

    fn project_terms(&mut self) -> Option<HashSet<String>> {
        if self.cwd.as_os_str().is_empty() || !self.cwd.is_dir() {
            return None;
        }
        let now = now_ms();
        let fresh = self.terms.as_ref().is_some_and(|(c, at, _)| *c == self.cwd && now - at <= TERMS_TTL_MS);
        if !fresh {
            self.terms = Some((self.cwd.clone(), now, scan_project_terms(&self.cwd, 3000)));
        }
        self.terms.as_ref().map(|t| t.2.clone())
    }

    fn decide(&self, c: &Classification) -> Decision {
        let config = with_calibration(&self.config, &self.calibration);
        let usage = self.usage_summaries();
        decide(c, &Ctx { quotas: &self.quotas, config: &config, cooldowns: &self.cooldowns, usage: &usage, now: now_ms() })
    }

    pub fn preview(&mut self, text: &str) -> (Classification, Decision) {
        let terms = self.project_terms();
        let c = classify(text, 0, terms.as_ref());
        let d = self.decide(&c);
        (c, d)
    }

    pub async fn run(&mut self, text: &str) -> RunResult {
        let (c, first) = self.preview(text);
        if c.kind == "code_work" {
            return self.run_code(&c, first).await;
        }
        let started = now_ms();
        let session = format!("router-{}", base36(started as u64));
        let cwd = self.cwd_str();
        let mut fallbacks = vec![];
        let mut d = Some(first);
        for _ in 0..MAX_ATTEMPTS {
            let dec = d.take().unwrap_or_else(|| self.decide(&c));
            let Some(ex) = dec.executor.clone() else {
                return RunResult { kind: "answer", error: Some(dec.reason.clone()), decision: Some(dec), fallbacks, ..Default::default() };
            };
            (self.emit)(
                &ex.provider,
                json!({"conversationId": session, "hookEventName": "UserPromptSubmit", "prompt": c.text, "cwd": cwd, "modelName": ex.model, "action": format!("Router: {}", ex.model)}),
            );
            match self.execute(&ex, &c).await {
                Ok(r) => {
                    self.record_usage(&ex, &r);
                    (self.emit)(&ex.provider, json!({"conversationId": session, "hookEventName": "Stop", "cwd": cwd}));
                    return RunResult {
                        ok: true,
                        kind: "answer",
                        answer: r.text,
                        provider: ex.provider.clone(),
                        model: r.model.unwrap_or(ex.model.clone()),
                        usage: Some((r.input, r.output)),
                        duration_ms: (now_ms() - started).max(0) as u64,
                        decision: Some(dec),
                        fallbacks,
                        ..Default::default()
                    };
                }
                Err(e) => {
                    if e.code == "rate_limit" && ex.provider != "claude" {
                        self.usage.hit(&ex.provider, e.retry_after_ms, now_ms());
                    }
                    let ms = e.retry_after_ms.map(|r| r as i64).filter(|r| *r > 0).unwrap_or_else(|| cooldown_ms(e.code));
                    self.cool(&ex.key, ms);
                    fallbacks.push((ex.model.clone(), err_msg(&e)));
                    (self.emit)(&ex.provider, json!({"conversationId": session, "hookEventName": "Stop", "cwd": cwd, "error": err_msg(&e)}));
                }
            }
        }
        RunResult { kind: "answer", error: Some("Todas as tentativas falharam.".into()), fallbacks, ..Default::default() }
    }

    fn custom_provider(&self, id: &str) -> Option<Value> {
        self.providers().into_iter().find(|p| p["id"] == id)
    }

    /// Claude da assinatura ou IA do Pool com API Anthropic: roda pelo Claude Code (com env do provedor).
    fn claude_target(&self, ex: &Executor) -> Option<(String, Vec<(&'static str, String)>)> {
        if ex.provider == "claude" {
            return Some((ex.model.clone(), vec![]));
        }
        let p = self.custom_provider(&ex.provider)?;
        (p["api"] == "anthropic").then(|| (p["model"].as_str().unwrap_or("").to_string(), anthropic_env(&p)))
    }

    async fn execute(&self, ex: &Executor, c: &Classification) -> Result<Reply, AiError> {
        let cwd = self.cwd_str();
        if let Some((model, env)) = self.claude_target(ex) {
            let mut r = ClaudeReq::new(&c.text, &model);
            r.env = env;
            r.cwd = cwd.clone();
            // pergunta de código pode ler (não editar) o projeto
            if c.kind == "code_question" && !cwd.is_empty() {
                r.tools = "Read,Glob,Grep".into();
                r.disallowed = claude_deny_rules();
                r.system_prompt = project_question_prompt(&cwd);
            }
            let res = run_claude(&self.claude_bin, &r).await?;
            return Ok(Reply { text: res.text, model: None, input: res.input, output: res.output, raw: Some(res.raw), rate_limit: None });
        }
        if let Some(p) = self.custom_provider(&ex.provider) {
            let res = run_openai_compat(&self.http, &p, &c.text, Duration::from_secs(60)).await?;
            return Ok(Reply { text: res.text, model: Some(res.model), input: res.input, output: res.output, raw: None, rate_limit: res.rate_limit });
        }
        Err(AiError { code: "config", message: format!("{} não executa perguntas", ex.provider), retry_after_ms: None })
    }

    async fn run_code(&mut self, c: &Classification, d: Decision) -> RunResult {
        let fail = |d: Decision, error: String, code: Option<&'static str>| RunResult { kind: "code", error: Some(error), code, decision: Some(d), ..Default::default() };
        let Some(ex) = d.executor.clone() else {
            let reason = d.reason.clone();
            return fail(d, reason, None);
        };
        if ex.mode == "handoff" {
            return RunResult {
                ok: true,
                kind: "handoff",
                model: ex.model.clone(),
                answer: format!("Claude sem margem de cota. Cole este pedido no Antigravity ({}):\n\n{}", ex.model, c.text),
                decision: Some(d),
                ..Default::default()
            };
        }
        let cwd = self.cwd.clone();
        if cwd.as_os_str().is_empty() || !cwd.is_dir() {
            return fail(d, "Defina a pasta do projeto antes de pedir trabalho de código.".into(), None);
        }
        if !git::is_repo(&cwd) {
            return fail(d, "Essa pasta não usa Git. Inicialize o Git (sem commit) para o roteador mostrar o diff e poder desfazer.".into(), Some("no_git"));
        }
        if self.pending.values().any(|p| p.cwd == cwd) {
            return fail(d, "Tem uma mudança desse projeto esperando Manter/Descartar. Decida antes de pedir outra.".into(), None);
        }

        let started = now_ms();
        let session = format!("router-{}", base36(started as u64));
        let cwd_s = self.cwd_str();
        (self.emit)(
            &ex.provider,
            json!({"conversationId": session, "hookEventName": "UserPromptSubmit", "prompt": c.text, "cwd": cwd_s, "modelName": ex.model, "action": format!("Router: {} editando", ex.model)}),
        );
        let mut failed: Option<String> = None;
        let res = self.code_steps(c, &d, &ex, started, &mut failed).await;
        let mut stop = json!({"conversationId": session, "hookEventName": "Stop", "cwd": cwd_s});
        if let Some(e) = &failed {
            stop["error"] = json!(e);
        }
        (self.emit)(&ex.provider, stop);
        match res {
            Ok(mut r) => {
                r.decision = Some(d);
                r
            }
            Err(e) => fail(d, e, None),
        }
    }

    /// Foto → execução → foto → desfaz sigilosos → revisão → pendência. `Err` = git falhou.
    async fn code_steps(&mut self, c: &Classification, d: &Decision, ex: &Executor, started: i64, failed: &mut Option<String>) -> Result<RunResult, String> {
        let cwd = self.cwd.clone();
        let cwd_s = self.cwd_str();
        let t0 = git::snapshot(&cwd)?;
        let res = match self.claude_target(ex) {
            None => Err(AiError { code: "config", message: format!("{} não consegue editar código", ex.model), retry_after_ms: None }),
            Some((model, env)) => {
                let mut r = ClaudeReq::new(&c.text, &model);
                r.env = env;
                r.cwd = cwd_s.clone();
                r.tools = "Read,Glob,Grep,Edit,Write".into(); // sem Bash: não roda comandos nem faz commit
                r.permission_mode = Some("acceptEdits");
                r.disallowed = claude_deny_rules();
                r.system_prompt = code_prompt(c.size, &cwd_s);
                r.timeout = CODE_TIMEOUT;
                run_claude(&self.claude_bin, &r).await
            }
        };
        let (summary, usage) = match res {
            Ok(r) => {
                let reply = Reply { text: r.text, model: None, input: r.input, output: r.output, raw: Some(r.raw), rate_limit: None };
                self.record_usage(ex, &reply);
                (reply.text, Some((reply.input, reply.output)))
            }
            Err(e) => {
                if e.code == "rate_limit" {
                    self.cool(&ex.key, cooldown_ms("rate_limit"));
                }
                *failed = Some(e.message.clone());
                (format!("A execução falhou: {}", e.message), None)
            }
        };

        let mut t1 = git::snapshot(&cwd)?;
        let mut df = git::diff(&cwd, &t0, &t1)?;
        // segunda barreira: qualquer arquivo sigiloso alterado volta ao original
        let sensitive: Vec<FileChange> = df.files.iter().filter(|f| is_sensitive(&f.path)).cloned().collect();
        if !sensitive.is_empty() {
            git::restore_files(&cwd, &t0, &sensitive)?;
            t1 = git::snapshot(&cwd)?;
            df = git::diff(&cwd, &t0, &t1)?;
        }
        let blocked_files: Vec<String> = sensitive.iter().map(|f| f.path.clone()).collect();
        let base = RunResult { kind: "code", model: ex.model.clone(), provider: ex.provider.clone(), usage, blocked_files: blocked_files.clone(), ..Default::default() };
        if df.files.is_empty() {
            return Ok(RunResult { ok: failed.is_none(), no_changes: true, answer: summary, duration_ms: (now_ms() - started).max(0) as u64, ..base });
        }

        let review = match &d.review.by {
            ReviewBy::Itself => "Auto-revisão do executor: veja a seção Revisão no resumo.".to_string(),
            _ if d.review.pending => format!("Revisão adiada: {}", d.review.note),
            ReviewBy::Model { model, .. } => {
                let mut r = ClaudeReq::new(&review_input(&c.text, &df), model);
                r.system_prompt = REVIEW_PROMPT.into();
                r.timeout = REVIEW_TIMEOUT;
                match run_claude(&self.claude_bin, &r).await {
                    Ok(rv) => {
                        (self.on_claude_tokens)(weighted_tokens(&rv.raw));
                        format!("Revisão ({model}):\n{}", rv.text)
                    }
                    Err(e) => format!("A revisão falhou: {}", e.message),
                }
            }
            ReviewBy::Nobody => "sem revisão".to_string(),
        };

        let id = base36(started as u64);
        let view = json!({
            "id": id, "cwd": cwd_s,
            "files": df.files.iter().map(|f| json!({"status": f.status, "path": f.path})).collect::<Vec<_>>(),
            "stat": df.stat, "summary": summary, "review": review, "model": ex.model, "task": c.text,
            "blockedFiles": blocked_files, "createdAt": now_ms(),
        });
        self.pending.insert(id, PendingChange { cwd, t0, t1, files: df.files, view: view.clone() });
        Ok(RunResult { ok: true, answer: summary, pending: Some(view), duration_ms: (now_ms() - started).max(0) as u64, ..base })
    }

    /// Manter: as mudanças ficam no projeto, sem commit.
    pub fn keep(&mut self, id: &str) -> Result<Value, String> {
        self.pending.remove(id).map(|p| p.view).ok_or_else(|| "Essa mudança já foi decidida.".into())
    }

    /// Descartar: volta os arquivos ao estado de antes da tarefa, só se ninguém mexeu depois.
    pub fn discard(&mut self, id: &str) -> Result<Value, String> {
        let p = self.pending.get(id).ok_or("Essa mudança já foi decidida.")?;
        if git::snapshot(&p.cwd)? != p.t1 {
            return Err("Os arquivos mudaram depois da tarefa. Descarte manualmente para não perder suas edições.".into());
        }
        let p = self.pending.remove(id).unwrap();
        git::restore_files(&p.cwd, &p.t0, &p.files)?;
        Ok(p.view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_em_base36_igual_ao_js() {
        assert_eq!(base36(0), "0");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(1_765_000_000_000), "mitvfg1s"); // (1765000000000).toString(36)
    }

    #[test]
    fn termos_do_projeto_pulam_pastas_pesadas_e_ocultas() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        for f in ["src/telegram.js", "src/hook-server.js", "node_modules/lixo/zzzz.js", ".git/configx", "README.md", "a.js", "docs/guia.md"] {
            std::fs::create_dir_all(p.join(f).parent().unwrap()).unwrap();
            std::fs::write(p.join(f), "").unwrap();
        }
        let t = scan_project_terms(p, 3000);
        let mut v: Vec<&str> = t.iter().map(String::as_str).collect();
        v.sort();
        assert_eq!(v, ["docs", "guia", "hook-server", "telegram"]);
    }

    /// Metade "roteador" do teste do Node "estado sobrevive ao reinício".
    #[test]
    fn esperas_sobrevivem_ao_reinicio() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cd.json");
        let mk = || RouterEngine::new(PathBuf::new(), json!({}), None, Some(file.clone()));
        let mut e = mk();
        e.cooldowns.insert("velho".into(), 1); // já venceu: sai ao gravar
        e.cool("groq", 60_000);
        let e2 = mk();
        assert!(e2.cooldowns["groq"] > now_ms());
        assert!(!e2.cooldowns.contains_key("velho"));
        let raw: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(raw["groq"].is_i64()); // mesmo formato do Node: {chave: até_ms}

        std::fs::write(&file, r#"{"groq": 1765000000000.0002, "claude:haiku": 1}"#).unwrap(); // como o Node pode gravar
        assert_eq!(mk().cooldowns["groq"], 1_765_000_000_000);
    }
}
