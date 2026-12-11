const test = require("node:test");
const assert = require("node:assert");
const { classify } = require("./classify");
const { preview } = require("./index");

const okQuota = { status: "ok", fiveHourPct: 20, weeklyPct: 30 };
const base = (over = {}) => ({
  quotas: { claude: okQuota, antigravity: { status: "ok", fiveHourPct: 10, weeklyPct: 10 } },
  config: { antigravity: { enterpriseUnlimited: false }, customProviders: [{ id: "groq", name: "Groq", apiKey: "k" }] },
  now: 1000,
  ...over,
});

test("classificação", () => {
  assert.equal(classify("corrige o bug no bar.js").kind, "code_work");
  assert.equal(classify("corrige o bug no bar.js").size, "small");
  assert.equal(classify("migrar o projeto inteiro para Tauri").size, "large");
  assert.equal(classify("como funciona essa função?").kind, "code_question");
  assert.equal(classify("qual a capital da França?").kind, "quick_question");
  assert.equal(classify("pode corrigir o erro no main.js?").kind, "code_work");
  assert.equal(classify("!grande explica isso").size, "large");
  assert.equal(classify("qual a cor do sol?").kind, "quick_question");
  for (const t of [
    "cria um sistema inteiro",
    "faz um app de delivery com login e pagamento",
    "desenvolva um site para minha empresa",
    "quero que você crie um sistema completo de gestão de imóveis",
  ]) {
    const c = classify(t);
    assert.deepEqual([c.kind, c.size], ["code_work", "large"], t);
  }
  assert.equal(classify("monte uma API de usuários").kind, "code_work");
  assert.equal(classify("crie um novo sistema de vendas").size, "large");
  assert.notEqual(classify("me gera uma ideia de nome pro meu app").kind, "code_work");
  assert.equal(classify("o que é um sistema operacional?").kind, "code_question");
});

test("tarefa grande → Opus executa e se revisa", () => {
  const d = preview("refatorar a arquitetura do projeto inteiro", base());
  assert.equal(d.executor.model, "opus");
  assert.equal(d.review.by, "self");
});

test("tarefa pequena → Sonnet executa, Opus revisa o diff", () => {
  const d = preview("corrige o bug no bar.js", base());
  assert.equal(d.executor.model, "sonnet");
  assert.equal(d.review.by.model, "opus");
  assert.equal(d.review.input, "diff");
});

test("código nunca vai para free", () => {
  const d = preview("corrige o bug no bar.js", base());
  assert.ok(d.attempts.every((a) => a.provider !== "groq"));
});

test("pergunta → free, sem revisão; sem apiKey cai no Haiku", () => {
  assert.equal(preview("como funciona essa função?", base()).executor.provider, "groq");
  const noKey = base({ config: { customProviders: [{ id: "groq", apiKey: "" }] } });
  const d = preview("como funciona essa função?", noKey);
  assert.equal(d.executor.model, "haiku");
  assert.equal(d.review.by, null);
});

test("cota apertada → fallback para Antigravity (repasse); revisão adiada", () => {
  const tight = base({ quotas: { claude: { status: "ok", fiveHourPct: 80, weeklyPct: 30 }, antigravity: { status: "ok", fiveHourPct: 5, weeklyPct: 5 } } });
  const d = preview("corrige o bug no bar.js", tight);
  assert.equal(d.executor.provider, "antigravity");
  assert.equal(d.executor.mode, "handoff");
  assert.equal(d.review.pending, true);
});

test("sem margem em lugar nenhum → bloqueia trabalho de código", () => {
  const full = { status: "ok", fiveHourPct: 95, weeklyPct: 95 };
  const d = preview("corrige o bug no bar.js", base({ quotas: { claude: full, antigravity: full } }));
  assert.equal(d.blocked, true);
});

test("429 recente tira o free da vez", () => {
  const d = preview("como funciona essa função?", base({ cooldowns: { groq: 5000 } }));
  assert.equal(d.executor.model, "haiku");
});

test("pergunta sobre criar sistema não vira tarefa", () => {
  assert.equal(classify("como criar um sistema de login?").kind, "code_question");
  assert.deepEqual(
    [classify("você pode criar um sistema de login?").kind, classify("você pode criar um sistema de login?").size],
    ["code_work", "large"]
  );
});

test("pergunta que cita arquivo do projeto lê o projeto e pula os free", () => {
  const terms = new Set(["telegram", "hook-server", "state-store"]);
  const c = classify("como funciona o telegram?", { projectTerms: terms });
  assert.equal(c.kind, "code_question");
  assert.equal(c.needsProject, true);
  assert.equal(classify("como funciona o telegram?").kind, "quick_question"); // sem projeto: pergunta geral
  const { decide } = require("./policy");
  const d = decide(c, base());
  assert.equal(d.executor.model, "haiku");
  assert.equal(d.attempts[0].note, "precisa ler o projeto");
});

test("arquivos sigilosos", () => {
  const { isSensitive } = require("./sensitive");
  for (const p of [".env", "api/.env.local", "certs/server.pem", "id_rsa", "config/credentials.json", "app/client_secret.json", ".ssh/config", ".npmrc"]) {
    assert.ok(isSensitive(p), p);
  }
  for (const p of ["src/main.js", "src/router/sensitive.js", "README.md", "env.example.md", "src/environment.ts"]) {
    assert.ok(!isSensitive(p), p);
  }
});

test("mensagem de aprovação no Telegram tem botões e escapa HTML", async () => {
  const { TelegramNotifier } = require("../services/telegram");
  const t = new TelegramNotifier(() => ({ telegram: { enabled: true, botToken: "x", chatId: "1" } }));
  let sent;
  t.sendMessage = async (text, _a, _b, extra) => (sent = { text, extra });
  await t.sendApproval({ id: "abc", cwd: "C:\Projetos\demo", model: "sonnet", task: "corrige <b>", files: [{ status: "M", path: "a.js" }], review: "APROVADO", blockedFiles: [] });
  assert.match(sent.text, /corrige &lt;b&gt;/);
  assert.deepEqual(sent.extra.reply_markup.inline_keyboard[0].map((b) => b.callback_data), ["keep:abc", "discard:abc"]);
});

test("IAs novas do Pool: free entra em perguntas, paga entra em código só se marcada", () => {
  const providers = [
    { id: "groq", name: "Groq", apiKey: "" },
    { id: "cerebras-x", name: "Cerebras", tier: "FREE", apiKey: "k" },
    { id: "deepseek-y", name: "DeepSeek", tier: "PRO", apiKey: "k", api: "anthropic", model: "deepseek-chat", useForCode: true },
    { id: "gpt-z", name: "GPT", tier: "PRO", apiKey: "k", api: "openai", model: "gpt-x", useForCode: true },
  ];
  const ctx = base({ config: { customProviders: providers } });
  // pergunta: groq sem chave → cerebras (free nova)
  assert.equal(preview("como funciona essa função?", ctx).executor.provider, "cerebras-x");
  // código com Claude sem margem → DeepSeek (paga, formato Anthropic, marcada); GPT (OpenAI) não edita
  const tight = { ...ctx, quotas: { claude: { status: "ok", fiveHourPct: 95, weeklyPct: 30 }, antigravity: { status: "ok", fiveHourPct: 5, weeklyPct: 5 } } };
  const d = preview("corrige o bug no bar.js", tight);
  assert.equal(d.executor.provider, "deepseek-y");
  assert.equal(d.attempts.find((a) => a.provider === "gpt-z").note, "API OpenAI não edita código");
  assert.ok(!d.attempts.some((a) => a.provider === "cerebras-x"), "free nunca entra em código");
  // sem marcar "usar em código", a paga não entra
  const off = { ...tight, config: { customProviders: providers.map((p) => ({ ...p, useForCode: false })) } };
  assert.equal(preview("corrige o bug no bar.js", off).executor.provider, "antigravity");
});

test("uso: média, limite do provedor, aprendido no 429 e pulo quando acaba", () => {
  const { UsageTracker, parseRateHeaders } = require("./usage");
  const now = new Date(2026, 11, 4, 12).getTime();
  const u = new UsageTracker();
  u.record("groq", { tokens: 100 }, now);
  u.record("groq", { tokens: 300, rateLimit: parseRateHeaders(new Headers({ "x-ratelimit-limit-requests": "1000", "x-ratelimit-remaining-requests": "990" })) }, now);
  const g = u.summary("groq", null, now);
  assert.deepEqual([g.todayReq, g.avgTokens, g.limit, g.used, g.remaining, g.source], [2, 200, 1000, 10, 990, "provedor"]);

  u.record("gem", { tokens: 50 }, now);
  u.record("gem", { tokens: 50 }, now);
  u.hit("gem", 30_000, now); // 429 por minuto: não aprende
  assert.equal(u.summary("gem", null, now).limit, null);
  assert.equal(u.summary("gem", 20, now).remaining, 18); // limite digitado
  u.hit("gem", null, now); // 429 diário: aprende 2/dia
  const s = u.summary("gem", null, now);
  assert.deepEqual([s.limit, s.remaining, s.source], [2, 0, "estimado"]);
  assert.equal(u.summary("gem", null, now + 86_400_000).remaining, 2); // dia seguinte zera

  const ctx = base({ usage: { groq: s } });
  const d = preview("qual a capital da França?", ctx);
  assert.equal(d.attempts[0].ok, false);
  assert.match(d.attempts[0].note, /cota do dia acabou/);
  assert.equal(d.executor.model, "haiku");
});

test("calibração: tokens das transcrições ÷ % que subiu; reset de janela não conta", () => {
  const fs = require("node:fs");
  const os = require("node:os");
  const path = require("node:path");
  const { QuotaCalibrator } = require("./calibrate");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cal-"));
  const tf = path.join(dir, "proj", "s.jsonl");
  fs.mkdirSync(path.dirname(tf));
  const line = (id, inp) => JSON.stringify({ type: "assistant", message: { id, usage: { input_tokens: inp, output_tokens: 0, cache_read_input_tokens: 10000 } } }) + "\n";
  fs.writeFileSync(tf, line("old", 999999)); // histórico de antes do app: não entra
  const file = path.join(dir, "cal.json");
  const q = (p5, p7, r5 = 1000) => ({ status: "ok", fiveHourPct: p5, weeklyPct: p7, fiveHourResetsAt: r5, weeklyResetsAt: 9000 });

  let cal = new QuotaCalibrator({ file, projectsDir: dir });
  cal.onQuota(q(10, 50));
  fs.appendFileSync(tf, line("a", 19000) + line("a", 19000)); // mesma resposta em 2 linhas: conta 1x (19000 + 10% de 10000)
  cal.addTokens(10000); // roteador
  cal.onQuota(q(12, 50));
  assert.equal(cal.ratios().fiveHour, null); // só 2% visto: ainda pouco

  cal = new QuotaCalibrator({ file, projectsDir: dir }); // reinício: continua de onde parou
  fs.appendFileSync(tf, line("b", 29000));
  cal.onQuota(q(13, 51));
  const r = cal.ratios();
  assert.equal(r.fiveHour, Math.round((30000 + 30000) / 3));
  assert.equal(r.weekly, 60000);

  fs.appendFileSync(tf, line("c", 500000));
  cal.onQuota(q(2, 51, 1000 + 18000)); // janela de 5h resetou: amostra descartada
  assert.equal(cal.ratios().fiveHour, r.fiveHour);
  fs.rmSync(dir, { recursive: true, force: true });

  // semanal calibrada: 1% da semana custa mais tokens, então não bloqueia antes da hora
  const ctx = base({ quotas: { claude: { status: "ok", fiveHourPct: 10, weeklyPct: 88 } } });
  ctx.config = { ...ctx.config, router: { tokensPerPct: 20000 } };
  const big = "refatorar a arquitetura do projeto inteiro";
  assert.notEqual(preview(big, ctx).executor?.model, "opus"); // custo da semanal = do 5h → passa de 90%
  ctx.config.router.tokensPerPctWeekly = 200000;
  assert.equal(preview(big, ctx).executor.model, "opus");
});

test("estado sobrevive ao reinício: esperas do roteador e alerta de cota do Telegram", async () => {
  const fs = require("node:fs");
  const os = require("node:os");
  const path = require("node:path");
  const { RouterEngine } = require("./engine");
  const { TelegramNotifier } = require("../services/telegram");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "st-"));
  const cooldownFile = path.join(dir, "cd.json");
  const deps = { getQuotas: () => ({}), getConfig: () => ({}), cooldownFile };
  new RouterEngine(deps)._cool("groq", 60_000);
  assert.ok(new RouterEngine(deps).cooldowns.groq > Date.now());

  const tfile = path.join(dir, "tg.json");
  const cfg = () => ({ telegram: { enabled: true, notifyOnQuotaWarning: true, botToken: "x", chatId: "1", quotaWarningThreshold: 80 } });
  const quota = { fiveHourPct: 90, fiveHourResetsAt: Date.now() / 1000 + 3600, weeklyPct: 10 };
  let sent = 0;
  const mk = () => Object.assign(new TelegramNotifier(cfg, tfile), { sendMessage: async () => sent++ });
  await mk().checkQuotaWarning("claude", quota);
  await mk().checkQuotaWarning("claude", quota); // "reiniciou": não repete
  assert.equal(sent, 1);
  fs.rmSync(dir, { recursive: true, force: true });
});

test("porta local do pulse: exige JSON no POST e repassa aprovação", async () => {
  const { startHookServer } = require("../services/hook-server");
  const decisions = {};
  const api = {
    context: () => ({ quotas: { claude: null } }),
    tokens: (n) => ({ ok: true, n }),
    approvalCreate: async (p) => ((decisions[p.id] = null), { ok: true, telegram: false }),
    approvalGet: (id) => ({ decision: decisions[id] ?? null }),
    approvalDone: async (id, r) => ({ ok: true, id, action: r.action }),
  };
  const server = startHookServer(0, () => {}, () => {}, api);
  await new Promise((r) => server.once("listening", r));
  const base = `http://127.0.0.1:${server.address().port}`;
  const post = (url, body, type = "application/json") =>
    fetch(base + url, { method: "POST", headers: { "Content-Type": type }, body: JSON.stringify(body) });
  try {
    assert.equal((await post("/router/approval", { id: "a1", files: [] }, "text/plain")).status, 415); // site no navegador
    assert.deepEqual(await (await post("/router/approval", { id: "a1", files: [] })).json(), { ok: true, telegram: false });
    decisions.a1 = "discard";
    assert.deepEqual(await (await fetch(`${base}/router/approval/a1`)).json(), { decision: "discard" });
    assert.equal((await (await post("/router/approval/a1/done", { action: "discard", ok: true })).json()).action, "discard");
    assert.equal((await fetch(`${base}/router/approval/../../x`)).status, 404);
  } finally {
    server.close();
  }
});

test("aviso de 'parado no prompt' do Claude Code não vira pedido de aprovação", () => {
  const { StateStore } = require("../services/state-store");
  const store = new StateStore();
  let notified = 0;
  store.on("notify", () => notified++);
  store.handleHookEvent("claude", { session_id: "s1", hook_event_name: "Notification", notification_type: "idle_prompt", message: "Claude is waiting for your input" });
  store.handleHookEvent("claude", { session_id: "s2", hook_event_name: "Notification", message: "Claude needs your permission to use Bash" });
  const st = Object.fromEntries([...store.sessions.values()].map((s) => [s.sessionId, s.status]));
  assert.equal(st.s1, "idle");
  assert.equal(st.s2, "waiting");
  assert.equal(notified, 1);
});

test("telegram: /ia e /ask só com comando, e botões de pergunta cabem no limite do Telegram", async () => {
  const { TelegramNotifier } = require("../services/telegram");
  const cfg = { customProviders: [{ id: "groq", name: "Groq", apiKey: "k" }, { id: "x", name: "X" }] };
  const t = new TelegramNotifier(() => ({ telegram: {}, ...cfg }));
  assert.match(await t.handleCommand("/ia"), /groq/);
  assert.doesNotMatch(await t.handleCommand("/ia"), /, x/); // sem chave não aparece
  assert.match(await t.handleCommand("/ia nada"), /desconhecida/);
  await t.handleCommand("/ia groq");
  assert.equal(t.askProvider, "groq");
  t.askFree = async () => ({ text: "**oi** `x`", name: "Groq" });
  assert.match(await t.handleCommand("/ask@meubot teste"), /<b>oi<\/b> <code>x<\/code>/);
  assert.match(await t.handleCommand("/ask"), /Use: \/ask/);
  let sent;
  t.sendMessage = async (text, a, b, extra) => (sent = extra);
  await t.sendQuestion("abcdef0123", 0, { question: "Q?", options: [{ label: "A" }, { label: "B" }] }, 1);
  for (const row of sent.reply_markup.inline_keyboard) assert.ok(Buffer.byteLength(row[0].callback_data) <= 64);
});

test("uso das IAs free: resumo/ask do Telegram contam, e dois processos não se apagam", async () => {
  const fs = require("node:fs");
  const os = require("node:os");
  const path = require("node:path");
  const { UsageTracker } = require("./usage");
  const file = path.join(fs.mkdtempSync(path.join(os.tmpdir(), "usage-")), "u.json");
  const app = new UsageTracker(file);
  const pulse = new UsageTracker(file); // outro processo, com cópia própria na memória
  app.record("groq", { tokens: 100 });
  pulse.record("groq", { tokens: 50 });
  assert.equal(new UsageTracker(file).summary("groq").todayReq, 2);
  assert.equal(new UsageTracker(file).summary("groq").todayTokens, 150);

  const { TelegramNotifier } = require("../services/telegram");
  const t = new TelegramNotifier(() => ({ customProviders: [{ id: "groq", apiKey: "k", baseUrl: "http://x", model: "m" }] }), null, app);
  const realFetch = global.fetch;
  global.fetch = async () => ({
    ok: true,
    status: 200,
    headers: new Map(),
    json: async () => ({ choices: [{ message: { content: "oi" } }], usage: { prompt_tokens: 7, completion_tokens: 3 } }),
  });
  try {
    await t.askFree("oi");
  } finally {
    global.fetch = realFetch;
  }
  const s = new UsageTracker(file).summary("groq");
  assert.equal(s.todayReq, 3);
  assert.equal(s.todayTokens, 160);
});
