const hudEl = document.getElementById("hud");
const liveBtn = document.getElementById("liveBtn");
const poolBtn = document.getElementById("poolBtn");
const gearBtn = document.getElementById("gearBtn");

const hudTag = document.getElementById("hudTag");
const hudAction = document.getElementById("hudAction");
const qPrimaryText = document.getElementById("qPrimaryText");
const qPrimaryBar = document.getElementById("qPrimaryBar");
const qSecondaryText = document.getElementById("qSecondaryText");
const qSecondaryBar = document.getElementById("qSecondaryBar");
const poolCount = document.getElementById("poolCount");
const tgDot = document.getElementById("tgDot");
const scanline = document.getElementById("scanline");

const BUILTIN_META = {
  antigravity: { short: "AGY", color: "#38bdf8" },
  claude: { short: "CLAUDE", color: "#fb923c" },
};

function formatTokensCompact(n) {
  const num = Number(n) || 0;
  if (num >= 1_000_000) return `${(num / 1_000_000).toFixed(1)}M`;
  if (num >= 1_000) return `${Math.round(num / 1_000)}k`;
  return `${num}`;
}

function resolveProviderMeta(id, config) {
  if (BUILTIN_META[id]) return BUILTIN_META[id];
  const custom = (config?.customProviders || []).find((p) => p.id === id);
  if (custom) {
    return {
      short: custom.short || custom.name.slice(0, 6).toUpperCase(),
      color: custom.color || "#34d399",
      custom,
    };
  }
  return { short: String(id || "IA").slice(0, 6).toUpperCase(), color: "#a855f7" };
}

function setSeverity(el, pct) {
  el.classList.remove("warn", "crit");
  if (pct == null) return;
  if (pct >= 85) el.classList.add("crit");
  else if (pct >= 65) el.classList.add("warn");
}

function render(data) {
  if (!data || !data.snapshot) return;
  const { snapshot, config } = data;
  const customList = config?.customProviders || [];
  const totalPool = 2 + customList.length;
  poolCount.textContent = `▴${totalPool}`;

  const activeId = snapshot.activeProvider || "antigravity";
  const activeProv = snapshot.providers?.[activeId] || snapshot.antigravity;
  const meta = resolveProviderMeta(activeId, config);

  // Check if multiple AIs are working simultaneously
  const workingProviders = Object.values(snapshot.providers || {}).filter(
    (p) => p.status === "working" || p.status === "waiting"
  );
  const totalAgents = workingProviders.reduce((s, p) => s + (p.activeCount || 0), 0);

  let accent = meta.color;
  const st = activeProv?.status || "idle";
  if (st === "waiting") accent = "#fbbf24";
  else if (st === "done") accent = "#34d399";
  else if (st === "error") accent = "#f87171";

  document.documentElement.style.setProperty("--accent", accent);
  document.documentElement.style.setProperty(
    "--accent-border",
    st === "idle" ? "rgba(148,163,184,0.22)" : `${accent}66`
  );

  hudEl.classList.remove("state-idle", "state-working", "state-waiting", "state-done", "state-error");
  hudEl.classList.add(`state-${st}`);
  scanline.classList.toggle("hidden", st !== "working");

  // Tag + Headline
  if (st === "waiting") {
    hudTag.textContent = `[${meta.short}·⏳]`;
    hudAction.textContent = activeProv.headline || "Aprovar?";
  } else if (st === "working") {
    if (workingProviders.length > 1) {
      hudTag.textContent = `[${workingProviders.length}IAs·${totalAgents}⚡]`;
    } else {
      const badge = activeProv.activeCount > 0 ? `·${activeProv.activeCount}⚡` : "";
      hudTag.textContent = `[${meta.short}${badge}]`;
    }
    hudAction.textContent = activeProv.headline || "Trabalhando...";
  } else if (st === "done") {
    hudTag.textContent = `[${meta.short}·✓]`;
    hudAction.textContent = activeProv.headline || "Terminou!";
  } else if (st === "error") {
    hudTag.textContent = `[${meta.short}·!]`;
    hudAction.textContent = activeProv.headline || "Erro";
  } else {
    hudTag.textContent = `[${meta.short}]`;
    hudAction.textContent = "Livre";
  }

  // Dynamic 5h + Weekly/Daily Quota of the CURRENT Active AI!
  let stale = false;
  let staleWhy = "";
  let detailTip = "";
  if (activeId === "antigravity") {
    const ent = Boolean(config?.antigravity?.enterpriseUnlimited);
    const aq = snapshot.antigravity?.quota || {};
    if (ent) {
      qPrimaryText.textContent = "5h ∞";
      qSecondaryText.textContent = "sem ∞";
      qPrimaryText.classList.remove("warn", "crit");
      qSecondaryText.classList.remove("warn", "crit");
      qPrimaryBar.style.width = "100%";
      qSecondaryBar.style.width = "100%";
    } else {
      const p5 = aq.fiveHourPct ?? 0;
      const p7 = aq.weeklyPct ?? 0;
      qPrimaryText.textContent = `5h ${Math.round(p5)}%`;
      qSecondaryText.textContent = `sem ${Math.round(p7)}%`;
      setSeverity(qPrimaryText, p5);
      setSeverity(qSecondaryText, p7);
      qPrimaryBar.style.width = `${Math.min(100, Math.max(0, p5))}%`;
      qSecondaryBar.style.width = `${Math.min(100, Math.max(0, p7))}%`;
    }
  } else if (activeId === "claude") {
    const cq = snapshot.claude?.quota || {};
    // uma consulta que falha ou ainda não chegou não é notícia: só avisa quando o dado já tem mais de 5 min
    stale = cq.stale === true && Date.now() / 1000 - (cq.fetchedAt || 0) > 300;
    staleWhy = cq.lastError || "";
    detailTip = [
      cq.weeklyOpusPct != null ? `Opus na semana: ${Math.round(cq.weeklyOpusPct)}%` : "",
      cq.weeklySonnetPct != null ? `Sonnet na semana: ${Math.round(cq.weeklySonnetPct)}%` : "",
      cq.extraUsage ? "Uso extra ativado" : "",
    ].filter(Boolean).join("\n");
    if (cq.fiveHourPct != null) {
      const p5 = Math.round(cq.fiveHourPct);
      const p7 = cq.weeklyPct != null ? Math.round(cq.weeklyPct) : 0;
      qPrimaryText.textContent = `5h ${p5}%`;
      qSecondaryText.textContent = `sem ${p7}%`;
      setSeverity(qPrimaryText, p5);
      setSeverity(qSecondaryText, p7);
      qPrimaryBar.style.width = `${Math.min(100, Math.max(0, p5))}%`;
      qSecondaryBar.style.width = `${Math.min(100, Math.max(0, p7))}%`;
    } else {
      qPrimaryText.textContent = cq.status === "expired" ? "5h exp" : "5h --";
      qSecondaryText.textContent = "sem --";
      qPrimaryBar.style.width = "0%";
      qSecondaryBar.style.width = "0%";
    }
  } else {
    // Custom / Free AI from Pool
    const dynQ = activeProv?.quota;
    const c = meta.custom || {};
    const l1 = c.primaryLabel || "5h";
    const l2 = c.secondaryLabel || "dia";
    const p1 = Math.round(dynQ?.fiveHourPct ?? c.primaryPct ?? 0);
    const p2 = Math.round(dynQ?.weeklyPct ?? c.secondaryPct ?? 0);
    qPrimaryText.textContent = `${l1} ${p1}%`;
    qSecondaryText.textContent = `${l2} ${p2}%`;
    setSeverity(qPrimaryText, p1);
    setSeverity(qSecondaryText, p2);
    qPrimaryBar.style.width = `${Math.min(100, Math.max(0, p1))}%`;
    qSecondaryBar.style.width = `${Math.min(100, Math.max(0, p2))}%`;
  }

  poolBtn.classList.toggle("stale", stale);
  poolBtn.title = [
    stale ? `Cota desatualizada (${staleWhy || "sem resposta"})` : "",
    detailTip,
    "Clique para abrir o Pool de todas as IAs",
  ].filter(Boolean).join("\n");

  notifyQuota(snapshot.claude?.quota || {}, config);

  if (config?.telegram?.enabled && config?.telegram?.botToken && config?.telegram?.chatId) {
    tgDot.classList.remove("hidden");
  } else {
    tgDot.classList.add("hidden");
  }
}

liveBtn.addEventListener("click", () => window.pulseApi.togglePanel("live"));
poolBtn.addEventListener("click", () => window.pulseApi.togglePanel("pool"));
gearBtn.addEventListener("click", () => window.pulseApi.togglePanel("settings"));

window.pulseApi.onState(render);
window.pulseApi.getInitialState().then(render);
