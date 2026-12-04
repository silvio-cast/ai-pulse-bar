#!/usr/bin/env node
// pulse: roteador de IAs no terminal. Trabalha na pasta atual e usa o Pool de IAs cadastrado no painel do AI Pulse Bar.
// `pulse` sozinho abre o modo interativo; `pulse "pedido"` executa um pedido e sai.
// Com o app aberto: a tarefa aparece na barra e a aprovação de código também vai para o Telegram.
const path = require("node:path");
const os = require("node:os");
const readline = require("node:readline/promises");
const { loadConfig, APP_DATA_DIR } = require("../src/services/config");
const { fetchClaudeUsage } = require("../src/services/claude");
const { scanAntigravity } = require("../src/services/antigravity");
const { RouterEngine, QuotaCalibrator } = require("../src/router");
const { version } = require("../package.json");

const HELP = `pulse: manda o pedido para a IA certa (grátis primeiro, Claude quando precisa)

  pulse                                    modo interativo
  pulse "como funciona o hook-server?"     pergunta (lê o projeto da pasta atual)
  pulse "corrige o bug do login"           trabalho de código: edita, revisa e pergunta Manter/Descartar
  pulse --dry "pedido"                     só mostra quem executaria, sem executar

Prefixos: !grande !pequena !rapida !free
Código precisa de Git na pasta (nada é commitado).`;

const REPL_HELP = `  /dry pedido   só mostra quem executaria
  /cota         atualiza e mostra as cotas
  /limpar       limpa a tela
  /sair         sai (ou Ctrl+C)
  Prefixos: !grande !pequena !rapida !free · cada pedido é independente (sem memória da conversa)`;

const config = loadConfig();
const BASE = `http://127.0.0.1:${config.hookPort}`;
const inFlight = new Set();

const tty = process.stdout.isTTY;
const paint = (code) => (s) => (tty ? `\x1b[${code}m${s}\x1b[0m` : String(s));
const dim = paint("2");
const bold = paint("1");
const accent = paint("38;5;81"); // ciano da barra
const warn = paint("38;5;214");
const KIND = { code_work: "trabalho de código", code_question: "pergunta de código", quick_question: "pergunta rápida" };

// fala com o app da barra; app fechado → null
async function app(method, route, body) {
  try {
    const resp = await fetch(BASE + route, {
      method,
      headers: { "Content-Type": "application/json" },
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(3000),
    });
    return resp.ok ? await resp.json() : null;
  } catch {
    return null;
  }
}

// avisos que não precisam de resposta (barra, calibração); esperados antes de sair
function notify(route, body) {
  const p = app("POST", route, body).finally(() => inFlight.delete(p));
  inFlight.add(p);
}

async function loadQuotas() {
  const ctx = await app("GET", "/router/context");
  if (ctx?.quotas) return { ...ctx.quotas, appUp: true };
  // app fechado: busca a cota do Claude direto (mesma fonte do app)
  const claude = await fetchClaudeUsage(config, true).catch(() => null);
  let antigravity = null;
  try {
    antigravity = scanAntigravity(config).quota;
  } catch {
    // sem Antigravity instalado
  }
  return { claude, antigravity, appUp: false };
}

function quotaLine(q) {
  const c = q.claude;
  const pct = (v) => (v == null ? "--" : `${Math.round(v)}%`);
  const claude = c?.fiveHourPct != null ? `Claude 5h ${pct(c.fiveHourPct)} · semana ${pct(c.weeklyPct)}` : "Claude: cota desconhecida";
  const keys = (config.customProviders || []).filter((p) => String(p.apiKey || "").trim()).length;
  return `${claude} · ${keys} IA${keys === 1 ? "" : "s"} do Pool com chave`;
}

function spinner(label) {
  if (!tty) {
    console.log(dim(label));
    return () => {};
  }
  const frames = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏";
  const t0 = Date.now();
  let i = 0;
  const id = setInterval(() => {
    process.stdout.write(`\r\x1b[2K${accent(frames[i++ % frames.length])} ${dim(`${label} ${Math.round((Date.now() - t0) / 1000)}s`)}`);
  }, 100);
  return () => {
    clearInterval(id);
    process.stdout.write("\r\x1b[2K");
  };
}

// markdown básico das respostas: **negrito**, `código`, # títulos
function md(text) {
  if (!tty) return text;
  return text
    .replace(/^#{1,6}\s+(.*)$/gm, (_, t) => bold(t))
    .replace(/\*\*(.+?)\*\*/g, (_, t) => bold(t))
    .replace(/`([^`\n]+)`/g, (_, t) => accent(t));
}

function printAnswer(text) {
  const lines = md(String(text || "").trim()).split("\n");
  console.log(lines.map((l, i) => (i === 0 ? `${accent("●")} ${l}` : `  ${l}`)).join("\n"));
}

function printMeta(text) {
  const time = new Date().toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
  console.log(`\n${accent("✦")} ${dim(`${text} · ${time}`)}`);
}

function printDecision(d) {
  const size = d.kind === "code_work" ? ` (${d.size === "large" ? "grande" : "pequena"})` : "";
  console.log(`${bold("Tipo:")} ${KIND[d.kind]}${size} · ~${d.estTokens} tokens`);
  console.log(`${bold("Executa:")} ${d.executor ? `${d.executor.model} (${d.executor.provider})` : "nenhuma IA com margem"}`);
  if (d.kind === "code_work") {
    const r = d.review.by === "self" ? "o próprio executor" : d.review.by ? d.review.by.model : "ninguém";
    console.log(`${bold("Revisa:")} ${r}${d.review.pending ? " (adiada)" : ""}`);
  }
  console.log(dim(d.reason));
  for (const a of d.attempts) console.log(dim(`  ${a.ok ? "✓" : "✕"} ${a.model}: ${a.note}`));
}

// Manter/Descartar: no terminal ou no Telegram (o app repassa), o que vier primeiro. Ctrl+C = sai sem decidir.
async function approve(engine, p, rl) {
  const reg = await app("POST", "/router/approval", p);
  console.log(`\nNada foi commitado.${reg?.telegram ? " Decida aqui ou no Telegram." : ""}`);
  const ac = new AbortController();
  const onClose = () => ac.abort();
  rl.once("close", onClose);
  let fromTelegramWon = false;
  const fromTelegram = new Promise((resolve) => {
    if (!reg) return;
    const tick = async () => {
      if (ac.signal.aborted) return;
      const s = await app("GET", `/router/approval/${p.id}`);
      if (s?.decision) {
        fromTelegramWon = true;
        resolve(s.decision);
      } else setTimeout(tick, 2000);
    };
    tick();
  });
  const fromTerminal = (async () => {
    for (;;) {
      const a = (await rl.question(`${accent("[m]")} Manter  ${accent("[d]")} Descartar ${accent("›")} `, { signal: ac.signal }))
        .trim()
        .toLowerCase();
      if (a === "m") return "keep";
      if (a === "d") return "discard";
    }
  })();

  let action = null;
  try {
    action = await Promise.race([fromTerminal, fromTelegram]);
  } catch {
    // Ctrl+C / terminal fechado
  }
  ac.abort();
  fromTerminal.catch(() => {});
  rl.removeListener("close", onClose);

  if (!action) {
    if (reg) await app("POST", `/router/approval/${p.id}/done`, { ok: true, abandoned: true });
    console.log("\nSaiu sem decidir: as mudanças ficaram no projeto.");
    return false;
  }
  if (fromTelegramWon) console.log(`\n${dim("(decidido no Telegram)")}`);
  const res = action === "keep" ? engine.keep(p.id) : await engine.discard(p.id);
  if (reg) await app("POST", `/router/approval/${p.id}/done`, { action, ok: res.ok, error: res.error });
  if (!res.ok) {
    console.log(warn(`⚠️ ${res.error}`));
    return false;
  }
  console.log(action === "keep" ? "✅ Mantido (sem commit)." : "↩️ Descartado: arquivos restaurados.");
  return true;
}

function makeEngine(state) {
  const calibrator = new QuotaCalibrator({
    file: path.join(APP_DATA_DIR, "quota-calibration.json"),
    projectsDir: path.join(os.homedir(), ".claude", "projects"),
  });
  return new RouterEngine({
    cwd: process.cwd(),
    getQuotas: () => state.quotas,
    getConfig: () => config,
    usageFile: path.join(APP_DATA_DIR, "router-usage.json"),
    cooldownFile: path.join(APP_DATA_DIR, "router-cooldowns.json"),
    // shortcut: com o app fechado os tokens do Claude não entram na calibração (ela vive no app); ok enquanto o app fica aberto
    onClaudeTokens: (n) => notify("/router/tokens", { tokens: n }),
    // só lê: quem grava a calibração é o app
    getCalibration: () => calibrator.ratios(),
    emit: (provider, payload) => notify("/hook", { source: provider, payload }),
  });
}

// Um pedido do começo ao fim. Devolve true se deu certo.
async function handle(engine, text, getRl, dry = false) {
  const d = engine.preview(text);
  if (dry) {
    printDecision(d);
    return true;
  }
  if (d.blocked || !d.executor) {
    console.log(warn(`⚠️ ${d.reason}`));
    return false;
  }
  const stop = spinner(
    d.kind === "code_work" ? `${d.executor.model} editando o projeto (pode levar minutos)…` : `perguntando para ${d.executor.model}…`
  );
  let r;
  try {
    r = await engine.run(text);
  } finally {
    stop();
  }
  for (const f of r.fallbacks || []) console.log(dim(`↪ ${f.model} falhou: ${f.error}`));

  if (r.kind === "handoff") {
    printAnswer(r.answer);
    return true;
  }
  if (r.code === "no_git") {
    console.log(warn(`⚠️ ${r.error}`) + "\n   Rode: git init");
    return false;
  }
  if (r.kind === "code") {
    if (r.blockedFiles?.length) console.log(`🔒 Desfeito automaticamente (sigiloso): ${r.blockedFiles.join(", ")}`);
    if (!r.pending) {
      console.log(r.noChanges ? `${bold("Nenhum arquivo foi alterado.")}\n\n${r.answer || ""}` : r.answer || r.error);
      return r.ok;
    }
    const p = r.pending;
    console.log(`${bold(`Arquivos (${p.files.length}):`)}`);
    for (const f of p.files) console.log(`  ${{ A: "+", M: "~", D: "-" }[f.status] || f.status} ${f.path}`);
    console.log(`\n${p.summary}\n\n${bold(p.review)}`);
    return approve(engine, p, getRl());
  }
  if (!r.ok) {
    console.log(warn(`⚠️ ${r.error || "Falhou."}`));
    return false;
  }
  const tok = r.usage ? ` · ${(r.usage.input || 0) + (r.usage.output || 0)} tokens` : "";
  printAnswer(r.answer);
  printMeta(`${r.model} · ${(r.durationMs / 1000).toFixed(1)}s${tok}`);
  return true;
}

// mascote do pulse
const PET = [" ▄▄▄▄▄ ", "█ • • █", " ▀▄▄▄▀ "];
const cols = () => Math.max(20, process.stdout.columns || 80);
const rule = () => dim("─".repeat(cols()));
const clearScreen = () => tty && process.stdout.write("\x1b[2J\x1b[3J\x1b[H");

function header(state) {
  const info = [
    `${bold("pulse")} ${dim(`v${version} · roteador de IAs do AI Pulse Bar`)}`,
    quotaLine(state.quotas),
    dim(process.cwd()),
  ];
  console.log(`\n${PET.map((l, i) => ` ${accent(l)}   ${info[i]}`).join("\n")}\n`);
}

function footer(state) {
  const appTxt = state.quotas.appUp ? `${accent("●")} app conectado` : dim("○ app fechado: aprovação só aqui");
  return `  ${appTxt} ${dim("· /ajuda · Ctrl+C sai")}`;
}

// Caixa de digitação entre duas linhas, com o status embaixo. Ao enviar, a caixa é apagada e redesenhada no próximo pedido.
async function ask(rl, state) {
  if (!tty) return rl.question("❯ ");
  process.stdout.write(`${rule()}\n\n${rule()}\n${footer(state)}\x1b[2A\r`);
  const line = await rl.question(`${accent("❯")} `);
  // shortcut: conta 1 coluna por caractere; emoji/caracteres largos podem deixar 1 linha de sobra na tela
  const rows = Math.max(1, Math.ceil((2 + [...line].length) / cols()));
  process.stdout.write(`\x1b[${rows + 1}A\r\x1b[J`);
  return line;
}

// o pedido fica destacado com fundo
function echoUser(line) {
  const bg = "\x1b[48;5;237m";
  console.log(tty ? `${bg}${accent("❯")}${bg} ${line}\x1b[K\x1b[0m\n` : ""); // sem terminal o readline já mostrou o pedido
}

async function repl(engine, state) {
  clearScreen();
  header(state);
  const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
  let busy = false;
  rl.on("SIGINT", () => rl.close());
  rl.on("close", () => {
    // fechou no meio de uma tarefa: sai já (a aprovação trata o próprio Ctrl+C)
    if (busy) Promise.allSettled([...inFlight]).then(() => process.exit(130));
  });

  for (;;) {
    let line;
    try {
      line = (await ask(rl, state)).trim();
    } catch {
      break; // Ctrl+C / Ctrl+D
    }
    if (!line) continue;
    const [cmd, ...rest] = line.split(" ");
    if (cmd === "/sair" || cmd === "/exit") break;
    if (cmd === "/limpar" || cmd === "/clear") {
      clearScreen();
      header(state);
      continue;
    }
    echoUser(line);
    if (cmd === "/ajuda" || cmd === "/help") {
      console.log(`${REPL_HELP}\n`);
      continue;
    }
    state.quotas = await loadQuotas(); // cota fresca a cada pedido
    if (cmd === "/cota") {
      printAnswer(quotaLine(state.quotas));
      console.log();
      continue;
    }
    const dry = cmd === "/dry";
    const text = dry ? rest.join(" ").trim() : line;
    if (!text) continue;
    busy = true;
    try {
      await handle(engine, text, () => rl, dry);
    } catch (err) {
      console.log(warn(`⚠️ ${err.message || err}`));
    } finally {
      busy = false;
    }
    console.log();
  }
  if (tty) process.stdout.write("\r\x1b[J"); // apaga a caixa de digitação ao sair
  rl.close();
  return 0;
}

async function main() {
  const args = process.argv.slice(2);
  if (args[0] === "-h" || args[0] === "--help") {
    console.log(HELP);
    return 0;
  }
  const state = { quotas: await loadQuotas() };
  const engine = makeEngine(state);
  if (!args.length) return repl(engine, state);

  const dry = args[0] === "--dry";
  const text = (dry ? args.slice(1) : args).join(" ").trim();
  if (!text) {
    console.log(HELP);
    return 0;
  }
  let rl = null;
  const ok = await handle(engine, text, () => (rl ||= readline.createInterface({ input: process.stdin, output: process.stdout })), dry);
  rl?.close();
  return ok ? 0 : 1;
}

main()
  .then(async (code) => {
    await Promise.allSettled([...inFlight]);
    process.exit(code);
  })
  .catch((err) => {
    console.error(`⚠️ ${err.message || err}`);
    process.exit(1);
  });
