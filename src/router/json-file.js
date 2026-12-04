// Estado pequeno do app em JSON (uso, esperas, alertas, calibração). Arquivo ruim = começa do zero.
const fs = require("node:fs");

function readJson(file, fallback) {
  if (!file) return fallback;
  try {
    return JSON.parse(fs.readFileSync(file, "utf8")) ?? fallback;
  } catch {
    return fallback;
  }
}

function writeJson(file, obj) {
  if (!file) return;
  try {
    fs.writeFileSync(file, JSON.stringify(obj));
  } catch (err) {
    console.error(`[state] não salvou ${file}:`, err.message);
  }
}

module.exports = { readJson, writeJson };
