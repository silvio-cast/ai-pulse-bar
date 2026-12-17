//! Telegram contra um servidor falso (Bot API + IA free). Nada aqui fala com a internet nem com o bot real.

use aipulse_core::state_store::{NotifyEv, NotifyKind, Session};
use aipulse_core::telegram::{Decision, Telegram};
use aipulse_core::usage::UsageTracker;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;
use common::start_mock;

fn cfg_with(base: &str, extra: Value) -> Arc<Mutex<Value>> {
    let mut cfg = json!({
        "telegram": {"enabled": true, "botToken": "TOKEN", "chatId": "1", "notifyOnDone": true, "notifyOnWaiting": true, "notifyOnQuotaWarning": true, "quotaWarningThreshold": 80, "minDurationSecs": 8},
        "customProviders": [
            {"id": "groq", "name": "Groq", "apiKey": "k", "baseUrl": format!("{base}/v1"), "model": "m"},
            {"id": "sem-chave", "name": "X", "apiKey": ""}
        ]
    });
    if let (Some(t), Some(e)) = (cfg["telegram"].as_object_mut(), extra.as_object()) {
        t.extend(e.clone());
    }
    Arc::new(Mutex::new(cfg))
}

fn notifier(cfg: &Arc<Mutex<Value>>, base: &str, state: Option<std::path::PathBuf>, usage: Option<Arc<Mutex<UsageTracker>>>) -> Arc<Telegram> {
    let c = cfg.clone();
    Telegram::new(Arc::new(move || c.lock().unwrap().clone()), state, usage, Some(base.to_string()))
}

fn done_ev(prompt: &str, last: &str, secs: i64) -> NotifyEv {
    NotifyEv {
        kind: NotifyKind::Done,
        provider: "claude".into(),
        session: Session {
            key: "claude:s".into(), provider: "claude".into(), session_id: "s".into(), project: "ai-pulse-bar".into(), model: "opus".into(),
            status: "done".into(), action: "".into(), last_prompt: prompt.into(), started_at: 0, updated_at: 0, finished_at: None, subagents: 0, source: "hook".into(),
        },
        reason: String::new(),
        duration_secs: secs,
        error: String::new(),
        last_message: last.into(),
        transcript_path: String::new(),
    }
}

async fn wait_until(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("condição não aconteceu a tempo");
}

#[tokio::test]
async fn aprovacao_tem_botoes_e_escapa_html() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    let r = t.send_approval(&json!({"id": "abc", "cwd": "C:\\Projetos\\demo", "model": "sonnet", "task": "corrige <b>", "files": [{"status": "M", "path": "a.js"}], "review": "APROVADO", "blockedFiles": []})).await;
    assert!(r.ok);
    let sent = &m.calls_of("sendMessage")[0];
    assert!(sent["text"].as_str().unwrap().contains("corrige &lt;b&gt;"));
    let data: Vec<&str> = sent["reply_markup"]["inline_keyboard"][0].as_array().unwrap().iter().map(|b| b["callback_data"].as_str().unwrap()).collect();
    assert_eq!(data, ["keep:abc", "discard:abc"]);
}

#[tokio::test]
async fn alerta_de_cota_nao_repete_depois_de_reiniciar() {
    let (m, base) = start_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tg.json");
    let cfg = cfg_with(&base, json!({}));
    let quota = json!({"fiveHourPct": 90, "fiveHourResetsAt": 9_999_999_999.0_f64, "weeklyPct": 10});
    notifier(&cfg, &base, Some(file.clone()), None).check_quota_warning("claude", &quota).await;
    notifier(&cfg, &base, Some(file), None).check_quota_warning("claude", &quota).await; // "reiniciou"
    assert_eq!(m.texts().len(), 1);
    assert!(m.texts()[0].contains("Janela de 5h") && m.texts()[0].contains("90%"));
}

#[tokio::test]
async fn ia_e_ask_so_com_comando_e_contam_no_uso() {
    let (m, base) = start_mock().await;
    let dir = tempfile::tempdir().unwrap();
    let usage = Arc::new(Mutex::new(UsageTracker::new(Some(dir.path().join("u.json")))));
    let t = notifier(&cfg_with(&base, json!({})), &base, None, Some(usage.clone()));

    let ia = t.handle_command("/ia").await;
    assert!(ia.contains("groq") && !ia.contains("sem-chave")); // sem chave não aparece
    assert!(t.handle_command("/ia nada").await.contains("desconhecida"));
    assert!(t.handle_command("/ia groq").await.contains("<b>groq</b>"));
    assert!(t.handle_command("/ask").await.starts_with("Use: /ask"));

    let r = t.handle_command("/ask@meubot teste").await;
    assert!(r.contains("<b>Groq</b>") && r.contains("▫️ <b>item</b> com <code>código</code>"), "{r}");
    let u = usage.lock().unwrap().summary("groq", None, aipulse_core::util::now_ms());
    assert_eq!((u.today_req, u.today_tokens), (1, 10)); // gasto das IAs free aparece no Pool
    assert!(m.calls_of("sendMessage").is_empty()); // handle_command só devolve texto
}

#[tokio::test]
async fn botoes_da_pergunta_cabem_no_limite_do_telegram() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    let q = json!({"question": "Qual?", "header": "Escolha", "options": [{"label": "A", "description": "primeira"}, {"label": "B ".repeat(40)}]});
    t.send_question("abcdef0123", 1, &q, 3).await;
    let call = &m.calls_of("sendMessage")[0];
    assert!(call["text"].as_str().unwrap().contains("(2/3)"));
    let rows = call["reply_markup"]["inline_keyboard"].as_array().unwrap();
    assert_eq!(rows.len(), 3); // 2 opções + terminal
    for r in rows {
        assert!(r[0]["callback_data"].as_str().unwrap().len() <= 64);
    }
    assert_eq!(rows[0][0]["callback_data"], "ask:abcdef0123:1:0");
}

#[tokio::test]
async fn aviso_de_terminou_resume_resposta_longa_e_manda_a_curta_inteira() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);

    // curta: vai inteira, título "Resposta", prompt numa linha só e sem as tags de colagem
    t.handle_notification_event(&done_ev("<pasted_content id=\"x\">faz\n  isso</pasted_content>", "pronto ✅ **feito**", 30)).await;
    let curta = m.texts().pop().unwrap();
    assert!(curta.contains("✅ <b>🟠 Claude Code terminou!</b>") && curta.contains("⏱ <b>Duração:</b> 30s"), "{curta}");
    assert!(curta.contains("📝 <i>\"faz isso\"</i>") && !curta.contains("pasted_content"), "{curta}");
    assert!(curta.contains("<b>Resposta</b>") && curta.contains("<b>feito</b>"), "{curta}");

    // longa: passa pela IA free ("Resumo") e a IA fala em lista
    let mut longa = done_ev("outro", &"x".repeat(700), 30);
    longa.session.session_id = "s2".into();
    t.handle_notification_event(&longa).await;
    let resumo = m.texts().pop().unwrap();
    assert!(resumo.contains("<b>Resumo</b>") && resumo.contains("▫️ <b>item</b>"), "{resumo}");

    // mesma sessão dentro de 5 s não repete; tarefa curta (<8 s) não avisa
    let n = m.texts().len();
    t.handle_notification_event(&done_ev("a", "b", 30)).await;
    let mut rapida = done_ev("a", "b", 3);
    rapida.session.session_id = "s3".into();
    t.handle_notification_event(&rapida).await;
    assert_eq!(m.texts().len(), n);
}

#[tokio::test]
async fn corte_do_prompt_no_cabecalho_nao_quebra_acento() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({"summarizeReply": false})), &base, None, None);
    t.handle_notification_event(&done_ev(&"ação🟢".repeat(40), "", 30)).await; // 200 caracteres, corta em 90
    let msg = m.texts().pop().unwrap();
    assert!(msg.contains(&format!("\"{}\"", "ação🟢".repeat(18))), "{msg}"); // 18 × 5 = 90
}

#[tokio::test]
async fn escuta_ignora_o_que_ficou_parado_so_aceita_o_chat_configurado_e_decide_os_botoes() {
    let (m, base) = start_mock().await;
    // ficou parado com o app fechado: NÃO pode executar
    *m.pending.lock().unwrap() = vec![json!({"update_id": 10, "message": {"chat": {"id": 1}, "text": "/ask velho"}})];
    let decided: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = decided.clone();
    let decide: aipulse_core::telegram::DecideFn = Arc::new(move |a, id, rest| {
        log.lock().unwrap().push(format!("{a}:{id}:{}", rest.join(",")));
        if a == "perm_allow" { Decision::ok(Some("✅ Permitido")) } else { Decision::err("expirou") }
    });
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    let h = t.start_polling(decide).unwrap();
    assert!(t.start_polling(Arc::new(|_, _, _| Decision::default())).is_none()); // um só ouvinte

    wait_until(|| !m.calls_of("getUpdates").is_empty()).await;
    m.queue.lock().unwrap().extend([
        json!({"update_id": 11, "message": {"chat": {"id": 999}, "text": "/ia groq"}}), // outro chat: ignora
        json!({"update_id": 12, "message": {"chat": {"id": 1}, "text": "oi sem barra"}}), // texto solto: ignora
        json!({"update_id": 13, "message": {"chat": {"id": 1}, "text": "/ia"}}),
        json!({"update_id": 14, "callback_query": {"id": "c1", "data": "perm_allow:ab12", "message": {"chat": {"id": 1}, "message_id": 55}}}),
        json!({"update_id": 15, "callback_query": {"id": "c2", "data": "ask:ab12:0:2", "message": {"chat": {"id": 1}, "message_id": 56}}}),
        json!({"update_id": 16, "callback_query": {"id": "c3", "data": "perm_allow:ab12", "message": {"chat": {"id": 999}, "message_id": 57}}}),
    ]);
    wait_until(|| m.calls_of("answerCallbackQuery").len() == 3).await;
    h.abort();

    let texts = m.texts();
    assert_eq!(texts.len(), 1, "{texts:?}"); // só o /ia do chat certo respondeu
    assert!(texts[0].contains("IA do /ask"));
    assert_eq!(*decided.lock().unwrap(), ["perm_allow:ab12:", "ask:ab12:0,2"]); // o clique de fora nem chega
    let edits = m.calls_of("editMessageReplyMarkup");
    assert_eq!(edits.len(), 1); // só o que deu certo troca os botões
    assert_eq!(edits[0]["reply_markup"]["inline_keyboard"][0][0]["text"], "✅ Permitido");
    let answers: Vec<String> = m.calls_of("answerCallbackQuery").iter().map(|b| b["text"].as_str().unwrap().to_string()).collect();
    assert_eq!(answers, ["✅ Permitido", "⚠️ expirou", "Não autorizado"]);
}

#[tokio::test]
async fn detectar_chat_pega_a_ultima_mensagem() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    assert_eq!(t.detect_chat_id("").await["ok"], false); // sem token
    let vazio = t.detect_chat_id("TOKEN").await; // bot sem mensagens
    assert_eq!(vazio["ok"], false);
    assert!(vazio["error"].as_str().unwrap().contains("/start"));
    m.queue.lock().unwrap().push(json!({"update_id": 1, "message": {"chat": {"id": 42, "first_name": "Ana", "last_name": "Silva"}}}));
    let r = t.detect_chat_id("TOKEN").await;
    assert_eq!((r["ok"].clone(), r["chatId"].clone(), r["name"].clone()), (json!(true), json!("42"), json!("Ana Silva")));
}

#[tokio::test]
async fn envio_tenta_de_novo_depois_de_429() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    m.busy.store(1, std::sync::atomic::Ordering::SeqCst);
    assert!(t.send_message("oi", None).await.ok);
    m.busy.store(2, std::sync::atomic::Ordering::SeqCst);
    let r = t.send_message("oi", None).await;
    assert!(!r.ok && r.error.unwrap().contains("Too Many"));
    assert_eq!(m.texts().len(), 4); // 2 tentativas em cada envio, nunca mais
}

#[tokio::test]
async fn pergunta_pelo_telegram_nao_repete_avisos() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    let waiting = |reason: &str| NotifyEv { kind: NotifyKind::Waiting, reason: reason.into(), ..done_ev("", "", 0) };
    t.handle_notification_event(&waiting("Esperando sua resposta")).await;
    assert_eq!(m.texts().len(), 0);
    // hook não passou pelo app: o aviso de permissão ainda chega
    t.handle_notification_event(&waiting("Claude needs your permission to use AskUserQuestion")).await;
    assert_eq!(m.texts().len(), 1);
    t.note_question("s");
    tokio::time::sleep(Duration::from_millis(5100)).await; // passa a janela de 5 s entre avisos
    t.handle_notification_event(&waiting("Claude needs your permission to use AskUserQuestion")).await;
    assert_eq!(m.texts().len(), 1);
}

#[tokio::test]
async fn outra_resposta_pede_o_texto_e_a_proxima_mensagem_vira_a_resposta() {
    let (m, base) = start_mock().await;
    let decided: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = decided.clone();
    let decide: aipulse_core::telegram::DecideFn = Arc::new(move |a, id, rest| {
        log.lock().unwrap().push(format!("{a}:{id}:{}", rest.join(",")));
        Decision::ok(Some("✅ minha resposta"))
    });
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    let h = t.start_polling(decide).unwrap();
    wait_until(|| !m.calls_of("getUpdates").is_empty()).await;
    m.queue.lock().unwrap().extend([
        json!({"update_id": 1, "callback_query": {"id": "c1", "data": "ask:ab12:0:w", "message": {"chat": {"id": 1}, "message_id": 56}}}),
        json!({"update_id": 2, "message": {"chat": {"id": 1}, "text": "  minha resposta "}}),
        json!({"update_id": 3, "message": {"chat": {"id": 1}, "text": "outro texto"}}), // já respondida: ignora
    ]);
    wait_until(|| m.texts().len() == 2).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    h.abort();
    assert_eq!(*decided.lock().unwrap(), ["ask:ab12:0,x,minha resposta"]); // o "w" não decide nada sozinho
    let texts = m.texts();
    assert!(texts[0].contains("Escreva sua resposta") && texts[1].contains("Resposta enviada"), "{texts:?}");
    assert_eq!(m.calls_of("sendMessage")[0]["reply_markup"]["force_reply"], true);
    let edits = m.calls_of("editMessageReplyMarkup");
    assert_eq!((edits.len(), edits[0]["message_id"].as_i64()), (1, Some(56))); // só a pergunta ganha o resultado
    assert_eq!(edits[0]["reply_markup"]["inline_keyboard"][0][0]["text"], "✅ minha resposta");
}

#[tokio::test]
async fn erro_de_rede_nao_vaza_o_token_do_bot() {
    let base = "http://127.0.0.1:1"; // porta fechada: conexão recusada
    let t = notifier(&cfg_with(base, json!({})), base, None, None);
    let r = t.send_message("oi", None).await;
    assert!(!r.ok);
    assert!(!r.error.unwrap().contains("TOKEN"));
    assert!(!t.detect_chat_id("TOKEN").await.to_string().contains("TOKEN"));
    assert!(!t.api("getMe", json!({}), Duration::from_secs(2)).await.unwrap_err().contains("TOKEN"));
}

#[tokio::test]
async fn segundo_alerta_em_95_sem_repetir_nem_duplicar() {
    let (m, base) = start_mock().await;
    let t = notifier(&cfg_with(&base, json!({})), &base, None, None);
    let q = |p: u32, reset: f64| json!({"fiveHourPct": p, "fiveHourResetsAt": reset, "weeklyPct": 10});
    t.check_quota_warning("claude", &q(90, 9_999_999_999.0)).await;
    t.check_quota_warning("claude", &q(96, 9_999_999_999.0)).await; // sobe para o crítico
    t.check_quota_warning("claude", &q(97, 9_999_999_999.0)).await; // já avisado
    assert_eq!(m.texts().len(), 2);
    assert!(m.texts()[1].contains("Cota quase no fim") && m.texts()[1].contains("96%"));
    // janela nova que já nasce em 98%: uma mensagem só, a crítica
    t.check_quota_warning("claude", &q(98, 8_888_888_888.0)).await;
    t.check_quota_warning("claude", &q(98, 8_888_888_888.0)).await;
    assert_eq!(m.texts().len(), 3);
}
