// Gera icons/icon.ico (círculo com degradê, o mesmo desenho da bandeja). Uso: node make-icon.js
const zlib = require("node:zlib");
const fs = require("node:fs");
const N = 32;
const raw = Buffer.alloc((N * 4 + 1) * N);
for (let y = 0; y < N; y++) {
  raw[y * (N * 4 + 1)] = 0;
  for (let x = 0; x < N; x++) {
    const d = Math.hypot(x - 15.5, y - 15.5);
    const t = d / 13.6;
    const o = y * (N * 4 + 1) + 1 + x * 4;
    if (d <= 13.6) {
      raw[o] = Math.round(56 + t * 80);
      raw[o + 1] = Math.round(189 - t * 40);
      raw[o + 2] = 248;
      raw[o + 3] = d > 11.6 ? Math.round((13.6 - d) * 127) : 255;
    }
  }
}
const crcT = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0; });
const crc = (b) => { let c = 0xffffffff; for (const v of b) c = crcT[(c ^ v) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0; };
const chunk = (t, d) => { const l = Buffer.alloc(4); l.writeUInt32BE(d.length); const td = Buffer.concat([Buffer.from(t), d]); const c = Buffer.alloc(4); c.writeUInt32BE(crc(td)); return Buffer.concat([l, td, c]); };
const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(N, 0); ihdr.writeUInt32BE(N, 4); ihdr[8] = 8; ihdr[9] = 6;
const png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
const dir = Buffer.alloc(22); dir.writeUInt16LE(1, 2); dir.writeUInt16LE(1, 4);
dir[6] = N; dir[7] = N; dir.writeUInt16LE(1, 10); dir.writeUInt16LE(32, 12); dir.writeUInt32LE(png.length, 14); dir.writeUInt32LE(22, 18);
fs.writeFileSync(__dirname + "/icon.ico", Buffer.concat([dir, png]));
