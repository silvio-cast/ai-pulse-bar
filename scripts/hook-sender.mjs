#!/usr/bin/env node
/**
 * Fast, non-blocking hook bridge for Antigravity & Claude Code.
 * Reads hook JSON from stdin, posts it to AI Pulse Bar on localhost,
 * and always returns valid non-blocking stdout JSON so the AI never stalls.
 */
import http from "node:http";

const source = process.argv.includes("--claude") ? "claude" : "antigravity";
const portArg = process.argv.find((a) => a.startsWith("--port="));
const port = Number(portArg ? portArg.split("=")[1] : 47891) || 47891;

let raw = "";
process.stdin.setEncoding("utf8");

const readStdin = new Promise((resolve) => {
  const fallback = setTimeout(() => resolve(raw), 250);
  process.stdin.on("data", (chunk) => {
    raw += chunk;
  });
  process.stdin.on("end", () => {
    clearTimeout(fallback);
    resolve(raw);
  });
  process.stdin.on("error", () => {
    clearTimeout(fallback);
    resolve(raw);
  });
});

function outputPassThrough(payload) {
  if (source === "antigravity") {
    const ev = payload?.hookEventName;
    if (ev === "PreToolUse" || ev === "Stop") {
      process.stdout.write(JSON.stringify({ decision: "allow" }));
      return;
    }
  }
  process.stdout.write("{}");
}

function askPermission(payload) {
  const body = JSON.stringify(payload);
  return new Promise((resolve) => {
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port,
        path: "/router/permission",
        method: "POST",
        headers: { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) },
        timeout: 650_000, // o app decide o prazo (permissão ~30s, pergunta até 10min)
      },
      (res) => {
        let out = "";
        res.on("data", (c) => (out += c));
        res.on("end", () => {
          try {
            resolve(JSON.parse(out));
          } catch {
            resolve(null);
          }
        });
      }
    );
    req.on("timeout", () => {
      req.destroy();
      resolve(null);
    });
    req.on("error", () => resolve(null));
    req.write(body);
    req.end();
  });
}

async function main() {
  const input = await readStdin;
  let payload = {};
  try {
    if (input.trim()) payload = JSON.parse(input);
  } catch {
    payload = { raw: input.slice(0, 500) };
  }

  // Permissão do Claude Code: espera o Telegram decidir; sem resposta/app fechado → {} e o diálogo normal segue
  if (source === "claude" && payload?.hook_event_name === "PermissionRequest") {
    const decision = await askPermission(payload);
    process.stdout.write(
      decision?.behavior
        ? JSON.stringify({
            hookSpecificOutput: {
              hookEventName: "PermissionRequest",
              decision: { behavior: decision.behavior, ...(decision.behavior === "deny" ? { message: "Negado pelo Telegram" } : {}), ...(decision.updatedInput ? { updatedInput: decision.updatedInput } : {}) },
            },
          })
        : "{}"
    );
    return;
  }

  const body = JSON.stringify({ source, payload });

  await new Promise((resolve) => {
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port,
        path: "/hook",
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "Content-Length": Buffer.byteLength(body),
        },
        timeout: 350,
      },
      (res) => {
        res.resume();
        res.on("end", resolve);
      }
    );
    req.on("timeout", () => {
      req.destroy();
      resolve();
    });
    req.on("error", resolve);
    req.write(body);
    req.end();
  });

  outputPassThrough(payload);
}

main()
  .catch(() => {
    process.stdout.write("{}");
  })
  .finally(() => {
    process.exit(0);
  });
