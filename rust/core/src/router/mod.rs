//! Roteador (fase 4): classifica o pedido, decide quem executa e executa (perguntas e trabalho de código com
//! diff + revisão + aprovação). Porta de `src/router`. Usado pelo `pulse.exe` e pelo "Testar" do painel.

pub mod classify;
pub mod policy;
pub mod sensitive;
pub mod git;
pub mod claude_cli;
pub mod engine;
