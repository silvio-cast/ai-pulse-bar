//! Executa no Claude via `claude -p` (assinatura do usuário), em modo enxuto: sem MCPs, skills, configs nem hooks
//! (~1k tokens de contexto em vez de ~70k). Porta de `router/providers/claude-cli.js`.
//! O prompt vai pelo stdin (sem limite/escape de linha de comando). O env de um provedor do Pool leva a chave:
//! nunca logue o `Command` nem o env.

use crate::openai_compat::AiError;
use crate::util::cut_chars;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub const SYSTEM_PROMPT: &str = "Você é um assistente técnico conciso. Responda em português do Brasil, direto ao ponto. Use blocos de código só quando ajudar.";

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default()
}

/// `~/.local/bin/claude.exe` (instalador nativo) ou `claude` do PATH. Nunca o `claude.cmd`: o escape de argumentos
/// de arquivo .cmd no Windows não aguenta o system prompt.
pub fn claude_bin() -> PathBuf {
    let local = home().join(".local").join("bin").join("claude.exe");
    if local.exists() {
        local
    } else {
        PathBuf::from("claude")
    }
}

pub fn project_question_prompt(cwd: &str) -> String {
    format!(
        "{SYSTEM_PROMPT} A pergunta é sobre o projeto de software no diretório atual ({cwd}). Antes de responder, use Glob/Grep/Read para achar e ler os arquivos relevantes, e responda com base nesse código (como ele funciona aqui), citando os arquivos. Não dê explicação genérica."
    )
}

#[derive(Debug, Clone)]
pub struct ClaudeReq {
    pub prompt: String,
    pub model: String,
    /// pasta onde roda (a do projeto); vazia ou inexistente = pasta do usuário
    pub cwd: String,
    /// "" (nenhuma), "Read,Glob,Grep" (leitura) ou com Edit/Write (trabalho de código)
    pub tools: String,
    pub permission_mode: Option<&'static str>,
    pub disallowed: Vec<String>,
    pub system_prompt: String,
    pub timeout: Duration,
    /// provedor do Pool com API Anthropic (contém a chave)
    pub env: Vec<(&'static str, String)>,
}

impl ClaudeReq {
    pub fn new(prompt: &str, model: &str) -> Self {
        Self {
            prompt: prompt.into(),
            model: model.into(),
            cwd: String::new(),
            tools: String::new(),
            permission_mode: None,
            disallowed: vec![],
            system_prompt: SYSTEM_PROMPT.into(),
            timeout: Duration::from_secs(180),
            env: vec![],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClaudeReply {
    pub text: String,
    pub input: u64,
    pub output: u64,
    /// `usage` cru: a calibração da cota pesa cada tipo de token
    pub raw: Value,
}

pub fn args(r: &ClaudeReq) -> Vec<String> {
    let mut a: Vec<String> = [
        "-p", "--model", &r.model, "--output-format", "json", "--no-session-persistence", "--setting-sources", "", "--strict-mcp-config",
        "--disable-slash-commands", "--system-prompt", &r.system_prompt, "--tools", &r.tools,
    ]
    .map(String::from)
    .into();
    if let Some(m) = r.permission_mode {
        a.extend(["--permission-mode".into(), m.into()]);
    }
    // por último: recebe uma lista de valores
    if !r.disallowed.is_empty() {
        a.push("--disallowedTools".into());
        a.extend(r.disallowed.iter().cloned());
    }
    a
}

fn fail(code: &'static str, msg: &str) -> AiError {
    AiError { code, message: cut_chars(msg, 300), retry_after_ms: None }
}

pub fn parse_output(out: &str, err: &str) -> Result<ClaudeReply, AiError> {
    let Ok(json) = serde_json::from_str::<Value>(out.trim()) else {
        let msg = [err, out, "resposta vazia"].into_iter().find(|s| !s.trim().is_empty()).unwrap_or("");
        return Err(fail("bad_output", msg.trim()));
    };
    if json["is_error"] == true {
        let msg = [&json["result"], &json["subtype"]].into_iter().filter_map(Value::as_str).find(|s| !s.is_empty()).unwrap_or("erro");
        let lower = msg.to_lowercase();
        let rate = ["rate", "limit", "429", "overloaded"].iter().any(|k| lower.contains(k));
        return Err(fail(if rate { "rate_limit" } else { "error" }, msg));
    }
    let u = &json["usage"];
    let t = |k: &str| u[k].as_u64().unwrap_or(0);
    Ok(ClaudeReply {
        text: json["result"].as_str().unwrap_or("").to_string(),
        input: t("input_tokens") + t("cache_creation_input_tokens") + t("cache_read_input_tokens"),
        output: t("output_tokens"),
        raw: if u.is_object() { u.clone() } else { Value::Object(Default::default()) },
    })
}

pub async fn run_claude(bin: &Path, r: &ClaudeReq) -> Result<ClaudeReply, AiError> {
    let dir = Some(Path::new(&r.cwd)).filter(|d| !r.cwd.is_empty() && d.is_dir()).map(Path::to_path_buf).unwrap_or_else(home);
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args(r)).current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    for (k, v) in &r.env {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: o painel (app sem console) não pisca janela
    let mut child = cmd.spawn().map_err(|e| fail("spawn", &format!("Não consegui rodar o claude: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = r.prompt.clone();
        tokio::spawn(async move {
            let _ = stdin.write_all(prompt.as_bytes()).await;
        }); // stdin fecha ao terminar: o claude lê até o fim
    }
    // estourou o prazo: o `child` cai e o kill_on_drop mata o processo
    let out = tokio::time::timeout(r.timeout, child.wait_with_output()).await.map_err(|_| fail("timeout", "Timeout do Claude"))?;
    let out = out.map_err(|e| fail("spawn", &e.to_string()))?;
    parse_output(&String::from_utf8_lossy(&out.stdout), &String::from_utf8_lossy(&out.stderr))
}

/// Aponta o Claude Code para outro provedor com API no formato Anthropic (DeepSeek, Kimi, GLM, MiniMax...).
/// Mesmas travas (sem Bash, sem arquivos sigilosos), só muda quem responde.
pub fn anthropic_env(p: &Value) -> Vec<(&'static str, String)> {
    let m = p["model"].as_str().unwrap_or("").to_string();
    vec![
        ("ANTHROPIC_BASE_URL", p["baseUrl"].as_str().unwrap_or("").trim_end_matches('/').to_string()),
        ("ANTHROPIC_AUTH_TOKEN", p["apiKey"].as_str().unwrap_or("").to_string()),
        ("ANTHROPIC_API_KEY", String::new()),
        ("ANTHROPIC_MODEL", m.clone()),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", m.clone()),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", m.clone()),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", m.clone()),
        ("ANTHROPIC_SMALL_FAST_MODEL", m),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        // sem isso, chave errada fica em retry até o timeout; o roteador já tem o próprio fallback
        ("CLAUDE_CODE_MAX_RETRIES", "1".into()),
    ]
}

/// Botão "Testar" do painel: pergunta mínima com os dados do formulário (ainda não salvos).
pub async fn test_provider(p: &Value, bin: &Path) -> Value {
    let started = std::time::Instant::now();
    let prompt = "Responda apenas: ok";
    let res = if p["api"] == "anthropic" {
        let mut r = ClaudeReq::new(prompt, p["model"].as_str().unwrap_or(""));
        r.env = anthropic_env(p);
        r.timeout = Duration::from_secs(90);
        run_claude(bin, &r).await.map(|r| r.text)
    } else {
        crate::openai_compat::run_openai_compat(&reqwest::Client::new(), p, prompt, Duration::from_secs(30)).await.map(|r| r.text)
    };
    match res {
        Ok(text) => serde_json::json!({"ok": true, "text": cut_chars(&text, 200), "ms": started.elapsed().as_millis() as u64}),
        Err(e) => serde_json::json!({"ok": false, "error": e.message}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn argumentos_vazios_ficam_e_disallowed_vai_por_ultimo() {
        let mut r = ClaudeReq::new("oi", "sonnet");
        r.permission_mode = Some("acceptEdits");
        r.disallowed = vec!["Read(**/.env*)".into(), "Edit(**/.env*)".into()];
        let a = args(&r);
        let at = |k: &str| a.iter().position(|x| x == k).unwrap();
        assert_eq!(a[at("--setting-sources") + 1], "");
        assert_eq!(a[at("--tools") + 1], "");
        assert_eq!(a[at("--model") + 1], "sonnet");
        assert_eq!(a[at("--permission-mode") + 1], "acceptEdits");
        assert_eq!(&a[a.len() - 3..], ["--disallowedTools", "Read(**/.env*)", "Edit(**/.env*)"]);
        assert!(!a.iter().any(|x| x == "oi")); // o prompt vai pelo stdin
        assert!(!args(&ClaudeReq::new("x", "haiku")).iter().any(|x| x == "--disallowedTools" || x == "--permission-mode"));
    }

    #[test]
    fn le_a_saida_json_erro_de_limite_e_lixo() {
        let ok = json!({"result": "olá", "usage": {"input_tokens": 10, "cache_creation_input_tokens": 5, "cache_read_input_tokens": 100, "output_tokens": 7}}).to_string();
        let r = parse_output(&ok, "").unwrap();
        assert_eq!((r.text.as_str(), r.input, r.output, r.raw["cache_read_input_tokens"].as_u64()), ("olá", 115, 7, Some(100)));
        let e = parse_output(&json!({"is_error": true, "result": "API Error: 429 rate limit"}).to_string(), "").unwrap_err();
        assert_eq!(e.code, "rate_limit");
        let e = parse_output(&json!({"is_error": true, "subtype": "error_max_turns"}).to_string(), "").unwrap_err();
        assert_eq!((e.code, e.message.as_str()), ("error", "error_max_turns"));
        let e = parse_output("", &"ç".repeat(400)).unwrap_err(); // corta por caractere, sem pânico
        assert_eq!((e.code, e.message.chars().count()), ("bad_output", 300));
        assert_eq!(parse_output("", "").unwrap_err().message, "resposta vazia");
    }

    #[test]
    fn env_do_provedor_anthropic() {
        let env = anthropic_env(&json!({"baseUrl": "https://api.x.com/anthropic//", "apiKey": "k", "model": "m1"}));
        let get = |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str()).unwrap();
        assert_eq!(get("ANTHROPIC_BASE_URL"), "https://api.x.com/anthropic");
        assert_eq!(get("ANTHROPIC_DEFAULT_HAIKU_MODEL"), "m1");
        assert_eq!(get("ANTHROPIC_API_KEY"), "");
        assert_eq!(get("CLAUDE_CODE_MAX_RETRIES"), "1");
    }

    #[tokio::test]
    async fn claude_ausente_vira_erro_de_spawn() {
        let r = run_claude(Path::new("nao-existe-claude-xyz"), &ClaudeReq::new("x", "haiku")).await.unwrap_err();
        assert_eq!(r.code, "spawn");
        let v = test_provider(&json!({"api": "anthropic", "model": "m", "apiKey": "k"}), Path::new("nao-existe-claude-xyz")).await;
        assert_eq!(v["ok"], false);
        assert!(v["error"].as_str().unwrap().starts_with("Não consegui rodar o claude"));
    }
}
