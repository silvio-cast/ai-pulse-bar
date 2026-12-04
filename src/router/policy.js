// Decide quem executa e quem revisa, a partir da classificação, das cotas e da disponibilidade.
// Função pura: não faz I/O, para ser testável e portável (daemon / Rust no futuro).

const DEFAULT_ROUTER_CONFIG = {
  enabled: true,
  models: {
    claude: { large: "opus", medium: "sonnet", small: "haiku" },
    antigravity: { large: "Gemini Pro", medium: "Gemini Flash" },
  },
  ceilings: { fiveHour: 80, fiveHourLarge: 70, weekly: 90 },
  // ponto de partida; a calibração (calibrate.js) troca pelo valor medido quando tiver dados
  tokensPerPct: 20000,
  tokensPerPctWeekly: null,
  freeOrder: ["groq", "gemini-free", "openrouter"],
  freeMaxTokens: 6000,
};

const KIND_LABEL = {
  code_work: "trabalho de código",
  code_question: "pergunta de código",
  quick_question: "pergunta rápida",
};

function costPct(estTokens, perPct) {
  return Math.round((estTokens / Math.max(1, perPct)) * 10) / 10;
}

// Checa se uma cota paga aguenta a tarefa com margem.
function paidMargin(quota, estTokens, size, rc, { unlimited = false } = {}) {
  if (unlimited) return { ok: true, note: "ilimitado" };
  if (!quota || quota.status === "expired" || quota.status === "no_login") {
    return { ok: false, note: quota?.status === "expired" ? "login expirado" : "sem login" };
  }
  if (quota.fiveHourPct == null) return { ok: false, note: "cota desconhecida" };
  const cost = costPct(estTokens, rc.tokensPerPct);
  // sem calibração da semanal, usa o custo do 5h (superestima: 1% da semana custa bem mais tokens)
  const cost7 = rc.tokensPerPctWeekly ? costPct(estTokens, rc.tokensPerPctWeekly) : cost;
  const ceil5 = size === "large" ? rc.ceilings.fiveHourLarge : rc.ceilings.fiveHour;
  const p5 = quota.fiveHourPct + cost;
  const p7 = (quota.weeklyPct ?? 0) + cost7;
  if (p5 > ceil5) return { ok: false, note: `5h ${Math.round(quota.fiveHourPct)}% + ~${cost}% > ${ceil5}%` };
  if (p7 > rc.ceilings.weekly) {
    return { ok: false, note: `semanal ${Math.round(quota.weeklyPct)}% + ~${cost7}% > ${rc.ceilings.weekly}%` };
  }
  return { ok: true, note: `5h ${Math.round(quota.fiveHourPct)}% + ~${cost}%` };
}

function isFree(p) {
  return String(p.tier || "FREE").toUpperCase() === "FREE";
}

// IA do Pool: tem chave? o formato da API serve para essa tarefa? cabe no contexto? ainda tem cota hoje?
function customCheck(p, c, rc, u) {
  const anthropic = p.api === "anthropic";
  if (!String(p.apiKey || "").trim()) return { ok: false, note: "sem apiKey" };
  if (c.kind !== "code_work" && p.useForQuestions === false) return { ok: false, note: "desligada em perguntas" };
  if (anthropic && !p.model) return { ok: false, note: "falta o modelo" };
  if (c.kind === "code_work" && !anthropic) return { ok: false, note: "API OpenAI não edita código" };
  if (c.needsProject && !anthropic) return { ok: false, note: "precisa ler o projeto" };
  if (isFree(p) && !anthropic && c.estTokens > rc.freeMaxTokens) {
    return { ok: false, note: `contexto ~${c.estTokens} tokens > ${rc.freeMaxTokens}` };
  }
  if (u?.limit != null && u.remaining <= 0) return { ok: false, note: `cota do dia acabou (${u.used}/${u.limit})` };
  const left = u?.limit != null ? ` · resta ${u.remaining}/${u.limit}` : "";
  return { ok: true, note: (isFree(p) ? "free disponível" : left ? "paga" : "paga (cota não medida)") + left };
}

/**
 * @param c   resultado de classify()
 * @param ctx { quotas: {claude, antigravity}, config, cooldowns?: {id: untilMs}, now? }
 */
function decide(c, ctx) {
  const config = ctx.config || {};
  const rc = { ...DEFAULT_ROUTER_CONFIG, ...(config.router || {}) };
  rc.models = { ...DEFAULT_ROUTER_CONFIG.models, ...(rc.models || {}) };
  rc.ceilings = { ...DEFAULT_ROUTER_CONFIG.ceilings, ...(rc.ceilings || {}) };
  const quotas = ctx.quotas || {};
  const providers = config.customProviders || [];
  const cooldowns = ctx.cooldowns || {};
  const usage = ctx.usage || {};
  const now = ctx.now ?? Date.now();
  const agyUnlimited = Boolean(config.antigravity?.enterpriseUnlimited);

  const claude = (tier) => ({
    provider: "claude",
    model: rc.models.claude[tier],
    mode: "execute",
    check: () => paidMargin(quotas.claude, c.estTokens, c.size, rc),
  });
  const agy = (tier) => ({
    provider: "antigravity",
    model: rc.models.antigravity[tier],
    mode: "handoff", // sem modo headless: avisa com o prompt pronto
    check: () => paidMargin(quotas.antigravity, c.estTokens, c.size, rc, { unlimited: agyUnlimited }),
  });
  // IA cadastrada no Pool (free ou paga). api "anthropic" roda pelo Claude Code (lê/edita projeto);
  // api "openai" só conversa por texto.
  const custom = (p) => ({
    provider: p.id,
    model: p.model || p.name || p.id,
    mode: "execute",
    free: isFree(p),
    check: () => customCheck(p, c, rc, usage[p.id]),
  });
  // preset do freeOrder que o usuário removeu do Pool some da lista (não é opção)
  const freeById = (id) => {
    const p = providers.find((x) => x.id === id);
    return p ? custom(p) : null;
  };
  const withKey = (p) => Boolean(String(p.apiKey || "").trim());

  let chain;
  let review = { by: null, note: "sem revisão" };
  if (c.kind === "code_work") {
    // regra: trabalho de código nunca vai para modelo free; pagas novas só se marcadas "usar em código"
    const codeCustoms = providers.filter((p) => !isFree(p) && p.useForCode && withKey(p)).map(custom);
    if (c.size === "large") {
      chain = [claude("large"), ...codeCustoms, agy("large")];
      review = { by: "self", note: "o próprio modelo grande revisa ao final da execução" };
    } else {
      chain = [claude("medium"), ...codeCustoms, agy("medium")];
      const big = claude("large");
      const m = big.check();
      review = m.ok
        ? { by: { provider: "claude", model: big.model }, input: "diff", note: `Opus revisa só o diff (${m.note})` }
        : { by: { provider: "claude", model: big.model }, input: "diff", pending: true, note: `revisão adiada: ${m.note}` };
    }
  } else {
    // ordem: free (presets na ordem do config, depois as free novas com chave) → pagas novas marcadas → Haiku
    const extraFree = providers.filter((p) => isFree(p) && !rc.freeOrder.includes(p.id) && withKey(p)).map((p) => p.id);
    const paidQ = c.forceFree ? [] : providers.filter((p) => !isFree(p) && p.useForQuestions !== false && withKey(p)).map(custom);
    chain = [...[...rc.freeOrder, ...extraFree].map(freeById).filter(Boolean), ...paidQ, ...(c.forceFree ? [] : [claude("small")])];
  }

  const attempts = [];
  let executor = null;
  for (const cand of chain) {
    // free: espera por provedor (limite da conta); pago: por modelo
    const key = cand.free ? cand.provider : `${cand.provider}:${cand.model}`;
    const r = (cooldowns[key] || 0) > now ? { ok: false, note: "em espera após erro/limite" } : cand.check();
    attempts.push({ provider: cand.provider, model: cand.model, ok: r.ok, note: r.note });
    if (r.ok && !executor) executor = { provider: cand.provider, model: cand.model, mode: cand.mode, free: Boolean(cand.free), key };
  }

  const head = `${KIND_LABEL[c.kind]}${c.kind === "code_work" ? ` ${c.size === "large" ? "grande" : "pequena"}` : ""}`;
  let reason;
  if (!executor) {
    reason = c.forceFree && c.kind !== "code_work"
      ? `${head}: nenhuma IA free disponível (!free) — cadastre uma apiKey ou tire o !free`
      : `${head}: nenhuma IA com margem agora — aguardar o reset da cota`;
  } else {
    const skipped = attempts.filter((a) => !a.ok && attempts.indexOf(a) < attempts.findIndex((x) => x.ok));
    reason =
      `${head} → ${executor.model}` +
      (executor.mode === "handoff" ? " (repasse manual)" : "") +
      (skipped.length ? ` · pulou ${skipped.map((s) => `${s.model} (${s.note})`).join(", ")}` : "");
  }

  return {
    kind: c.kind,
    size: c.size,
    estTokens: c.estTokens,
    executor,
    review: c.kind === "code_work" ? review : { by: null, note: "sem revisão" },
    blocked: !executor,
    attempts,
    reason,
  };
}

module.exports = { decide, DEFAULT_ROUTER_CONFIG };
