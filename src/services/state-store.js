const EventEmitter = require("node:events");
const path = require("node:path");

const DONE_HIGHLIGHT_MS = 90_000;
const STALE_WORKING_MS = 3 * 60_000;
const SESSION_RETENTION_MS = 30 * 60_000;

function basenameSafe(p) {
  if (!p || typeof p !== "string") return "";
  const cleaned = p.replace(/^["']|["']$/g, "").trim();
  return path.basename(cleaned) || cleaned;
}

// Claude Code avisa depois de ~60s parado no prompt; isso não é pedido de aprovação
function isIdleNotice(payload) {
  return payload.notification_type === "idle_prompt" || /waiting for your input/i.test(String(payload.message || ""));
}

function projectFromCwd(cwd) {
  if (!cwd || typeof cwd !== "string") return "Workspace";
  const cleaned = cwd.replace(/[\\/]+$/, "");
  return path.basename(cleaned) || cleaned;
}

function describeTool(toolName, args) {
  const name = String(toolName || "");
  const lower = name.toLowerCase();
  const a = args && typeof args === "object" ? args : {};

  if (lower === "ask_question" || lower === "askuserquestion") {
    return { label: "Esperando sua resposta", waiting: true };
  }
  if (lower === "run_command" || lower === "bash" || lower === "powershell") {
    const summary = a.toolSummary || a.description || a.CommandLine || a.command || "";
    const short = String(summary).replace(/\s+/g, " ").trim().slice(0, 38);
    return { label: short ? `Cmd: ${short}` : "Rodando comando", waiting: false };
  }
  if (["edit_file", "write_file", "edit", "write", "multiedit", "notebookedit"].includes(lower)) {
    const target = basenameSafe(a.Path || a.file_path || a.path || "");
    return { label: target ? `Editando ${target}` : "Editando arquivo", waiting: false };
  }
  if (["read_file", "read"].includes(lower)) {
    const target = basenameSafe(a.Path || a.file_path || a.path || "");
    return { label: target ? `Lendo ${target}` : "Lendo arquivo", waiting: false };
  }
  if (["grep", "glob", "search", "find_by_name", "grep_search"].includes(lower)) {
    return { label: "Pesquisando código", waiting: false };
  }
  if (["search_web", "websearch", "webfetch"].includes(lower)) {
    return { label: "Pesquisando na web", waiting: false };
  }
  if (["invoke_subagent", "agent", "task"].includes(lower)) {
    const role = a.Role || a.description || a.subagent_type || "subagente";
    return { label: `Subagente: ${String(role).slice(0, 26)}`, waiting: false };
  }
  if (lower === "update_focus" && a.focus) {
    return { label: String(a.focus).slice(0, 42), waiting: false };
  }
  return { label: name ? `Usando ${name}` : "Trabalhando...", waiting: false };
}

class StateStore extends EventEmitter {
  constructor() {
    super();
    this.sessions = new Map(); // key = `${provider}:${sessionId}`
    this.events = [];
    this.lastActiveProvider = "antigravity";
    this.quotas = {
      antigravity: {
        fiveHourPct: null,
        weeklyPct: null,
        fiveHourResetsAt: null,
        weeklyResetsAt: null,
        fiveHourTokens: 0,
        weeklyTokens: 0,
        updatedAt: null,
        status: "loading",
        error: null,
      },
      claude: {
        fiveHourPct: null,
        weeklyPct: null,
        fiveHourResetsAt: null,
        weeklyResetsAt: null,
        updatedAt: null,
        status: "loading",
        error: null,
      },
    };
  }

  _getOrCreate(provider, sessionId, meta = {}) {
    const key = `${provider}:${sessionId}`;
    const now = Date.now();
    let s = this.sessions.get(key);
    if (!s) {
      s = {
        key,
        provider,
        sessionId,
        project: projectFromCwd(meta.cwd),
        model: meta.model || "",
        status: "idle",
        action: "Pronto",
        lastPrompt: "",
        startedAt: now,
        updatedAt: now,
        finishedAt: null,
        subagents: 0,
        source: meta.source || "hook",
      };
      this.sessions.set(key, s);
    }
    if (meta.cwd) s.project = projectFromCwd(meta.cwd);
    if (meta.model) s.model = meta.model;
    if (meta.lastPrompt) {
      s.lastPrompt = String(meta.lastPrompt).replace(/\s+/g, " ").trim().slice(0, 120);
    }
    if (meta.source) s.source = meta.source;
    return s;
  }

  _pushFeed(provider, type, title, detail = "") {
    this.events.unshift({
      id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      ts: Date.now(),
      provider,
      type,
      title,
      detail,
    });
    if (this.events.length > 35) this.events.length = 35;
  }

  handleHookEvent(source, payload) {
    if (!payload || typeof payload !== "object") return;
    const provider = String(source || "antigravity").toLowerCase();
    const now = Date.now();

    // Allow external router scripts to push quota updates directly via /hook!
    if (payload.quota && typeof payload.quota === "object") {
      this.updateQuota(provider, { ...payload.quota, status: "ok" });
    }

    const sessionId =
      payload.conversationId ||
      payload.session_id ||
      payload.sessionId ||
      "default";

    const cwd =
      payload.cwd ||
      (Array.isArray(payload.workspacePaths) ? payload.workspacePaths[0] : "") ||
      "";
    const model = payload.modelName || payload.model || "";
    const lastPrompt = payload.lastUserInput || payload.prompt || "";
    const hookName = payload.hookEventName || payload.hook_event_name || "";

    if (!hookName) {
      this.emit("change", this.getSnapshot());
      return;
    }

    this.lastActiveProvider = provider;
    const s = this._getOrCreate(provider, sessionId, { cwd, model, lastPrompt, source: "hook" });
    const prevStatus = s.status;
    s.updatedAt = now;

    if (hookName === "SessionStart" || hookName === "UserPromptSubmit" || hookName === "PreInvocation") {
      if (prevStatus !== "working" && prevStatus !== "waiting") {
        s.startedAt = now;
      }
      s.status = "working";
      s.finishedAt = null;
      s.action = payload.action || (hookName === "SessionStart" ? "Iniciando sessão..." : "Pensando...");
      if (hookName === "UserPromptSubmit" || hookName === "SessionStart") {
        this._pushFeed(provider, "start", `${s.project}: iniciou tarefa`, s.lastPrompt);
      }
    } else if (hookName === "PreToolUse") {
      if (prevStatus !== "working" && prevStatus !== "waiting") {
        s.startedAt = now;
      }
      const toolName = payload.toolCall?.name || payload.tool_name || payload.toolName || "";
      const toolArgs = payload.toolCall?.args || payload.tool_input || payload.toolArgs || {};
      const desc = describeTool(toolName, toolArgs);
      s.action = desc.label;
      s.finishedAt = null;
      if (desc.waiting) {
        s.status = "waiting";
        this._pushFeed(provider, "waiting", `${s.project}: esperando resposta`, desc.label);
        this.emit("notify", {
          kind: "waiting",
          provider,
          session: { ...s },
          reason: desc.label,
        });
      } else {
        s.status = "working";
        if (toolName === "invoke_subagent") {
          s.subagents = Math.max(1, s.subagents + 1);
        }
      }
    } else if (hookName === "PostToolUse" || hookName === "PostInvocation") {
      if (s.status === "waiting") {
        s.status = "working";
        s.action = "Continuando...";
      } else if (s.status === "working") {
        s.action = "Analisando resultado...";
      }
    } else if (hookName === "SubagentStart") {
      s.status = "working";
      s.subagents += 1;
      s.action = `Subagentes ativos (${s.subagents})`;
      this._pushFeed(provider, "subagent", `${s.project}: subagente iniciado`, `Total: ${s.subagents}`);
    } else if (hookName === "SubagentStop") {
      s.subagents = Math.max(0, s.subagents - 1);
      if (s.subagents === 0 && s.status === "working") {
        s.action = "Consolidando resultado...";
      }
    } else if (hookName === "Notification" && isIdleNotice(payload)) {
      // "Claude is waiting for your input": só está parado no prompt, não pede aprovação
      s.status = "idle";
      s.action = "Pronto";
    } else if (hookName === "Notification") {
      const msg = payload.message || payload.title || "Precisa de aprovação ou resposta";
      s.status = "waiting";
      s.action = String(msg).slice(0, 42);
      this._pushFeed(provider, "waiting", `${s.project}: atenção necessária`, String(msg));
      this.emit("notify", {
        kind: "waiting",
        provider,
        session: { ...s },
        reason: String(msg),
      });
    } else if (hookName === "Stop") {
      const durationSecs = Math.max(0, Math.round((now - (s.startedAt || now)) / 1000));
      const isError = payload.terminationReason === "ERROR" || Boolean(payload.error);
      s.status = isError ? "error" : "done";
      s.subagents = 0;
      s.finishedAt = now;
      s.action = isError
        ? `Erro: ${String(payload.error || "falha").slice(0, 34)}`
        : durationSecs > 0
        ? `Concluído (${durationSecs}s)`
        : "Terminou!";
      this._pushFeed(
        provider,
        isError ? "error" : "done",
        `${s.project}: ${isError ? "erro na execução" : "terminou"}`,
        durationSecs > 0 ? `Duração: ${durationSecs}s` : ""
      );
      this.emit("notify", {
        kind: isError ? "error" : "done",
        provider,
        session: { ...s },
        durationSecs,
        error: payload.error || "",
        lastMessage: payload.last_assistant_message || payload.lastAssistantMessage || "",
        transcriptPath: payload.transcript_path || "",
      });
    }

    this.emit("change", this.getSnapshot());
  }

  mergePolledSession(provider, sessionId, data) {
    const key = `${provider}:${sessionId}`;
    const existing = this.sessions.get(key);
    if (existing && existing.source === "hook" && existing.updatedAt >= data.updatedAt - 2000) {
      if (data.model && !existing.model) existing.model = data.model;
      return;
    }
    const s = this._getOrCreate(provider, sessionId, {
      cwd: data.cwd,
      model: data.model,
      lastPrompt: data.lastPrompt,
      source: "poll",
    });
    const prevStatus = s.status;
    s.status = data.status;
    s.action = data.action;
    s.updatedAt = data.updatedAt;
    if (data.status === "working" || data.status === "waiting") {
      this.lastActiveProvider = provider;
    }
    if (data.startedAt) s.startedAt = data.startedAt;
    if (data.status === "done" && prevStatus === "working") {
      s.finishedAt = Date.now();
      const durationSecs = Math.max(0, Math.round((s.finishedAt - (s.startedAt || s.finishedAt)) / 1000));
      this._pushFeed(provider, "done", `${s.project}: terminou`, durationSecs > 0 ? `${durationSecs}s` : "");
      this.emit("notify", {
        kind: "done",
        provider,
        session: { ...s },
        durationSecs,
      });
    }
    this.emit("change", this.getSnapshot());
  }

  updateQuota(provider, quotaData) {
    const prev = this.quotas[provider] || {};
    const next = { ...prev, ...quotaData, updatedAt: Date.now() };
    // falha temporária nunca apaga o último percentual válido
    if (quotaData.status !== "ok") {
      for (const k of ["fiveHourPct", "weeklyPct", "fiveHourResetsAt", "weeklyResetsAt"]) {
        if (next[k] == null && prev[k] != null) next[k] = prev[k];
      }
    }
    this.quotas[provider] = next;
    this.emit("quota", { provider, quota: this.quotas[provider] });
    this.emit("change", this.getSnapshot());
  }

  tick() {
    const now = Date.now();
    let changed = false;

    for (const [key, s] of this.sessions.entries()) {
      if (s.status === "working" && now - s.updatedAt > STALE_WORKING_MS) {
        s.status = "idle";
        s.action = "Inativo";
        s.subagents = 0;
        changed = true;
      } else if (s.status === "done" && s.finishedAt && now - s.finishedAt > DONE_HIGHLIGHT_MS) {
        s.status = "idle";
        s.action = "Pronto";
        changed = true;
      } else if (s.status === "idle" && now - s.updatedAt > SESSION_RETENTION_MS) {
        this.sessions.delete(key);
        changed = true;
      }
    }

    if (changed) {
      this.emit("change", this.getSnapshot());
    }
  }

  _summarizeProvider(provider) {
    const list = [...this.sessions.values()]
      .filter((s) => s.provider === provider)
      .sort((a, b) => b.updatedAt - a.updatedAt);

    const waiting = list.filter((s) => s.status === "waiting");
    const working = list.filter((s) => s.status === "working");
    const done = list.filter((s) => s.status === "done");
    const errors = list.filter((s) => s.status === "error");

    const subagentCount = list.reduce((sum, s) => sum + (s.status === "working" ? s.subagents : 0), 0);
    const activeCount = working.length + waiting.length + subagentCount;

    let status = "idle";
    let headline = "Livre";
    let activeSession = null;

    if (waiting.length > 0) {
      status = "waiting";
      activeSession = waiting[0];
      headline = activeSession.action || "Esperando você!";
    } else if (working.length > 0) {
      status = "working";
      activeSession = working[0];
      headline = activeSession.action || "Trabalhando...";
    } else if (errors.length > 0) {
      status = "error";
      activeSession = errors[0];
      headline = activeSession.action || "Erro";
    } else if (done.length > 0) {
      status = "done";
      activeSession = done[0];
      headline = activeSession.action || "Terminou!";
    }

    return {
      provider,
      status,
      headline,
      activeCount,
      workingCount: working.length,
      waitingCount: waiting.length,
      subagentCount,
      latestUpdatedAt: list[0]?.updatedAt || 0,
      sessions: list,
      quota: this.quotas[provider] || null,
    };
  }

  getSnapshot() {
    const providerIds = new Set(["antigravity", "claude", ...Object.keys(this.quotas)]);
    for (const s of this.sessions.values()) {
      providerIds.add(s.provider);
    }

    const providers = {};
    for (const id of providerIds) {
      providers[id] = this._summarizeProvider(id);
    }

    // Determine currently active provider (priority: waiting > working > error > done > lastActiveProvider)
    const rank = { waiting: 5, working: 4, error: 3, done: 2, idle: 1 };
    let bestId = this.lastActiveProvider || "antigravity";
    let bestScore = -1;
    for (const [id, summary] of Object.entries(providers)) {
      const r = rank[summary.status] || 1;
      const score = r * 1e13 + (summary.latestUpdatedAt || 0);
      if (r > 1 && score > bestScore) {
        bestScore = score;
        bestId = id;
      }
    }
    if (!providers[bestId]) bestId = "antigravity";

    return {
      ts: Date.now(),
      activeProvider: bestId,
      antigravity: providers.antigravity,
      claude: providers.claude,
      providers,
      allSessions: [...this.sessions.values()].sort((a, b) => b.updatedAt - a.updatedAt),
      events: this.events.slice(0, 20),
    };
  }
}

module.exports = { StateStore, describeTool };
