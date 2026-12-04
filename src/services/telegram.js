const { readJson, writeJson } = require("../router/json-file");

function escapeHtml(str) {
  return String(str || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

function formatDuration(secs) {
  const s = Math.max(0, Math.round(secs || 0));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return rem > 0 ? `${m}m ${rem}s` : `${m}m`;
}

class TelegramNotifier {
  constructor(getConfig, stateFile = null) {
    this.getConfig = getConfig;
    this.lastSentByKey = new Map();
    this.stateFile = stateFile;
    // janela já avisada → quando ela reseta (s); fica em arquivo para o reinício não repetir o alerta
    this.quotaWarned = readJson(stateFile, {});
  }

  // Nome amigável do provedor: Claude, Antigravity ou a IA cadastrada no Pool.
  labelFor(provider) {
    if (provider === "claude") return "🟠 Claude Code";
    if (provider === "antigravity") return "🔵 Antigravity";
    const p = (this.getConfig().customProviders || []).find((x) => x.id === provider);
    return `🟢 ${escapeHtml(p?.name || provider)}`;
  }

  async sendMessage(text, overrideToken = null, overrideChatId = null, extra = {}) {
    const cfg = this.getConfig().telegram || {};
    const token = (overrideToken ?? cfg.botToken ?? "").trim();
    const chatId = String(overrideChatId ?? cfg.chatId ?? "").trim();
    if (!token || !chatId) {
      return { ok: false, error: "Preencha o Bot Token e o Chat ID primeiro." };
    }

    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 10_000);
    try {
      const resp = await fetch(`https://api.telegram.org/bot${token}/sendMessage`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          chat_id: chatId,
          text,
          parse_mode: "HTML",
          disable_web_page_preview: true,
          ...extra,
        }),
        signal: ctrl.signal,
      });
      const json = await resp.json().catch(() => ({}));
      if (!resp.ok || !json.ok) {
        return { ok: false, error: json.description || `HTTP ${resp.status}` };
      }
      return { ok: true, messageId: json.result?.message_id };
    } catch (err) {
      return { ok: false, error: String(err.message || err) };
    } finally {
      clearTimeout(timer);
    }
  }

  async _api(method, body, timeoutMs = 10_000) {
    const cfg = this.getConfig().telegram || {};
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), timeoutMs);
    try {
      const resp = await fetch(`https://api.telegram.org/bot${cfg.botToken}/${method}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body),
        signal: ctrl.signal,
      });
      return await resp.json().catch(() => ({}));
    } finally {
      clearTimeout(timer);
    }
  }

  // Mudança de código do roteador esperando decisão: resumo + botões Manter/Descartar.
  async sendApproval(p) {
    const cfg = this.getConfig().telegram || {};
    if (!cfg.enabled || !cfg.botToken || !cfg.chatId) return;
    const icon = { A: "＋", M: "✎", D: "✕" };
    const files = p.files
      .slice(0, 12)
      .map((f) => `${icon[f.status] || f.status} ${escapeHtml(f.path)}`)
      .join("\n");
    const more = p.files.length > 12 ? `\n… +${p.files.length - 12} arquivos` : "";
    const project = escapeHtml(String(p.cwd).split(/[\\/]/).filter(Boolean).pop() || p.cwd);
    let text =
      `🛠 <b>Mudança pronta para aprovar</b>\n` +
      `📁 <b>Projeto:</b> ${project}\n` +
      `🤖 <b>Executou:</b> ${escapeHtml(p.model)}\n` +
      `📝 <i>${escapeHtml(String(p.task).slice(0, 140))}</i>\n\n` +
      `<b>Arquivos (${p.files.length}):</b>\n<code>${files}${more}</code>\n\n` +
      `${escapeHtml(String(p.review || "").slice(0, 1500))}`;
    if (p.blockedFiles?.length) {
      text += `\n\n🔒 Desfeito automaticamente (sigiloso): ${escapeHtml(p.blockedFiles.join(", "))}`;
    }
    text += "\n\nNada foi commitado.";
    return this.sendMessage(text.slice(0, 4000), null, null, {
      reply_markup: {
        inline_keyboard: [
          [
            { text: "✅ Manter", callback_data: `keep:${p.id}` },
            { text: "↩️ Descartar", callback_data: `discard:${p.id}` },
          ],
        ],
      },
    });
  }

  // Decidido no terminal: troca os botões da mensagem pelo resultado.
  async markDecided(messageId, status) {
    const cfg = this.getConfig().telegram || {};
    if (!messageId || !cfg.botToken || !cfg.chatId) return;
    await this._api("editMessageReplyMarkup", {
      chat_id: cfg.chatId,
      message_id: messageId,
      reply_markup: { inline_keyboard: [[{ text: status, callback_data: "noop:0" }]] },
    }).catch(() => {});
  }

  // Escuta os botões só enquanto houver mudança pendente (long polling; para sozinho depois).
  startCallbackPolling(hasPending, onDecision) {
    if (this.polling) return;
    this.polling = true;
    const loop = async () => {
      try {
        while (hasPending()) {
          const cfg = this.getConfig().telegram || {};
          if (!cfg.enabled || !cfg.botToken || !cfg.chatId) break;
          let json;
          try {
            json = await this._api(
              "getUpdates",
              { offset: this.updateOffset, timeout: 25, allowed_updates: ["callback_query"] },
              35_000
            );
          } catch {
            await new Promise((r) => setTimeout(r, 5_000));
            continue;
          }
          for (const u of json.result || []) {
            this.updateOffset = u.update_id + 1;
            const cq = u.callback_query;
            if (!cq) continue;
            // só aceita cliques do chat configurado
            if (String(cq.message?.chat?.id) !== String(cfg.chatId)) {
              await this._api("answerCallbackQuery", { callback_query_id: cq.id, text: "Não autorizado" }).catch(() => {});
              continue;
            }
            const [action, id] = String(cq.data || "").split(":");
            let res;
            try {
              res = await onDecision(action, id);
            } catch (err) {
              res = { ok: false, error: String(err.message || err) };
            }
            const status = res.ok
              ? action === "keep"
                ? "✅ Mantido (sem commit)"
                : "↩️ Descartado: arquivos restaurados"
              : `⚠️ ${res.error}`;
            await this._api("answerCallbackQuery", { callback_query_id: cq.id, text: status.slice(0, 190) }).catch(() => {});
            if (res.ok) {
              await this._api("editMessageReplyMarkup", {
                chat_id: cq.message.chat.id,
                message_id: cq.message.message_id,
                reply_markup: { inline_keyboard: [[{ text: status, callback_data: "noop:0" }]] },
              }).catch(() => {});
            }
          }
        }
      } finally {
        this.polling = false;
      }
    };
    loop();
  }

  async detectChatId(botToken) {
    const token = String(botToken || "").trim();
    if (!token) {
      return { ok: false, error: "Cole o Bot Token do @BotFather primeiro." };
    }
    const ctrl = new AbortController();
    const timer = setTimeout(() => ctrl.abort(), 10_000);
    try {
      const resp = await fetch(`https://api.telegram.org/bot${token}/getUpdates?limit=10`, {
        signal: ctrl.signal,
      });
      const json = await resp.json().catch(() => ({}));
      if (!resp.ok || !json.ok) {
        return { ok: false, error: json.description || `HTTP ${resp.status}` };
      }
      const updates = Array.isArray(json.result) ? json.result : [];
      for (let i = updates.length - 1; i >= 0; i--) {
        const msg = updates[i].message || updates[i].edited_message || updates[i].channel_post;
        if (msg?.chat?.id) {
          const name = [msg.chat.first_name, msg.chat.last_name].filter(Boolean).join(" ") || msg.chat.username || "";
          return { ok: true, chatId: String(msg.chat.id), name };
        }
      }
      return {
        ok: false,
        error: "Nenhuma mensagem encontrada ainda. Abra seu bot no Telegram, mande /start e clique aqui de novo!",
      };
    } catch (err) {
      return { ok: false, error: String(err.message || err) };
    } finally {
      clearTimeout(timer);
    }
  }

  async handleNotificationEvent(ev) {
    const cfg = this.getConfig().telegram || {};
    if (!cfg.enabled || !cfg.botToken || !cfg.chatId) return;

    const providerLabel = this.labelFor(ev.provider);
    const project = escapeHtml(ev.session?.project || "Workspace");
    const dedupeKey = `${ev.provider}:${ev.session?.sessionId}:${ev.kind}`;
    const now = Date.now();
    const last = this.lastSentByKey.get(dedupeKey) || 0;
    if (now - last < 5000) return;

    if (ev.kind === "waiting") {
      if (!cfg.notifyOnWaiting) return;
      this.lastSentByKey.set(dedupeKey, now);
      const reason = escapeHtml(ev.reason || "Precisa de aprovação ou resposta");
      const msg =
        `⏳ <b>${providerLabel} precisa de você!</b>\n` +
        `📁 <b>Projeto:</b> ${project}\n` +
        `💬 ${reason}`;
      await this.sendMessage(msg);
      return;
    }

    if (ev.kind === "done" || ev.kind === "error") {
      if (!cfg.notifyOnDone) return;
      const minDur = Number(cfg.minDurationSecs ?? 8);
      if (ev.kind === "done" && (ev.durationSecs || 0) < minDur) return;
      this.lastSentByKey.set(dedupeKey, now);

      const header =
        ev.kind === "error"
          ? `❌ <b>${providerLabel} parou com erro</b>`
          : `✅ <b>${providerLabel} terminou!</b>`;
      const lines = [header, `📁 <b>Projeto:</b> ${project}`];
      if (ev.durationSecs > 0) lines.push(`⏱ <b>Duração:</b> ${formatDuration(ev.durationSecs)}`);
      if (ev.session?.model) lines.push(`🤖 <b>Modelo:</b> ${escapeHtml(ev.session.model)}`);
      if (ev.session?.lastPrompt) {
        lines.push(`📝 <i>"${escapeHtml(ev.session.lastPrompt.slice(0, 90))}"</i>`);
      }
      if (ev.error) lines.push(`⚠️ ${escapeHtml(String(ev.error).slice(0, 140))}`);
      await this.sendMessage(lines.join("\n"));
    }
  }

  async checkQuotaWarning(provider, quota) {
    const cfg = this.getConfig().telegram || {};
    if (!cfg.enabled || !cfg.notifyOnQuotaWarning || !cfg.botToken || !cfg.chatId) return;
    const threshold = Number(cfg.quotaWarningThreshold ?? 85);
    const label = this.labelFor(provider);
    const windows = [
      { name: "Janela de 5h", pct: quota.fiveHourPct, resetsAt: quota.fiveHourResetsAt, id: "5h" },
      { name: "Cota semanal", pct: quota.weeklyPct, resetsAt: quota.weeklyResetsAt, id: "week" },
    ];
    for (const w of windows) {
      if (w.pct == null || w.pct < threshold) continue;
      const windowKey = `${provider}:${w.id}:${w.resetsAt || "win"}`;
      if (this.quotaWarned[windowKey]) continue;
      const nowS = Date.now() / 1000;
      for (const [k, until] of Object.entries(this.quotaWarned)) if (until < nowS) delete this.quotaWarned[k];
      // sem horário de reset: esquece em 7 dias
      this.quotaWarned[windowKey] = w.resetsAt || nowS + 7 * 86_400;
      writeJson(this.stateFile, this.quotaWarned);
      const reset = w.resetsAt
        ? `\n🔄 Reseta em ${new Date(w.resetsAt * 1000).toLocaleString("pt-BR", { weekday: "short", day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" })}`
        : "";
      await this.sendMessage(
        `⚠️ <b>Alerta de Cota — ${label}</b>\n` +
          `📊 ${w.name} atingiu <b>${Math.round(w.pct)}%</b>!${reset}`
      );
    }
  }
}

module.exports = { TelegramNotifier };
