const { app, BrowserWindow, Tray, Menu, ipcMain, screen, nativeImage } = require("electron");
const path = require("node:path");
const crypto = require("node:crypto");
const os = require("node:os");
const { loadConfig, saveConfig, APP_DATA_DIR } = require("./services/config");
const { StateStore } = require("./services/state-store");
const { scanAntigravity } = require("./services/antigravity");
const { fetchClaudeUsage, getLastClaudeQuota } = require("./services/claude");
const { startHookServer } = require("./services/hook-server");
const { TelegramNotifier } = require("./services/telegram");
const { QuotaCalibrator, UsageTracker, testProvider } = require("./router");
const {
  getHooksStatus,
  installAllHooks,
  uninstallAllHooks,
} = require("./services/hooks-installer");

// janela = tamanho exato da HUD, sem margem transparente (no Windows a margem aparecia branca)
const BAR_WIDTH = 316;
const BAR_HEIGHT = 34;
const PANEL_WIDTH = 420;
const PANEL_HEIGHT = 540;

// Prevent multiple instances
const gotLock = app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
}

let config = loadConfig();
const store = new StateStore();
// mostra a última cota conhecida já na abertura, em vez de "--" até o 1º fetch
if (getLastClaudeQuota()) store.updateQuota("claude", { ...getLastClaudeQuota(), stale: true });
const telegram = new TelegramNotifier(
  () => config,
  path.join(APP_DATA_DIR, "telegram-alerts.json"),
  new UsageTracker(path.join(APP_DATA_DIR, "router-usage.json"))
);
const calibrator = new QuotaCalibrator({
  file: path.join(APP_DATA_DIR, "quota-calibration.json"),
  projectsDir: path.join(os.homedir(), ".claude", "projects"),
});

let barWin = null;
let panelWin = null;
let tray = null;
let hookServer = null;
let quotaTimer = null;
let agScanTimer = null;
let tickTimer = null;
let topTimer = null;

function createTrayIcon() {
  const size = 16;
  const buf = Buffer.alloc(size * size * 4);
  const cx = 7.5;
  const cy = 7.5;
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const idx = (y * size + x) * 4;
      const dist = Math.hypot(x - cx, y - cy);
      if (dist <= 6.8) {
        const t = dist / 6.8;
        const r = Math.round(56 + t * 80);
        const g = Math.round(189 - t * 40);
        const b = 248;
        buf[idx] = b;
        buf[idx + 1] = g;
        buf[idx + 2] = r;
        buf[idx + 3] = dist > 5.8 ? Math.round((6.8 - dist) * 255) : 255;
      }
    }
  }
  return nativeImage.createFromBitmap(buf, { width: size, height: size });
}

function getDefaultBarBounds() {
  const primary = screen.getPrimaryDisplay();
  const full = primary.bounds;
  const work = primary.workArea;
  const taskbarHeight = Math.max(40, full.height - work.height);
  const y =
    work.height < full.height
      ? full.y + full.height - Math.round((taskbarHeight + BAR_HEIGHT) / 2)
      : full.y + full.height - BAR_HEIGHT - 4;
  const x = full.x + 8;
  return { x, y, width: BAR_WIDTH, height: BAR_HEIGHT };
}

function resolveBarBounds() {
  if (
    config.barPosition &&
    typeof config.barPosition.x === "number" &&
    typeof config.barPosition.y === "number"
  ) {
    return {
      x: config.barPosition.x,
      y: config.barPosition.y,
      width: BAR_WIDTH,
      height: BAR_HEIGHT,
    };
  }
  return getDefaultBarBounds();
}

function applyAutoStart(enabled) {
  if (!app.isPackaged) {
    app.setLoginItemSettings({
      openAtLogin: Boolean(enabled),
      path: process.execPath,
      args: [path.resolve(__dirname, "..")],
    });
  } else {
    app.setLoginItemSettings({ openAtLogin: Boolean(enabled) });
  }
}

function createBarWindow() {
  const bounds = resolveBarBounds();
  barWin = new BrowserWindow({
    ...bounds,
    show: false,
    frame: false,
    // transparent mantém a janela como popup: opaca, o Windows impõe altura mínima e a tira de cima da taskbar.
    // A HUD pinta 100% da janela de escuro, então não sobra área transparente para aparecer branca.
    transparent: true,
    thickFrame: false,
    backgroundColor: "#00000000",
    resizable: false,
    movable: false,
    maximizable: false,
    minimizable: false,
    fullscreenable: false,
    skipTaskbar: true,
    focusable: false,
    alwaysOnTop: true,
    hasShadow: false,
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });

  barWin.setAlwaysOnTop(true, "screen-saver");
  barWin.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: false });
  barWin.loadFile(path.join(__dirname, "renderer", "bar.html"));
  // só aparece depois do 1º paint transparente (evita flash/faixa branca no Windows)
  barWin.once("ready-to-show", () => barWin.showInactive());

  barWin.on("show", () => {
    if (barWin && !barWin.isDestroyed()) {
      barWin.setAlwaysOnTop(true, "screen-saver");
    }
  });
}

function createPanelWindow() {
  panelWin = new BrowserWindow({
    width: PANEL_WIDTH,
    height: PANEL_HEIGHT,
    show: false,
    frame: false,
    transparent: true,
    resizable: false,
    maximizable: false,
    minimizable: false,
    skipTaskbar: true,
    alwaysOnTop: true,
    hasShadow: true,
    webPreferences: {
      preload: path.join(__dirname, "preload.js"),
      contextIsolation: true,
      nodeIntegration: false,
    },
  });

  panelWin.setAlwaysOnTop(true, "pop-up-menu");
  panelWin.loadFile(path.join(__dirname, "renderer", "panel.html"));

  panelWin.on("blur", () => {
    if (panelWin && panelWin.isVisible()) {
      panelWin.hide();
      panelHiddenAt = Date.now();
    }
  });
}

let currentTab = "live";
let panelHiddenAt = 0;

function togglePanel(tab = null) {
  if (!panelWin || panelWin.isDestroyed()) createPanelWindow();

  if (panelWin.isVisible() && (!tab || tab === currentTab)) {
    panelWin.hide();
    return { open: false };
  }
  // o clique que causou o blur (e já fechou o painel) não deve reabri-lo
  if (!panelWin.isVisible() && Date.now() - panelHiddenAt < 350) return { open: false };
  if (tab) currentTab = tab;

  const barBounds = barWin ? barWin.getBounds() : getDefaultBarBounds();
  const display = screen.getDisplayNearestPoint({ x: barBounds.x, y: barBounds.y });
  const work = display.workArea;

  let x = barBounds.x;
  let y = barBounds.y - PANEL_HEIGHT - 8;
  if (y < work.y + 8) {
    y = barBounds.y + barBounds.height + 8;
  }
  if (x + PANEL_WIDTH > work.x + work.width - 8) {
    x = work.x + work.width - PANEL_WIDTH - 8;
  }
  if (x < work.x + 8) x = work.x + 8;

  panelWin.setBounds({ x, y, width: PANEL_WIDTH, height: PANEL_HEIGHT });
  if (tab) {
    panelWin.webContents.send("panel:switch-tab", tab);
  }
  panelWin.show();
  panelWin.focus();
  return { open: true };
}

// O roteador roda no terminal (bin/pulse.js). O app só lê o uso que ele grava e repassa a aprovação pelo Telegram.
function usageSummaries() {
  const usage = new UsageTracker(path.join(APP_DATA_DIR, "router-usage.json"));
  const out = {};
  for (const p of config.customProviders || []) out[p.id] = usage.summary(p.id, p.dailyLimit);
  return out;
}

// Mudanças de código do pulse esperando Manter/Descartar. Quem aplica é o pulse; aqui só fica a decisão do Telegram.
const APPROVAL_TTL_MS = 24 * 3_600_000; // pulse fechado sem avisar: esquece depois de um dia
const approvals = new Map(); // id → { decision, messageId, at }

// Permissões do Claude Code esperando Permitir/Negar: o hook fica pendurado até o clique ou o prazo.
const permissions = new Map(); // id → { resolve, timer, messageId }

function decideFromTelegram(action, id, qi, oi, text) {
  if (action === "ask") {
    const q = permissions.get(`${id}.${qi}`);
    if (!q) return { ok: false, error: "Essa pergunta já expirou ou foi respondida." };
    clearTimeout(q.timer);
    permissions.delete(`${id}.${qi}`);
    if (oi === "x") {
      q.resolve(`x:${text}`); // resposta escrita ("✏️ Outra resposta")
      return { ok: true, label: `✅ ${text.slice(0, 60)}` };
    }
    q.resolve(oi);
    return { ok: true, label: oi === "t" ? "💻 Respondida no terminal" : `✅ ${q.labels[Number(oi)] || "Respondida"}` };
  }
  if (action === "perm_allow" || action === "perm_deny") {
    const perm = permissions.get(id);
    if (!perm) return { ok: false, error: "Essa permissão já expirou ou foi decidida." };
    clearTimeout(perm.timer);
    permissions.delete(id);
    const allow = action === "perm_allow";
    perm.resolve({ behavior: allow ? "allow" : "deny" });
    return { ok: true, label: allow ? "✅ Permitido" : "⛔ Negado" };
  }
  const a = approvals.get(id);
  if (!a || a.decision) return { ok: false, error: "Essa mudança já foi decidida." };
  if (action !== "keep" && action !== "discard") return { ok: false, error: "Ação desconhecida." };
  a.decision = action;
  return { ok: true };
}

// Envio falhou: avisa no chat (antes sumia calado) e devolve {} para o terminal decidir.
async function notSent(what, sent) {
  if (sent) await telegram.sendMessage(`⚠️ Não consegui mandar ${what} do Claude Code (${String(sent.error || "erro").replace(/[<>&]/g, "")}): responda no terminal.`).catch(() => {});
  return {};
}

// Perguntas de múltipla escolha do Claude Code (AskUserQuestion), uma mensagem com botões por pergunta.
// shortcut: multiSelect e resposta em texto livre ("Other") não passam pelo Telegram; caem no terminal.
async function askQuestions(p, id, cfg) {
  const qs = p.tool_input?.questions;
  telegram.questionAt.set(p.session_id, Date.now()); // cala os avisos repetidos dessa pergunta
  if (!Array.isArray(qs) || !qs.length || qs.some((q) => q.multiSelect || !q.options?.length)) {
    // sem os avisos, esta é a única mensagem dessa pergunta
    await telegram.sendMessage(`❓ <b>Claude Code pergunta</b> (múltipla escolha): responda no terminal.\n📁 ${path.basename(p.cwd || "").replace(/[<>&]/g, "") || "Workspace"}`).catch(() => {});
    return {};
  }
  const deadline = Date.now() + Math.min(600, Math.max(30, Number(cfg.questionWaitSecs ?? 300))) * 1000;
  const answers = {};
  for (let i = 0; i < qs.length; i++) {
    const sent = await telegram.sendQuestion(id, i, qs[i], qs.length).catch((e) => ({ error: e.message }));
    if (!sent?.ok) return notSent("a pergunta", sent);
    const choice = await new Promise((resolve) => {
      const timer = setTimeout(() => {
        permissions.delete(`${id}.${i}`);
        resolve(null);
      }, Math.max(1000, deadline - Date.now()));
      permissions.set(`${id}.${i}`, { resolve, timer, labels: qs[i].options.map((o) => o.label) });
    });
    const written = choice?.startsWith("x:") ? choice.slice(2) : null;
    const picked = written ?? (choice === null || choice === "t" ? null : qs[i].options[Number(choice)]?.label);
    if (!picked) {
      if (choice === null) await telegram.markDecided(sent.messageId, "⌛ Sem resposta: responda no terminal");
      return {}; // terminal responde
    }
    answers[qs[i].question] = picked;
  }
  return { behavior: "allow", updatedInput: { ...p.tool_input, answers } };
}

const routerApi = {
  async permissionAsk(p) {
    const cfg = config.telegram || {};
    if (!cfg.enabled || cfg.remotePermissions === false) return {};
    const id = crypto.randomBytes(5).toString("hex");
    if (p.tool_name === "AskUserQuestion") return askQuestions(p, id, cfg);
    const sent = await telegram.sendPermission({ ...p, id }).catch((e) => ({ error: e.message }));
    if (!sent?.ok) return notSent("o pedido de permissão", sent);
    // prazo curto: o hook segura o diálogo do terminal enquanto espera
    const waitMs = Math.min(35, Math.max(5, Number(cfg.permissionWaitSecs ?? 30))) * 1000;
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        permissions.delete(id);
        telegram.markDecided(sent.messageId, "⌛ Sem resposta: decida no terminal");
        resolve({});
      }, waitMs);
      permissions.set(id, { resolve, timer });
    });
  },
  context: () => ({ quotas: store.quotas }),
  tokens: (n) => {
    calibrator.addTokens(Number(n) || 0);
    return { ok: true };
  },
  async approvalCreate(p) {
    if (typeof p.id !== "string" || !Array.isArray(p.files)) throw new Error("mudança inválida");
    const sent = await telegram.sendApproval(p).catch(() => null);
    approvals.set(p.id, { decision: null, messageId: sent?.messageId || null, at: Date.now() });
    return { ok: true, telegram: Boolean(sent?.ok) };
  },
  approvalGet: (id) => ({ decision: approvals.get(id)?.decision || null }),
  // o pulse aplicou (ou desistiu): fecha a mensagem e avisa se o Descartar falhou
  async approvalDone(id, r) {
    const a = approvals.get(id);
    approvals.delete(id);
    if (!a) return { ok: true };
    if (!a.decision) {
      const status = r.abandoned ? "⏹ pulse fechado: mudanças ficaram" : r.action === "discard" ? "↩️ Descartado no terminal" : "✅ Mantido no terminal";
      await telegram.markDecided(a.messageId, r.ok ? status : "⚠️ Não aplicado");
    }
    if (!r.ok && r.error) await telegram.sendMessage(`⚠️ Não deu para aplicar: ${String(r.error).slice(0, 300)}`).catch(() => {});
    return { ok: true };
  },
};

function broadcastState() {
  const payload = {
    snapshot: store.getSnapshot(),
    config,
    hooks: getHooksStatus(),
    usage: usageSummaries(),
  };
  if (barWin && !barWin.isDestroyed()) {
    barWin.webContents.send("state:update", payload);
  }
  if (panelWin && !panelWin.isDestroyed()) {
    panelWin.webContents.send("state:update", payload);
  }
}

async function refreshAntigravity() {
  try {
    const res = scanAntigravity(config);
    for (const sess of res.sessions) {
      store.mergePolledSession("antigravity", sess.sessionId, sess);
    }
    store.updateQuota("antigravity", res.quota);
  } catch (err) {
    store.updateQuota("antigravity", { status: "error", error: String(err.message || err) });
  }
}

async function refreshClaude() {
  const quota = await fetchClaudeUsage(config, true);
  store.updateQuota("claude", quota);
  try {
    calibrator.onQuota(quota);
  } catch (err) {
    console.error("[calibração]", err.message);
  }
}

async function refreshAllQuotas() {
  await Promise.all([refreshAntigravity(), refreshClaude()]);
}

function setupTray() {
  tray = new Tray(createTrayIcon());
  tray.setToolTip("AI Pulse Bar — Antigravity & Claude Code");
  const contextMenu = Menu.buildFromTemplate([
    { label: "Abrir Painel AI Pulse", click: () => togglePanel("live") },
    { label: "Configurar Telegram & Hooks", click: () => togglePanel("settings") },
    { type: "separator" },
    { label: "Atualizar Cotas Agora", click: () => refreshAllQuotas() },
    {
      label: "Resetar Posição na Barra",
      click: () => {
        config = saveConfig({ ...config, barPosition: null });
        if (barWin && !barWin.isDestroyed()) barWin.setBounds(getDefaultBarBounds());
      },
    },
    { type: "separator" },
    { label: "Sair", click: () => app.quit() },
  ]);
  tray.setContextMenu(contextMenu);
  tray.on("click", () => togglePanel());
}

function setupIpc() {
  ipcMain.handle("state:get", () => ({
    snapshot: store.getSnapshot(),
    config,
    hooks: getHooksStatus(),
    usage: usageSummaries(),
  }));

  ipcMain.handle("config:get", () => config);

  ipcMain.handle("config:save", (_e, patch) => {
    const prevAuto = config.startWithWindows;
    config = saveConfig({ ...config, ...patch });
    if (config.startWithWindows !== prevAuto) {
      applyAutoStart(config.startWithWindows);
    }
    refreshAntigravity();
    broadcastState();
    return config;
  });

  ipcMain.handle("quotas:refresh", async () => {
    await refreshAllQuotas();
    return store.getSnapshot();
  });

  ipcMain.handle("provider:test", (_e, provider) => testProvider(provider || {}));

  // clique na barra com o painel aberto sempre fecha, em qualquer zona/aba
  ipcMain.handle("panel:toggle", (_e, tab) => {
    if (panelWin && !panelWin.isDestroyed() && panelWin.isVisible()) {
      panelWin.hide();
      return { open: false };
    }
    return togglePanel(tab);
  });
  ipcMain.handle("panel:close", () => {
    if (panelWin && !panelWin.isDestroyed()) panelWin.hide();
    return { open: false };
  });

  ipcMain.on("bar:move-by", (_e, { dx, dy }) => {
    if (!barWin || barWin.isDestroyed()) return;
    const [x, y] = barWin.getPosition();
    // setPosition não redimensiona: setBounds em DPI fracionado faz a janela "crescer" e sobra faixa sem pintura
    barWin.setPosition(Math.round(x + (dx || 0)), Math.round(y + (dy || 0)));
  });

  ipcMain.handle("bar:save-pos", () => {
    if (!barWin || barWin.isDestroyed()) return config;
    const b = barWin.getBounds();
    config = saveConfig({ ...config, barPosition: { x: b.x, y: b.y } });
    return config;
  });

  ipcMain.handle("bar:reset-pos", () => {
    config = saveConfig({ ...config, barPosition: null });
    if (barWin && !barWin.isDestroyed()) {
      barWin.setBounds(getDefaultBarBounds());
    }
    broadcastState();
    return config;
  });

  ipcMain.handle("hooks:status", () => getHooksStatus());
  ipcMain.handle("hooks:install", () => {
    const res = installAllHooks(config.hookPort);
    broadcastState();
    return res;
  });
  ipcMain.handle("hooks:uninstall", () => {
    const res = uninstallAllHooks();
    broadcastState();
    return res;
  });

  ipcMain.handle("telegram:detect-chat", (_e, botToken) => telegram.detectChatId(botToken));
  ipcMain.handle("telegram:test", (_e, { botToken, chatId }) =>
    telegram.sendMessage(
      "🚀 <b>AI Pulse Bar conectado!</b>\nVocê vai receber notificações aqui quando o <b>Antigravity</b> ou o <b>Claude Code</b> terminar uma tarefa ou precisar da sua aprovação.",
      botToken,
      chatId
    )
  );

  ipcMain.handle("provider:select", (_e, id) => {
    if (id) {
      store.lastActiveProvider = String(id).toLowerCase();
      broadcastState();
    }
    return { ok: true };
  });

  ipcMain.handle("demo:simulate", async () => {
    store.handleHookEvent("claude", {
      conversationId: "demo-claude",
      hookEventName: "PreToolUse",
      cwd: "C:\\Projetos\\meu-projeto",
      modelName: "claude-opus",
      toolCall: { name: "edit_file", args: { Path: "C:\\Projetos\\meu-projeto\\auth.ts" } },
    });
    setTimeout(() => {
      store.handleHookEvent("claude", {
        conversationId: "demo-claude",
        hookEventName: "Stop",
        cwd: "C:\\Projetos\\meu-projeto",
      });
      store.handleHookEvent("groq", {
        conversationId: "demo-groq",
        hookEventName: "SessionStart",
        cwd: "C:\\Projetos\\meu-projeto",
        action: "Gerando testes rápidos...",
        quota: { fiveHourPct: 38, weeklyPct: 16 },
      });
    }, 2200);
    setTimeout(() => {
      store.handleHookEvent("groq", {
        conversationId: "demo-groq",
        hookEventName: "Stop",
        cwd: "C:\\Projetos\\meu-projeto",
      });
      store.handleHookEvent("antigravity", {
        conversationId: "demo-agy",
        hookEventName: "PreToolUse",
        cwd: "C:\\Projetos\\ai-pulse-bar",
        toolCall: { name: "run_command", args: { toolSummary: "Validando build final" } },
      });
    }, 4500);
    setTimeout(() => {
      store.handleHookEvent("antigravity", {
        conversationId: "demo-agy",
        hookEventName: "Stop",
        cwd: "C:\\Projetos\\ai-pulse-bar",
      });
    }, 6800);
    return { ok: true };
  });

  ipcMain.handle("app:quit", () => app.quit());
  ipcMain.handle("app:version", () => app.getVersion());
}

app.whenReady().then(async () => {
  if (!gotLock) return; // segunda instância: só avisa a primeira (second-instance) e sai
  try {
    const st = getHooksStatus();
    if (!st.antigravity || !st.claude) {
      installAllHooks(config.hookPort);
    }
  } catch (err) {
    console.error("[hooks] auto-install warning:", err);
  }

  applyAutoStart(config.startWithWindows);
  setupIpc();
  createBarWindow();
  createPanelWindow();
  setupTray();

  store.on("change", () => broadcastState());
  store.on("notify", (ev) => {
    telegram.handleNotificationEvent(ev).catch(() => {});
  });
  store.on("quota", ({ provider, quota }) => {
    if (provider === "claude" || !config.antigravity?.enterpriseUnlimited) {
      telegram.checkQuotaWarning(provider, quota).catch(() => {});
    }
  });

  telegram.startPolling(decideFromTelegram);

  hookServer = startHookServer(
    config.hookPort,
    (source, payload) => {
      store.handleHookEvent(source, payload);
      if (payload?.hookEventName === "Stop") {
        setTimeout(() => refreshAntigravity(), 600);
      }
    },
    (cmd) => {
      if (cmd === "reload") {
        if (barWin && !barWin.isDestroyed()) {
          barWin.setBounds(resolveBarBounds());
          barWin.webContents.reloadIgnoringCache();
        }
        if (panelWin && !panelWin.isDestroyed()) {
          panelWin.webContents.reloadIgnoringCache();
        }
      }
    },
    routerApi
  );

  await refreshAllQuotas();

  agScanTimer = setInterval(() => refreshAntigravity(), 8_000);
  quotaTimer = setInterval(
    () => refreshClaude(),
    Math.max(60, Number(config.quotaIntervalSecs) || 120) * 1000
  );
  tickTimer = setInterval(() => store.tick(), 5_000);

  // A taskbar do Win11 se reergue acima de janelas topmost ao ser clicada/focada.
  // Electron ignora setAlwaysOnTop com o mesmo nível, então alterna entre dois níveis
  // topmost para forçar o SetWindowPos(HWND_TOPMOST) sem sair da camada topmost (sem piscar).
  let topFlip = false;
  topTimer = setInterval(() => {
    if (!barWin || barWin.isDestroyed() || !barWin.isVisible()) return;
    topFlip = !topFlip;
    barWin.setAlwaysOnTop(true, topFlip ? "pop-up-menu" : "screen-saver");
  }, 1_000);

  screen.on("display-metrics-changed", () => {
    if (!config.barPosition && barWin && !barWin.isDestroyed()) {
      barWin.setBounds(getDefaultBarBounds());
    }
  });
});

app.on("second-instance", () => {
  togglePanel("live");
});

app.on("before-quit", () => {
  clearInterval(quotaTimer);
  clearInterval(agScanTimer);
  clearInterval(tickTimer);
  clearInterval(topTimer);
  if (hookServer) hookServer.close();
});