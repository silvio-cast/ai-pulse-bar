const { contextBridge, ipcRenderer } = require("electron");

contextBridge.exposeInMainWorld("pulseApi", {
  onState: (cb) => {
    const handler = (_e, data) => cb(data);
    ipcRenderer.on("state:update", handler);
    return () => ipcRenderer.removeListener("state:update", handler);
  },
  onSwitchTab: (cb) => {
    const handler = (_e, tab) => cb(tab);
    ipcRenderer.on("panel:switch-tab", handler);
    return () => ipcRenderer.removeListener("panel:switch-tab", handler);
  },
  getInitialState: () => ipcRenderer.invoke("state:get"),
  getConfig: () => ipcRenderer.invoke("config:get"),
  saveConfig: (patch) => ipcRenderer.invoke("config:save", patch),
  refreshQuotas: () => ipcRenderer.invoke("quotas:refresh"),
  togglePanel: (tab) => ipcRenderer.invoke("panel:toggle", tab),
  closePanel: () => ipcRenderer.invoke("panel:close"),
  moveBarBy: (dx, dy) => ipcRenderer.send("bar:move-by", { dx, dy }),
  saveBarPosition: () => ipcRenderer.invoke("bar:save-pos"),
  resetBarPosition: () => ipcRenderer.invoke("bar:reset-pos"),
  getHooksStatus: () => ipcRenderer.invoke("hooks:status"),
  installHooks: () => ipcRenderer.invoke("hooks:install"),
  uninstallHooks: () => ipcRenderer.invoke("hooks:uninstall"),
  detectTelegramChat: (botToken) => ipcRenderer.invoke("telegram:detect-chat", botToken),
  testTelegram: (botToken, chatId) => ipcRenderer.invoke("telegram:test", { botToken, chatId }),
  simulateDemo: () => ipcRenderer.invoke("demo:simulate"),
  selectActiveProvider: (id) => ipcRenderer.invoke("provider:select", id),
  quitApp: () => ipcRenderer.invoke("app:quit"),
  getVersion: () => ipcRenderer.invoke("app:version"),
  testProvider: (provider) => ipcRenderer.invoke("provider:test", provider),
});
