# Migração do AI Pulse Bar para Rust: fases

Meta: sair do Electron + Node e entregar **um `.exe`** (Tauri + núcleo em Rust) que o usuário instala sem copiar o repositório.
A interface atual (`src/renderer/*.html|js`) é reaproveitada. O app Node continua sendo o principal até o Rust igualar o comportamento dele.

| Fase | Conteúdo | Estado |
|------|----------|--------|
| 1 | Núcleo: config, estado das sessões, servidor de hooks, Telegram (avisos, resumo, `/ask`, permissões, perguntas), decisões, uso das IAs free | **feita** |
| 2 | Cotas e hooks no núcleo: leitura da cota do Claude e do Antigravity, calibração, instalador de hooks, `hook-sender` em Rust, temporizadores | **feita** |
| 3 | Casca Tauri: barra, painel, bandeja, IPC. **Corrigir a barra que sai do lugar (fica acima da barra de tarefas) e deixar as bordas arredondadas** | próxima |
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

## Estado depois da fase 2

Workspace com 2 crates: `core` (biblioteca `aipulse-core`) e `hook-sender` (binário `ai-pulse-bar-hook.exe`). Teste: `cd rust && cargo test` = **57 testes**
(27 unitários + 5 `tests/claude.rs` + 4 `tests/pollers.rs` + 7 `tests/server.rs` + 8 `tests/telegram.rs` + 6 em `hook-sender/tests/sender.rs`, que roda o .exe de verdade).
`cargo clippy --all-targets` sem avisos. No raiz, `npm test` = 20 (app Node intacto). `serde_json` agora com `preserve_order` (o instalador não embaralha as chaves do `settings.json` do usuário).

| Módulo | O que faz | Porta de |
|--------|-----------|----------|
| `claude` | `ClaudeUsage`: cota 5h/semanal pela API OAuth (token só no cabeçalho, nunca logado), cache `.ai-pulse-quota-cache.json`, `keepLoginAlive` (`claude.cmd auth status`), "stale" em vez de apagar | `services/claude.js` |
| `antigravity` | `scan(cfg, brain_dir, now_ms)`: cota por transcrições (janela ancorada ou móvel) + sessões vivas | `services/antigravity.js` |
| `calibrate` | `QuotaCalibrator`: tokens por 1% (5h e semanal), mesmo `quota-calibration.json` do Node | `router/calibrate.js` |
| `hooks_installer` | `HooksInstaller`: instalar/status/desinstalar, caminhos injetáveis (`for_home`) | `services/hooks-installer.js` |
| `core` | `Core::with_sources(dir, api_base, Sources)`; `start_pollers()` (Antigravity 8 s, Claude `quotaIntervalSecs`, mín. 30); Stop → varredura em 600 ms; `set_on_tokens` ligado à calibração | trecho do `main.js` |
| `hook-sender/` | binário sem dependências (só `std` + `serde_json`), mesmo comportamento do `hook-sender.mjs` | `scripts/hook-sender.mjs` |

Como a casca usa: `Core::new(&app_data_dir(), None)`, `start_background()`, `start_pollers()`, `start_telegram_polling()`, `start_hook_server(config.hookPort, on_command)`;
hooks pelo `HooksInstaller::for_current_user()` (o `ai-pulse-bar-hook.exe` tem de ficar **ao lado do executável do app**).
`Core::new` aponta para `~/.claude` e `~/.gemini` reais, mas **nada lê enquanto não chamar `start_pollers()`**; testes usam `with_sources` com pasta temporária.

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
- **Branches:** trabalhar sempre na `rust` (fluxo `rust → dev → main`, por PR, só depois de eu testar e aprovar). `main` e `dev` não recebem commit direto.
- **Nunca** fazer commit/push sem pedido; nunca tocar `.env`/arquivos sigilosos nem expor chaves.
- Ao fechar uma versão: título `vX.Y.Z: tema`, notas do CHANGELOG e comandos com **tag anotada** (`git tag -a vX.Y.Z -m "vX.Y.Z"` + `git push --follow-tags`).
- `rust/target/` está no `.gitignore` (1,4 GB); confira antes de qualquer `git add -A`. O `Cargo.lock` deve ir para o git.

### Atalhos conscientes (`shortcut:`) da fase 1

- `/ask` sem memória de conversa; `/ia` volta ao automático ao reiniciar.
- AskUserQuestion: `multiSelect` e texto livre ("Other") caem no terminal.
- `day_key` usa o dia local (Gemini zera no horário do Pacífico, Groq tem janela móvel).
- Modelos padrão das IAs free fixos em `openai_compat.rs` (sobrescreva por `baseUrl`/`model` no config).
- Novo no Rust (não existia no Node): se o hook cair porque você respondeu no terminal, os botões viram "💻 Respondido no terminal".

### Atalhos conscientes (`shortcut:`) da fase 2

- Um peso só para todos os modelos na calibração (cache = 10%); pesar por modelo se ficar conservador demais.
- `hooks_installer` não limpa hook antigo do Antigravity que esteja em OUTRA chave do `hooks.json` (só a chave `ai-pulse-bar`).
- `hook-sender` fala HTTP/1.1 cru por `TcpStream` (sem chunked): serve para o nosso servidor, que responde com Content-Length.
- Datas das transcrições/âncora só em RFC 3339 (o `Date.parse` do JS aceitava mais formatos).
- A varredura do Antigravity relê as transcrições inteiras a cada 8 s (igual ao Node).
- Node e Rust gravam o mesmo `quota-calibration.json`: rode só um app por vez.
- Melhoria sobre o Node: o instalador NÃO sobrescreve `settings.json`/`hooks.json` ilegível (o Node recomeçava do zero e apagava tudo) e só remove o NOSSO handler de uma entrada compartilhada com hook de terceiro.

### Pendente
- **Razões da calibração sem consumidor**: `QuotaCalibrator::ratios()` existe e é testada, mas a política que as usa (`tokensPerPct`/`tokensPerPctWeekly`) é da fase 4, junto com a metade "política" do teste Node "calibração: custo da semanal".
- O `ai-pulse-bar-hook.exe` ainda não é empacotado (fase 5). Por ora: `cargo build -p aipulse-hook-sender --release` gera em `rust/target/release/`.
- Nada foi testado com o Claude Code/Antigravity reais (só servidores falsos e pastas temporárias): validar na fase 3, com o app Node fechado.

### Pendente da fase 1 que vai para outras fases

Os ~11 testes do roteador/calibração de `src/router/policy.test.js` (classify, policy, 429, cota apertada, sigilosos, calibração, cooldown do `RouterEngine`) **não** foram portados; a calibração entrou na fase 2; o resto, na fase 4.

---

## Prompt da fase 3 (copie e cole em um chat novo)

```
Estou migrando o AI Pulse Bar (app de barra de tarefas do Windows em Electron/Node, em c:\Projetos\ai-pulse-bar) para Rust + Tauri, em 5 fases, uma por chat. Esta é a FASE 3. Responda em português.

LEIA PRIMEIRO: rust/FASES.md (estado, módulos, invariantes, regras de convivência/teste, atalhos e pendências, regras do usuário) e o código de rust/core/src. As FASES 1 e 2 estão prontas e testadas: `cd rust && cargo test` = 57 testes passando (+ `cargo clippy --all-targets` limpo); `npm test` na raiz = 20. O app Node continua sendo o principal até o Rust igualar o comportamento dele: não o quebre.

O QUE JÁ EXISTE (núcleo Rust, sem janela): config (Value), estado das sessões (`StateStore::snapshot()` já no JSON que a interface lê), servidor de hooks 127.0.0.1, Telegram completo, decisões (permissões/perguntas/aprovações do `pulse`), uso das IAs free, cota do Claude (`ClaudeUsage`), varredura do Antigravity, calibração, instalador de hooks (`HooksInstaller`), binário `ai-pulse-bar-hook.exe` e temporizadores (`Core::start_pollers`). A fachada é `aipulse_core::Core` (`new`, `start_background`, `start_pollers`, `start_telegram_polling`, `start_hook_server(port, on_command)`, `set_config`, `store`, `pollers`, `decisions`).
FASES QUE FALTAM: 3 (esta) casca Tauri; 4 roteador (classify, policy, engine, git, claude-cli, sensitive) + comando `pulse` em Rust, incluindo a metade "política" do teste "calibração: custo da semanal" e os ~11 testes de `src/router/policy.test.js` ainda não portados; 5 empacotar (instalador/.exe portátil, zip, README, release).

OBJETIVO DA FASE 3: casca Tauri (novo crate em rust/, ex.: rust/app, membro do workspace) que reaproveita a interface atual (src/renderer/bar.html|js|css e panel.html|js|css) SEM reescrevê-la:
1. Janelas: barra (sem borda, transparente, sempre no topo, fora da barra de tarefas) e painel (abre perto da barra; fecha ao clicar fora/ESC), como em src/main.js (resolveBarBounds, getDefaultBarBounds, posição salva em config.barPosition, DPI fracionado: não deixar a janela "crescer").
2. **CORRIGIR dois defeitos do app Node**: (a) a barra sai do lugar e fica ACIMA da barra de tarefas (reposicionamento errado: usar a área de trabalho/monitor corretos, reagir a mudança de DPI/resolução/barra de tarefas, e re-ancorar); (b) **bordas arredondadas** reais (janela transparente + CSS, sem cantos retos aparecendo no Windows 10/11).
3. Bandeja do sistema (menu: mostrar/ocultar, recarregar, redefinir posição, sair), instância única (a porta 47891 e o polling do Telegram são exclusivos: se já houver outro app rodando, avisar e sair), iniciar com o Windows (config.startWithWindows).
4. IPC: o mesmo contrato do src/preload.js (window.pulseApi: onStateUpdate, onSwitchTab, getInitialState, getConfig, saveConfig, refreshQuotas, togglePanel, closePanel, moveBarBy, saveBarPosition, resetBarPosition, getHooksStatus, installHooks, uninstallHooks, detectTelegramChat, testTelegram, simulateDemo, selectActiveProvider, quit, version), implementado com comandos/eventos do Tauri e uma pequena ponte JS que expõe `window.pulseApi`. Ligue o evento do store (`subscribe`) a "state:update". `/reload` do servidor de hooks recarrega as janelas.
5. Ligar o Core no startup (ver "Como a casca usa" no FASES.md) e fechar tudo no sair. Os hooks instalados apontam para o `ai-pulse-bar-hook.exe` ao lado do executável do app.
6. Validar com o app Node FECHADO: abrir o app Rust, ver cotas reais do Claude e do Antigravity na barra, sessões ao vivo por hook, painel e Telegram. Não rode os dois ao mesmo tempo. Se não der para testar algo sem o usuário (ex.: Telegram real, clicar), diga o que ficou para ele validar em vez de afirmar que funciona.

REGRAS: respeite todos os invariantes do FASES.md (limites de texto por caractere, config como Value, protocolo do servidor, nada de bot/APPDATA/~ reais nos testes automatizados; token e credenciais nunca em log/teste/commit). Uma peça por vez com `cargo test` entre elas. Rode `cargo clippy --all-targets` limpo. Teste em tudo o que for lógica nova (ex.: cálculo da posição da barra a partir de área de trabalho/DPI como função pura testável). No fim `cargo test` e `npm test` devem passar.
BRANCHES: trabalhe SEMPRE na branch `rust` (confira com `git branch --show-current` antes de qualquer commit; se não estiver nela, `git checkout rust`). Fluxo: rust → dev → main. Nunca commite direto na `dev` nem na `main`; só passam para elas por PR depois de eu testar e aprovar.
NÃO faça commit/push sem eu pedir. Se eu pedir release, siga o formato do FASES.md.

AO TERMINAR: (a) atualize rust/FASES.md (marque a fase 3 como feita, atualize "Estado", módulos, nº de testes, atalhos e pendências); (b) escreva o prompt da FASE 4 (roteador em Rust: classify, policy, engine, git, claude-cli, sensitive, e o comando `pulse`; portar os testes de src/router/policy.test.js ainda pendentes e ligar as razões de `QuotaCalibrator::ratios()` à política) no mesmo formato deste, com contexto do que está pronto e testado, as fases que faltam, as regras (inclusive a regra de BRANCHES acima) e ESTA MESMA instrução de, no final, escrever o prompt da fase seguinte; (c) cole o prompt da fase 4 na resposta final para eu copiar.
```
