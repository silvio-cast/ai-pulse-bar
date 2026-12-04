const fs = require("node:fs");
const path = require("node:path");
const os = require("node:os");
const { describeTool } = require("./state-store");

const BRAIN_DIR = path.join(os.homedir(), ".gemini", "antigravity", "brain");
const FIVE_HOURS_SECS = 5 * 3600;
const SEVEN_DAYS_SECS = 7 * 86400;

function computeWindow(events, windowSecs, anchorIso, nowSecs) {
  const anchorMs = anchorIso ? Date.parse(anchorIso) : NaN;
  if (Number.isFinite(anchorMs)) {
    let winStart = Math.floor(anchorMs / 1000);
    while (winStart + windowSecs <= nowSecs) {
      const nextEv = events.find((e) => e.ts >= winStart + windowSecs);
      if (!nextEv) {
        return { tokens: 0, turns: 0, resetsAt: nowSecs + windowSecs };
      }
      winStart = nextEv.ts;
    }
    const winEnd = winStart + windowSecs;
    let tokens = 0;
    let turns = 0;
    for (const e of events) {
      if (e.ts >= winStart && e.ts < winEnd) {
        tokens += e.tokens;
        turns += 1;
      }
    }
    return { tokens, turns, resetsAt: Math.max(nowSecs + 60, winEnd) };
  }

  const cutoff = nowSecs - windowSecs;
  let tokens = 0;
  let turns = 0;
  let oldest = null;
  for (const e of events) {
    if (e.ts >= cutoff) {
      tokens += e.tokens;
      turns += 1;
      if (oldest === null) oldest = e.ts;
    }
  }
  return { tokens, turns, resetsAt: Math.max(nowSecs + 60, (oldest ?? nowSecs) + windowSecs) };
}

function toPct(tokens, budget) {
  if (!budget || budget <= 0) return 0;
  return Math.max(0, Math.min(100, Math.round((tokens / budget) * 1000) / 10));
}

function readTailLines(filePath, maxBytes = 65536) {
  try {
    const stat = fs.statSync(filePath);
    const size = stat.size;
    const start = Math.max(0, size - maxBytes);
    const fd = fs.openSync(filePath, "r");
    try {
      const buf = Buffer.alloc(size - start);
      fs.readSync(fd, buf, 0, buf.length, start);
      return buf.toString("utf8").split(/\r?\n/).filter(Boolean);
    } finally {
      fs.closeSync(fd);
    }
  } catch {
    return [];
  }
}

/**
 * Scans Antigravity transcripts for both calibrated 5h/weekly quota AND recent live session fallback.
 */
function scanAntigravity(cfg) {
  const nowMs = Date.now();
  const nowSecs = Math.floor(nowMs / 1000);
  const fileMtimeCutoffMs = (nowSecs - (SEVEN_DAYS_SECS + 2 * 86400)) * 1000;
  const agCfg = cfg.antigravity || {};
  const inW = Number(agCfg.inputWeight ?? 1.0);
  const outW = Number(agCfg.outputWeight ?? 6.0);
  const cacheW = Number(agCfg.cacheReadWeight ?? 0.25);

  const events = [];
  const activeSessions = [];

  if (!fs.existsSync(BRAIN_DIR)) {
    return {
      quota: {
        fiveHourPct: 0,
        weeklyPct: 0,
        fiveHourResetsAt: nowSecs + FIVE_HOURS_SECS,
        weeklyResetsAt: nowSecs + SEVEN_DAYS_SECS,
        fiveHourTokens: 0,
        weeklyTokens: 0,
        status: "ok",
        error: null,
      },
      sessions: [],
    };
  }

  let dirs = [];
  try {
    dirs = fs.readdirSync(BRAIN_DIR, { withFileTypes: true });
  } catch {
    return { quota: { status: "error", error: "Sem acesso à pasta brain" }, sessions: [] };
  }

  for (const dirent of dirs) {
    if (!dirent.isDirectory()) continue;
    const transcriptPath = path.join(
      BRAIN_DIR,
      dirent.name,
      ".system_generated",
      "logs",
      "transcript.jsonl"
    );
    let stat;
    try {
      stat = fs.statSync(transcriptPath);
    } catch {
      continue;
    }
    if (stat.mtimeMs < fileMtimeCutoffMs) continue;

    // 1. Live activity inspection for conversations modified in the last 10 minutes
    if (nowMs - stat.mtimeMs < 10 * 60_000) {
      const tail = readTailLines(transcriptPath);
      let lastEntry = null;
      let lastUserPrompt = "";
      let lastModel = "";
      for (let i = tail.length - 1; i >= 0; i--) {
        try {
          const obj = JSON.parse(tail[i]);
          if (!lastEntry) lastEntry = obj;
          if (!lastModel && obj.model) lastModel = obj.model;
          if (!lastUserPrompt && obj.type === "USER_INPUT" && obj.content) {
            const m = String(obj.content).match(/<USER_REQUEST>\s*([\s\S]*?)\s*<\/USER_REQUEST>/);
            lastUserPrompt = (m ? m[1] : String(obj.content)).trim().slice(0, 100);
          }
          if (lastEntry && lastModel && lastUserPrompt) break;
        } catch {
          // ignore partial tail line
        }
      }

      if (lastEntry) {
        const ageMs = nowMs - stat.mtimeMs;
        let status = "idle";
        let action = "Pronto";

        const lastTool =
          Array.isArray(lastEntry.tool_calls) && lastEntry.tool_calls.length > 0
            ? lastEntry.tool_calls[lastEntry.tool_calls.length - 1]
            : null;

        if (lastEntry.type === "USER_INPUT" && ageMs < 90_000) {
          status = "working";
          action = "Pensando...";
        } else if (lastEntry.type === "PLANNER_RESPONSE" && lastTool) {
          const desc = describeTool(lastTool.name, lastTool.args);
          if (desc.waiting) {
            status = "waiting";
            action = desc.label;
          } else if (ageMs < 90_000) {
            status = "working";
            action = desc.label;
          }
        } else if (lastEntry.type === "GENERIC" && ageMs < 45_000) {
          status = "working";
          action = "Analisando resultado...";
        } else if (lastEntry.type === "PLANNER_RESPONSE" && !lastTool && ageMs < 60_000) {
          status = "done";
          action = "Terminou!";
        }

        activeSessions.push({
          sessionId: dirent.name,
          cwd: "",
          model: lastModel,
          lastPrompt: lastUserPrompt,
          status,
          action,
          updatedAt: Math.floor(stat.mtimeMs),
        });
      }
    }

    // 2. Full token accumulation for quota calculation
    let content;
    try {
      content = fs.readFileSync(transcriptPath, "utf8");
    } catch {
      continue;
    }

    for (const line of content.split(/\r?\n/)) {
      if (!line || (!line.includes('"input_tokens"') && !line.includes('"output_tokens"'))) continue;
      let obj;
      try {
        obj = JSON.parse(line);
      } catch {
        continue;
      }
      const inp = Number(obj.input_tokens) || 0;
      const out = Number(obj.output_tokens) || 0;
      const cache = Number(obj.cache_read_tokens) || 0;
      if (inp === 0 && out === 0 && cache === 0) continue;
      const tsMs = Date.parse(obj.created_at);
      if (!Number.isFinite(tsMs)) continue;
      events.push({
        ts: Math.floor(tsMs / 1000),
        tokens: Math.round(inp * inW + out * outW + cache * cacheW),
      });
    }
  }

  events.sort((a, b) => a.ts - b.ts);
  const w5 = computeWindow(events, FIVE_HOURS_SECS, agCfg.fiveHourAnchorIso, nowSecs);
  const w7 = computeWindow(events, SEVEN_DAYS_SECS, agCfg.weeklyAnchorIso, nowSecs);

  return {
    quota: {
      fiveHourPct: toPct(w5.tokens, agCfg.fiveHourTokenBudget),
      weeklyPct: toPct(w7.tokens, agCfg.weeklyTokenBudget),
      fiveHourResetsAt: w5.resetsAt,
      weeklyResetsAt: w7.resetsAt,
      fiveHourTokens: w5.tokens,
      weeklyTokens: w7.tokens,
      status: "ok",
      error: null,
    },
    sessions: activeSessions,
  };
}

module.exports = { scanAntigravity };
