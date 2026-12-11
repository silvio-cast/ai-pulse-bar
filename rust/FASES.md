# Migração do AI Pulse Bar para Rust: fases

Meta: sair do Electron + Node e entregar **um `.exe`** (Tauri + núcleo em Rust) que o usuário instala sem copiar o repositório.
A interface atual (`src/renderer/*.html|js`) é reaproveitada. O app Node continua sendo o principal até o Rust igualar o comportamento dele.

| Fase | Conteúdo | Estado |
|------|----------|--------|
| 1 | Núcleo: config, estado das sessões, servidor de hooks, Telegram (avisos, resumo, `/ask`, permissões, perguntas), decisões, uso das IAs free | **feita** |
| 2 | Cotas e hooks no núcleo: leitura da cota do Claude e do Antigravity, calibração, instalador de hooks, `hook-sender` em Rust, temporizadores | próxima |
| 3 | Casca Tauri: barra, painel, bandeja, IPC. **Corrigir a barra que sai do lugar (fica acima da barra de tarefas) e deixar as bordas arredondadas** | |
| 4 | Roteador (classify, policy, engine, git, claude-cli, sensitive) e o comando `pulse` em Rust | |
| 5 | Empacotar: instalador/`.exe` portátil, zip, README, release | |

## Estado depois da fase 1

Workspace em `rust/`, biblioteca `rust/core` (crate `aipulse-core`), **sem binário ainda**. Teste: `cd rust && cargo test`
(primeira compilação ~1,5 min; **29 testes**: 14 unitários + 7 em `tests/server.rs` + 8 em `tests/telegram.rs`). `cargo clippy --all-targets` sem avisos.
No raiz, `npm test` continua com **20 testes** (app Node intacto).

| Módulo | O que faz | Porta de |
|--------|-----------|----------|
| `util` | `cut_chars`/`tail_chars` (limites por caractere), `escape_html`, `basename`, `truthy`, `first_str` | |
| `json_file`, `config` | config como `serde_json::Value` + `deep_merge`; `load_config`/`save_config` (dir injetável) | `services/config.js`, `router/json-file.js` |
| `usage` | `UsageTracker` (relê o arquivo antes de gravar), `parse_rate_headers`, `day_key` | `router/usage.js` |
| `openai_compat` | cliente das IAs free (`/chat/completions`) | `router/providers/openai-compat.js` |
| `state_store` | sessões, feed, cotas, `snapshot()` (JSON igual ao que a interface lê), `describe_tool`, canal de eventos (`subscribe`) | `services/state-store.js` |
| `telegram` | tudo do Telegram; `api_base` injetável; `start_polling` | `services/telegram.js` |
| `decisions` | aprovações do `pulse`, permissões e perguntas do Claude Code (hook pendurado até o clique/prazo) | pedaço do `main.js` |
| `hook_server` | axum em 127.0.0.1: `/health`, `/reload`, `/hook*`, `/router/*` | `services/hook-server.js` |
| `core` | `Core::new(dir, api_base)` junta tudo; `start_background()`, `start_telegram_polling()`, `start_hook_server(port, on_command)`, `set_config()` | |

### Invariantes (não quebre)

1. **Protocolo do servidor de hooks igual ao do Node.** O `scripts/hook-sender.mjs` e o `pulse` (Node) já falam assim: `/hook*` aceita qualquer content-type (512 KB, JSON ruim ainda responde 200); `/router/*` POST só com `application/json` (415 senão, 400 "JSON inválido", 256 KB); id de aprovação `[\w-]{1,40}`; `/router/permission` pode ficar aberta por minutos (nenhum timeout).
2. **Nunca fatie texto com `&s[..n]`.** O Rust entra em pânico no meio de `ç`, `ã`, emoji. Use `cut_chars`/`tail_chars`. Todo limite (4000, 3500, 2800, 1500, 800, 140, 90, 50, 190, 600, 6000) conta caracteres.
3. **Config é `Value`, não struct.** App Node e Rust compartilham `%APPDATA%\ai-pulse-bar\config.json`; uma struct apagaria chaves desconhecidas (`useForCode`, `dailyLimit`, `baseUrl`, `router`...).
4. **Arquivos de estado no mesmo formato do Node** (`router-usage.json`, `telegram-alerts.json`): os dois apps podem ler o mesmo.
5. `callback_data` do Telegram ≤ 64 bytes (há teste).
6. Só o chat configurado manda comando ou clica em botão. Texto solto é ignorado.
7. Na 1ª volta do `getUpdates` o polling só marca o ponto de partida: **não executa** o que ficou parado com o app fechado (bug achado e corrigido nos dois lados).

### Regras de convivência e de teste

- **Nunca** rode nada que fale com o bot real do Telegram, escreva em `%APPDATA%\ai-pulse-bar` ou em `~/.claude` / `~/.gemini` durante os testes. O app Node do usuário está rodando e lendo o bot: dois leitores dão erro 409 e quebram o que funciona. Testes usam pasta temporária, porta 0 e o servidor falso de `core/tests/common/mod.rs`.
- Só **um** app (Node ou Rust) roda por vez: a porta 47891 e o polling do Telegram são exclusivos.
- Rust 1.100 e cargo já instalados.

### Regras do usuário

- Responder em **português**.
- **Nunca** fazer commit/push sem pedido; nunca tocar `.env`/arquivos sigilosos nem expor chaves.
- Ao fechar uma versão: título `vX.Y.Z: tema`, notas do CHANGELOG e comandos com **tag anotada** (`git tag -a vX.Y.Z -m "vX.Y.Z"` + `git push --follow-tags`).
- `rust/target/` está no `.gitignore` (1,4 GB); confira antes de qualquer `git add -A`. O `Cargo.lock` deve ir para o git.

### Atalhos conscientes (`shortcut:`) da fase 1

- `/ask` sem memória de conversa; `/ia` volta ao automático ao reiniciar.
- AskUserQuestion: `multiSelect` e texto livre ("Other") caem no terminal.
- `day_key` usa o dia local (Gemini zera no horário do Pacífico, Groq tem janela móvel).
- Modelos padrão das IAs free fixos em `openai_compat.rs` (sobrescreva por `baseUrl`/`model` no config).
- Novo no Rust (não existia no Node): se o hook cair porque você respondeu no terminal, os botões viram "💻 Respondido no terminal".

### Pendente da fase 1 que vai para outras fases

Os ~11 testes do roteador/calibração de `src/router/policy.test.js` (classify, policy, 429, cota apertada, sigilosos, calibração, cooldown do `RouterEngine`) **não** foram portados; entram nas fases 2 (calibração) e 4 (resto).

---

## Prompt da fase 2 (copie e cole em um chat novo)

```
Estou migrando o AI Pulse Bar (app de barra de tarefas do Windows em Electron/Node, em c:\Projetos\ai-pulse-bar) para Rust + Tauri, em 5 fases, uma por chat. Esta é a FASE 2. Responda em português.

LEIA PRIMEIRO: rust/FASES.md (estado, invariantes, regras de convivência/teste, regras do usuário) e o código de rust/core/src. A FASE 1 está pronta e testada: `cd rust && cargo test` = 29 testes passando; `npm test` na raiz = 20. O app Node continua sendo o principal: não o quebre.

OBJETIVO DA FASE 2: levar para o núcleo Rust (biblioteca rust/core, sem janela) o que alimenta a barra de dados reais:
1. Leitura da cota do Claude: porte src/services/claude.js (fetchClaudeUsage, getLastClaudeQuota, keepLoginAlive). Descubra de onde vêm o token e a API lendo o JS. NÃO leia, imprima nem grave tokens/credenciais em log, teste ou commit. Teste com servidor falso.
2. Varredura do Antigravity: porte src/services/antigravity.js (cota por transcripts + sessões vivas) usando StateStore::update_quota e merge_polled_session (já existem). Teste com pasta temporária de transcripts.
3. Calibração: porte src/router/calibrate.js (QuotaCalibrator) com os testes "calibração: tokens das transcrições ÷ % que subiu; reset de janela não conta" e "calibração: custo da semanal" de src/router/policy.test.js. Ligue com Decisions::set_on_tokens.
4. Instalador de hooks: porte src/services/hooks-installer.js. Caminhos injetáveis (testes só em pasta temporária, NUNCA em ~/.claude ou ~/.gemini reais). Regras: marcador "ai-pulse-bar" no comando; remove as entradas antigas (inclusive as do hook-sender.mjs do Node) antes de gravar as novas; PermissionRequest com timeout 660; preserva os hooks de terceiros e as demais chaves do settings.json; status; desinstalar.
5. hook-sender em Rust: novo binário (rust/hook-sender, nome do executável deve conter "ai-pulse-bar", ex.: ai-pulse-bar-hook.exe) com o MESMO comportamento de scripts/hook-sender.mjs: lê o stdin com limite de 250 ms, POST em 127.0.0.1:<porta>/hook com timeout curto, sempre responde JSON válido e nunca trava a IA; para o evento PermissionRequest do Claude espera /router/permission (até 650 s) e imprime hookSpecificOutput.decision (behavior, message no deny, updatedInput); antigravity devolve {"decision":"allow"} em PreToolUse/Stop. Teste de integração contra o hook_server real do núcleo (porta 0).
6. Temporizadores no Core (equivalentes ao main.js): varredura do Antigravity a cada 8 s, cota a cada config.quotaIntervalSecs (padrão 60), tick a cada 5 s (já existe), e no evento Stop do hook rodar a varredura do Antigravity 600 ms depois. Mantenha a regra de alerta de cota (claude sempre; antigravity só se não for enterpriseUnlimited).

REGRAS: respeite todos os invariantes do FASES.md (limites de texto por caractere, config como Value, protocolo do servidor, nada de bot/APPDATA/~ reais nos testes). Uma peça por vez com `cargo test` entre elas. Rode `cargo clippy --all-targets` limpo. Teste em tudo o que for lógica nova. No fim `cargo test` e `npm test` devem passar.
NÃO faça commit/push sem eu pedir. Se eu pedir release, siga o formato do FASES.md.

AO TERMINAR: (a) atualize rust/FASES.md (marque a fase 2 como feita, atualize "Estado", módulos, nº de testes, atalhos e pendências); (b) escreva o prompt da FASE 3 (casca Tauri: barra, painel, bandeja, IPC, e corrigir a barra que sai do lugar ficando acima da barra de tarefas + bordas arredondadas) no mesmo formato deste, com contexto do que está pronto e testado, as fases que faltam, as regras e ESTA MESMA instrução de, no final, escrever o prompt da fase seguinte; (c) cole o prompt da fase 3 na resposta final para eu copiar.
```
