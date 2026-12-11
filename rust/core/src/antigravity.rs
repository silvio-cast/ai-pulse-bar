//! Varredura do Antigravity: cota 5h/semanal calibrada por transcrições e sessões vivas. Porta de `services/antigravity.js`.
//! Lê `<brain>/<conversa>/.system_generated/logs/transcript.jsonl`; não toca em nada fora de `brain`.

use crate::state_store::{describe_tool, PolledSession};
use crate::util::cut_chars;
use regex::Regex;
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const FIVE_HOURS: i64 = 5 * 3600;
const SEVEN_DAYS: i64 = 7 * 86400;

pub struct Scan {
    pub quota: Value,
    pub sessions: Vec<(String, PolledSession)>,
}

/// `~/.gemini/antigravity/brain`.
pub fn default_brain_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
    home.join(".gemini").join("antigravity").join("brain")
}

fn parse_secs(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|d| d.timestamp())
}

/// Número vindo do JSON (aceita texto numérico, como o `Number()` do JS); o que não for número vale 0.
fn num(v: &Value) -> f64 {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).unwrap_or(0.0)
}

/// (tokens, turnos, quando reseta) da janela. `events` precisa estar ordenado por tempo.
fn compute_window(events: &[(i64, i64)], win: i64, anchor_iso: Option<&str>, now: i64) -> (i64, i64, i64) {
    let sum = |from: i64, to: i64| events.iter().filter(|e| e.0 >= from && e.0 < to).fold((0, 0), |(t, n), e| (t + e.1, n + 1));
    if let Some(anchor) = anchor_iso.and_then(parse_secs) {
        let mut start = anchor;
        while start + win <= now {
            match events.iter().find(|e| e.0 >= start + win) {
                Some(e) => start = e.0,
                None => return (0, 0, now + win),
            }
        }
        let (tokens, turns) = sum(start, start + win);
        return (tokens, turns, (now + 60).max(start + win));
    }
    let cutoff = now - win;
    let oldest = events.iter().find(|e| e.0 >= cutoff).map(|e| e.0);
    let (tokens, turns) = sum(cutoff, i64::MAX);
    (tokens, turns, (now + 60).max(oldest.unwrap_or(now) + win))
}

fn to_pct(tokens: i64, budget: f64) -> f64 {
    if budget <= 0.0 {
        return 0.0;
    }
    ((tokens as f64 / budget * 1000.0).round() / 10.0).clamp(0.0, 100.0)
}

fn tail_lines(path: &Path, max_bytes: u64) -> Vec<String> {
    let read = || -> std::io::Result<String> {
        let mut f = std::fs::File::open(path)?;
        let size = f.metadata()?.len();
        let start = size.saturating_sub(max_bytes);
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    };
    read().map(|s| s.lines().filter(|l| !l.is_empty()).map(String::from).collect()).unwrap_or_default()
}

/// Atividade ao vivo da conversa, pelo fim da transcrição.
fn live_session(path: &Path, id: &str, mtime_ms: i64, now_ms: i64) -> Option<(String, PolledSession)> {
    let tail = tail_lines(path, 65536);
    let (mut last, mut model, mut prompt) = (None::<Value>, String::new(), String::new());
    let re = Regex::new(r"(?s)<USER_REQUEST>\s*(.*?)\s*</USER_REQUEST>").unwrap();
    for line in tail.iter().rev() {
        let Ok(obj) = serde_json::from_str::<Value>(line) else { continue };
        if model.is_empty() {
            model = obj["model"].as_str().unwrap_or("").to_string();
        }
        if prompt.is_empty() && obj["type"] == "USER_INPUT" {
            if let Some(c) = obj["content"].as_str().filter(|c| !c.is_empty()) {
                prompt = cut_chars(re.captures(c).map_or(c, |m| m.get(1).unwrap().as_str()).trim(), 100);
            }
        }
        let first = last.is_none();
        if first {
            last = Some(obj);
        }
        if !model.is_empty() && !prompt.is_empty() {
            break;
        }
    }
    let last = last?;
    let age = now_ms - mtime_ms;
    let tool = last["tool_calls"].as_array().and_then(|a| a.last());
    let ty = last["type"].as_str().unwrap_or("");
    let (mut status, mut action) = ("idle".to_string(), "Pronto".to_string());
    if ty == "USER_INPUT" && age < 90_000 {
        (status, action) = ("working".into(), "Pensando...".into());
    } else if ty == "PLANNER_RESPONSE" && tool.is_some() {
        let t = tool.unwrap();
        let d = describe_tool(t["name"].as_str().unwrap_or(""), &t["args"]);
        if d.waiting {
            (status, action) = ("waiting".into(), d.label);
        } else if age < 90_000 {
            (status, action) = ("working".into(), d.label);
        }
    } else if ty == "GENERIC" && age < 45_000 {
        (status, action) = ("working".into(), "Analisando resultado...".into());
    } else if ty == "PLANNER_RESPONSE" && age < 60_000 {
        (status, action) = ("done".into(), "Terminou!".into());
    }
    Some((id.to_string(), PolledSession { cwd: String::new(), model, last_prompt: prompt, status, action, updated_at: mtime_ms, started_at: None }))
}

/// Eventos (segundos, tokens ponderados) de uma transcrição.
fn token_events(path: &Path, w: (f64, f64, f64), out: &mut Vec<(i64, i64)>) {
    let Ok(content) = std::fs::read(path) else { return };
    for line in String::from_utf8_lossy(&content).lines() {
        if !line.contains("\"input_tokens\"") && !line.contains("\"output_tokens\"") {
            continue;
        }
        let Ok(o) = serde_json::from_str::<Value>(line) else { continue };
        let (i, ou, c) = (num(&o["input_tokens"]), num(&o["output_tokens"]), num(&o["cache_read_tokens"]));
        if i == 0.0 && ou == 0.0 && c == 0.0 {
            continue;
        }
        let Some(ts) = o["created_at"].as_str().and_then(parse_secs) else { continue };
        out.push((ts, (i * w.0 + ou * w.1 + c * w.2).round() as i64));
    }
}

pub fn scan(cfg: &Value, brain: &Path, now_ms: i64) -> Scan {
    let now = now_ms / 1000;
    let ag = &cfg["antigravity"];
    let weight = |k: &str, d: f64| ag[k].as_f64().unwrap_or(d);
    let w = (weight("inputWeight", 1.0), weight("outputWeight", 6.0), weight("cacheReadWeight", 0.25));
    if !brain.exists() {
        let quota = json!({"fiveHourPct": 0, "weeklyPct": 0, "fiveHourResetsAt": now + FIVE_HOURS, "weeklyResetsAt": now + SEVEN_DAYS, "fiveHourTokens": 0, "weeklyTokens": 0, "status": "ok", "error": null});
        return Scan { quota, sessions: vec![] };
    }
    let Ok(dirs) = std::fs::read_dir(brain) else {
        return Scan { quota: json!({"status": "error", "error": "Sem acesso à pasta brain"}), sessions: vec![] };
    };
    let mtime_cutoff = (now - (SEVEN_DAYS + 2 * 86400)) * 1000;
    let (mut events, mut sessions) = (vec![], vec![]);
    for d in dirs.flatten() {
        if !d.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let path = d.path().join(".system_generated").join("logs").join("transcript.jsonl");
        let Some(mtime) = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|t| t.as_millis() as i64) else { continue };
        if mtime < mtime_cutoff {
            continue;
        }
        if now_ms - mtime < 10 * 60_000 {
            sessions.extend(live_session(&path, &d.file_name().to_string_lossy(), mtime, now_ms));
        }
        token_events(&path, w, &mut events);
    }
    events.sort();
    let (t5, _, r5) = compute_window(&events, FIVE_HOURS, ag["fiveHourAnchorIso"].as_str(), now);
    let (t7, _, r7) = compute_window(&events, SEVEN_DAYS, ag["weeklyAnchorIso"].as_str(), now);
    let quota = json!({
        "fiveHourPct": to_pct(t5, num(&ag["fiveHourTokenBudget"])),
        "weeklyPct": to_pct(t7, num(&ag["weeklyTokenBudget"])),
        "fiveHourResetsAt": r5, "weeklyResetsAt": r7, "fiveHourTokens": t5, "weeklyTokens": t7,
        "status": "ok", "error": null,
    });
    Scan { quota, sessions }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, id: &str, lines: &[Value]) {
        let p = dir.join(id).join(".system_generated").join("logs");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("transcript.jsonl"), lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
    }
    fn iso(secs: i64) -> String {
        chrono::DateTime::from_timestamp(secs, 0).unwrap().to_rfc3339()
    }
    fn now_ms() -> i64 {
        crate::util::now_ms()
    }

    fn cfg(anchor: Value) -> Value {
        json!({"antigravity": {"fiveHourTokenBudget": 1000, "weeklyTokenBudget": 10000, "fiveHourAnchorIso": anchor, "weeklyAnchorIso": anchor}})
    }

    #[test]
    fn pasta_inexistente_da_cota_zerada() {
        let s = scan(&cfg(Value::Null), Path::new("Z:/nao/existe"), now_ms());
        assert_eq!(s.quota["status"], "ok");
        assert_eq!(s.quota["fiveHourPct"], 0);
        assert!(s.sessions.is_empty());
    }

    #[test]
    fn soma_tokens_ponderados_na_janela_ancorada() {
        let dir = tempfile::tempdir().unwrap();
        let (now_ms, now) = (now_ms(), now_ms() / 1000);
        // pesos padrão 1 / 6 / 0.25: 100 + 6*10 + 0.25*40 = 170
        let ev = |ago: i64, i: i64| json!({"created_at": iso(now - ago), "input_tokens": i, "output_tokens": 10, "cache_read_tokens": 40});
        write(dir.path(), "c1", &[ev(3600, 100), ev(30 * 3600, 100), json!({"x": 1}), json!({"input_tokens": 0, "output_tokens": 0, "created_at": iso(now)})]);
        // âncora há 2 h: só o evento de 1 h atrás está na janela de 5 h; o de 30 h é de antes da âncora
        let s = scan(&cfg(json!(iso(now - 7200))), dir.path(), now_ms);
        assert_eq!(s.quota["fiveHourTokens"], 170);
        assert_eq!(s.quota["fiveHourPct"], 17.0);
        assert_eq!(s.quota["fiveHourResetsAt"], now - 7200 + FIVE_HOURS);
        // sem âncora: janela móvel de 5 h
        let s = scan(&cfg(Value::Null), dir.path(), now_ms);
        assert_eq!(s.quota["fiveHourTokens"], 170);
        assert_eq!(s.quota["weeklyTokens"], 340);
    }

    #[test]
    fn janela_passada_rola_para_o_proximo_evento() {
        let events = vec![(1000, 5), (1000 + 3 * 3600, 7), (1000 + 6 * 3600, 11)];
        let anchor = iso(1000);
        // âncora em 1000, janela 5h; agora = 1000+6h+10: a janela rolou para o evento de 6h
        let (t, n, r) = compute_window(&events, FIVE_HOURS, Some(&anchor), 1000 + 6 * 3600 + 10);
        assert_eq!((t, n), (11, 1));
        assert_eq!(r, 1000 + 6 * 3600 + FIVE_HOURS);
        // sem evento depois do fim da janela: zera
        let (t, _, r) = compute_window(&events[..1], FIVE_HOURS, Some(&anchor), 1000 + 6 * 3600);
        assert_eq!(t, 0);
        assert_eq!(r, 1000 + 6 * 3600 + FIVE_HOURS);
    }

    #[test]
    fn sessao_viva_pelo_fim_da_transcricao() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "viva", &[
            json!({"type": "USER_INPUT", "content": "<USER_REQUEST>\n  corrigir o ícone ção\n</USER_REQUEST>", "model": "gemini-pro"}),
            json!({"type": "PLANNER_RESPONSE", "tool_calls": [{"name": "run_command", "args": {"CommandLine": "npm test"}}]}),
        ]);
        write(dir.path(), "pergunta", &[json!({"type": "PLANNER_RESPONSE", "tool_calls": [{"name": "ask_question", "args": {}}]})]);
        write(dir.path(), "velha", &[json!({"type": "USER_INPUT", "content": "x"})]);
        let long = format!("{}ç", "a".repeat(200));
        write(dir.path(), "longa", &[json!({"type": "USER_INPUT", "content": long})]);
        let mtime = |id: &str| std::fs::metadata(dir.path().join(id).join(".system_generated/logs/transcript.jsonl")).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let find = |s: &Scan, id: &str| s.sessions.iter().find(|x| x.0 == id).map(|x| (x.1.status.clone(), x.1.action.clone(), x.1.last_prompt.clone(), x.1.model.clone()));

        let s = scan(&cfg(Value::Null), dir.path(), mtime("viva") + 5_000);
        let (st, ac, pr, mo) = find(&s, "viva").unwrap();
        assert_eq!((st.as_str(), ac.as_str(), pr.as_str(), mo.as_str()), ("working", "Cmd: npm test", "corrigir o ícone ção", "gemini-pro"));
        assert_eq!(find(&s, "pergunta").unwrap().0, "waiting");
        assert_eq!(find(&s, "longa").unwrap().2.chars().count(), 100);
        // 20 min depois: fora da janela de sessões vivas
        assert!(scan(&cfg(Value::Null), dir.path(), mtime("viva") + 20 * 60_000).sessions.is_empty());
        // 2 min depois: parou, volta a "pronto" (idle)
        let s = scan(&cfg(Value::Null), dir.path(), mtime("viva") + 120_000);
        assert_eq!(find(&s, "viva").unwrap().0, "idle");
    }
}
