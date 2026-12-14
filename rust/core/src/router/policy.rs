//! Decide quem executa e quem revisa, a partir da classificação, das cotas e da disponibilidade.
//! Função pura (sem I/O). Porta de `router/policy.js`; os textos das notas são os mesmos.

use super::classify::Classification;
use crate::calibrate::Ratios;
use crate::config::default_config;
use crate::usage::Summary;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// O que a política precisa saber além da classificação.
pub struct Ctx<'a> {
    /// `{claude, antigravity}` no formato do `/router/context`
    pub quotas: &'a Value,
    pub config: &'a Value,
    /// chave (`groq` ou `claude:opus`) → até quando (ms) fica em espera
    pub cooldowns: &'a HashMap<String, i64>,
    /// id da IA do Pool → uso de hoje
    pub usage: &'a HashMap<String, Summary>,
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Executor {
    pub provider: String,
    pub model: String,
    /// "execute" | "handoff" (Antigravity: sem modo headless, avisa com o prompt pronto)
    pub mode: &'static str,
    pub free: bool,
    /// chave da espera: por provedor (free) ou por modelo (pago)
    pub key: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReviewBy {
    Nobody,
    /// o próprio modelo grande revisa ao final
    Itself,
    Model { provider: String, model: String },
}

#[derive(Debug, Clone)]
pub struct Review {
    pub by: ReviewBy,
    pub pending: bool,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Attempt {
    pub provider: String,
    pub model: String,
    pub ok: bool,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub kind: &'static str,
    pub size: &'static str,
    pub est_tokens: u64,
    pub executor: Option<Executor>,
    pub review: Review,
    pub blocked: bool,
    pub attempts: Vec<Attempt>,
    pub reason: String,
}

/// Config do roteador: padrões + `config.router` (raso), com `models` e `ceilings` mesclados um nível, como o JS.
struct Rc {
    models: Value,
    ceil5: f64,
    ceil5_large: f64,
    ceil7: f64,
    per_pct: f64,
    per_pct_weekly: Option<f64>,
    free_order: Vec<String>,
    free_max: f64,
}

fn shallow(base: &Value, over: &Value) -> Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    for (k, v) in over.as_object().into_iter().flatten() {
        out.insert(k.clone(), v.clone());
    }
    Value::Object(out)
}

impl Rc {
    fn from(config: &Value) -> Self {
        let def = default_config()["router"].clone();
        let rc = shallow(&def, &config["router"]);
        let models = shallow(&def["models"], &rc["models"]);
        let ceilings = shallow(&def["ceilings"], &rc["ceilings"]);
        let num = |v: &Value, d: &Value| v.as_f64().or(d.as_f64()).unwrap_or(0.0);
        Self {
            ceil5: num(&ceilings["fiveHour"], &def["ceilings"]["fiveHour"]),
            ceil5_large: num(&ceilings["fiveHourLarge"], &def["ceilings"]["fiveHourLarge"]),
            ceil7: num(&ceilings["weekly"], &def["ceilings"]["weekly"]),
            per_pct: num(&rc["tokensPerPct"], &def["tokensPerPct"]),
            per_pct_weekly: rc["tokensPerPctWeekly"].as_f64().filter(|w| *w != 0.0),
            free_order: rc["freeOrder"].as_array().or(def["freeOrder"].as_array()).into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect(),
            free_max: num(&rc["freeMaxTokens"], &def["freeMaxTokens"]),
            models,
        }
    }

    fn model(&self, family: &str, tier: &str) -> String {
        let def = &default_config()["router"]["models"][family][tier];
        self.models[family][tier].as_str().or(def.as_str()).unwrap_or("").to_string()
    }
}

/// Custo medido de verdade vence o valor fixo do config (o `_ctx` do `engine.js`).
pub fn with_calibration(config: &Value, r: &Ratios) -> Value {
    let mut cfg = config.clone();
    let mut router = config["router"].as_object().cloned().unwrap_or_else(Map::new);
    if let Some(f) = r.five_hour.filter(|v| *v != 0) {
        router.insert("tokensPerPct".into(), f.into());
    }
    if let Some(w) = r.weekly.filter(|v| *v != 0) {
        router.insert("tokensPerPctWeekly".into(), w.into());
    }
    if let Some(o) = cfg.as_object_mut() {
        o.insert("router".into(), Value::Object(router));
    }
    cfg
}

/// Número como o JS imprime (`2`, `1.5`).
fn n(x: f64) -> String {
    format!("{x}")
}

fn cost_pct(est: u64, per_pct: f64) -> f64 {
    (est as f64 / per_pct.max(1.0) * 10.0).round() / 10.0
}

type Check = (bool, String);

/// Uma cota paga aguenta a tarefa com margem?
fn paid_margin(quota: &Value, est: u64, size: &str, rc: &Rc, unlimited: bool) -> Check {
    if unlimited {
        return (true, "ilimitado".into());
    }
    let status = quota["status"].as_str().unwrap_or("");
    if !quota.is_object() || status == "expired" || status == "no_login" {
        return (false, if status == "expired" { "login expirado" } else { "sem login" }.into());
    }
    let Some(p5_now) = quota["fiveHourPct"].as_f64() else { return (false, "cota desconhecida".into()) };
    let p7_now = quota["weeklyPct"].as_f64().unwrap_or(0.0);
    let cost = cost_pct(est, rc.per_pct);
    // sem calibração da semanal, usa o custo do 5h (superestima: 1% da semana custa bem mais tokens)
    let cost7 = rc.per_pct_weekly.map(|w| cost_pct(est, w)).unwrap_or(cost);
    let ceil5 = if size == "large" { rc.ceil5_large } else { rc.ceil5 };
    if p5_now + cost > ceil5 {
        return (false, format!("5h {}% + ~{}% > {}%", p5_now.round(), n(cost), n(ceil5)));
    }
    if p7_now + cost7 > rc.ceil7 {
        return (false, format!("semanal {}% + ~{}% > {}%", p7_now.round(), n(cost7), n(rc.ceil7)));
    }
    (true, format!("5h {}% + ~{}%", p5_now.round(), n(cost)))
}

fn s<'a>(p: &'a Value, k: &str) -> &'a str {
    p[k].as_str().unwrap_or("")
}

pub fn is_free(p: &Value) -> bool {
    let tier = s(p, "tier");
    (if tier.is_empty() { "FREE" } else { tier }).eq_ignore_ascii_case("FREE")
}

fn has_key(p: &Value) -> bool {
    !s(p, "apiKey").trim().is_empty()
}

/// IA do Pool: tem chave? o formato da API serve para essa tarefa? cabe no contexto? ainda tem cota hoje?
fn custom_check(p: &Value, c: &Classification, rc: &Rc, u: Option<&Summary>) -> Check {
    let anthropic = s(p, "api") == "anthropic";
    let code = c.kind == "code_work";
    if !has_key(p) {
        return (false, "sem apiKey".into());
    }
    if !code && p["useForQuestions"] == false {
        return (false, "desligada em perguntas".into());
    }
    if anthropic && s(p, "model").is_empty() {
        return (false, "falta o modelo".into());
    }
    if code && !anthropic {
        return (false, "API OpenAI não edita código".into());
    }
    if c.needs_project && !anthropic {
        return (false, "precisa ler o projeto".into());
    }
    if is_free(p) && !anthropic && c.est_tokens as f64 > rc.free_max {
        return (false, format!("contexto ~{} tokens > {}", c.est_tokens, n(rc.free_max)));
    }
    let limit = u.and_then(|u| u.limit.map(|l| (l, u.used, u.remaining.unwrap_or(0.0))));
    if let Some((l, used, rem)) = limit {
        if rem <= 0.0 {
            return (false, format!("cota do dia acabou ({}/{})", n(used), n(l)));
        }
    }
    let left = limit.map(|(l, _, rem)| format!(" · resta {}/{}", n(rem), n(l))).unwrap_or_default();
    let head = if is_free(p) { "free disponível" } else if left.is_empty() { "paga (cota não medida)" } else { "paga" };
    (true, format!("{head}{left}"))
}

struct Cand {
    provider: String,
    model: String,
    mode: &'static str,
    free: bool,
    check: Check,
}

const KIND_LABEL: [(&str, &str); 3] = [("code_work", "trabalho de código"), ("code_question", "pergunta de código"), ("quick_question", "pergunta rápida")];

pub fn kind_label(kind: &str) -> &'static str {
    KIND_LABEL.iter().find(|(k, _)| *k == kind).map(|(_, l)| *l).unwrap_or("")
}

pub fn decide(c: &Classification, ctx: &Ctx) -> Decision {
    let rc = Rc::from(ctx.config);
    let empty = vec![];
    let providers = ctx.config["customProviders"].as_array().unwrap_or(&empty);
    let agy_unlimited = ctx.config["antigravity"]["enterpriseUnlimited"] == true;
    let code = c.kind == "code_work";

    let claude = |tier: &str| Cand {
        provider: "claude".into(),
        model: rc.model("claude", tier),
        mode: "execute",
        free: false,
        check: paid_margin(&ctx.quotas["claude"], c.est_tokens, c.size, &rc, false),
    };
    let agy = |tier: &str| Cand {
        provider: "antigravity".into(),
        model: rc.model("antigravity", tier),
        mode: "handoff",
        free: false,
        check: paid_margin(&ctx.quotas["antigravity"], c.est_tokens, c.size, &rc, agy_unlimited),
    };
    // IA do Pool (free ou paga). api "anthropic" roda pelo Claude Code (lê/edita projeto); "openai" só conversa
    let custom = |p: &Value| {
        let id = s(p, "id");
        let model = [s(p, "model"), s(p, "name"), id].into_iter().find(|x| !x.is_empty()).unwrap_or("");
        Cand { provider: id.into(), model: model.into(), mode: "execute", free: is_free(p), check: custom_check(p, c, &rc, ctx.usage.get(id)) }
    };

    let mut review = Review { by: ReviewBy::Nobody, pending: false, note: "sem revisão".into() };
    let chain: Vec<Cand> = if code {
        // regra: trabalho de código nunca vai para modelo free; pagas novas só se marcadas "usar em código"
        let code_customs = providers.iter().filter(|p| !is_free(p) && crate::util::truthy(&p["useForCode"]) && has_key(p)).map(custom);
        let tier = if c.size == "large" { "large" } else { "medium" };
        let chain = std::iter::once(claude(tier)).chain(code_customs).chain(std::iter::once(agy(tier))).collect();
        if c.size == "large" {
            review = Review { by: ReviewBy::Itself, pending: false, note: "o próprio modelo grande revisa ao final da execução".into() };
        } else {
            let big = claude("large");
            let by = ReviewBy::Model { provider: "claude".into(), model: big.model.clone() };
            review = if big.check.0 {
                Review { by, pending: false, note: format!("Opus revisa só o diff ({})", big.check.1) }
            } else {
                Review { by, pending: true, note: format!("revisão adiada: {}", big.check.1) }
            };
        }
        chain
    } else {
        // ordem: free (presets na ordem do config, depois as free novas com chave) → pagas novas marcadas → Haiku
        let extra_free = providers.iter().filter(|p| is_free(p) && !rc.free_order.iter().any(|id| id == s(p, "id")) && has_key(p)).map(|p| s(p, "id").to_string());
        let ids: Vec<String> = rc.free_order.iter().cloned().chain(extra_free).collect();
        // preset do freeOrder que o usuário removeu do Pool some da lista
        let free = ids.iter().filter_map(|id| providers.iter().find(|p| s(p, "id") == id)).map(custom);
        let paid: Vec<Cand> = if c.force_free { vec![] } else { providers.iter().filter(|p| !is_free(p) && p["useForQuestions"] != false && has_key(p)).map(custom).collect() };
        let haiku = (!c.force_free).then(|| claude("small"));
        free.chain(paid).chain(haiku).collect()
    };

    let mut attempts = vec![];
    let mut executor: Option<Executor> = None;
    for cand in chain {
        let key = if cand.free { cand.provider.clone() } else { format!("{}:{}", cand.provider, cand.model) };
        let (ok, note) = if ctx.cooldowns.get(&key).copied().unwrap_or(0) > ctx.now { (false, "em espera após erro/limite".to_string()) } else { cand.check };
        if ok && executor.is_none() {
            executor = Some(Executor { provider: cand.provider.clone(), model: cand.model.clone(), mode: cand.mode, free: cand.free, key });
        }
        attempts.push(Attempt { provider: cand.provider, model: cand.model, ok, note });
    }

    let head = format!("{}{}", kind_label(c.kind), if code { if c.size == "large" { " grande" } else { " pequena" } } else { "" });
    let reason = match &executor {
        None if c.force_free && !code => format!("{head}: nenhuma IA free disponível (!free) — cadastre uma apiKey ou tire o !free"),
        None => format!("{head}: nenhuma IA com margem agora — aguardar o reset da cota"),
        Some(ex) => {
            let first_ok = attempts.iter().position(|a| a.ok).unwrap_or(0);
            let skipped: Vec<String> = attempts[..first_ok].iter().map(|a| format!("{} ({})", a.model, a.note)).collect();
            format!(
                "{head} → {}{}{}",
                ex.model,
                if ex.mode == "handoff" { " (repasse manual)" } else { "" },
                if skipped.is_empty() { String::new() } else { format!(" · pulou {}", skipped.join(", ")) }
            )
        }
    };

    Decision {
        kind: c.kind,
        size: c.size,
        est_tokens: c.est_tokens,
        blocked: executor.is_none(),
        executor,
        review: if code { review } else { Review { by: ReviewBy::Nobody, pending: false, note: "sem revisão".into() } },
        attempts,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::super::classify::classify;
    use super::*;
    use crate::calibrate::QuotaCalibrator;
    use crate::usage::UsageTracker;
    use serde_json::json;
    use std::collections::HashSet;

    struct T {
        quotas: Value,
        config: Value,
        cooldowns: HashMap<String, i64>,
        usage: HashMap<String, Summary>,
    }

    fn base() -> T {
        T {
            quotas: json!({"claude": {"status": "ok", "fiveHourPct": 20, "weeklyPct": 30}, "antigravity": {"status": "ok", "fiveHourPct": 10, "weeklyPct": 10}}),
            config: json!({"antigravity": {"enterpriseUnlimited": false}, "customProviders": [{"id": "groq", "name": "Groq", "apiKey": "k"}]}),
            cooldowns: HashMap::new(),
            usage: HashMap::new(),
        }
    }

    impl T {
        fn decide(&self, c: &Classification) -> Decision {
            decide(c, &Ctx { quotas: &self.quotas, config: &self.config, cooldowns: &self.cooldowns, usage: &self.usage, now: 1000 })
        }
        /// `preview` do `router/index.js`: classifica sem projeto e decide
        fn preview(&self, text: &str) -> Decision {
            self.decide(&classify(text, 0, None))
        }
    }

    fn model(d: &Decision) -> &str {
        d.executor.as_ref().map(|e| e.model.as_str()).unwrap_or("")
    }
    fn provider(d: &Decision) -> &str {
        d.executor.as_ref().map(|e| e.provider.as_str()).unwrap_or("")
    }

    #[test]
    fn tarefa_grande_opus_executa_e_se_revisa() {
        let d = base().preview("refatorar a arquitetura do projeto inteiro");
        assert_eq!(model(&d), "opus");
        assert_eq!(d.review.by, ReviewBy::Itself);
    }

    #[test]
    fn tarefa_pequena_sonnet_executa_opus_revisa_o_diff() {
        let d = base().preview("corrige o bug no bar.js");
        assert_eq!(model(&d), "sonnet");
        assert_eq!(d.review.by, ReviewBy::Model { provider: "claude".into(), model: "opus".into() });
        assert!(!d.review.pending);
        assert!(d.reason.starts_with("trabalho de código pequena → sonnet"), "{}", d.reason);
    }

    #[test]
    fn codigo_nunca_vai_para_free() {
        let d = base().preview("corrige o bug no bar.js");
        assert!(d.attempts.iter().all(|a| a.provider != "groq"));
    }

    #[test]
    fn pergunta_vai_para_free_sem_revisao_e_sem_chave_cai_no_haiku() {
        assert_eq!(provider(&base().preview("como funciona essa função?")), "groq");
        let mut t = base();
        t.config = json!({"customProviders": [{"id": "groq", "apiKey": ""}]});
        let d = t.preview("como funciona essa função?");
        assert_eq!(model(&d), "haiku");
        assert_eq!(d.review.by, ReviewBy::Nobody);
    }

    #[test]
    fn cota_apertada_fallback_para_antigravity_e_revisao_adiada() {
        let mut t = base();
        t.quotas = json!({"claude": {"status": "ok", "fiveHourPct": 80, "weeklyPct": 30}, "antigravity": {"status": "ok", "fiveHourPct": 5, "weeklyPct": 5}});
        let d = t.preview("corrige o bug no bar.js");
        let ex = d.executor.as_ref().unwrap();
        assert_eq!((ex.provider.as_str(), ex.mode), ("antigravity", "handoff"));
        assert!(d.review.pending);
        assert_eq!(d.attempts[0].note, "5h 80% + ~0.8% > 80%");
        assert!(d.reason.contains("(repasse manual) · pulou sonnet (5h 80% + ~0.8% > 80%)"), "{}", d.reason);
    }

    #[test]
    fn sem_margem_em_lugar_nenhum_bloqueia_codigo() {
        let mut t = base();
        t.quotas = json!({"claude": {"status": "ok", "fiveHourPct": 95, "weeklyPct": 95}, "antigravity": {"status": "ok", "fiveHourPct": 95, "weeklyPct": 95}});
        let d = t.preview("corrige o bug no bar.js");
        assert!(d.blocked);
        assert_eq!(d.reason, "trabalho de código pequena: nenhuma IA com margem agora — aguardar o reset da cota");
    }

    #[test]
    fn erro_429_recente_tira_o_free_da_vez() {
        let mut t = base();
        t.cooldowns.insert("groq".into(), 5000);
        let d = t.preview("como funciona essa função?");
        assert_eq!(model(&d), "haiku");
        assert_eq!(d.attempts[0].note, "em espera após erro/limite");
    }

    #[test]
    fn pergunta_que_cita_arquivo_do_projeto_le_o_projeto_e_pula_os_free() {
        let terms: HashSet<String> = ["telegram", "hook-server", "state-store"].map(String::from).into();
        let c = classify("como funciona o telegram?", 0, Some(&terms));
        assert_eq!(c.kind, "code_question");
        assert!(c.needs_project);
        assert_eq!(classify("como funciona o telegram?", 0, None).kind, "quick_question"); // sem projeto: pergunta geral
        let d = base().decide(&c);
        assert_eq!(model(&d), "haiku");
        assert_eq!(d.attempts[0].note, "precisa ler o projeto");
    }

    #[test]
    fn ias_novas_do_pool_free_em_perguntas_paga_em_codigo_so_se_marcada() {
        let providers = json!([
            {"id": "groq", "name": "Groq", "apiKey": ""},
            {"id": "cerebras-x", "name": "Cerebras", "tier": "FREE", "apiKey": "k"},
            {"id": "deepseek-y", "name": "DeepSeek", "tier": "PRO", "apiKey": "k", "api": "anthropic", "model": "deepseek-chat", "useForCode": true},
            {"id": "gpt-z", "name": "GPT", "tier": "PRO", "apiKey": "k", "api": "openai", "model": "gpt-x", "useForCode": true}
        ]);
        let mut t = base();
        t.config = json!({"customProviders": providers});
        // pergunta: groq sem chave → cerebras (free nova)
        assert_eq!(provider(&t.preview("como funciona essa função?")), "cerebras-x");
        // código com Claude sem margem → DeepSeek (paga, formato Anthropic, marcada); GPT (OpenAI) não edita
        t.quotas = json!({"claude": {"status": "ok", "fiveHourPct": 95, "weeklyPct": 30}, "antigravity": {"status": "ok", "fiveHourPct": 5, "weeklyPct": 5}});
        let d = t.preview("corrige o bug no bar.js");
        assert_eq!(provider(&d), "deepseek-y");
        assert_eq!(d.attempts.iter().find(|a| a.provider == "gpt-z").unwrap().note, "API OpenAI não edita código");
        assert!(!d.attempts.iter().any(|a| a.provider == "cerebras-x"), "free nunca entra em código");
        // sem marcar "usar em código", a paga não entra
        for p in t.config["customProviders"].as_array_mut().unwrap() {
            p["useForCode"] = json!(false);
        }
        assert_eq!(provider(&t.preview("corrige o bug no bar.js")), "antigravity");
    }

    /// Metade "política" do teste do Node "uso: ... pulo quando acaba".
    #[test]
    fn cota_do_dia_acabou_pula_a_free() {
        let mut u = UsageTracker::new(None);
        u.record("groq", 50, None, 1000);
        u.record("groq", 50, None, 1000);
        u.hit("groq", None, 1000); // 429 diário: aprende 2/dia
        let mut t = base();
        t.usage.insert("groq".into(), u.summary("groq", None, 1000));
        let d = t.preview("qual a capital da França?");
        assert!(!d.attempts[0].ok);
        assert_eq!(d.attempts[0].note, "cota do dia acabou (2/2)");
        assert_eq!(model(&d), "haiku");
    }

    #[test]
    fn force_free_sem_free_bloqueia_com_aviso() {
        let mut t = base();
        t.config = json!({"customProviders": []});
        let d = t.preview("!free qual a capital da França?");
        assert!(d.blocked);
        assert!(d.reason.contains("nenhuma IA free disponível (!free)"));
    }

    /// Metade "política" do teste do Node "calibração: custo da semanal": a razão medida pelo `QuotaCalibrator`
    /// chega à política. Sem a semanal calibrada, 88% da semana + custo do 5h passa de 90% e o Opus é pulado.
    #[test]
    fn calibracao_da_semanal_libera_o_opus() {
        let mut t = base();
        t.quotas = json!({"claude": {"status": "ok", "fiveHourPct": 10, "weeklyPct": 88}});
        t.config["router"] = json!({"tokensPerPct": 20000});
        let big = "refatorar a arquitetura do projeto inteiro";
        assert_ne!(model(&t.preview(big)), "opus");

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("s.jsonl"), "").unwrap();
        let mut cal = QuotaCalibrator::new(None, dir.path().to_path_buf());
        let q = |p5: f64, p7: f64| json!({"status": "ok", "fiveHourPct": p5, "weeklyPct": p7, "fiveHourResetsAt": 1000, "weeklyResetsAt": 9000});
        cal.on_quota(&q(10.0, 50.0), 1);
        cal.add_tokens(200_000.0);
        cal.on_quota(&q(20.0, 51.0), 2); // 10% no 5h, 1% na semana
        t.config = with_calibration(&t.config, &cal.ratios());
        assert_eq!((t.config["router"]["tokensPerPct"].as_i64(), t.config["router"]["tokensPerPctWeekly"].as_i64()), (Some(20_000), Some(200_000)));
        assert_eq!(model(&t.preview(big)), "opus");
    }

    #[test]
    fn calibracao_vazia_mantem_o_config() {
        let cfg = json!({"router": {"tokensPerPct": 123, "x": 1}, "y": 2});
        assert_eq!(with_calibration(&cfg, &Ratios { five_hour: None, weekly: None, samples: 0 }), cfg);
    }
}
