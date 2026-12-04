const tabs = document.querySelectorAll(".tab");
const sections = {
  pool: document.getElementById("tab-pool"),
  live: document.getElementById("tab-live"),
  router: document.getElementById("tab-router"),
  settings: document.getElementById("tab-settings"),
};

function switchTab(name) {
  const target = sections[name] ? name : "pool";
  tabs.forEach((t) => t.classList.toggle("active", t.dataset.tab === target));
  Object.entries(sections).forEach(([k, el]) => {
    el.classList.toggle("active", k === target);
  });
}

tabs.forEach((t) => t.addEventListener("click", () => switchTab(t.dataset.tab)));
window.pulseApi.onSwitchTab((tab) => switchTab(tab));

const STATUS_LABELS = {
  idle: "Livre",
  working: "Rodando",
  waiting: "Aprovar?",
  done: "Terminou!",
  error: "Erro",
};

function formatTokensCompact(n) {
  const num = Number(n) || 0;
  if (num >= 1_000_000) return `${(num / 1_000_000).toFixed(1)}M`;
  if (num >= 1_000) return `${Math.round(num / 1_000)}k`;
  return `${num}`;
}

function formatReset(unixSecs) {
  if (!unixSecs) return "";
  const diff = Math.max(0, unixSecs - Math.floor(Date.now() / 1000));
  const d = Math.floor(diff / 86400);
  const h = Math.floor((diff % 86400) / 3600);
  const m = Math.floor((diff % 3600) / 60);
  if (d > 0) return `reseta ${d}d ${h}h`;
  if (h > 0) return `reseta ${h}h ${m}m`;
  return `reseta ${m}m`;
}

function formatTime(ms) {
  return new Date(ms).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

let latestConfig = null;
let formHydrated = false;

function hydrateSettings(config) {
  if (!config) return;
  latestConfig = config;
  document.getElementById("chkEnterprise").checked = Boolean(config.antigravity?.enterpriseUnlimited);
  document.getElementById("chkAutoStart").checked = Boolean(config.startWithWindows);

  if (!formHydrated) {
    const tg = config.telegram || {};
    document.getElementById("chkTgEnabled").checked = Boolean(tg.enabled);
    document.getElementById("inpBotToken").value = tg.botToken || "";
    document.getElementById("inpChatId").value = tg.chatId || "";
    document.getElementById("chkNotifyDone").checked = tg.notifyOnDone !== false;
    document.getElementById("chkNotifyWait").checked = tg.notifyOnWaiting !== false;
    document.getElementById("chkNotifyQuota").checked = tg.notifyOnQuotaWarning !== false;
    formHydrated = true;
  }
}

const LIMIT_SOURCE = { provedor: "", manual: " (seu limite)", estimado: " (estimado)" };

function buildPoolItems(snapshot, config, usage = {}) {
  const ent = Boolean(config?.antigravity?.enterpriseUnlimited);
  const aq = snapshot.antigravity?.quota || {};
  const cq = snapshot.claude?.quota || {};

  const items = [
    {
      id: "antigravity",
      name: "Antigravity",
      tier: ent ? "ENT" : "PRO",
      color: "#38bdf8",
      status: snapshot.antigravity?.status || "idle",
      q1Label: ent ? `5h ∞ (${formatTokensCompact(aq.fiveHourTokens)})` : `5h ${Math.round(aq.fiveHourPct ?? 0)}%`,
      q1Pct: ent ? 100 : aq.fiveHourPct ?? 0,
      q2Label: ent ? `sem ∞ (${formatTokensCompact(aq.weeklyTokens)})` : `sem ${Math.round(aq.weeklyPct ?? 0)}%`,
      q2Pct: ent ? 100 : aq.weeklyPct ?? 0,
      sub: ent ? "Gemini Enterprise" : formatReset(aq.fiveHourResetsAt),
      removable: false,
    },
    {
      id: "claude",
      name: "Claude Code",
      tier: "PRO",
      color: "#fb923c",
      status: snapshot.claude?.status || "idle",
      q1Label: cq.fiveHourPct != null ? `5h ${Math.round(cq.fiveHourPct)}%` : "5h --",
      q1Pct: cq.fiveHourPct ?? 0,
      q2Label: cq.weeklyPct != null ? `sem ${Math.round(cq.weeklyPct)}%` : "sem --",
      q2Pct: cq.weeklyPct ?? 0,
      sub: cq.fiveHourPct != null ? formatReset(cq.fiveHourResetsAt) : cq.error || "Sem login ativo",
      removable: false,
    },
  ];

  for (const c of config?.customProviders || []) {
    const prov = snapshot.providers?.[c.id];
    const dynQ = prov?.quota;
    const p1 = Math.round(dynQ?.fiveHourPct ?? c.primaryPct ?? 0);
    const p2 = Math.round(dynQ?.weeklyPct ?? c.secondaryPct ?? 0);
    const hasKey = Boolean(String(c.apiKey || "").trim());
    const u = hasKey ? usage[c.id] : null;
    const codeTag = c.useForCode && (c.tier || "FREE") !== "FREE" && c.api === "anthropic" ? " · código" : "";
    const left = !u ? "roteador" : u.limit != null ? `resta ${u.remaining}${LIMIT_SOURCE[u.source] || ""}` : "limite ?";
    const routerSub = `🔑 ${left}${codeTag}`;
    items.push({
      id: c.id,
      name: c.name,
      tier: c.tier || "FREE",
      color: c.color || "#34d399",
      status: prov?.status || "idle",
      // com chave: uso real contado pelo roteador; sem chave: barras visuais manuais de antes
      q1Label: u ? (u.limit != null ? `hoje ${u.used}/${u.limit}` : `hoje ${u.todayReq} req`) : `${c.primaryLabel || "5h"} ${p1}%`,
      q1Pct: u ? (u.limit ? (u.used / u.limit) * 100 : 0) : p1,
      q2Label: u ? (u.avgTokens != null ? `~${formatTokensCompact(u.avgTokens)} tok/req` : "média --") : `${c.secondaryLabel || "dia"} ${p2}%`,
      q2Pct: u ? 0 : p2,
      sub:
        prov?.status === "working"
          ? prov.headline
          : hasKey
          ? routerSub
          : "sem chave (só visual)",
      removable: true,
    });
  }

  return items;
}

function render(data) {
  if (!data || !data.snapshot) return;
  const { snapshot, config, hooks, usage } = data;
  hydrateSettings(config);

  // --- Tab 1: Pool Grid ---
  const activeId = snapshot.activeProvider || "antigravity";
  const poolItems = buildPoolItems(snapshot, config, usage);
  const gridEl = document.getElementById("poolGrid");

  gridEl.innerHTML = poolItems
    .map((item) => {
      const isSelected = item.id === activeId;
      const borderCol = isSelected ? item.color : "rgba(148,163,184,0.14)";
      const dot = isSelected ? "● " : "";
      const delBtn = item.removable
        ? `<span style="white-space:nowrap"><button class="del-ai-btn" data-edit="${item.id}" title="Editar / chave de API">✎</button><button class="del-ai-btn" data-del="${item.id}" title="Remover do Pool">✕</button></span>`
        : "";
      return `
        <div class="ai-card ${isSelected ? "active-card" : ""}" data-select="${item.id}" style="border-color:${borderCol}">
          <div class="ai-head">
            <span class="ai-title" style="color:${item.color}">${dot}${item.name}</span>
            <span class="tier-badge tier-${item.tier}">${item.tier}</span>
          </div>
          <div class="ai-quotas-line">
            <span>${item.q1Label}</span>
            <span>${item.q2Label}</span>
          </div>
          <div class="ai-bars-grid">
            <div class="mini-bar-bg"><div class="mini-bar-fg" style="width:${Math.min(100, item.q1Pct)}%;background:${item.color}"></div></div>
            <div class="mini-bar-bg"><div class="mini-bar-fg" style="width:${Math.min(100, item.q2Pct)}%;background:${item.color};opacity:.72"></div></div>
          </div>
          <div class="ai-subline">
            <span>${item.sub}</span>
            ${delBtn}
          </div>
        </div>
      `;
    })
    .join("");

  // --- Tab 2: Live ---
  const allSessions = snapshot.allSessions || [];
  const sessEl = document.getElementById("sessionsList");
  if (allSessions.length === 0) {
    sessEl.innerHTML = `<div class="empty-msg">Nenhuma sessão ativa agora. Clique em <b>⚡ Demo</b> acima para ver a barra trocando entre IAs!</div>`;
  } else {
    sessEl.innerHTML = allSessions
      .slice(0, 8)
      .map((s) => {
        const sub = s.subagents > 0 ? ` · ${s.subagents} subagentes` : "";
        const model = s.model ? ` · ${s.model}` : "";
        const prompt = s.lastPrompt ? `<div class="session-prompt">"${s.lastPrompt.replace(/</g, "&lt;")}"</div>` : "";
        return `
          <div class="session-item">
            <div class="session-top">
              <span>[${s.provider.toUpperCase()}] ${s.project || "Workspace"}</span>
              <span class="status-pill ${s.status}">${STATUS_LABELS[s.status] || s.status}</span>
            </div>
            <div class="session-sub">${s.action || "Pronto"}${sub}${model}</div>
            ${prompt}
          </div>`;
      })
      .join("");
  }

  const evEl = document.getElementById("eventsList");
  if (!snapshot.events || snapshot.events.length === 0) {
    evEl.innerHTML = `<div class="empty-msg">Sem eventos recentes ainda.</div>`;
  } else {
    evEl.innerHTML = snapshot.events
      .slice(0, 8)
      .map((ev) => `
        <div class="event-item">
          <span><b>[${ev.provider.toUpperCase()}]</b> ${ev.title.replace(/</g, "&lt;")}</span>
          <span class="event-time">${formatTime(ev.ts)}</span>
        </div>`)
      .join("");
  }

  // --- Hooks status ---
  const hb = document.getElementById("hooksStatusBadge");
  if (hooks?.antigravity && hooks?.claude) {
    hb.className = "status-pill done";
    hb.textContent = "AGY + Claude Ativos";
  } else {
    hb.className = "status-pill waiting";
    hb.textContent = "Parcial";
  }
}

// Pool Card click (select active AI or delete custom AI)
document.getElementById("poolGrid").addEventListener("click", async (e) => {
  const editBtn = e.target.closest("[data-edit]");
  if (editBtn) {
    e.stopPropagation();
    openAiForm((latestConfig?.customProviders || []).find((p) => p.id === editBtn.dataset.edit));
    return;
  }
  const delBtn = e.target.closest("[data-del]");
  if (delBtn) {
    e.stopPropagation();
    const id = delBtn.dataset.del;
    const next = (latestConfig?.customProviders || []).filter((p) => p.id !== id);
    await window.pulseApi.saveConfig({ customProviders: next });
    return;
  }
  const card = e.target.closest("[data-select]");
  if (card) {
    await window.pulseApi.selectActiveProvider(card.dataset.select);
  }
});

// Add / Edit AI Form
const addForm = document.getElementById("addAiForm");
const $f = (id) => document.getElementById(id);
const btnSaveNewAi = $f("btnSaveNewAi");
let editingId = null;

// "Usar em código" só vale para IA paga com API no formato Anthropic
function syncCodeOption() {
  const allowed = $f("newAiTier").value !== "FREE" && $f("newAiApi").value === "anthropic";
  $f("newAiUseCode").disabled = !allowed;
  if (!allowed) $f("newAiUseCode").checked = false;
  $f("newAiUseCodeLbl").textContent = allowed
    ? "Usar em trabalho de código"
    : "Usar em código (só IA paga + formato Anthropic)";
}
$f("newAiTier").addEventListener("change", syncCodeOption);
$f("newAiApi").addEventListener("change", syncCodeOption);

function openAiForm(entry = null) {
  editingId = entry?.id || null;
  $f("newAiName").value = entry?.name || "";
  $f("newAiShort").value = entry?.short || "";
  $f("newAiTier").value = entry?.tier || "FREE";
  $f("newAiL1").value = entry?.primaryLabel || "5h";
  $f("newAiL2").value = entry?.secondaryLabel || "dia";
  $f("newAiColor").value = entry?.color || "#2dd4bf";
  $f("newAiApi").value = entry?.api || "openai";
  $f("newAiModel").value = entry?.model || "";
  $f("newAiUrl").value = entry?.baseUrl || "";
  $f("newAiKey").value = entry?.apiKey || "";
  $f("newAiDailyLimit").value = entry?.dailyLimit || "";
  $f("newAiUseQ").checked = entry?.useForQuestions !== false;
  $f("newAiUseCode").checked = Boolean(entry?.useForCode);
  $f("testAiFeedback").textContent = "";
  btnSaveNewAi.textContent = editingId ? "Salvar alterações" : "Salvar no Pool";
  syncCodeOption();
  addForm.classList.remove("hidden");
}

function readAiForm() {
  const name = $f("newAiName").value.trim();
  const rawShort = $f("newAiShort").value.trim();
  return {
    name,
    short: (rawShort || name.slice(0, 6)).toUpperCase(),
    tier: $f("newAiTier").value,
    primaryLabel: $f("newAiL1").value,
    secondaryLabel: $f("newAiL2").value,
    color: $f("newAiColor").value || "#2dd4bf",
    api: $f("newAiApi").value,
    model: $f("newAiModel").value.trim(),
    baseUrl: $f("newAiUrl").value.trim(),
    apiKey: $f("newAiKey").value.trim(),
    dailyLimit: Number($f("newAiDailyLimit").value) || null,
    useForQuestions: $f("newAiUseQ").checked,
    useForCode: $f("newAiUseCode").checked,
  };
}

$f("btnToggleAdd").addEventListener("click", () => {
  if (addForm.classList.contains("hidden")) openAiForm();
  else addForm.classList.add("hidden");
});
$f("btnCancelAdd").addEventListener("click", () => {
  addForm.classList.add("hidden");
});

$f("btnTestAi").addEventListener("click", async () => {
  const fb = $f("testAiFeedback");
  const form = readAiForm();
  // presets (groq, gemini-free...) têm URL/modelo padrão no app
  const p = { ...(latestConfig?.customProviders || []).find((x) => x.id === editingId), ...form, id: editingId || "teste" };
  if (!p.baseUrl) delete p.baseUrl;
  if (!p.model) delete p.model;
  if (!p.apiKey) {
    fb.className = "feedback err";
    fb.textContent = "Coloque a chave de API.";
    return;
  }
  fb.className = "feedback";
  fb.textContent = "Testando…";
  const r = await window.pulseApi.testProvider(p);
  fb.className = `feedback ${r.ok ? "ok" : "err"}`;
  fb.textContent = r.ok ? `Funcionou (${(r.ms / 1000).toFixed(1)}s): "${r.text}"` : `Falhou: ${r.error}`;
});

btnSaveNewAi.addEventListener("click", async () => {
  const form = readAiForm();
  if (!form.name) return;
  const list = latestConfig?.customProviders || [];
  let next;
  if (editingId) {
    next = list.map((p) => (p.id === editingId ? { ...p, ...form } : p));
  } else {
    const id = form.name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") + "-" + Date.now().toString(36).slice(-3);
    next = [...list, { id, primaryPct: 0, secondaryPct: 0, ...form }];
  }
  await window.pulseApi.saveConfig({ customProviders: next });
  addForm.classList.add("hidden");
  editingId = null;
});

// Header & Settings controls
document.getElementById("btnClose").addEventListener("click", () => window.pulseApi.closePanel());
document.getElementById("btnRefresh").addEventListener("click", () => window.pulseApi.refreshQuotas());
document.getElementById("btnSim").addEventListener("click", () => window.pulseApi.simulateDemo());
document.getElementById("btnQuit").addEventListener("click", () => window.pulseApi.quitApp());
document.getElementById("btnResetPos").addEventListener("click", () => window.pulseApi.resetBarPosition());

document.getElementById("chkEnterprise").addEventListener("change", (e) => {
  window.pulseApi.saveConfig({ antigravity: { enterpriseUnlimited: e.target.checked } });
});
document.getElementById("chkAutoStart").addEventListener("change", (e) => {
  window.pulseApi.saveConfig({ startWithWindows: e.target.checked });
});

const fbEl = document.getElementById("tgFeedback");
function showFeedback(msg, isErr = false) {
  fbEl.textContent = msg;
  fbEl.className = `feedback ${isErr ? "err" : "ok"}`;
}

function collectTelegramForm() {
  return {
    enabled: document.getElementById("chkTgEnabled").checked,
    botToken: document.getElementById("inpBotToken").value.trim(),
    chatId: document.getElementById("inpChatId").value.trim(),
    notifyOnDone: document.getElementById("chkNotifyDone").checked,
    notifyOnWaiting: document.getElementById("chkNotifyWait").checked,
    notifyOnQuotaWarning: document.getElementById("chkNotifyQuota").checked,
  };
}

document.getElementById("btnDetectChat").addEventListener("click", async () => {
  const token = document.getElementById("inpBotToken").value.trim();
  showFeedback("Procurando sua mensagem no bot...");
  const res = await window.pulseApi.detectTelegramChat(token);
  if (res.ok) {
    document.getElementById("inpChatId").value = res.chatId;
    document.getElementById("chkTgEnabled").checked = true;
    await window.pulseApi.saveConfig({ telegram: collectTelegramForm() });
    showFeedback(`Chat ID detectado (${res.name || res.chatId}) e salvo!`);
  } else {
    showFeedback(res.error || "Não foi possível detectar", true);
  }
});

document.getElementById("btnSaveTg").addEventListener("click", async () => {
  const tg = collectTelegramForm();
  if (tg.botToken && tg.chatId) tg.enabled = true;
  document.getElementById("chkTgEnabled").checked = tg.enabled;
  await window.pulseApi.saveConfig({ telegram: tg });
  showFeedback("Configurações do Telegram salvas!");
});

document.getElementById("btnTestTg").addEventListener("click", async () => {
  const tg = collectTelegramForm();
  showFeedback("Enviando mensagem de teste...");
  const res = await window.pulseApi.testTelegram(tg.botToken, tg.chatId);
  if (res.ok) {
    tg.enabled = true;
    document.getElementById("chkTgEnabled").checked = true;
    await window.pulseApi.saveConfig({ telegram: tg });
    showFeedback("Mensagem enviada! Confira seu celular 📱");
  } else {
    showFeedback(res.error || "Falha ao enviar teste", true);
  }
});

document.getElementById("btnInstallHooks").addEventListener("click", async () => {
  await window.pulseApi.installHooks();
  showFeedback("Hooks reinstalados com sucesso!");
});

// Router (fase 2: executa perguntas; código só simula)
const routerAnswer = document.getElementById("routerAnswer");
const routerCwd = document.getElementById("routerCwd");
const btnRouteRun = document.getElementById("btnRouteRun");
const routerInput = document.getElementById("routerInput");
const routerResult = document.getElementById("routerResult");
const esc = (s) => String(s ?? "").replace(/&/g, "&amp;").replace(/</g, "&lt;");
const KIND_TXT = { code_work: "Trabalho de código", code_question: "Pergunta de código", quick_question: "Pergunta rápida" };

async function runRoutePreview() {
  const text = routerInput.value.trim();
  if (!text) return null;
  let d;
  try {
    d = await window.pulseApi.routerPreview(text);
  } catch (err) {
    routerResult.innerHTML = `<div class="rr-reason err">Erro ao simular: ${esc(err.message || err)}</div>`;
    return null;
  }
  renderDecision(d);
  return d;
}

function renderDecision(d) {
  const size = d.kind === "code_work" ? ` · ${d.size === "large" ? "grande" : "pequena"}` : "";
  const exec = d.executor
    ? `${esc(d.executor.model)} <small>(${esc(d.executor.provider)}${d.executor.mode === "handoff" ? " · repasse manual" : ""}${d.executor.free ? " · free" : ""})</small>`
    : `<span class="err">nenhuma IA com margem</span>`;
  const review =
    d.review.by === "self"
      ? "o próprio executor, ao final"
      : d.review.by
      ? `${esc(d.review.by.model)} (só o diff)${d.review.pending ? " — <b>adiada</b>" : ""}`
      : "ninguém";
  const time = new Date().toLocaleTimeString("pt-BR");
  routerResult.innerHTML = `
    <div class="rr-input">“${esc(d.input.length > 90 ? d.input.slice(0, 90) + "…" : d.input)}” <small>${time}</small></div>
    <div class="rr-row"><span>Tipo</span><b>${KIND_TXT[d.kind]}${size}</b></div>
    <div class="rr-row"><span>Tokens est.</span><b>~${d.estTokens.toLocaleString("pt-BR")}</b></div>
    <div class="rr-row"><span>Executa</span><b>${exec}</b></div>
    <div class="rr-row"><span>Revisa</span><b>${review}</b></div>
    <div class="rr-reason">${esc(d.reason)}</div>
    <div class="rr-chain">${d.attempts.map((a) => `<span class="${a.ok ? "ok" : "no"}">${a.ok ? "✓" : "✕"} ${esc(a.model)} — ${esc(a.note)}</span>`).join("")}</div>
    <div class="rr-signals">Sinais: ${esc(d.signals.join(", ") || "nenhum")}</div>`;
  // reinicia a animação para ficar claro que simulou de novo, mesmo com resultado igual
  routerResult.classList.remove("flash");
  void routerResult.offsetWidth;
  routerResult.classList.add("flash");
}
function showAnswer(html, cls = "") {
  routerAnswer.className = `router-answer ${cls}`;
  routerAnswer.innerHTML = html;
}

async function runRouteExec() {
  if (btnRouteRun.disabled) return;
  const d = await runRoutePreview();
  if (!d) return;
  if (d.blocked) {
    showAnswer(esc(d.reason), "err");
    return;
  }
  const isCode = d.kind === "code_work";
  btnRouteRun.disabled = true;
  btnRouteRun.textContent = "Executando…";
  showAnswer(
    isCode
      ? `<b>${esc(d.executor.model)}</b> está editando o projeto… pode levar alguns minutos. Você recebe o resultado aqui e no Telegram.`
      : `Perguntando para <b>${esc(d.executor.model)}</b>…`,
    "muted"
  );
  try {
    const r = await window.pulseApi.routerRun(routerInput.value.trim());
    const fb = (r.fallbacks || []).map((f) => `<div class="ra-fallback">↪ ${esc(f.model)} falhou: ${esc(f.error)}</div>`).join("");
    if (r.kind === "code" || r.kind === "handoff") {
      renderCodeResult(r);
    } else if (r.code === "no_git") {
      showAnswer(`<div>${esc(r.error)}</div><button id="btnGitInit" class="btn secondary mt-8">Inicializar Git (sem commit)</button>`, "err");
      document.getElementById("btnGitInit").addEventListener("click", async () => {
        const g = await window.pulseApi.routerGitInit();
        showAnswer(g.ok ? "Git inicializado (nenhum commit feito). Clique em Executar de novo." : esc(g.error), g.ok ? "muted" : "err");
      });
    } else if (r.ok) {
      const secs = (r.durationMs / 1000).toFixed(1);
      const tok = r.usage ? ` · ${r.usage.input + r.usage.output} tokens` : "";
      showAnswer(`<div class="ra-meta">${esc(r.model)} · ${secs}s${tok}</div>${fb}<div class="ra-text">${esc(r.answer)}</div>`);
    } else {
      showAnswer(`${fb}<div>${esc(r.error || "Falhou")}</div>`, "err");
    }
  } catch (err) {
    showAnswer(esc(err.message || err), "err");
  } finally {
    btnRouteRun.disabled = false;
    btnRouteRun.textContent = "Executar";
  }
}

const FILE_ICON = { A: "＋", M: "✎", D: "✕" };

function renderCodeResult(r) {
  const meta = `<div class="ra-meta">${esc(r.model)}${r.durationMs ? ` · ${Math.round(r.durationMs / 1000)}s` : ""}</div>`;
  if (r.kind === "handoff") {
    showAnswer(`${meta}<div class="ra-text">${esc(r.answer)}</div>`, "muted");
    return;
  }
  const blocked = r.blockedFiles?.length
    ? `<div class="ra-fallback">🔒 Desfeito automaticamente (sigiloso): ${esc(r.blockedFiles.join(", "))}</div>`
    : "";
  if (!r.pending) {
    showAnswer(`${meta}${blocked}<div class="ra-text">${r.noChanges ? "<b>Nenhum arquivo foi alterado.</b>\n\n" : ""}${esc(r.answer || r.error)}</div>`, r.ok ? "" : "err");
    return;
  }
  const p = r.pending;
  const files = p.files.map((f) => `<div>${FILE_ICON[f.status] || f.status} ${esc(f.path)}</div>`).join("");
  showAnswer(`${meta}${blocked}
    <div class="ra-files">${files}</div>
    <div class="ra-review">${esc(p.review)}</div>
    <div class="ra-text">${esc(p.summary)}</div>
    <div class="inline-row mt-8 ra-actions">
      <button class="btn primary" data-decide="keep" data-id="${esc(p.id)}">✅ Manter</button>
      <button class="btn secondary" data-decide="discard" data-id="${esc(p.id)}">↩️ Descartar</button>
    </div>
    <div class="ra-meta">Nada foi commitado. Você também pode decidir pelo Telegram.</div>`);
}

routerAnswer.addEventListener("click", async (e) => {
  const btn = e.target.closest("[data-decide]");
  if (!btn) return;
  routerAnswer.querySelectorAll("[data-decide]").forEach((b) => (b.disabled = true));
  const res = await window.pulseApi.routerDecide(btn.dataset.decide, btn.dataset.id);
  if (!res.ok) routerAnswer.querySelectorAll("[data-decide]").forEach((b) => (b.disabled = false));
});

// decisão vinda do painel ou do Telegram: troca os botões pelo resultado
window.pulseApi.onRouterDecided((r) => {
  const actions = routerAnswer.querySelector(".ra-actions");
  if (!actions || !routerAnswer.querySelector(`[data-id="${r.id}"]`)) return;
  if (r.ok) {
    actions.outerHTML = `<div class="ra-decided">${r.action === "keep" ? "✅ Mantido no projeto (sem commit)" : "↩️ Descartado: arquivos restaurados"}</div>`;
  } else {
    // erro (ex.: arquivos mudaram depois): mantém os botões para decidir de outro jeito
    actions.insertAdjacentHTML("afterend", `<div class="ra-decided err">⚠️ ${esc(r.error)}</div>`);
  }
});

let cwdHydrated = false;
window.pulseApi.onState((data) => {
  if (!cwdHydrated && data?.config) {
    routerCwd.value = data.config.router?.cwd || "";
    cwdHydrated = true;
  }
});
routerCwd.addEventListener("change", () => {
  window.pulseApi.saveConfig({ router: { cwd: routerCwd.value.trim() } });
});

document.getElementById("btnRoute").addEventListener("click", runRoutePreview);
btnRouteRun.addEventListener("click", runRouteExec);
routerInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) runRouteExec();
});
window.pulseApi.getInitialState().then((data) => {
  routerCwd.value = data?.config?.router?.cwd || "";
  cwdHydrated = true;
});

window.pulseApi.onState(render);
window.pulseApi.getInitialState().then(render);

window.pulseApi.getVersion().then((v) => {
  document.getElementById("appVersion").textContent = `v${v}`;
});
