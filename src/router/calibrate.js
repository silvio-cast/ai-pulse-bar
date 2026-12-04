// Calibra "quantos tokens custam 1% da cota do Claude" medindo de verdade:
// a cada leitura da cota, soma os tokens gastos desde a leitura anterior (transcrições do Claude Code em
// ~/.claude/projects + execuções do roteador, que não gravam transcrição) e compara com quanto o % subiu.
// Razão = soma dos tokens / soma dos % nas últimas amostras (a soma absorve o % arredondado).
const fs = require("node:fs");
const path = require("node:path");
const { readJson, writeJson } = require("./json-file");

const KEEP_MS = 7 * 86_400_000;
const MAX_SAMPLES = 1000;
const MIN_PCT_5H = 3; // só confia depois de ver o 5h subir pelo menos 3%
const MIN_PCT_WEEK = 1;
const SAME_WINDOW_S = 3600; // resets_at oscila alguns segundos entre leituras

// shortcut: um peso só para todos os modelos (Opus gasta mais cota por token que Haiku), e leitura de cache
// vale 10% como no preço da API. Pesar por modelo se a calibração ficar conservadora demais para o Haiku.
function weightedTokens(u = {}) {
  return (
    (u.input_tokens || 0) +
    (u.cache_creation_input_tokens || 0) +
    (u.output_tokens || 0) +
    Math.round((u.cache_read_input_tokens || 0) * 0.1)
  );
}

function listJsonl(dir, out = []) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return out;
  }
  for (const e of entries) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) listJsonl(p, out);
    else if (e.name.endsWith(".jsonl")) out.push(p);
  }
  return out;
}

class QuotaCalibrator {
  constructor({ file = null, projectsDir }) {
    this.file = file;
    this.projectsDir = projectsDir;
    const s = readJson(file, null);
    this.fresh = !s; // 1ª vez: o histórico antigo não entra (não sabemos o % de quando foi gasto)
    this.state = s || { offsets: {}, samples: [], last: null };
    this.extra = 0;
    this.seenIds = new Set();
  }

  // tokens do `claude -p` do roteador (rodam sem transcrição)
  addTokens(n) {
    this.extra += Math.max(0, n || 0);
  }

  // Lê só o que foi acrescentado em cada transcrição desde a última vez.
  _scanNewTokens() {
    const offsets = this.state.offsets;
    const alive = {};
    let total = 0;
    for (const f of listJsonl(this.projectsDir)) {
      let size;
      try {
        size = fs.statSync(f).size;
      } catch {
        continue;
      }
      const from = this.fresh ? size : Math.min(offsets[f] ?? 0, size);
      alive[f] = from;
      if (size <= from) continue;
      const buf = Buffer.alloc(size - from);
      const fd = fs.openSync(f, "r");
      try {
        fs.readSync(fd, buf, 0, buf.length, from);
      } finally {
        fs.closeSync(fd);
      }
      const lastNl = buf.lastIndexOf(10);
      if (lastNl < 0) continue; // linha ainda sendo escrita
      alive[f] = from + lastNl + 1;
      for (const line of buf.subarray(0, lastNl).toString("utf8").split("\n")) {
        if (!line.includes('"usage"')) continue;
        let msg;
        try {
          msg = JSON.parse(line).message;
        } catch {
          continue;
        }
        // a mesma resposta aparece em várias linhas (uma por bloco): conta uma vez
        if (!msg?.usage || !msg.id || this.seenIds.has(msg.id)) continue;
        this.seenIds.add(msg.id);
        total += weightedTokens(msg.usage);
      }
    }
    if (this.seenIds.size > 20_000) this.seenIds.clear();
    this.state.offsets = alive; // transcrição apagada sai da lista
    this.fresh = false;
    return total;
  }

  // Chamar a cada leitura boa da cota do Claude.
  onQuota(q, now = Date.now()) {
    if (!q || q.status !== "ok" || q.stale || q.fiveHourPct == null) return;
    const tokens = this._scanNewTokens() + this.extra;
    this.extra = 0;
    const last = this.state.last;
    const sameWindow =
      last &&
      q.fiveHourPct >= last.p5 &&
      (q.weeklyPct ?? 0) >= (last.p7 ?? 0) &&
      Math.abs((q.fiveHourResetsAt || 0) - (last.r5 || 0)) < SAME_WINDOW_S &&
      Math.abs((q.weeklyResetsAt || 0) - (last.r7 || 0)) < SAME_WINDOW_S;
    if (sameWindow) {
      this.state.samples.push({ at: now, tokens, d5: q.fiveHourPct - last.p5, d7: (q.weeklyPct ?? 0) - (last.p7 ?? 0) });
      this.state.samples = this.state.samples.filter((s) => now - s.at < KEEP_MS).slice(-MAX_SAMPLES);
    }
    this.state.last = { p5: q.fiveHourPct, p7: q.weeklyPct ?? 0, r5: q.fiveHourResetsAt, r7: q.weeklyResetsAt, at: now };
    writeJson(this.file, this.state);
  }

  // { fiveHour, weekly }: tokens por 1% de cada janela, ou null enquanto não há dados suficientes.
  ratios() {
    const s = this.state.samples;
    const tok = s.reduce((a, x) => a + x.tokens, 0);
    const d5 = s.reduce((a, x) => a + x.d5, 0);
    const d7 = s.reduce((a, x) => a + x.d7, 0);
    return {
      fiveHour: d5 >= MIN_PCT_5H && tok > 0 ? Math.round(tok / d5) : null,
      weekly: d7 >= MIN_PCT_WEEK && tok > 0 ? Math.round(tok / d7) : null,
      samples: s.length,
    };
  }
}

module.exports = { QuotaCalibrator, weightedTokens };
