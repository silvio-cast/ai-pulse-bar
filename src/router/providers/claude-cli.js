// Executa no Claude via `claude -p` (assinatura do usuário), em modo enxuto:
// sem MCPs, skills, configs nem hooks (~1k tokens de contexto em vez de ~70k).
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const SYSTEM_PROMPT =
  "Você é um assistente técnico conciso. Responda em português do Brasil, direto ao ponto. " +
  "Use blocos de código só quando ajudar.";

function claudeBin() {
  const local = path.join(os.homedir(), ".local", "bin", "claude.exe");
  return fs.existsSync(local) ? local : "claude";
}

function projectQuestionPrompt(cwd) {
  return (
    `${SYSTEM_PROMPT} A pergunta é sobre o projeto de software no diretório atual (${cwd}). ` +
    "Antes de responder, use Glob/Grep/Read para achar e ler os arquivos relevantes, e responda com base " +
    "nesse código (como ele funciona aqui), citando os arquivos. Não dê explicação genérica."
  );
}

/**
 * @param {{ prompt: string, model: string, cwd?: string, tools?: string, permissionMode?: string,
 *           disallowed?: string[], systemPrompt?: string, timeoutMs?: number }} opts
 *   tools: "" (nenhuma), "Read,Glob,Grep" (leitura) ou lista com Edit/Write (fase 3)
 */
function runClaude({ prompt, model, cwd, tools = "", permissionMode, disallowed = [], systemPrompt = SYSTEM_PROMPT, timeoutMs = 180_000, env = {} }) {
  const args = [
    "-p",
    "--model", model,
    "--output-format", "json",
    "--no-session-persistence",
    "--setting-sources", "",
    "--strict-mcp-config",
    "--disable-slash-commands",
    "--system-prompt", systemPrompt,
    "--tools", tools,
  ];
  if (permissionMode) args.push("--permission-mode", permissionMode);
  if (disallowed.length) args.push("--disallowedTools", ...disallowed);
  const workDir = cwd && fs.existsSync(cwd) ? cwd : os.homedir();

  return new Promise((resolve, reject) => {
    const child = spawn(claudeBin(), args, { cwd: workDir, windowsHide: true, env: { ...process.env, ...env } });
    let out = "";
    let err = "";
    const timer = setTimeout(() => {
      child.kill();
      reject(Object.assign(new Error("Timeout do Claude"), { code: "timeout" }));
    }, timeoutMs);
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (err += d));
    child.on("error", (e) => {
      clearTimeout(timer);
      reject(Object.assign(new Error(`Não consegui rodar o claude: ${e.message}`), { code: "spawn" }));
    });
    child.on("close", () => {
      clearTimeout(timer);
      let json;
      try {
        json = JSON.parse(out);
      } catch {
        return reject(Object.assign(new Error((err || out || "resposta vazia").slice(0, 300)), { code: "bad_output" }));
      }
      if (json.is_error) {
        const msg = String(json.result || json.subtype || "erro");
        const rate = /rate|limit|429|overloaded/i.test(msg);
        return reject(Object.assign(new Error(msg.slice(0, 300)), { code: rate ? "rate_limit" : "error" }));
      }
      const u = json.usage || {};
      resolve({
        text: String(json.result || ""),
        usage: {
          input: (u.input_tokens || 0) + (u.cache_creation_input_tokens || 0) + (u.cache_read_input_tokens || 0),
          output: u.output_tokens || 0,
          raw: u, // a calibração da cota pesa cada tipo de token
        },
      });
    });
    // prompt pelo stdin: evita limite/escape de linha de comando no Windows
    child.stdin.end(prompt);
  });
}

// Aponta o Claude Code para outro provedor com API no formato Anthropic (DeepSeek, Kimi, GLM, MiniMax...).
// Mesmas travas (sem Bash, sem arquivos sigilosos), só muda quem responde.
function anthropicEnv(p) {
  const m = p.model;
  return {
    ANTHROPIC_BASE_URL: String(p.baseUrl || "").replace(/\/+$/, ""),
    ANTHROPIC_AUTH_TOKEN: p.apiKey,
    ANTHROPIC_API_KEY: "",
    ANTHROPIC_MODEL: m,
    ANTHROPIC_DEFAULT_OPUS_MODEL: m,
    ANTHROPIC_DEFAULT_SONNET_MODEL: m,
    ANTHROPIC_DEFAULT_HAIKU_MODEL: m,
    ANTHROPIC_SMALL_FAST_MODEL: m,
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    // sem isso, chave errada fica em retry até o timeout; o roteador já tem o próprio fallback
    CLAUDE_CODE_MAX_RETRIES: "1",
  };
}

module.exports = { runClaude, projectQuestionPrompt, anthropicEnv };
