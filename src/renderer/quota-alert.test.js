const test = require("node:test");
const assert = require("node:assert");
const { notifyQuota } = require("./quota-alert");

function env(permission = "granted") {
  const shown = [];
  const mem = {};
  class Notif {
    constructor(title, o) {
      shown.push(`${title}|${o.body}`);
    }
  }
  Notif.permission = permission;
  return { shown, deps: { storage: { getItem: (k) => mem[k] ?? null, setItem: (k, v) => (mem[k] = v) }, Notif, now: 1000 } };
}
const q = (p, reset = 5000) => ({ status: "ok", stale: false, fiveHourPct: p, fiveHourResetsAt: reset, weeklyPct: 10, weeklyResetsAt: 90000 });

test("avisa em 85, de novo só em 95, e não repete", () => {
  const { shown, deps } = env();
  notifyQuota(q(80), {}, deps);
  assert.equal(shown.length, 0);
  notifyQuota(q(90), {}, deps);
  notifyQuota(q(90), {}, deps);
  assert.equal(shown.length, 1);
  notifyQuota(q(96), {}, deps);
  notifyQuota(q(97), {}, deps);
  assert.equal(shown.length, 2);
  assert.match(shown[1], /quase no fim/);
});

test("janela nova que já nasce em 98% dá um aviso só; janela velha é esquecida", () => {
  const { shown, deps } = env();
  notifyQuota(q(98, 5000), {}, deps);
  notifyQuota(q(98, 5000), {}, deps);
  assert.equal(shown.length, 1);
  notifyQuota(q(98, 9000), {}, { ...deps, now: 6000 }); // reset passou: nova janela
  assert.equal(shown.length, 2);
});

test("não avisa com cota velha, erro, aviso desligado ou sem permissão", () => {
  for (const [cq, cfg, perm] of [
    [{ ...q(99), stale: true }, {}, "granted"],
    [{ ...q(99), status: "error" }, {}, "granted"],
    [q(99), { telegram: { notifyOnQuotaWarning: false } }, "granted"],
    [q(99), {}, "denied"],
  ]) {
    const { shown, deps } = env(perm);
    notifyQuota(cq, cfg, deps);
    assert.equal(shown.length, 0);
  }
});
