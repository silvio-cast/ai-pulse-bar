const http = require("node:http");

function startHookServer(port, onEvent, onCommand, onRoute) {
  const server = http.createServer((req, res) => {
    if (req.method === "GET" && req.url === "/health") {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ ok: true, app: "ai-pulse-bar" }));
      return;
    }

    if (req.method === "POST" && req.url === "/reload") {
      if (onCommand) onCommand("reload");
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end('{"ok":true,"reloaded":true}');
      return;
    }

    // simulação do roteador: POST /route {"text": "..."} → decisão (não executa nada)
    if (req.method === "POST" && req.url === "/route" && onRoute) {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
        if (body.length > 256 * 1024) req.destroy();
      });
      req.on("end", () => {
        let out;
        try {
          const parsed = JSON.parse(body || "{}");
          out = typeof parsed.text === "string" && parsed.text.trim()
            ? onRoute(parsed.text, Number(parsed.contextTokens) || 0)
            : { error: 'envie {"text": "..."}' };
        } catch {
          out = { error: "JSON inválido" };
        }
        res.writeHead(out.error ? 400 : 200, { "Content-Type": "application/json; charset=utf-8" });
        res.end(JSON.stringify(out));
      });
      return;
    }

    if (req.method === "POST" && req.url.startsWith("/hook")) {
      let body = "";
      let tooBig = false;
      req.on("data", (chunk) => {
        body += chunk;
        if (body.length > 512 * 1024) {
          tooBig = true;
          req.destroy();
        }
      });
      req.on("end", () => {
        if (tooBig) return;
        try {
          const parsed = JSON.parse(body || "{}");
          onEvent(parsed.source || "antigravity", parsed.payload || parsed);
        } catch {
          // ignore malformed payload
        }
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end('{"ok":true}');
      });
      return;
    }

    res.writeHead(404);
    res.end();
  });

  server.on("error", (err) => {
    console.error("[hook-server] error:", err.message);
  });

  server.listen(port, "127.0.0.1", () => {
    console.log(`[hook-server] listening on http://127.0.0.1:${port}`);
  });

  return server;
}

module.exports = { startHookServer };
