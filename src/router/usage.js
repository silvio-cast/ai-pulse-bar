// Uso por IA do Pool: requisições e tokens por dia, média por requisição e limite diário.
// Limite, em ordem de confiança: o que o provedor informa nos cabeçalhos (Groq) → o que o usuário digitou
// → o aprendido no último 429 "diário" (nº de requisições feitas no dia até bater no limite).
const fs = require("node:fs");

const KEEP_DAYS = 14;
// 429 com espera curta é limite por minuto, não diz nada sobre a cota do dia
const LEARN_MIN_RETRY_MS = 10 * 60_000;

// shortcut: dia local; Gemini zera à meia-noite do Pacífico e a Groq é janela móvel. Trocar se o estimado errar muito.
function dayKey(now = Date.now()) {
  const d = new Date(now);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

// Cabeçalhos x-ratelimit-* (Groq, OpenRouter e outros compatíveis com OpenAI)
function parseRateHeaders(headers) {
  const num = (k) => {
    const v = headers.get(k);
    return v != null && v !== "" && Number.isFinite(Number(v)) ? Number(v) : null;
  };
  const limitReq = num("x-ratelimit-limit-requests");
  const remainingReq = num("x-ratelimit-remaining-requests");
  if (limitReq == null || remainingReq == null) return null;
  return { limitReq, remainingReq, limitTok: num("x-ratelimit-limit-tokens"), remainingTok: num("x-ratelimit-remaining-tokens") };
}

class UsageTracker {
  constructor(file = null) {
    this.file = file;
    this.data = {};
    if (file) {
      try {
        this.data = JSON.parse(fs.readFileSync(file, "utf8")) || {};
      } catch {
        this.data = {};
      }
    }
  }

  _save() {
    if (!this.file) return;
    try {
      fs.writeFileSync(this.file, JSON.stringify(this.data));
    } catch (err) {
      console.error("[usage] não salvou:", err.message);
    }
  }

  _p(id) {
    return (this.data[id] ||= { days: {}, learnedLimit: null, rl: null });
  }

  record(id, { tokens = 0, rateLimit = null } = {}, now = Date.now()) {
    const p = this._p(id);
    const d = (p.days[dayKey(now)] ||= { req: 0, tokens: 0 });
    d.req += 1;
    d.tokens += tokens;
    if (rateLimit) p.rl = { ...rateLimit, at: now };
    const keys = Object.keys(p.days).sort();
    for (const k of keys.slice(0, Math.max(0, keys.length - KEEP_DAYS))) delete p.days[k];
    this._save();
  }

  // Bateu no limite (429): se não for limite por minuto, as requisições de hoje são a cota do dia.
  hit(id, retryAfterMs = null, now = Date.now()) {
    if (retryAfterMs != null && retryAfterMs < LEARN_MIN_RETRY_MS) return;
    const p = this._p(id);
    const req = p.days[dayKey(now)]?.req || 0;
    if (req > 0) {
      p.learnedLimit = req;
      this._save();
    }
  }

  summary(id, manualLimit = null, now = Date.now()) {
    const p = this.data[id] || { days: {} };
    const t = p.days[dayKey(now)] || { req: 0, tokens: 0 };
    const days = Object.values(p.days);
    const totReq = days.reduce((s, d) => s + d.req, 0);
    const totTok = days.reduce((s, d) => s + d.tokens, 0);
    const manual = Number(manualLimit) > 0 ? Number(manualLimit) : null;

    let limit = null;
    let used = t.req;
    let source = null;
    if (p.rl && dayKey(p.rl.at) === dayKey(now)) {
      limit = p.rl.limitReq;
      used = limit - p.rl.remainingReq; // inclui o que foi gasto fora do app com a mesma chave
      source = "provedor";
    } else if (manual) {
      limit = manual;
      source = "manual";
    } else if (p.learnedLimit) {
      limit = p.learnedLimit;
      source = "estimado";
    }
    return {
      todayReq: t.req,
      todayTokens: t.tokens,
      avgTokens: totReq ? Math.round(totTok / totReq) : null,
      avgReqPerDay: days.length ? Math.round(totReq / days.length) : 0,
      limit,
      used,
      remaining: limit != null ? Math.max(0, limit - used) : null,
      source,
    };
  }
}

module.exports = { UsageTracker, parseRateHeaders, dayKey };
