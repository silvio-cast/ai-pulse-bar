// Ponte injetada nas duas janelas ANTES do código da interface: expõe o mesmo window.pulseApi do src/preload.js (Electron).
// A interface (src/renderer) não muda e continua servindo o app Node.
(() => {
  const invoke = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args);
  const on = (event, cb) => {
    let off = null;
    let cancelled = false;
    window.__TAURI__.event.listen(event, (e) => cb(e.payload)).then((u) => (cancelled ? u() : (off = u)));
    return () => (off ? off() : (cancelled = true));
  };
  window.pulseApi = {
    onState: (cb) => on("state:update", cb),
    onSwitchTab: (cb) => on("panel:switch-tab", cb),
    getInitialState: () => invoke("state_get"),
    getConfig: () => invoke("config_get"),
    saveConfig: (patch) => invoke("config_save", { patch }),
    refreshQuotas: () => invoke("quotas_refresh"),
    togglePanel: (tab) => invoke("panel_toggle", { tab: tab ?? null }),
    closePanel: () => invoke("panel_close"),
    moveBarBy: (dx, dy) => void invoke("bar_move_by", { dx: dx || 0, dy: dy || 0 }),
    saveBarPosition: () => invoke("bar_save_pos"),
    resetBarPosition: () => invoke("bar_reset_pos"),
    getHooksStatus: () => invoke("hooks_status"),
    installHooks: () => invoke("hooks_install"),
    uninstallHooks: () => invoke("hooks_uninstall"),
    detectTelegramChat: (botToken) => invoke("telegram_detect_chat", { botToken }),
    testTelegram: (botToken, chatId) => invoke("telegram_test", { botToken, chatId }),
    simulateDemo: () => invoke("demo_simulate"),
    selectActiveProvider: (id) => invoke("provider_select", { id }),
    quitApp: () => invoke("app_quit"),
    getVersion: () => invoke("app_version"),
    testProvider: (provider) => invoke("provider_test", { provider }),
  };

  // ESC fecha o painel (o painel do Electron não tinha)
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && location.pathname.endsWith("panel.html")) window.pulseApi.closePanel();
  });

  // Só no Tauri: janela transparente com cantos arredondados de verdade (o fundo escuro do <body> pintava um retângulo).
  // Este script roda antes de existir <head>/<html>: só dá para inserir o estilo quando o documento começa a ser montado.
  document.addEventListener("DOMContentLoaded", () => {
    const style = document.createElement("style");
    style.textContent = "html,body{background:transparent!important}.hud{border-radius:10px}";
    document.head.appendChild(style);
  });
})();
