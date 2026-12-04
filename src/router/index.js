// Porta de entrada do roteador.
const { classify } = require("./classify");
const { decide } = require("./policy");
const { RouterEngine } = require("./engine");
const { QuotaCalibrator } = require("./calibrate");

// decisão pura (sem executar), usada nos testes
function preview(text, ctx) {
  const c = classify(text, { contextTokens: ctx.contextTokens });
  return { input: c.text, signals: c.signals, ...decide(c, ctx) };
}

module.exports = { preview, RouterEngine, QuotaCalibrator };
