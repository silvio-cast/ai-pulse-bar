const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");

const AGY_HOOKS_PATH = path.join(os.homedir(), ".gemini", "config", "hooks.json");
const CLAUDE_SETTINGS_PATH = path.join(os.homedir(), ".claude", "settings.json");
const AGY_HOOK_KEY = "ai-pulse-bar";
const HOOK_MARKER = "ai-pulse-bar";

function getSenderScriptPath() {
  return path.resolve(__dirname, "..", "..", "scripts", "hook-sender.mjs");
}

function buildCommand(source, port = 47891) {
  const script = getSenderScriptPath().replace(/\\/g, "/");
  return `node "${script}" --${source} --port=${port}`;
}

function readJsonSafe(filePath) {
  try {
    return JSON.parse(fs.readFileSync(filePath, "utf8"));
  } catch {
    return {};
  }
}

function writeJsonAtomic(filePath, obj) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  const tmp = filePath + ".tmp";
  fs.writeFileSync(tmp, JSON.stringify(obj, null, 2) + "\n", "utf8");
  fs.renameSync(tmp, filePath);
}

function getHooksStatus() {
  const agy = readJsonSafe(AGY_HOOKS_PATH);
  const agyInstalled = Boolean(agy[AGY_HOOK_KEY] && agy[AGY_HOOK_KEY].enabled !== false);

  const claude = readJsonSafe(CLAUDE_SETTINGS_PATH);
  const claudeHooks = claude.hooks || {};
  const claudeInstalled = Object.values(claudeHooks).some(
    (arr) =>
      Array.isArray(arr) &&
      arr.some(
        (entry) =>
          Array.isArray(entry.hooks) &&
          entry.hooks.some((h) => String(h.command || "").includes(HOOK_MARKER))
      )
  );

  return {
    antigravity: agyInstalled,
    claude: claudeInstalled,
    antigravityPath: AGY_HOOKS_PATH,
    claudePath: CLAUDE_SETTINGS_PATH,
  };
}

function installAntigravityHooks(port = 47891) {
  const cmd = buildCommand("antigravity", port);
  const handler = { type: "command", command: cmd, timeout: 5 };
  const agy = readJsonSafe(AGY_HOOKS_PATH);

  agy[AGY_HOOK_KEY] = {
    enabled: true,
    SessionStart: [{ hooks: [handler] }],
    PreInvocation: [{ hooks: [handler] }],
    PreToolUse: [{ matcher: "*", hooks: [handler] }],
    PostToolUse: [{ matcher: "*", hooks: [handler] }],
    Stop: [{ hooks: [handler] }],
  };

  writeJsonAtomic(AGY_HOOKS_PATH, agy);
  return { ok: true, path: AGY_HOOKS_PATH };
}

function installClaudeHooks(port = 47891) {
  const cmd = buildCommand("claude", port);
  const handler = { type: "command", command: cmd, timeout: 5 };
  const settings = readJsonSafe(CLAUDE_SETTINGS_PATH);
  if (!settings.hooks || typeof settings.hooks !== "object") {
    settings.hooks = {};
  }

  // PermissionRequest espera a resposta do Telegram (permissão ~30s, pergunta até 10min), então precisa de timeout maior
  const permHandler = { ...handler, timeout: 660 };
  const events = [
    { name: "PermissionRequest", matcher: "*", handler: permHandler },
    { name: "UserPromptSubmit", matcher: null },
    { name: "PreToolUse", matcher: "*" },
    { name: "PostToolUse", matcher: "*" },
    { name: "Notification", matcher: "*" },
    { name: "SubagentStart", matcher: null },
    { name: "SubagentStop", matcher: null },
    { name: "Stop", matcher: null },
  ];

  for (const { name, matcher, handler: h = handler } of events) {
    const existing = Array.isArray(settings.hooks[name]) ? settings.hooks[name] : [];
    const cleaned = existing.filter(
      (entry) =>
        !(
          Array.isArray(entry?.hooks) &&
          entry.hooks.some((h) => String(h.command || "").includes(HOOK_MARKER))
        )
    );
    const entry = matcher ? { matcher, hooks: [h] } : { hooks: [h] };
    cleaned.push(entry);
    settings.hooks[name] = cleaned;
  }

  writeJsonAtomic(CLAUDE_SETTINGS_PATH, settings);
  return { ok: true, path: CLAUDE_SETTINGS_PATH };
}

function installAllHooks(port = 47891) {
  const agy = installAntigravityHooks(port);
  const claude = installClaudeHooks(port);
  return { ok: true, antigravity: agy, claude, status: getHooksStatus() };
}

function uninstallAllHooks() {
  if (fs.existsSync(AGY_HOOKS_PATH)) {
    const agy = readJsonSafe(AGY_HOOKS_PATH);
    delete agy[AGY_HOOK_KEY];
    writeJsonAtomic(AGY_HOOKS_PATH, agy);
  }
  if (fs.existsSync(CLAUDE_SETTINGS_PATH)) {
    const settings = readJsonSafe(CLAUDE_SETTINGS_PATH);
    if (settings.hooks && typeof settings.hooks === "object") {
      for (const [name, arr] of Object.entries(settings.hooks)) {
        if (!Array.isArray(arr)) continue;
        settings.hooks[name] = arr.filter(
          (entry) =>
            !(
              Array.isArray(entry?.hooks) &&
              entry.hooks.some((h) => String(h.command || "").includes(HOOK_MARKER))
            )
        );
        if (settings.hooks[name].length === 0) delete settings.hooks[name];
      }
      if (Object.keys(settings.hooks).length === 0) delete settings.hooks;
      writeJsonAtomic(CLAUDE_SETTINGS_PATH, settings);
    }
  }
  return { ok: true, status: getHooksStatus() };
}

module.exports = {
  getHooksStatus,
  installAntigravityHooks,
  installClaudeHooks,
  installAllHooks,
  uninstallAllHooks,
};
