// Aviso do Windows quando a cota do Claude passa do limite (config) e de 95%. Uma vez por janela de cota;
// o que já foi avisado fica no localStorage e sobrevive a reiniciar o app.
// Não olha tela cheia nem horário silencioso. shortcut: só vale com o app aberto, e o Tauri (WebView2) pode pedir permissão.
const CRITICAL_PCT = 95;
const ALERTED_KEY = "aipulse.quotaAlerted";

function notifyQuota(cq, config, { storage = localStorage, Notif = typeof Notification === "undefined" ? null : Notification, now = Date.now() / 1000 } = {}) {
  if (!Notif || cq.stale || cq.status !== "ok" || config?.telegram?.notifyOnQuotaWarning === false) return;
  const first = Number(config?.telegram?.quotaWarningThreshold ?? 85);
  let seen = {};
  try {
    seen = JSON.parse(storage.getItem(ALERTED_KEY) || "{}");
  } catch {
    // estado ilegível: começa limpo
  }
  for (const k of Object.keys(seen)) if (seen[k] < now) delete seen[k];
  const show = (title, body) => {
    if (Notif.permission === "granted") new Notif(title, { body });
    else if (Notif.permission === "default") Notif.requestPermission().then((p) => p === "granted" && new Notif(title, { body }));
  };
  for (const [name, pct, resetsAt, id] of [
    ["Janela de 5h", cq.fiveHourPct, cq.fiveHourResetsAt, "5h"],
    ["Cota semanal", cq.weeklyPct, cq.weeklyResetsAt, "week"],
  ]) {
    if (pct == null || pct < first) continue;
    // quem pula direto para 95% recebe só o aviso crítico
    const critical = pct >= CRITICAL_PCT && first < CRITICAL_PCT;
    const key = `${id}:${resetsAt || "win"}`;
    if (seen[critical ? `${key}:crit` : key]) continue;
    const until = resetsAt || now + 7 * 86_400; // sem horário de reset: esquece em 7 dias
    seen[key] = until;
    if (critical) seen[`${key}:crit`] = until;
    const reset = resetsAt ? ` Reseta às ${new Date(resetsAt * 1000).toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" })}.` : "";
    show(critical ? "Cota do Claude quase no fim" : "Alerta de cota do Claude", `${name} em ${Math.round(pct)}%.${reset}`);
  }
  storage.setItem(ALERTED_KEY, JSON.stringify(seen));
}

if (typeof module !== "undefined") module.exports = { notifyQuota };
