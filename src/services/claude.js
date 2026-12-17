const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { execFile } = require("node:child_process");

const CLAUDE_CREDS_PATH = path.join(os.homedir(), ".claude", ".credentials.json");
const CLAUDE_CACHE_PATH = path.join(os.homedir(), ".claude", ".ai-pulse-quota-cache.json");
const CLAUDE_USAGE_URL = "https://api.anthropic.com/api/oauth/usage";

// Fica FORA da função para manter o último valor válido entre as checagens
let lastValidClaudeQuota = loadCachedQuota();

function loadCachedQuota() {
  try {
    const raw = fs.readFileSync(CLAUDE_CACHE_PATH, "utf8");
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed.fiveHourPct === "number") {
      if (parsed.fetchedAt == null) parsed.fetchedAt = fs.statSync(CLAUDE_CACHE_PATH).mtimeMs / 1000; // cache sem carimbo
      return parsed;
    }
  } catch {
    // Sem cache salvo ainda
  }
  return null;
}

function saveCachedQuota(quota) {
  try {
    fs.writeFileSync(CLAUDE_CACHE_PATH, JSON.stringify(quota), "utf8");
  } catch {
    // Ignora erro de escrita de cache
  }
}

function readClaudeCreds() {
  try {
    const raw = fs.readFileSync(CLAUDE_CREDS_PATH, "utf8").replace(/^\uFEFF/, "");
    const json = JSON.parse(raw);
    const oauth = json.claudeAiOauth;
    if (!oauth || !oauth.accessToken) return null;
    return {
      accessToken: oauth.accessToken,
      expiresAt: oauth.expiresAt || null,
    };
  } catch {
    return null;
  }
}

function renewClaudeLogin() {
  return new Promise((resolve) => {
    execFile("claude.cmd", ["auth", "status"], { timeout: 12_000, windowsHide: true }, () => {
      resolve();
    });
  });
}

function parseWindow(obj) {
  if (!obj || typeof obj !== "object") return { pct: null, resetsAt: null };
  const util = Number(obj.utilization);
  const pct = Number.isFinite(util) ? Math.max(0, Math.min(100, Math.round(util * 10) / 10)) : null;
  const resetMs = obj.resets_at ? Date.parse(obj.resets_at) : NaN;
  const resetsAt = Number.isFinite(resetMs) ? Math.floor(resetMs / 1000) : null;
  return { pct, resetsAt };
}

// Mesmas regras do núcleo Rust (rust/core/src/claude.rs): 429 pausa e dobra a espera, cota velha some.
const STALE_MAX_SECS = 15 * 60;
const BACKOFF_MAX_SECS = 30 * 60;
let pauseUntil = 0; // segundos epoch
let fails = 0; // 429 seguidos

// Último valor bom marcado como velho; janela já resetada, ou dado com mais de 15 min, perde o percentual.
function staleOr(err, fallback) {
  if (!lastValidClaudeQuota) return fallback;
  const nowSec = Date.now() / 1000;
  const l = { ...lastValidClaudeQuota, stale: true, lastError: err };
  const tooOld = nowSec - (l.fetchedAt || 0) > STALE_MAX_SECS;
  for (const [pct, reset] of [["fiveHourPct", "fiveHourResetsAt"], ["weeklyPct", "weeklyResetsAt"]]) {
    if (tooOld || (l[reset] != null && l[reset] <= nowSec)) l[pct] = l[reset] = null;
  }
  return l;
}

async function fetchClaudeUsage(cfg, allowRenew = true) {
  if (pauseUntil > Date.now() / 1000) return staleOr("HTTP 429", { status: "error", error: "HTTP 429" });
  let creds = readClaudeCreds();
  if (!creds) {
    // credenciais podem estar sendo regravadas pelo `claude`: não apaga a cota conhecida
    return staleOr("Sem login", {
      fiveHourPct: null,
      weeklyPct: null,
      fiveHourResetsAt: null,
      weeklyResetsAt: null,
      status: "no_login",
      error: "Faça login rodando `claude` no terminal",
    });
  }
  const expiredFallback = { status: "expired", error: "Login do Claude expirado — abra `claude` no terminal" };

  const doRequest = async (token) => {
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 10_000);
    try {
      return await fetch(CLAUDE_USAGE_URL, {
        method: "GET",
        redirect: "error", // um 3xx não leva o token para outro lugar
        headers: {
          Authorization: `Bearer ${token}`,
          "anthropic-beta": "oauth-2025-04-20",
          "User-Agent": "ai-pulse-bar/1.0.0",
        },
        signal: ctrl.signal,
      });
    } finally {
      clearTimeout(timer);
    }
  };

  try {
    // token vencido: nem pergunta à API (só geraria 401); deixa o `claude` renovar se o usuário pediu
    if (creds.expiresAt && creds.expiresAt <= Date.now()) {
      if (allowRenew && cfg.claude?.keepLoginAlive) {
        await renewClaudeLogin();
        creds = readClaudeCreds() || creds;
      }
      if (creds.expiresAt && creds.expiresAt <= Date.now()) return staleOr("Login expirado", expiredFallback);
    }

    let resp = await doRequest(creds.accessToken);

    if ((resp.status === 401 || resp.status === 403) && allowRenew && cfg.claude?.keepLoginAlive) {
      await renewClaudeLogin();
      creds = readClaudeCreds();
      if (creds) {
        resp = await doRequest(creds.accessToken);
      }
    }

    if (resp.status === 429) {
      // Retry-After manda; sem ele, dobra a espera a cada 429 seguido (intervalo, 2x, 4x… até 30 min)
      const base = Math.max(60, Number(cfg.quotaIntervalSecs) || 120);
      const retry = Number(resp.headers.get("retry-after"));
      const wait = Number.isFinite(retry) && retry > 0 ? Math.min(3600, Math.max(30, retry)) : Math.min(BACKOFF_MAX_SECS, base * 2 ** fails);
      fails++;
      pauseUntil = Date.now() / 1000 + wait;
    }

    if (resp.status === 401 || resp.status === 403) return staleOr("Login expirado", expiredFallback);

    if (!resp.ok) return staleOr(`HTTP ${resp.status}`, { status: "error", error: `HTTP ${resp.status}` });

    const text = await resp.text();
    if (text.length > 1 << 20) return staleOr("Resposta grande demais", { status: "error", error: "Resposta grande demais" });
    fails = 0;
    const data = JSON.parse(text);
    const w5 = parseWindow(data.five_hour);
    const w7 = parseWindow(data.seven_day);

    if (w5.pct == null && w7.pct == null && lastValidClaudeQuota) {
      return staleOr("Resposta sem dados de cota", null);
    }
    // janela ausente na resposta: mantém o último valor enquanto a janela anterior não resetou
    const nowSec = Date.now() / 1000;
    const keep = (pct, key, resetKey) =>
      pct != null ? pct : lastValidClaudeQuota && lastValidClaudeQuota[resetKey] > nowSec ? lastValidClaudeQuota[key] : null;

    const okResult = {
      fiveHourPct: keep(w5.pct, "fiveHourPct", "fiveHourResetsAt"),
      weeklyPct: keep(w7.pct, "weeklyPct", "weeklyResetsAt"),
      fiveHourResetsAt: w5.resetsAt ?? (w5.pct == null ? lastValidClaudeQuota?.fiveHourResetsAt ?? null : null),
      weeklyResetsAt: w7.resetsAt ?? (w7.pct == null ? lastValidClaudeQuota?.weeklyResetsAt ?? null : null),
      status: "ok",
      error: null,
      // semanal por modelo e uso extra: só informativos (dica da barra)
      weeklyOpusPct: parseWindow(data.seven_day_opus).pct,
      weeklySonnetPct: parseWindow(data.seven_day_sonnet).pct,
      extraUsage: data.extra_usage?.is_enabled === true,
      stale: false,
      lastError: null,
      fetchedAt: nowSec,
    };

    lastValidClaudeQuota = okResult;
    saveCachedQuota(okResult);
    return okResult;
  } catch (err) {
    const msg = err.name === "AbortError" ? "Timeout ao consultar Claude" : String(err.message || err);
    return staleOr(msg, { status: "error", error: msg });
  }
}

module.exports = { fetchClaudeUsage, readClaudeCreds, getLastClaudeQuota: () => lastValidClaudeQuota };