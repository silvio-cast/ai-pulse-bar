//! Núcleo do AI Pulse Bar em Rust (fases 1 e 2): estado, hooks, Telegram, cotas, calibração, instalador de hooks.
//! Sem janela: a casca (Tauri) entra na fase 3.

pub mod config;
pub mod json_file;
pub mod util;
pub mod openai_compat;
pub mod usage;
pub mod state_store;
pub mod telegram;
pub mod decisions;
pub mod hook_server;
pub mod claude;
pub mod antigravity;
pub mod calibrate;
pub mod hooks_installer;
pub mod layout;
pub mod core;
pub use core::Core;
