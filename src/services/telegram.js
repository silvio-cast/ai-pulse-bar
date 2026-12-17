const fs = require("node:fs");
const { readJson, writeJson } = require("../router/json-file");
const { runOpenAICompat } = require("../router/providers/openai-compat");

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

// Última resposta do assistente no transcript .jsonl (só o final do arquivo, que pode ser grande).
function lastAssistantText(file) {
  try {
    const fd = fs.openSync(file, "r");
    try {
      const size = fs.fstatSync(fd).size;
      const len = Math.min(size, 512 * 1024);
      const buf = Buffer.alloc(len);
      fs.readSync(fd, buf, 0, len, size - len);
      const lines = buf.toString("utf8").split("\n").reverse();
      for (const line of lines) {
        let o;
        try { o = JSON.parse(line); } catch { continue; }
        if (o.type !== "assistant") continue;
        const text = (o.message?.content || []).filter((c) => c.type === "text").map((c) => c.text).join("\n").trim();
        if (text) return text;
      }
    } finally {
      fs.closeSync(fd);
    }
  } catch {
    // sem transcript: segue sem resumo
  }
  return "";
}

// Markdown simples da IA → HTML do Telegram: `código`, **negrito** e "- item" viram bullets com respiro.
function mdToHtml(text) {
  return escapeHtml(text)
    .replace(/`([^`\n]+)`/g, "<code>$1</code>")
    .replace(/\*\*([^*\n]+)\*\*/g, "<b>$1</b>")
    .replace(/^\s*[-*•]\s+/gm, "▫️ ")
    .replace(/\n+/g, "\n\n");
}

const SHORT_REPLY = 600; // abaixo disso a resposta vai sem resumir

// Corta no último item/linha inteira em vez de no meio da frase.
function cut(text, max) {
  if (text.length <= max) return text;
  const head = text.slice(0, max);
  return head.slice(0, Math.max(head.lastIndexOf("\n"), max / 2)).trimEnd() + "\n…";
}

// Segundo aviso de cota (o primeiro é `quotaWarningThreshold`).
const CRITICAL_PCT = 95;

class TelegramNotifier {
  constructor(getConfig, stateFile = null, usage = null) {
    this.getConfig = getConfig;
    this.lastSentByKey = new Map();
    this.questionAt = new Map(); // sessão do Claude → quando a última pergunta passou pelo app
    this.writing = null; // pergunta esperando a resposta escrita: { id, qi, messageId }
    this.stateFile = stateFile;
    this.usage = usage; // contador de uso das IAs free (o mesmo do roteador)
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

  // Pergunta a uma IA free cadastrada (com chave, API OpenAI-compat): a preferida primeiro, depois as outras. Falhou tudo → null.
  async askFree(prompt, preferId = null, timeoutMs = 20_000) {
    const all = (this.getConfig().customProviders || []).filter((p) => p.apiKey && p.api !== "anthropic");
    const providers = [...all.filter((p) => p.id === preferId), ...all.filter((p) => p.id !== preferId)];
    for (const provider of providers) {
      try {
        const r = await runOpenAICompat({ provider, prompt, timeoutMs });
        this.usage?.record(provider.id, { tokens: (r.usage?.input || 0) + (r.usage?.output || 0), rateLimit: r.rateLimit });
        if (r.text.trim()) return { text: r.text.trim(), name: provider.name || provider.id };
      } catch (err) {
        if (err.code === "rate_limit") this.usage?.hit(provider.id, err.retryAfterMs ?? null);
        // tenta a próxima IA free
      }
    }
    return null;
  }

  async summarize(text) {
    const prompt =
      "Resuma em português o texto abaixo, escrito por um assistente de código, em uma lista de 5 a 8 itens curtos. " +
      "Cubra o que mudou ou foi explicado, onde (arquivos/trechos), riscos e pendências. " +
      "Use SOMENTE o que está no texto: nunca invente testes, verificações ou resultados que ele não cite; " +
      "se algo não foi dito, não mencione. Sem introdução, só a lista.\n\n" + text.slice(-6000);
    return (await this.askFree(prompt))?.text || null;
  }

  // Comandos do chat configurado: /ask <pergunta> e /ia [id]. Devolve o texto (HTML) da resposta.
  // shortcut: sem memória de conversa e a IA escolhida em /ia some ao reiniciar; /ask não entra no contador de uso do roteador.
  async handleCommand(text) {
    const [cmd, ...rest] = String(text).trim().split(/\s+/);
    const arg = rest.join(" ");
    const name = cmd.toLowerCase().replace(/@\w+$/, "");
    const free = (this.getConfig().customProviders || []).filter((p) => p.apiKey && p.api !== "anthropic");
    if (name === "/ia") {
      if (arg && free.some((p) => p.id === arg)) this.askProvider = arg;
      else if (arg === "auto") this.askProvider = null;
      else if (arg) return `IA desconhecida. Use: ${free.map((p) => p.id).join(", ") || "(nenhuma com chave)"} ou auto.`;
      return `🤖 IA do /ask: <b>${escapeHtml(this.askProvider || "automática")}</b>\nDisponíveis: ${free.map((p) => escapeHtml(p.id)).join(", ") || "nenhuma com chave"}`;
    }
    if (name === "/ask") {
      if (!arg) return "Use: /ask sua pergunta";
      const r = await this.askFree(arg.slice(0, 6000), this.askProvider, 60_000);
      if (!r) return "⚠️ Nenhuma IA free respondeu (sem chave cadastrada, limite ou erro).";
      return `🟢 <b>${escapeHtml(r.name)}</b>\n\n${mdToHtml(cut(r.text, 3500))}`;
    }
    return "Comandos:\n/ask pergunta — pergunta a uma IA free\n/ia [id|auto] — escolhe qual IA free responde";
  }

  // Uma nova tentativa em 429 (Telegram manda esperar retry_after) ou falha de rede: sem ela a pergunta some calada.
  async sendMessage(text, overrideToken = null, overrideChatId = null, extra = {}) {
    const r = await this._sendOnce(text, overrideToken, overrideChatId, extra);
    if (r.ok || !r.retryAfter) return r;
    await new Promise((res) => setTimeout(res, Math.min(10, r.retryAfter) * 1000));
    return this._sendOnce(text, overrideToken, overrideChatId, extra);
  }

  async _sendOnce(text, overrideToken, overrideChatId, extra) {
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
        return { ok: false, error: json.description || `HTTP ${resp.status}`, retryAfter: json.parameters?.retry_after };
      }
      return { ok: true, messageId: json.result?.message_id };
    } catch (err) {
      return { ok: false, error: String(err.message || err), retryAfter: 1 };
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

  // Claude Code pedindo permissão: ferramenta + o que ela vai fazer, com Permitir/Negar.
  async sendPermission(p) {
    const input = p.tool_input || {};
    const detail = String(input.command || input.file_path || input.url || input.pattern || JSON.stringify(input));
    const project = escapeHtml(String(p.cwd || "").split(/[\\/]/).filter(Boolean).pop() || "Workspace");
    const text =
      `🔐 <b>Claude Code pede permissão</b>\n` +
      `📁 <b>Projeto:</b> ${project}\n` +
      `🛠 <b>${escapeHtml(p.tool_name || "ferramenta")}</b>\n` +
      `<code>${escapeHtml(detail.slice(0, 800))}</code>`;
    return this.sendMessage(text, null, null, {
      reply_markup: {
        inline_keyboard: [
          [
            { text: "✅ Permitir", callback_data: `perm_allow:${p.id}` },
            { text: "⛔ Negar", callback_data: `perm_deny:${p.id}` },
          ],
        ],
      },
    });
  }

  // Uma pergunta do AskUserQuestion: opções como botões (a descrição vai no texto) + resposta escrita.
  async sendQuestion(id, i, q, total) {
    const opts = q.options.map((o, n) => `${n + 1}. <b>${escapeHtml(o.label)}</b>${o.description ? ` — ${escapeHtml(o.description)}` : ""}`);
    const text =
      `❓ <b>Claude Code pergunta</b>${total > 1 ? ` (${i + 1}/${total})` : ""}\n` +
      `${q.header ? `🏷 ${escapeHtml(q.header)}\n` : ""}\n<b>${escapeHtml(q.question)}</b>\n\n${opts.join("\n")}`;
    const rows = q.options.map((o, n) => [{ text: `${n + 1}. ${String(o.label).slice(0, 50)}`, callback_data: `ask:${id}:${i}:${n}` }]);
    rows.push([{ text: "✏️ Outra resposta", callback_data: `ask:${id}:${i}:w` }]);
    return this.sendMessage(text.slice(0, 4000), null, null, { reply_markup: { inline_keyboard: rows } });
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

  // Escuta botões e comandos do chat configurado enquanto o app roda (long polling).
  startPolling(onDecision) {
    if (this.polling) return;
    this.polling = true;
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    (async () => {
      let first = true;
      for (;;) {
        const cfg = this.getConfig().telegram || {};
        if (!cfg.enabled || !cfg.botToken || !cfg.chatId) {
          first = true;
          await sleep(10_000);
          continue;
        }
        let json;
        try {
          // 1ª volta: pula o que ficou parado com o app fechado (não executa comando velho)
          json = await this._api(
            "getUpdates",
            first
              ? { offset: -1, timeout: 0 }
              : { offset: this.updateOffset, timeout: 25, allowed_updates: ["callback_query", "message"] },
            35_000
          );
        } catch {
          await sleep(5_000);
          continue;
        }
        if (!json.ok) {
          await sleep(5_000); // ex.: 409 (outro app lendo o mesmo bot)
          continue;
        }
        if (first) {
          // 1ª volta: só marca o ponto de partida (o -1 devolve a última pendente, que NÃO deve ser executada)
          first = false;
          const last = (json.result || []).at(-1);
          if (last) this.updateOffset = last.update_id + 1;
          continue;
        }
        for (const u of json.result || []) {
          this.updateOffset = u.update_id + 1;
          if (u.message) await this._onMessage(u.message, cfg, onDecision).catch(() => {});
          if (u.callback_query) await this._onCallback(u.callback_query, cfg, onDecision).catch(() => {});
        }
      }
    })();
  }

  async _onMessage(msg, cfg, onDecision) {
    // só o chat configurado manda comando
    if (String(msg.chat?.id) !== String(cfg.chatId)) return;
    const text = String(msg.text || "").trim();
    if (!text.startsWith("/")) {
      // texto solto só vale depois do "✏️ Outra resposta": vira a resposta daquela pergunta
      const w = this.writing;
      if (!w || !text) return;
      this.writing = null;
      const res = await onDecision("ask", w.id, w.qi, "x", text);
      if (res.ok) await this.markDecided(w.messageId, res.label);
      await this.sendMessage(res.ok ? "✅ Resposta enviada ao Claude Code" : `⚠️ ${res.error}`);
      return;
    }
    if (cfg.chatCommands === false) return;
    const reply = await this.handleCommand(msg.text).catch((e) => `⚠️ ${escapeHtml(String(e.message || e))}`);
    await this.sendMessage(reply);
  }

  async _onCallback(cq, cfg, onDecision) {
    // só aceita cliques do chat configurado
    if (String(cq.message?.chat?.id) !== String(cfg.chatId)) {
      await this._api("answerCallbackQuery", { callback_query_id: cq.id, text: "Não autorizado" }).catch(() => {});
      return;
    }
    const [action, id, ...rest] = String(cq.data || "").split(":");
    if (action === "ask" && rest[1] === "w") {
      // botões ficam: dá para desistir e tocar numa opção
      this.writing = { id, qi: rest[0], messageId: cq.message.message_id };
      await this._api("answerCallbackQuery", { callback_query_id: cq.id, text: "✏️ Escreva sua resposta" }).catch(() => {});
      await this.sendMessage("✏️ Escreva sua resposta e mande aqui no chat.", null, null, { reply_markup: { force_reply: true, input_field_placeholder: "Sua resposta" } });
      return;
    }
    let res;
    try {
      res = await onDecision(action, id, ...rest);
    } catch (err) {
      res = { ok: false, error: String(err.message || err) };
    }
    const status = res.ok
      ? res.label || (action === "keep" ? "✅ Mantido (sem commit)" : "↩️ Descartado: arquivos restaurados")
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

    // Pergunta do Claude indo pelo Telegram: estes 2 avisos só repetem a mensagem da pergunta.
    // O de permissão só some se a pergunta passou mesmo pelo app (hook que não dispara ainda avisa).
    if (ev.kind === "waiting" && ev.provider === "claude" && cfg.remotePermissions !== false) {
      if (ev.reason === "Esperando sua resposta") return;
      if (/AskUserQuestion/.test(ev.reason || "") && now - (this.questionAt.get(ev.session?.sessionId) || 0) < 60_000) return;
    }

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
        const prompt = ev.session.lastPrompt.replace(/<\/?pasted_content[^>]*>/g, "").replace(/\s+/g, " ").trim();
        lines.push(`📝 <i>"${escapeHtml(prompt.slice(0, 90))}"</i>`);
      }
      if (ev.error) lines.push(`⚠️ ${escapeHtml(String(ev.error).slice(0, 140))}`);
      if (ev.kind === "done" && cfg.summarizeReply !== false) {
        const reply = ev.lastMessage || (ev.transcriptPath ? lastAssistantText(ev.transcriptPath) : "");
        if (reply) {
          // resposta curta: o original já é o resumo, e a IA free só distorce
          const summary = reply.length < SHORT_REPLY ? null : await this.summarize(reply);
          // curta ou sem IA free disponível: manda a resposta crua
          lines.push(`\n💡 <b>${summary ? "Resumo" : "Resposta"}</b>\n\n${mdToHtml(cut(summary || reply, 2800))}`);
        }
      }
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
      // 2º nível: quem pula direto para 95% recebe só o aviso crítico
      const critical = w.pct >= CRITICAL_PCT && threshold < CRITICAL_PCT;
      if (this.quotaWarned[critical ? `${windowKey}:crit` : windowKey]) continue;
      const nowS = Date.now() / 1000;
      for (const [k, until] of Object.entries(this.quotaWarned)) if (until < nowS) delete this.quotaWarned[k];
      // sem horário de reset: esquece em 7 dias
      const until = w.resetsAt || nowS + 7 * 86_400;
      this.quotaWarned[windowKey] = until;
      if (critical) this.quotaWarned[`${windowKey}:crit`] = until;
      writeJson(this.stateFile, this.quotaWarned);
      const reset = w.resetsAt
        ? `\n🔄 Reseta em ${new Date(w.resetsAt * 1000).toLocaleString("pt-BR", { weekday: "short", day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" })}`
        : "";
      await this.sendMessage(
        `${critical ? "🚨" : "⚠️"} <b>${critical ? "Cota quase no fim" : "Alerta de Cota"} — ${label}</b>\n` +
          `📊 ${w.name} atingiu <b>${Math.round(w.pct)}%</b>!${reset}`
      );
    }
  }
}

module.exports = { TelegramNotifier };
