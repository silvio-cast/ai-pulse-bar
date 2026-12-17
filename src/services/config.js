const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { DEFAULT_ROUTER_CONFIG } = require("../router/policy");

const APP_DATA_DIR = path.join(
  process.env.APPDATA || path.join(os.homedir(), "AppData", "Roaming"),
  "ai-pulse-bar"
);
const CONFIG_PATH = path.join(APP_DATA_DIR, "config.json");

const DEFAULT_CUSTOM_PROVIDERS = [
  {
    id: "groq",
    name: "Groq (Llama 3.3)",
    short: "GROQ",
    tier: "FREE",
    color: "#34d399",
    primaryLabel: "rpm",
    primaryPct: 0,
    secondaryLabel: "dia",
    secondaryPct: 0,
    apiKey: "",
  },
  {
    id: "gemini-free",
    name: "Gemini API Free",
    short: "GEM-FREE",
    tier: "FREE",
    color: "#818cf8",
    primaryLabel: "rpm",
    primaryPct: 0,
    secondaryLabel: "dia",
    secondaryPct: 0,
    apiKey: "",
  },
  {
    id: "openrouter",
    name: "OpenRouter Free",
    short: "OR-FREE",
    tier: "FREE",
    color: "#f472b6",
    primaryLabel: "5h",
    primaryPct: 0,
    secondaryLabel: "dia",
    secondaryPct: 0,
    apiKey: "",
  },
];

const DEFAULT_CONFIG = {
  hookPort: 47891,
  barPosition: null,
  quotaIntervalSecs: 120,
  startWithWindows: true,
  antigravity: {
    enterpriseUnlimited: true,
    fiveHourTokenBudget: 12_500_000,
    weeklyTokenBudget: 72_700_000,
    inputWeight: 1.0,
    outputWeight: 6.0,
    cacheReadWeight: 0.25,
    fiveHourAnchorIso: "2026-12-01T18:48:24Z",
    weeklyAnchorIso: "2026-12-01T12:22:24Z",
  },
  claude: {
    keepLoginAlive: true,
  },
  customProviders: DEFAULT_CUSTOM_PROVIDERS,
  router: DEFAULT_ROUTER_CONFIG,
  telegram: {
    enabled: false,
    botToken: "",
    chatId: "",
    notifyOnDone: true,
    notifyOnWaiting: true,
    notifyOnQuotaWarning: true,
    quotaWarningThreshold: 85,
    minDurationSecs: 8,
  },
};

function deepMerge(base, patch) {
  if (!patch || typeof patch !== "object") return structuredClone(base);
  const out = structuredClone(base);
  for (const [k, v] of Object.entries(patch)) {
    if (Array.isArray(v)) {
      out[k] = structuredClone(v);
    } else if (v && typeof v === "object" && out[k] && typeof out[k] === "object" && !Array.isArray(out[k])) {
      out[k] = deepMerge(out[k], v);
    } else if (v !== undefined) {
      out[k] = v;
    }
  }
  return out;
}

function loadConfig() {
  try {
    const raw = fs.readFileSync(CONFIG_PATH, "utf8");
    const parsed = JSON.parse(raw);
    return deepMerge(DEFAULT_CONFIG, parsed);
  } catch {
    return structuredClone(DEFAULT_CONFIG);
  }
}

function saveConfig(nextConfig) {
  const merged = deepMerge(DEFAULT_CONFIG, nextConfig);
  fs.mkdirSync(APP_DATA_DIR, { recursive: true });
  const tmp = CONFIG_PATH + ".tmp";
  fs.writeFileSync(tmp, JSON.stringify(merged, null, 2), "utf8");
  fs.renameSync(tmp, CONFIG_PATH);
  return merged;
}

module.exports = {
  APP_DATA_DIR,
  CONFIG_PATH,
  DEFAULT_CONFIG,
  DEFAULT_CUSTOM_PROVIDERS,
  loadConfig,
  saveConfig,
  deepMerge,
};
