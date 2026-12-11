//! Núcleo do AI Pulse Bar em Rust (fase 1): estado, servidor de hooks, Telegram, uso das IAs free.
//! Sem janela e sem binário: a casca (Tauri) entra na fase 2.

pub mod config;
pub mod json_file;
pub mod util;
pub mod openai_compat;
pub mod usage;
pub mod state_store;
pub mod telegram;
pub mod decisions;
pub mod hook_server;
pub mod core;
pub use core::Core;
