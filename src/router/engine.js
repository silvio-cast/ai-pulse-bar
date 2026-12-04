// Executa o que a policy decidiu: perguntas (fase 2) e trabalho de código com diff + revisão + aprovação (fase 3).
// Não importa nada do Electron: recebe getQuotas/getConfig/emit/onApproval de fora.
const { classify } = require("./classify");
const { decide } = require("./policy");
const { runClaude, projectQuestionPrompt, anthropicEnv } = require("./providers/claude-cli");
const { runOpenAICompat } = require("./providers/openai-compat");
const git = require("./git");
const { isSensitive, claudeDenyRules } = require("./sensitive");
const { UsageTracker } = require("./usage");
const { weightedTokens } = require("./calibrate");
const { readJson, writeJson } = require("./json-file");
const fs = require("node:fs");
const path = require("node:path");

const SKIP_DIRS = new Set(["node_modules", ".git", "dist", "build", "out", ".next", "target", "coverage", ".venv", "venv", "__pycache__"]);
const TERMS_TTL_MS = 60_000;

// Nomes de arquivos/pastas do projeto (sem extensão), para reconhecer "telegram" ↔ telegram.js.
function scanProjectTerms(root, maxEntries = 3000) {
  const terms = new Set();
  const stack = [{ dir: root, depth: 0 }];
  let seen = 0;
  while (stack.length && seen < maxEntries) {
    const { dir, depth } = stack.pop();
    let entries;
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const e of entries) {
      if (++seen > maxEntries) break;
      if (e.name.startsWith(".")) continue;
      const base = e.name.replace(/\.[^.]+$/, "").toLowerCase();
      if (e.isDirectory()) {
        if (SKIP_DIRS.has(e.name)) continue;
        if (base.length >= 4) terms.add(base);
        if (depth < 5) stack.push({ dir: path.join(dir, e.name), depth: depth + 1 });
      } else if (base.length >= 4 && !/^(index|readme|license|package|package-lock|changelog)$/.test(base)) {
        terms.add(base);
      }
    }
  }
  return terms;
}

const COOLDOWN_MS = { rate_limit: 5 * 60_000, timeout: 60_000, default: 2 * 60_000 };
const MAX_ATTEMPTS = 4;
const CODE_TIMEOUT_MS = 30 * 60_000;
const REVIEW_TIMEOUT_MS = 5 * 60_000;
const REVIEW_MAX_CHARS = 60_000;

function codePrompt(size, cwd) {
  return (
    `Você é um engenheiro de software executando uma tarefa no projeto em ${cwd}. Regras obrigatórias: ` +
    "não faça commit nem mexa no git; não leia nem edite arquivos sigilosos (.env, chaves, certificados, credenciais); " +
    "faça a menor mudança que resolve a tarefa por completo, seguindo o estilo do projeto. " +
    "Ao terminar, responda em português do Brasil com a seção '## Resumo' (o que mudou e por quê, citando os arquivos)" +
    (size === "large"
      ? " e a seção '## Revisão': revise criticamente as suas próprias mudanças (bugs, casos de borda, o que ficou faltando)."
      : ".")
  );
}

const REVIEW_PROMPT =
  "Você revisa um diff feito por outro modelo. Responda em português do Brasil. Primeira linha: APROVADO ou RESSALVAS. " +
  "Depois, no máximo 5 itens curtos, cada um com o arquivo e o problema concreto (bug, caso de borda, segurança, algo que " +
  "a tarefa pedia e não foi feito). Sem elogios e sem repetir o diff.";

function reviewInput(task, df) {
  let patch = df.patch;
  if (patch.length > REVIEW_MAX_CHARS) patch = `${patch.slice(0, REVIEW_MAX_CHARS)}\n... (diff cortado para economizar tokens)`;
  return `Tarefa pedida:\n${task}\n\nArquivos alterados:\n${df.stat}\n\nDiff:\n${patch}`;
}

// O que vai para UI/Telegram (sem as fotos do git).
function publicView(p) {
  const { id, cwd, files, stat, summary, review, model, task, blockedFiles, createdAt } = p;
  return { id, cwd, files, stat, summary, review, model, task, blockedFiles, createdAt };
}

class RouterEngine {
  /**
   * @param {{ getQuotas: () => object, getConfig: () => object,
   *           emit?: (provider: string, payload: object) => void,
   *           onApproval?: (pending: object) => void, usageFile?: string, cooldownFile?: string,
   *           onClaudeTokens?: (n: number) => void, getCalibration?: () => {fiveHour, weekly} }} deps
   */
  constructor({
    getQuotas,
    getConfig,
    emit = () => {},
    onApproval = () => {},
    usageFile = null,
    cooldownFile = null,
    onClaudeTokens = () => {},
    getCalibration = () => ({}),
  }) {
    this.getQuotas = getQuotas;
    this.getConfig = getConfig;
    this.emit = emit;
    this.onApproval = onApproval;
    this.cooldownFile = cooldownFile;
    // esperas sobrevivem ao reinício: não volta a bater numa IA que acabou de dar limite
    this.cooldowns = readJson(cooldownFile, {});
    this.onClaudeTokens = onClaudeTokens;
    this.getCalibration = getCalibration;
    this.busy = false;
    this.pending = new Map(); // id → mudança esperando Manter/Descartar
    this.termsCache = { cwd: null, at: 0, terms: null };
    this.usage = new UsageTracker(usageFile);
  }

  // id da IA do Pool → uso de hoje, média e limite (para o painel e para a policy)
  usageSummaries() {
    const out = {};
    for (const p of this.getConfig().customProviders || []) out[p.id] = this.usage.summary(p.id, p.dailyLimit);
    return out;
  }

  _cool(key, ms) {
    const now = Date.now();
    this.cooldowns[key] = now + ms;
    for (const [k, until] of Object.entries(this.cooldowns)) if (until <= now) delete this.cooldowns[k];
    writeJson(this.cooldownFile, this.cooldowns);
  }

  // IA do Pool: contador de uso. Claude da assinatura: tokens vão para a calibração da cota.
  _recordUsage(ex, res) {
    if (!res?.usage) return;
    if (ex.provider === "claude") return this.onClaudeTokens(weightedTokens(res.usage.raw));
    this.usage.record(ex.provider, { tokens: (res.usage.input || 0) + (res.usage.output || 0), rateLimit: res.rateLimit });
  }

  _projectTerms() {
    const cwd = this.getConfig().router?.cwd || "";
    if (!cwd || !fs.existsSync(cwd)) return null;
    const cache = this.termsCache;
    if (cache.cwd !== cwd || Date.now() - cache.at > TERMS_TTL_MS) {
      this.termsCache = { cwd, at: Date.now(), terms: scanProjectTerms(cwd) };
    }
    return this.termsCache.terms;
  }

  _ctx(contextTokens = 0) {
    // custo da cota medido de verdade vence o valor fixo do config
    const cfg = this.getConfig();
    const cal = this.getCalibration() || {};
    const router = { ...(cfg.router || {}) };
    if (cal.fiveHour) router.tokensPerPct = cal.fiveHour;
    if (cal.weekly) router.tokensPerPctWeekly = cal.weekly;
    return { quotas: this.getQuotas(), config: { ...cfg, router }, cooldowns: this.cooldowns, usage: this.usageSummaries(), contextTokens };
  }

  preview(text, contextTokens = 0) {
    const c = classify(text, { contextTokens, projectTerms: this._projectTerms() });
    return { input: c.text, signals: c.signals, ...decide(c, this._ctx(contextTokens)) };
  }

  async run(text) {
    if (this.busy) return { ok: false, error: "Já tem uma tarefa do roteador rodando." };
    const c = classify(text, { projectTerms: this._projectTerms() });
    const first = decide(c, this._ctx());
    if (c.kind === "code_work") return this._runCode(c, first);

    this.busy = true;
    const fallbacks = [];
    const started = Date.now();
    const sessionId = `router-${started.toString(36)}`;
    const cwd = this.getConfig().router?.cwd || "";
    try {
      for (let i = 0; i < MAX_ATTEMPTS; i++) {
        const d = i === 0 ? first : decide(c, this._ctx());
        if (!d.executor) {
          return { ok: false, decision: d, fallbacks, error: d.reason };
        }
        const ex = d.executor;
        this.emit(ex.provider, {
          conversationId: sessionId,
          hookEventName: "UserPromptSubmit",
          prompt: c.text,
          cwd,
          modelName: ex.model,
          action: `Router: ${ex.model}`,
        });
        try {
          const res = await this._execute(ex, c, cwd);
          this._recordUsage(ex, res);
          this.emit(ex.provider, { conversationId: sessionId, hookEventName: "Stop", cwd });
          return {
            ok: true,
            answer: res.text,
            provider: ex.provider,
            model: res.model || ex.model,
            usage: res.usage,
            durationMs: Date.now() - started,
            decision: d,
            fallbacks,
          };
        } catch (err) {
          const code = err.code || "default";
          if (code === "rate_limit" && ex.provider !== "claude") this.usage.hit(ex.provider, err.retryAfterMs ?? null);
          this._cool(ex.key, err.retryAfterMs || COOLDOWN_MS[code] || COOLDOWN_MS.default);
          fallbacks.push({ provider: ex.provider, model: ex.model, error: String(err.message || err) });
          this.emit(ex.provider, { conversationId: sessionId, hookEventName: "Stop", cwd, error: String(err.message || err) });
        }
      }
      return { ok: false, fallbacks, error: "Todas as tentativas falharam." };
    } finally {
      this.busy = false;
    }
  }

  _customProvider(id) {
    return (this.getConfig().customProviders || []).find((p) => p.id === id) || null;
  }

  // Claude da assinatura ou IA do Pool com API Anthropic: roda pelo Claude Code (com env do provedor).
  _claudeTarget(ex) {
    if (ex.provider === "claude") return { model: ex.model, env: {} };
    const p = this._customProvider(ex.provider);
    if (p?.api === "anthropic") return { model: p.model, env: anthropicEnv(p) };
    return null;
  }

  async _execute(ex, c, cwd) {
    const target = this._claudeTarget(ex);
    if (target) {
      // pergunta de código pode ler (não editar) o projeto configurado
      const readProject = c.kind === "code_question" && Boolean(cwd);
      return runClaude({
        prompt: c.text,
        model: target.model,
        env: target.env,
        cwd,
        tools: readProject ? "Read,Glob,Grep" : "",
        disallowed: readProject ? claudeDenyRules() : [],
        ...(readProject ? { systemPrompt: projectQuestionPrompt(cwd) } : {}),
      });
    }
    const provider = this._customProvider(ex.provider);
    if (provider) return runOpenAICompat({ provider, prompt: c.text });
    throw Object.assign(new Error(`${ex.provider} não executa perguntas`), { code: "config" });
  }

  // Botão "Testar" do painel: uma pergunta mínima com os dados do formulário (ainda não salvos).
  async testProvider(p) {
    const started = Date.now();
    try {
      const prompt = "Responda apenas: ok";
      const res =
        p.api === "anthropic"
          ? await runClaude({ prompt, model: p.model, env: anthropicEnv(p), timeoutMs: 90_000 })
          : await runOpenAICompat({ provider: p, prompt, timeoutMs: 30_000 });
      return { ok: true, text: res.text.slice(0, 200), ms: Date.now() - started };
    } catch (err) {
      return { ok: false, error: String(err.message || err) };
    }
  }

  async _runCode(c, d) {
    const cwd = this.getConfig().router?.cwd || "";
    if (!d.executor) return { ok: false, decision: d, error: d.reason };
    if (d.executor.mode === "handoff") {
      return {
        ok: true,
        kind: "handoff",
        decision: d,
        model: d.executor.model,
        answer: `Claude sem margem de cota. Cole este pedido no Antigravity (${d.executor.model}):\n\n${c.text}`,
      };
    }
    if (!cwd || !fs.existsSync(cwd)) {
      return { ok: false, decision: d, error: "Defina a pasta do projeto antes de pedir trabalho de código." };
    }
    if (!(await git.isRepo(cwd))) {
      return {
        ok: false,
        decision: d,
        code: "no_git",
        error: "Essa pasta não usa Git. Inicialize o Git (sem commit) para o roteador mostrar o diff e poder desfazer.",
      };
    }
    if ([...this.pending.values()].some((p) => p.cwd === cwd)) {
      return { ok: false, decision: d, error: "Tem uma mudança desse projeto esperando Manter/Descartar. Decida antes de pedir outra." };
    }

    this.busy = true;
    const ex = d.executor;
    const started = Date.now();
    const sessionId = `router-${started.toString(36)}`;
    this.emit(ex.provider, {
      conversationId: sessionId,
      hookEventName: "UserPromptSubmit",
      prompt: c.text,
      cwd,
      modelName: ex.model,
      action: `Router: ${ex.model} editando`,
    });
    let failed = null;
    try {
      const t0 = await git.snapshot(cwd);
      let res;
      try {
        const target = this._claudeTarget(ex);
        if (!target) throw Object.assign(new Error(`${ex.model} não consegue editar código`), { code: "config" });
        res = await runClaude({
          prompt: c.text,
          model: target.model,
          env: target.env,
          cwd,
          tools: "Read,Glob,Grep,Edit,Write", // sem Bash: não roda comandos nem faz commit
          permissionMode: "acceptEdits",
          disallowed: claudeDenyRules(),
          systemPrompt: codePrompt(c.size, cwd),
          timeoutMs: CODE_TIMEOUT_MS,
        });
        this._recordUsage(ex, res);
      } catch (err) {
        failed = err;
        if (err.code === "rate_limit") this._cool(ex.key, COOLDOWN_MS.rate_limit);
        res = { text: `A execução falhou: ${err.message}`, usage: null };
      }

      let t1 = await git.snapshot(cwd);
      let df = await git.diff(cwd, t0, t1);
      // segunda barreira: qualquer arquivo sigiloso alterado volta ao original
      const sensitive = df.files.filter((f) => isSensitive(f.path));
      if (sensitive.length) {
        await git.restoreFiles(cwd, t0, sensitive);
        t1 = await git.snapshot(cwd);
        df = await git.diff(cwd, t0, t1);
      }
      const blockedFiles = sensitive.map((f) => f.path);

      const base = { kind: "code", decision: d, model: ex.model, usage: res.usage, blockedFiles };
      if (!df.files.length) {
        return { ...base, ok: !failed, noChanges: true, answer: res.text, durationMs: Date.now() - started };
      }

      let review;
      if (c.size === "large") {
        review = "Auto-revisão do executor: veja a seção Revisão no resumo.";
      } else if (d.review.pending) {
        review = `Revisão adiada: ${d.review.note}`;
      } else {
        try {
          const r = await runClaude({
            prompt: reviewInput(c.text, df),
            model: d.review.by.model,
            tools: "",
            systemPrompt: REVIEW_PROMPT,
            timeoutMs: REVIEW_TIMEOUT_MS,
          });
          this.onClaudeTokens(weightedTokens(r.usage.raw));
          review = `Revisão (${d.review.by.model}):\n${r.text}`;
        } catch (err) {
          review = `A revisão falhou: ${err.message}`;
        }
      }

      const p = {
        id: started.toString(36),
        cwd,
        t0,
        t1,
        files: df.files,
        stat: df.stat,
        summary: res.text,
        review,
        model: ex.model,
        task: c.text,
        blockedFiles,
        createdAt: Date.now(),
      };
      this.pending.set(p.id, p);
      try {
        this.onApproval(publicView(p));
      } catch {
        // aviso no Telegram é opcional: a aprovação continua pelo painel
      }
      return { ...base, ok: true, answer: res.text, pending: publicView(p), durationMs: Date.now() - started };
    } finally {
      this.emit(ex.provider, {
        conversationId: sessionId,
        hookEventName: "Stop",
        cwd,
        ...(failed ? { error: String(failed.message) } : {}),
      });
      this.busy = false;
    }
  }

  listPending() {
    return [...this.pending.values()].map(publicView);
  }

  // Manter: as mudanças ficam no projeto, sem commit.
  keep(id) {
    const p = this.pending.get(id);
    if (!p) return { ok: false, error: "Essa mudança já foi decidida." };
    this.pending.delete(id);
    return { ok: true, action: "keep", pending: publicView(p) };
  }

  // Descartar: volta os arquivos ao estado de antes da tarefa, só se ninguém mexeu depois.
  async discard(id) {
    const p = this.pending.get(id);
    if (!p) return { ok: false, error: "Essa mudança já foi decidida." };
    const now = await git.snapshot(p.cwd);
    if (now !== p.t1) {
      return { ok: false, error: "Os arquivos mudaram depois da tarefa. Descarte manualmente para não perder suas edições." };
    }
    this.pending.delete(id);
    await git.restoreFiles(p.cwd, p.t0, p.files);
    return { ok: true, action: "discard", pending: publicView(p) };
  }

  async initGit() {
    const cwd = this.getConfig().router?.cwd || "";
    if (!cwd || !fs.existsSync(cwd)) return { ok: false, error: "Pasta do projeto inválida." };
    await git.init(cwd);
    return { ok: true };
  }
}

module.exports = { RouterEngine };
