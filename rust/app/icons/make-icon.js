// Gera icon.ico (16..256 px, PNG dentro do ICO) e icon.png (512). Uso: node make-icon.js
// Desenho: quadrado arredondado azul-noite com a linha de "pulso" em degradê ciano -> violeta (mesma paleta da barra).
const zlib = require("node:zlib");
const fs = require("node:fs");
const path = require("node:path");

const PULSE = [[0.14, 0.52], [0.34, 0.52], [0.43, 0.27], [0.56, 0.76], [0.65, 0.52], [0.86, 0.52]]; // pontos em 0..1
const lerp = (a, b, t) => a + (b - a) * t;
const distSeg = (px, py, [ax, ay], [bx, by]) => {
  const dx = bx - ax, dy = by - ay, t = Math.max(0, Math.min(1, ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)));
  return Math.hypot(px - ax - t * dx, py - ay - t * dy);
};

// cor RGBA (0..255) no ponto (u,v) em 0..1; alfa 0 fora do ícone
function shade(u, v) {
  const r = 0.2, hw = 0.5; // raio dos cantos e meia-largura
  const qx = Math.abs(u - 0.5) - (hw - r), qy = Math.abs(v - 0.5) - (hw - r);
  const sd = Math.hypot(Math.max(qx, 0), Math.max(qy, 0)) + Math.min(Math.max(qx, qy), 0) - r;
  if (sd > 0) return [0, 0, 0, 0];
  let c = [lerp(15, 30, v), lerp(23, 41, v), lerp(42, 59, v)]; // fundo
  const d = Math.min(...PULSE.slice(1).map((p, i) => distSeg(u, v, PULSE[i], p)));
  const w = 0.045;
  if (d < w + 0.02) {
    const a = Math.max(0, Math.min(1, (w + 0.01 - d) / 0.02));
    const k = Math.max(0, Math.min(1, (u - 0.14) / 0.72));
    const line = [lerp(56, 167, k), lerp(189, 139, k), lerp(248, 250, k)];
    c = c.map((x, i) => lerp(x, line[i], a));
  }
  return [...c, 255];
}

function render(n) {
  const ss = 4, raw = Buffer.alloc((n * 4 + 1) * n);
  for (let y = 0; y < n; y++) {
    raw[y * (n * 4 + 1)] = 0;
    for (let x = 0; x < n; x++) {
      const acc = [0, 0, 0, 0];
      for (let j = 0; j < ss; j++) for (let i = 0; i < ss; i++) {
        const [r, g, b, a] = shade((x + (i + 0.5) / ss) / n, (y + (j + 0.5) / ss) / n);
        acc[0] += r * a; acc[1] += g * a; acc[2] += b * a; acc[3] += a;
      }
      const o = y * (n * 4 + 1) + 1 + x * 4, a = acc[3];
      raw[o] = a ? Math.round(acc[0] / a) : 0; raw[o + 1] = a ? Math.round(acc[1] / a) : 0; raw[o + 2] = a ? Math.round(acc[2] / a) : 0;
      raw[o + 3] = Math.round(a / (ss * ss));
    }
  }
  return png(n, raw);
}

const crcT = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
const crc = (b) => { let c = 0xffffffff; for (const v of b) c = crcT[(c ^ v) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
const chunk = (t, d) => { const l = Buffer.alloc(4); l.writeUInt32BE(d.length); const td = Buffer.concat([Buffer.from(t), d]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([l, td, c]); };
function png(n, raw) {
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(n, 0); ihdr.writeUInt32BE(n, 4); ihdr[8] = 8; ihdr[9] = 6;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
}

const sizes = [16, 24, 32, 48, 64, 128, 256];
const imgs = sizes.map(render);
const head = Buffer.alloc(6); head.writeUInt16LE(1, 2); head.writeUInt16LE(sizes.length, 4);
let off = 6 + 16 * sizes.length;
const dir = sizes.map((n, i) => {
  const e = Buffer.alloc(16);
  e[0] = n === 256 ? 0 : n; e[1] = e[0]; e.writeUInt16LE(1, 4); e.writeUInt16LE(32, 6); e.writeUInt32LE(imgs[i].length, 8); e.writeUInt32LE(off, 12);
  off += imgs[i].length;
  return e;
});
fs.writeFileSync(path.join(__dirname, "icon.ico"), Buffer.concat([head, ...dir, ...imgs]));
fs.writeFileSync(path.join(__dirname, "icon.png"), render(512));
console.log("icon.ico + icon.png gerados");
