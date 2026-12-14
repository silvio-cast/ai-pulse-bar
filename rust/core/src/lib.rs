//! Núcleo do AI Pulse Bar em Rust: estado, hooks, Telegram, cotas, calibração, instalador de hooks e roteador.
//! Sem janela: a casca Tauri fica em `rust/app`.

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
pub mod router;
pub mod core;
pub use core::Core;
