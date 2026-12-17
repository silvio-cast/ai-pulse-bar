//! Cola do núcleo: junta config, estado, uso, Telegram, decisões e servidor de hooks.
//! É o que a casca (Tauri, fase 3) instancia. Equivale ao pedaço do `main.js` que não é janela.

use crate::antigravity::{self, default_brain_dir};
use crate::calibrate::QuotaCalibrator;
use crate::claude::{default_claude_dir, ClaudeUsage};
use crate::config::{load_config, save_config};
use crate::decisions::Decisions;
use crate::hook_server::{bind, serve, OnCommand, ServerCtx};
use crate::state_store::{StateStore, StoreEvent};
use crate::telegram::{GetConfig, Telegram};
use crate::usage::UsageTracker;
use crate::util::now_ms;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::task::JoinHandle;

/// De onde vêm as cotas. `Default` = o usuário real (`~/.gemini`, `~/.claude`, API da Anthropic); os testes trocam por pastas temporárias.
pub struct Sources {
    pub brain_dir: PathBuf,
    pub claude_dir: PathBuf,
    pub usage_url: Option<String>,
}

impl Default for Sources {
    fn default() -> Self {
        Self { brain_dir: default_brain_dir(), claude_dir: default_claude_dir(), usage_url: None }
    }
}

/// Leitores de cota (Claude e Antigravity) + calibração. Só rodam sozinhos depois de `Core::start_pollers`.
pub struct Pollers {
    store: Arc<Mutex<StateStore>>,
    config: Arc<RwLock<Value>>,
    brain_dir: PathBuf,
    pub claude: ClaudeUsage,
    pub calibrator: Mutex<QuotaCalibrator>,
    /// liga em `start_pollers`: sem isso o hook Stop não dispara varredura (testes não leem a pasta real)
    running: AtomicBool,
}

impl Pollers {
    /// Varredura das transcrições do Antigravity: cota + sessões vivas.
    pub async fn refresh_antigravity(self: &Arc<Self>) {
        let (cfg, brain) = (self.config.read().unwrap().clone(), self.brain_dir.clone());
        let scan = tokio::task::spawn_blocking(move || antigravity::scan(&cfg, &brain, now_ms())).await;
        let mut st = self.store.lock().unwrap();
        match scan {
            Ok(s) => {
                for (id, sess) in &s.sessions {
                    st.merge_polled_session("antigravity", id, sess);
                }
                st.update_quota("antigravity", &s.quota);
            }
            Err(e) => st.update_quota("antigravity", &json!({"status": "error", "error": e.to_string()})),
        }
    }

    /// Cota do Claude + calibração (só amostra leitura boa e atual).
    pub async fn refresh_claude(self: &Arc<Self>) {
        let cfg = self.config.read().unwrap().clone();
        let quota = self.claude.fetch(&cfg, true).await;
        self.store.lock().unwrap().update_quota("claude", &quota);
        let me = self.clone();
        let _ = tokio::task::spawn_blocking(move || me.calibrator.lock().unwrap().on_quota(&quota, now_ms())).await;
    }
}

pub struct Core {
    pub dir: PathBuf,
    pub config: Arc<RwLock<Value>>,
    pub store: Arc<Mutex<StateStore>>,
    pub usage: Arc<Mutex<UsageTracker>>,
    pub telegram: Arc<Telegram>,
    pub decisions: Arc<Decisions>,
    pub pollers: Arc<Pollers>,
}

impl Core {
    /// `dir` = pasta de dados (`%APPDATA%\ai-pulse-bar` no app; uma pasta temporária nos testes).
    /// `api_base` = URL da Bot API (`None` = a oficial).
    pub fn new(dir: &Path, api_base: Option<String>) -> Self {
        Self::with_sources(dir, api_base, Sources::default())
    }

    pub fn with_sources(dir: &Path, api_base: Option<String>, src: Sources) -> Self {
        let config = Arc::new(RwLock::new(load_config(dir)));
        let get_config: GetConfig = {
            let c = config.clone();
            Arc::new(move || c.read().unwrap().clone())
        };
        let store = Arc::new(Mutex::new(StateStore::new()));
        let usage = Arc::new(Mutex::new(UsageTracker::new(Some(dir.join("router-usage.json")))));
        let telegram = Telegram::new(get_config.clone(), Some(dir.join("telegram-alerts.json")), Some(usage.clone()), api_base);
        let decisions = Decisions::new(telegram.clone(), get_config, store.clone());
        let calibrator = QuotaCalibrator::new(Some(dir.join("quota-calibration.json")), src.claude_dir.join("projects"));
        let pollers = Arc::new(Pollers {
            store: store.clone(),
            config: config.clone(),
            brain_dir: src.brain_dir,
            claude: ClaudeUsage::new(&src.claude_dir, src.usage_url),
            calibrator: Mutex::new(calibrator),
            running: AtomicBool::new(false),
        });
        // tokens que o `pulse` gastou entram na calibração (rodam sem transcrição)
        let p = pollers.clone();
        decisions.set_on_tokens(Arc::new(move |n| p.calibrator.lock().unwrap().add_tokens(n)));
        Self { dir: dir.to_path_buf(), config, store, usage, telegram, decisions, pollers }
    }

    pub fn config(&self) -> Value {
        self.config.read().unwrap().clone()
    }

    /// Salva e passa a valer na hora (o Telegram lê a config a cada uso).
    pub fn set_config(&self, next: &Value) -> std::io::Result<Value> {
        let merged = save_config(&self.dir, next)?;
        *self.config.write().unwrap() = merged.clone();
        Ok(merged)
    }

    /// Liga o que reage ao estado: avisos do Telegram, alerta de cota e o `tick` que aposenta sessões velhas.
    pub fn start_background(&self) -> Vec<JoinHandle<()>> {
        let mut rx = self.store.lock().unwrap().subscribe();
        let (tg, cfg) = (self.telegram.clone(), self.config.clone());
        let events = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(StoreEvent::Notify(ev)) => {
                        let tg = tg.clone();
                        tokio::spawn(async move { tg.handle_notification_event(&ev).await });
                    }
                    Ok(StoreEvent::Quota { provider, quota }) => {
                        // Antigravity ilimitado (enterprise) não precisa de alerta de cota
                        let unlimited = cfg.read().unwrap()["antigravity"]["enterpriseUnlimited"] == true;
                        if provider == "claude" || !unlimited {
                            let tg = tg.clone();
                            tokio::spawn(async move { tg.check_quota_warning(&provider, &quota).await });
                        }
                    }
                    Ok(StoreEvent::Change) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        let store = self.store.clone();
        let tick = tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(5));
            loop {
                every.tick().await;
                store.lock().unwrap().tick();
            }
        });
        vec![events, tick]
    }

    /// Liga a leitura das cotas: Antigravity a cada 8 s, Claude a cada `quotaIntervalSecs` (padrão 120, mínimo 60).
    /// A primeira leitura de cada um é imediata. Mostra já a última cota conhecida do Claude (velha) até chegar a nova.
    pub fn start_pollers(&self) -> Vec<JoinHandle<()>> {
        let p = self.pollers.clone();
        p.running.store(true, Ordering::SeqCst);
        let last = p.claude.stale_or("Aguardando a primeira leitura", Value::Null);
        if !last.is_null() {
            self.store.lock().unwrap().update_quota("claude", &last);
        }
        let ag = p.clone();
        let antigravity = tokio::spawn(async move {
            loop {
                ag.refresh_antigravity().await;
                tokio::time::sleep(Duration::from_secs(8)).await;
            }
        });
        let claude = tokio::spawn(async move {
            loop {
                p.refresh_claude().await;
                let secs = p.config.read().unwrap()["quotaIntervalSecs"].as_f64().filter(|s| *s > 0.0).unwrap_or(120.0).max(60.0);
                tokio::time::sleep(Duration::from_secs_f64(secs)).await;
            }
        });
        vec![antigravity, claude]
    }

    /// Escuta botões e comandos do Telegram.
    pub fn start_telegram_polling(&self) -> Option<JoinHandle<()>> {
        let dec = self.decisions.clone();
        self.telegram.start_polling(Arc::new(move |a, id, rest| dec.decide(a, id, rest)))
    }

    /// Abre o servidor de hooks. `port` 0 = qualquer porta livre (testes). `on_command("reload")` pede recarregar as janelas.
    pub async fn start_hook_server(&self, port: u16, on_command: OnCommand) -> std::io::Result<(SocketAddr, JoinHandle<()>)> {
        let listener = bind(port).await?;
        let addr = listener.local_addr()?;
        let (store, pollers) = (self.store.clone(), self.pollers.clone());
        let ctx = ServerCtx {
            on_event: Arc::new(move |source, payload| {
                let stop = payload["hookEventName"] == "Stop";
                store.lock().unwrap().handle_hook_event(source, &payload);
                // o Antigravity grava a transcrição um instante depois do Stop: relê a cota
                if stop && pollers.running.load(Ordering::SeqCst) {
                    let p = pollers.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                        p.refresh_antigravity().await;
                    });
                }
            }),
            on_command,
            router: Some(self.decisions.clone()),
        };
        Ok((addr, serve(listener, ctx)))
    }
}
