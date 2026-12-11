const http = require("node:http");

function send(res, status, obj) {
  res.writeHead(status, { "Content-Type": "application/json; charset=utf-8" });
  res.end(JSON.stringify(obj));
}

function readJsonBody(req, maxBytes, cb) {
  let body = "";
  let tooBig = false;
  req.on("data", (chunk) => {
    body += chunk;
    if (body.length > maxBytes) {
      tooBig = true;
      req.destroy();
    }
  });
  req.on("end", () => {
    if (tooBig) return;
    let parsed = null;
    try {
      parsed = JSON.parse(body || "{}");
    } catch {
      // corpo inválido: o handler decide
    }
    cb(parsed);
  });
}

/**
 * @param routerApi conversa com o pulse (terminal): { context(), tokens(n), approvalCreate(p), approvalGet(id), approvalDone(id, r) }
 */
function startHookServer(port, onEvent, onCommand, routerApi) {
  const server = http.createServer((req, res) => {
    if (req.method === "GET" && req.url === "/health") {
      return send(res, 200, { ok: true, app: "ai-pulse-bar" });
    }

    if (req.method === "POST" && req.url === "/reload") {
      if (onCommand) onCommand("reload");
      return send(res, 200, { ok: true, reloaded: true });
    }

    if (req.url.startsWith("/router/") && routerApi) {
      // POST só com JSON: um site aberto no navegador não consegue mandar isso sem preflight (que não respondemos)
      if (req.method === "POST" && !String(req.headers["content-type"] || "").startsWith("application/json")) {
        return send(res, 415, { error: "use application/json" });
      }
      const m = req.url.match(/^\/router\/approval\/([\w-]{1,40})(\/done)?$/);
      if (req.method === "GET" && req.url === "/router/context") return send(res, 200, routerApi.context());
      if (req.method === "GET" && m && !m[2]) return send(res, 200, routerApi.approvalGet(m[1]));
      if (req.method === "POST") {
        return readJsonBody(req, 256 * 1024, async (body) => {
          if (!body) return send(res, 400, { error: "JSON inválido" });
          try {
            if (req.url === "/router/permission") return send(res, 200, await routerApi.permissionAsk(body));
            if (req.url === "/router/tokens") return send(res, 200, routerApi.tokens(body.tokens));
            if (req.url === "/router/approval") return send(res, 200, await routerApi.approvalCreate(body));
            if (m && m[2]) return send(res, 200, await routerApi.approvalDone(m[1], body));
            send(res, 404, { error: "rota desconhecida" });
          } catch (err) {
            send(res, 400, { error: String(err.message || err) });
          }
        });
      }
      return send(res, 404, { error: "rota desconhecida" });
    }

    if (req.method === "POST" && req.url.startsWith("/hook")) {
      return readJsonBody(req, 512 * 1024, (parsed) => {
        if (parsed) onEvent(parsed.source || "antigravity", parsed.payload || parsed);
        send(res, 200, { ok: true });
      });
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
