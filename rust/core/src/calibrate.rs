//! Calibra "quantos tokens custam 1% da cota do Claude" medindo de verdade. Porta de `router/calibrate.js`.
//! A cada leitura boa da cota, soma os tokens gastos desde a leitura anterior (transcrições do Claude Code em
//! `~/.claude/projects` + execuções do `pulse`, que não gravam transcrição) e compara com quanto o % subiu.
//! Razão = soma dos tokens ÷ soma dos % das últimas amostras. Mesmo formato de arquivo do app Node.

use crate::json_file::{read_json, write_json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const KEEP_MS: i64 = 7 * 86_400_000;
const MAX_SAMPLES: usize = 1000;
const MIN_PCT_5H: f64 = 3.0; // só confia depois de ver o 5h subir pelo menos 3%
const MIN_PCT_WEEK: f64 = 1.0;
const SAME_WINDOW_S: f64 = 3600.0; // resets_at oscila alguns segundos entre leituras

#[derive(Serialize, Deserialize, Default)]
struct Sample {
    at: i64,
    tokens: f64,
    d5: f64,
    d7: f64,
}

#[derive(Serialize, Deserialize)]
struct Last {
    p5: f64,
    p7: f64,
    r5: Option<f64>,
    r7: Option<f64>,
    at: i64,
}

#[derive(Serialize, Deserialize, Default)]
struct State {
    #[serde(default)]
    offsets: HashMap<String, u64>,
    #[serde(default)]
    samples: Vec<Sample>,
    #[serde(default)]
    last: Option<Last>,
}

#[derive(Debug, PartialEq)]
pub struct Ratios {
    pub five_hour: Option<i64>,
    pub weekly: Option<i64>,
    pub samples: usize,
}

/// shortcut: um peso só para todos os modelos (Opus gasta mais cota por token que Haiku) e leitura de cache
/// vale 10%, como no preço da API. Pesar por modelo se a calibração ficar conservadora demais para o Haiku.
pub fn weighted_tokens(u: &Value) -> i64 {
    let n = |k: &str| u[k].as_f64().unwrap_or(0.0);
    (n("input_tokens") + n("cache_creation_input_tokens") + n("output_tokens") + (n("cache_read_input_tokens") * 0.1).round()) as i64
}

fn list_jsonl(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            list_jsonl(&p, out);
        } else if p.extension().is_some_and(|x| x == "jsonl") {
            out.push(p);
        }
    }
}

pub struct QuotaCalibrator {
    file: Option<PathBuf>,
    projects_dir: PathBuf,
    state: State,
    /// 1ª vez: o histórico antigo não entra (não sabemos o % de quando foi gasto)
    fresh: bool,
    extra: f64,
    seen: HashSet<String>,
}

impl QuotaCalibrator {
    pub fn new(file: Option<PathBuf>, projects_dir: PathBuf) -> Self {
        let saved: Option<State> = read_json(file.as_deref(), None);
        Self { file, projects_dir, fresh: saved.is_none(), state: saved.unwrap_or_default(), extra: 0.0, seen: HashSet::new() }
    }

    /// Tokens do `pulse` (rodam sem transcrição).
    pub fn add_tokens(&mut self, n: f64) {
        self.extra += n.max(0.0);
    }

    /// Lê só o que foi acrescentado em cada transcrição desde a última vez.
    fn scan_new_tokens(&mut self) -> i64 {
        let mut files = vec![];
        list_jsonl(&self.projects_dir, &mut files);
        let (mut alive, mut total) = (HashMap::new(), 0);
        for f in files {
            let key = f.to_string_lossy().into_owned();
            let Ok(size) = std::fs::metadata(&f).map(|m| m.len()) else { continue };
            let from = if self.fresh { size } else { self.state.offsets.get(&key).copied().unwrap_or(0).min(size) };
            alive.insert(key.clone(), from);
            if size <= from {
                continue;
            }
            let mut buf = vec![0u8; (size - from) as usize];
            let read = std::fs::File::open(&f).and_then(|mut h| {
                h.seek(SeekFrom::Start(from))?;
                h.read_exact(&mut buf)
            });
            if read.is_err() {
                continue;
            }
            let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else { continue }; // linha ainda sendo escrita
            alive.insert(key, from + last_nl as u64 + 1);
            for line in String::from_utf8_lossy(&buf[..last_nl]).split('\n') {
                if !line.contains("\"usage\"") {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
                let msg = &v["message"];
                // a mesma resposta aparece em várias linhas (uma por bloco): conta uma vez
                let Some(id) = msg["id"].as_str().filter(|i| !i.is_empty() && msg["usage"].is_object()) else { continue };
                if self.seen.insert(id.to_string()) {
                    total += weighted_tokens(&msg["usage"]);
                }
            }
        }
        if self.seen.len() > 20_000 {
            self.seen.clear();
        }
        self.state.offsets = alive; // transcrição apagada sai da lista
        self.fresh = false;
        total
    }

    /// Chamar a cada leitura boa da cota do Claude.
    pub fn on_quota(&mut self, q: &Value, now: i64) {
        if q["status"] != "ok" || q["stale"] == true || q["fiveHourPct"].is_null() {
            return;
        }
        let tokens = self.scan_new_tokens() as f64 + std::mem::take(&mut self.extra);
        let p5 = q["fiveHourPct"].as_f64().unwrap_or(0.0);
        let p7 = q["weeklyPct"].as_f64().unwrap_or(0.0);
        let (r5, r7) = (q["fiveHourResetsAt"].as_f64(), q["weeklyResetsAt"].as_f64());
        if let Some(l) = &self.state.last {
            let same = p5 >= l.p5
                && p7 >= l.p7
                && (r5.unwrap_or(0.0) - l.r5.unwrap_or(0.0)).abs() < SAME_WINDOW_S
                && (r7.unwrap_or(0.0) - l.r7.unwrap_or(0.0)).abs() < SAME_WINDOW_S;
            if same {
                self.state.samples.push(Sample { at: now, tokens, d5: p5 - l.p5, d7: p7 - l.p7 });
                self.state.samples.retain(|s| now - s.at < KEEP_MS);
                let extra = self.state.samples.len().saturating_sub(MAX_SAMPLES);
                self.state.samples.drain(..extra);
            }
        }
        self.state.last = Some(Last { p5, p7, r5, r7, at: now });
        write_json(self.file.as_deref(), &self.state);
    }

    /// Tokens por 1% de cada janela, ou `None` enquanto não há dados suficientes.
    pub fn ratios(&self) -> Ratios {
        let s = &self.state.samples;
        let (tok, d5, d7) = s.iter().fold((0.0, 0.0, 0.0), |a, x| (a.0 + x.tokens, a.1 + x.d5, a.2 + x.d7));
        Ratios {
            five_hour: (d5 >= MIN_PCT_5H && tok > 0.0).then(|| (tok / d5).round() as i64),
            weekly: (d7 >= MIN_PCT_WEEK && tok > 0.0).then(|| (tok / d7).round() as i64),
            samples: s.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn line(id: &str, inp: i64) -> String {
        json!({"type": "assistant", "message": {"id": id, "usage": {"input_tokens": inp, "output_tokens": 0, "cache_read_input_tokens": 10000}}}).to_string() + "\n"
    }
    fn append(f: &Path, s: &str) {
        std::fs::OpenOptions::new().append(true).open(f).unwrap().write_all(s.as_bytes()).unwrap();
    }
    fn q(p5: f64, p7: f64, r5: i64) -> Value {
        json!({"status": "ok", "fiveHourPct": p5, "weeklyPct": p7, "fiveHourResetsAt": r5, "weeklyResetsAt": 9000})
    }

    /// Mesmo cenário do teste do Node: "calibração: tokens das transcrições ÷ % que subiu; reset de janela não conta".
    #[test]
    fn tokens_das_transcricoes_sobre_pct_que_subiu_e_reset_nao_conta() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("proj").join("s.jsonl");
        std::fs::create_dir(tf.parent().unwrap()).unwrap();
        std::fs::write(&tf, line("old", 999_999)).unwrap(); // histórico de antes do app: não entra
        let file = dir.path().join("cal.json");
        let mk = || QuotaCalibrator::new(Some(file.clone()), dir.path().to_path_buf());

        let mut cal = mk();
        cal.on_quota(&q(10.0, 50.0, 1000), 1);
        append(&tf, &(line("a", 19_000) + &line("a", 19_000))); // mesma resposta em 2 linhas: conta 1x (19000 + 10% de 10000)
        cal.add_tokens(10_000.0); // pulse
        cal.on_quota(&q(12.0, 50.0, 1000), 2);
        assert_eq!(cal.ratios().five_hour, None); // só 2% visto: ainda pouco

        let mut cal = mk(); // reinício: continua de onde parou
        append(&tf, &line("b", 29_000));
        cal.on_quota(&q(13.0, 51.0, 1000), 3);
        let r = cal.ratios();
        assert_eq!(r.five_hour, Some((30_000 + 30_000) / 3));
        assert_eq!(r.weekly, Some(60_000));
        assert_eq!(r.samples, 2);

        append(&tf, &line("c", 500_000));
        cal.on_quota(&q(2.0, 51.0, 1000 + 18_000), 4); // janela de 5h resetou: amostra descartada
        assert_eq!(cal.ratios().five_hour, r.five_hour);
    }

    /// A semanal tem razão própria (o 1% da semana custa mais tokens que o do 5h): é ela que impede de
    /// bloquear cedo demais. A política que a consome (`tokensPerPctWeekly`) entra na fase 4.
    #[test]
    fn custo_da_semanal_e_separado_do_5h() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("s.jsonl");
        std::fs::write(&tf, "").unwrap();
        let mut cal = QuotaCalibrator::new(None, dir.path().to_path_buf());
        cal.on_quota(&q(10.0, 50.0, 1000), 1);
        cal.add_tokens(200_000.0);
        cal.on_quota(&q(20.0, 51.0, 1000), 2); // 10% no 5h, 1% na semana
        let r = cal.ratios();
        assert_eq!((r.five_hour, r.weekly), (Some(20_000), Some(200_000)));
    }

    #[test]
    fn cota_ruim_ou_velha_nao_calibra_e_linha_incompleta_espera() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("s.jsonl");
        std::fs::write(&tf, "").unwrap();
        let mut cal = QuotaCalibrator::new(None, dir.path().to_path_buf());
        let mut stale = q(10.0, 5.0, 1000);
        stale["stale"] = json!(true);
        cal.on_quota(&stale, 1);
        assert!(cal.state.last.is_none());
        cal.on_quota(&q(10.0, 5.0, 1000), 1);
        let half = line("x", 5_000);
        append(&tf, &half[..half.len() - 1]); // sem \n final: ainda sendo escrita
        assert_eq!(cal.scan_new_tokens(), 0);
        append(&tf, "\n");
        assert_eq!(cal.scan_new_tokens(), 5_000 + 1_000);
    }
}
