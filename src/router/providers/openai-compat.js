// Provedores free com API compatível com OpenAI (/chat/completions).
// shortcut: modelos padrão fixos; podem sair do ar — sobrescreva com `baseUrl`/`model` no customProviders do config.json
const { parseRateHeaders } = require("../usage");

const DEFAULTS = {
  groq: { baseUrl: "https://api.groq.com/openai/v1", model: "llama-3.3-70b-versatile" },
  "gemini-free": { baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai", model: "gemini-2.5-flash" },
  openrouter: { baseUrl: "https://openrouter.ai/api/v1", model: "meta-llama/llama-3.3-70b-instruct:free" },
};

const SYSTEM_PROMPT =
  "Você é um assistente técnico conciso. Responda em português do Brasil, direto ao ponto.";

async function runOpenAICompat({ provider, prompt, timeoutMs = 60_000 }) {
  const def = DEFAULTS[provider.id] || {};
  const baseUrl = String(provider.baseUrl || def.baseUrl || "").replace(/\/+$/, "");
  const model = provider.model || def.model;
  if (!baseUrl || !model) {
    throw Object.assign(new Error(`${provider.name || provider.id}: defina baseUrl e model no config`), { code: "config" });
  }

  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    const resp = await fetch(`${baseUrl}/chat/completions`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${provider.apiKey}` },
      body: JSON.stringify({
        model,
        messages: [
          { role: "system", content: SYSTEM_PROMPT },
          { role: "user", content: prompt },
        ],
      }),
      signal: ctrl.signal,
    });
    const json = await resp.json().catch(() => ({}));
    if (resp.status === 429) {
      const retry = Number(resp.headers.get("retry-after"));
      throw Object.assign(new Error("Limite do plano free (429)"), {
        code: "rate_limit",
        retryAfterMs: Number.isFinite(retry) && retry > 0 ? retry * 1000 : null,
      });
    }
    if (!resp.ok) {
      const msg = json?.error?.message || `HTTP ${resp.status}`;
      throw Object.assign(new Error(String(msg).slice(0, 300)), { code: "error" });
    }
    return {
      text: String(json.choices?.[0]?.message?.content || ""),
      model,
      usage: { input: json.usage?.prompt_tokens || 0, output: json.usage?.completion_tokens || 0 },
      rateLimit: parseRateHeaders(resp.headers),
    };
  } catch (err) {
    if (err.name === "AbortError") throw Object.assign(new Error("Timeout do provedor free"), { code: "timeout" });
    throw err;
  } finally {
    clearTimeout(timer);
  }
}

module.exports = { runOpenAICompat };
