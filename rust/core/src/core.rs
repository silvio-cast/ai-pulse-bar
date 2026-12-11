//! Cola do núcleo: junta config, estado, uso, Telegram, decisões e servidor de hooks.
//! É o que a casca (Tauri, fase 2) instancia. Equivale ao pedaço do `main.js` que não é janela.

use crate::config::{load_config, save_config};
use crate::decisions::Decisions;
use crate::hook_server::{bind, serve, OnCommand, ServerCtx};
use crate::state_store::{StateStore, StoreEvent};
use crate::telegram::{GetConfig, Telegram};
use crate::usage::UsageTracker;
use serde_json::Value;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::task::JoinHandle;

pub struct Core {
    pub dir: PathBuf,
    pub config: Arc<RwLock<Value>>,
    pub store: Arc<Mutex<StateStore>>,
    pub usage: Arc<Mutex<UsageTracker>>,
    pub telegram: Arc<Telegram>,
    pub decisions: Arc<Decisions>,
}

impl Core {
    /// `dir` = pasta de dados (`%APPDATA%\ai-pulse-bar` no app; uma pasta temporária nos testes).
    /// `api_base` = URL da Bot API (`None` = a oficial).
    pub fn new(dir: &Path, api_base: Option<String>) -> Self {
        let config = Arc::new(RwLock::new(load_config(dir)));
        let get_config: GetConfig = {
            let c = config.clone();
            Arc::new(move || c.read().unwrap().clone())
        };
        let store = Arc::new(Mutex::new(StateStore::new()));
        let usage = Arc::new(Mutex::new(UsageTracker::new(Some(dir.join("router-usage.json")))));
        let telegram = Telegram::new(get_config.clone(), Some(dir.join("telegram-alerts.json")), Some(usage.clone()), api_base);
        let decisions = Decisions::new(telegram.clone(), get_config, store.clone());
        Self { dir: dir.to_path_buf(), config, store, usage, telegram, decisions }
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

    /// Escuta botões e comandos do Telegram.
    pub fn start_telegram_polling(&self) -> Option<JoinHandle<()>> {
        let dec = self.decisions.clone();
        self.telegram.start_polling(Arc::new(move |a, id, rest| dec.decide(a, id, rest)))
    }

    /// Abre o servidor de hooks. `port` 0 = qualquer porta livre (testes). `on_command("reload")` pede recarregar as janelas.
    pub async fn start_hook_server(&self, port: u16, on_command: OnCommand) -> std::io::Result<(SocketAddr, JoinHandle<()>)> {
        let listener = bind(port).await?;
        let addr = listener.local_addr()?;
        let store = self.store.clone();
        let ctx = ServerCtx {
            on_event: Arc::new(move |source, payload| store.lock().unwrap().handle_hook_event(source, &payload)),
            on_command,
            router: Some(self.decisions.clone()),
        };
        Ok((addr, serve(listener, ctx)))
    }
}
