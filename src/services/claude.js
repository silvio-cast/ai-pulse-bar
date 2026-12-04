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

async function fetchClaudeUsage(cfg, allowRenew = true) {
  let creds = readClaudeCreds();
  if (!creds) {
    // credenciais podem estar sendo regravadas pelo `claude`: não apaga a cota conhecida
    if (lastValidClaudeQuota) return { ...lastValidClaudeQuota, stale: true, lastError: "Sem login" };
    return {
      fiveHourPct: null,
      weeklyPct: null,
      fiveHourResetsAt: null,
      weeklyResetsAt: null,
      status: "no_login",
      error: "Faça login rodando `claude` no terminal",
    };
  }

  const doRequest = async (token) => {
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 10_000);
    try {
      const resp = await fetch(CLAUDE_USAGE_URL, {
        method: "GET",
        headers: {
          Authorization: `Bearer ${token}`,
          "anthropic-beta": "oauth-2025-04-20",
          "User-Agent": "ai-pulse-bar/1.0.0",
        },
        signal: ctrl.signal,
      });
      return resp;
    } finally {
      clearTimeout(timer);
    }
  };

  try {
    let resp = await doRequest(creds.accessToken);

    if ((resp.status === 401 || resp.status === 403) && allowRenew && cfg.claude?.keepLoginAlive) {
      await renewClaudeLogin();
      creds = readClaudeCreds();
      if (creds) {
        resp = await doRequest(creds.accessToken);
      }
    }

    if (resp.status === 401 || resp.status === 403) {
      return lastValidClaudeQuota
        ? { ...lastValidClaudeQuota, stale: true, lastError: "Login expirado" }
        : {
            status: "expired",
            error: "Login do Claude expirado — abra `claude` no terminal",
          };
    }

    if (!resp.ok) {
      return lastValidClaudeQuota
        ? { ...lastValidClaudeQuota, stale: true, lastError: `HTTP ${resp.status}` }
        : {
            status: "error",
            error: `HTTP ${resp.status}`,
          };
    }

    const data = await resp.json();
    const w5 = parseWindow(data.five_hour);
    const w7 = parseWindow(data.seven_day);

    if (w5.pct == null && w7.pct == null && lastValidClaudeQuota) {
      return { ...lastValidClaudeQuota, stale: true, lastError: "Resposta sem dados de cota" };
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
      stale: false,
      lastError: null,
    };

    lastValidClaudeQuota = okResult;
    saveCachedQuota(okResult);
    return okResult;
  } catch (err) {
    const msg = err.name === "AbortError" ? "Timeout ao consultar Claude" : String(err.message || err);
    return lastValidClaudeQuota
      ? { ...lastValidClaudeQuota, stale: true, lastError: msg }
      : {
          status: "error",
          error: msg,
        };
  }
}

module.exports = { fetchClaudeUsage, readClaudeCreds, getLastClaudeQuota: () => lastValidClaudeQuota };