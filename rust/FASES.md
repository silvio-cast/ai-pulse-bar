# Migração do AI Pulse Bar para Rust: fases

Meta: sair do Electron + Node e entregar **um `.exe`** (Tauri + núcleo em Rust) que o usuário instala sem copiar o repositório.
A interface atual (`src/renderer/*.html|js`) é reaproveitada. O app Node continua sendo o principal até o Rust igualar o comportamento dele.

| Fase | Conteúdo | Estado |
|------|----------|--------|
| 1 | Núcleo: config, estado das sessões, servidor de hooks, Telegram (avisos, resumo, `/ask`, permissões, perguntas), decisões, uso das IAs free | **feita** |
| 2 | Cotas e hooks no núcleo: leitura da cota do Claude e do Antigravity, calibração, instalador de hooks, `hook-sender` em Rust, temporizadores | **feita** |
| 3 | Casca Tauri: barra, painel, bandeja, IPC. **Corrigir a barra que sai do lugar (fica acima da barra de tarefas) e deixar as bordas arredondadas** | **feita** |
| 4 | Roteador (classify, policy, engine, git, claude-cli, sensitive) e o comando `pulse` em Rust | **feita** |
| 5 | Empacotar: instalador NSIS, zip portátil, README, ícone final, versão única (release só a pedido) | **feita** |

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

## Estado depois da fase 3

Workspace com 3 crates: `core`, `hook-sender` e **`app`** (casca Tauri 2, binário `ai-pulse-bar.exe`). Teste: `cd rust && cargo test` = **71 testes** (57 anteriores + 13 de `layout` + 1 de `autostart`); `cargo clippy --all-targets` limpo; `npm test` = 20.
Rodar: `cargo build --workspace` (gera também o `ai-pulse-bar-hook.exe`) e abrir `rust/target/debug/ai-pulse-bar.exe` **com o app Node fechado**. 1ª compilação do Tauri ~5 min.

| Peça | O que faz |
|------|-----------|
| `core/src/layout.rs` | **Correção da barra fora do lugar.** Função pura em pixels físicos: monitor + área de trabalho + escala + posição salva → retângulo. Deduz o lado da barra de tarefas; posição salva encostada nela reancora na faixa ATUAL (DPI/resolução/altura mudam e ela acompanha); solta fica dentro da área útil; monitor que sumiu volta ao padrão. `barPosition` = `{x, y, monitor}` lógico relativo ao monitor (compatível com o `{x,y}` do Node no principal). Painel: `panel_rect` |
| `app/src/shell.rs` | Janelas `bar` e `panel` (transparentes, `shadow(false)`, sem borda, topmost, `focusable(false)` na barra), `place_bar`/`set_rect` (posição e depois tamanho físico: não "cresce"), painel fecha ao perder foco (guarda de 350 ms), `reload`, **vigia de 1 s** (reafirma topmost com `SetWindowPos` e reancora se área/DPI/barra de tarefas mudaram) |
| `app/src/ipc.rs` | 19 comandos = contrato do `preload.js`; `payload()` = `{snapshot, config, hooks, usage}`; `broadcast` |
| `app/src/bridge.js` | injetada nas 2 janelas: cria `window.pulseApi`, CSS só do Tauri (fundo transparente + `.hud{border-radius:10px}`) e ESC fecha o painel. **`src/renderer` não foi alterado** |
| `app/src/autostart.rs` | `HKCU\...\Run` "AI Pulse Bar" com `--autostart` (silencia o aviso de instância duplicada) |
| `app/src/main.rs` | startup: **1º** a porta do hook (se ocupada: aviso e sai; cobre o app Node), depois pollers/Telegram, hooks só se faltarem, janelas, bandeja, estado → `state:update` (rajadas juntas em 60 ms) |

Contrato real = `src/preload.js` (os renderers usam `onState`, `quitApp`, `getVersion`, `testProvider`; o prompt da fase dizia `onStateUpdate`/`quit`/`version`).

Validado com o app Node fechado (captura de tela): barra dentro da faixa da barra de tarefas (Windows a 125%), cantos arredondados, cotas reais do Claude (5h/sem), sessão ao vivo por `POST /hook/claude`, painel abre acima da barra com a config real, fecha.

### Atalhos conscientes (`shortcut:`) da fase 3

- ~~`testProvider` com `api: "anthropic"` devolve erro "fase 4"~~ → resolvido na fase 4 (`claude_cli::test_provider`).
- `/reload` recarrega as páginas, mas os assets estão embutidos no .exe: arquivo novo de `src/renderer` só entra recompilando.
- Cabeçalho do painel não arrasta (`-webkit-app-region` não existe no Tauri); o painel é posicionado pelo app.
- O autostart só é gravado quando o usuário muda a opção no painel (o Node regravava a cada abertura; faria o app de desenvolvimento entrar no Run). Cada app usa um nome de valor diferente no Run: com os dois ligados, o 2º a subir sai calado (`--autostart`).
- Com hooks do Node já instalados, o app Rust não reinstala (`status()` reconhece o `hook-sender.mjs`). "Reinstalar hooks" no painel aponta para o `ai-pulse-bar-hook.exe` ao lado do exe em uso (em dev: `target/debug`).
- Ícone do app/bandeja: círculo com degradê (`app/icons/make-icon.js` gera o `.ico`); resolvido na fase 5.

### Para o usuário validar (não dá sem uma pessoa)

Telegram real (avisos, botões, `/ask`, permissões); arrastar/salvar posição na prática; mudar DPI/resolução/lado da barra de tarefas com o app aberto; Windows 10; monitor secundário; "iniciar com o Windows"; ESC (o teste automatizado não distinguiu ESC de clique); itens da bandeja.

## Estado depois da fase 4

Workspace com 4 crates: `core`, `hook-sender`, `app` e **`pulse`** (binário `pulse.exe`). Teste: `cd rust && cargo test` = **111 testes**
(66 unitários do core, dos quais 26 do roteador + 5 `claude` + 4 `pollers` + 7 `server` + 9 `telegram` + **8 `engine`** + 6 `hook-sender` + 1 `autostart` + **5 `pulse`**;
= 71 da fase 3 + 1 teste de reenvio do Telegram em 429 (`envio_tenta_de_novo_depois_de_429`, mudança feita em paralelo, fora desta fase) + 39 da fase 4). `cargo clippy --all-targets --workspace` limpo; `npm test` = 20.
Rodar: `cargo build -p aipulse-pulse` → `rust/target/debug/pulse.exe` (na pasta do projeto). Com o app Node aberto, `pulse.exe --dry` dá a **mesma saída** do `node bin/pulse.js --dry` (conferido com a config e a cota reais, só leitura).

| Módulo | O que faz | Porta de |
|--------|-----------|----------|
| `router::classify` | `classify(texto, context_tokens, project_terms)`: tipo, tamanho, estimativa (UTF-16 como o `length` do JS), prefixos `!grande !pequena !rapida !free`. Regex iguais às do JS; `js()` troca `\b`/`\w` pela versão ASCII (no JS sem `u`, "alteração" tem fronteira entre "a" e "ç"). Teste de paridade com valores tirados do Node | `router/classify.js` |
| `router::policy` | `decide(c, Ctx{quotas, config, cooldowns, usage, now})` com config `Value` (raso + `models`/`ceilings` um nível, como o JS); notas com os mesmos textos; `with_calibration(config, Ratios)` liga o `QuotaCalibrator::ratios()` (`tokensPerPct`/`tokensPerPctWeekly`) | `router/policy.js` + `_ctx` do engine |
| `router::sensitive` | `is_sensitive`, `claude_deny_rules` (48 regras `Read/Edit/Write(glob)`) | `router/sensitive.js` |
| `router::git` | `is_repo`, `snapshot` (índice temporário, apagado mesmo em erro), `diff`, `restore_files` | `router/git.js` |
| `router::claude_cli` | `args`/`parse_output` puros, `run_claude(bin, req)` (prompt pelo stdin, prazo com `kill_on_drop`, `CREATE_NO_WINDOW`), `anthropic_env`, `claude_bin` (`~/.local/bin/claude.exe` ou `claude` do PATH, nunca `.cmd`), `test_provider` | `router/providers/claude-cli.js` + `testProvider` |
| `router::engine` | `RouterEngine`: `preview`, `run` (perguntas com até 4 tentativas e fallback; código: foto → Claude edita → foto → sigilosos desfeitos → revisão do Opus só no diff → pendência), `keep`/`discard` (só se a foto atual = `t1`), esperas em `router-cooldowns.json` (`{chave: até_ms}`; lê também o valor fracionário que o Node pode gravar), uso em `router-usage.json`, termos do projeto (cache 60 s, `file_type()` não segue junção) | `router/engine.js` |
| `pulse/` | `pulse.exe`: ajuda, `--dry`, pedido único, modo interativo (caixa, spinner, cores ANSI ligadas no console do Windows, markdown), Manter/Descartar no terminal **ou** pelo Telegram (o que vier primeiro; Ctrl+C/stdin fechado = sai sem decidir e avisa o app), cotas pelo `/router/context` ou direto (app fechado). Uma leitura só do stdin para o processo inteiro | `bin/pulse.js` |
| `app/src/ipc.rs` | `provider_test` → `claude_cli::test_provider` (Anthropic pelo claude-cli; OpenAI como antes) | `testProvider` |

Testes sem tocar em nada real: `core/tests/engine.rs` e `pulse/tests/pulse.rs` usam `harness = false`: **o próprio executável do teste é o `claude` falso** (`core/tests/common/fake_claude.rs`, ativado por `FAKE_CLAUDE_DIR` + `-p`). O do `pulse` é copiado para `<home temporário>/.local/bin/claude.exe` e o `pulse.exe` roda com `APPDATA`/`USERPROFILE`/`HOME` temporários, contra o `Core` real (porta 0) ou um app falso que responde "keep" como se fosse o Telegram, e a IA free falsa de `common/mod.rs`.

### Atalhos conscientes (`shortcut:`) e decisões da fase 4

- Multiplicadores fixos de consumo no `classify` (iguais ao Node); trocar pela média real quando houver histórico de execuções.
- Com o app fechado, os tokens do Claude gastos pelo `pulse` não entram na calibração (igual ao Node).
- Caixa de digitação conta 1 coluna por caractere (emoji largo pode deixar 1 linha sobrando; igual ao Node).
- `git` roda síncrono dentro do async (comandos curtos, CLI de uma tarefa por vez).
- O `busy` do engine virou `&mut self`: uma tarefa por vez por construção.
- Ctrl+C: depois do 1º `ctrl_c()` o tokio fica com o handler; um Ctrl+C no instante em que nada está esperando (só imprimindo) é ignorado.
- **Melhoria sobre o Node:** `git diff --name-status -z`. Sem o `-z`, caminho com acento vinha entre aspas com escapes (`"se\303\247\303\243o/x.pem"`): o filtro de sigilosos não reconhecia e o restore falhava. Testado com `seção/chave.pem`.
- **Melhoria sobre o Node:** o cliente do `pulse` para 127.0.0.1 ignora proxy do sistema (`no_proxy`).

### Para o usuário validar (fase 4)

`pulse.exe` com o Claude real: pergunta rápida, pergunta sobre o projeto, trabalho de código pequeno e grande com Manter/Descartar **no terminal e no Telegram** (com o app Node ou Rust aberto); IA paga do Pool com `api: "anthropic"` (DeepSeek/Kimi/GLM) no `pulse` e no botão "Testar" do painel Rust (não deve piscar janela de console); IAs free reais; Ctrl+C durante a execução e durante o Manter/Descartar; spinner, cores e caixa de digitação no Windows Terminal e no console antigo (conhost).

## Estado depois da fase 5 (a última)

Workspace com os mesmos 4 crates, agora com **versão única 0.5.0** (`[workspace.package]` em `rust/Cargo.toml`; `tauri.conf.json` sem `version`; `core/tests/version.rs` confere com `package.json` e `package-lock.json`). Teste: `cd rust && cargo test` = **120 testes** (111 da fase 4 + 2 do Telegram feitos em paralelo por outra sessão + 7 novos: 4 de `setup` + 1 de registro em chave de teste, 1 de `points_to_sender`, 1 de versão); `cargo clippy --all-targets --workspace` limpo; `npm test` = 20.
Empacotar: `powershell -File rust/scripts/package.ps1` → `rust/dist/` (`AI-Pulse-Bar_<v>_x64-setup.exe` ~7,3 MB e `AI-Pulse-Bar_<v>_x64-portable.zip` ~7,8 MB). 1ª vez baixa NSIS e WebView2 bootstrapper (cache em `%LOCALAPPDATA%\tauri`); o CLI vem de `npx @tauri-apps/cli@2.13.1` (não mexe no package.json). Build release completo ~9 min.

| Peça | O que faz |
|------|-----------|
| `app/tauri.bundle.json` | Config SÓ do empacotamento (passada com `-c`): NSIS `currentUser`, `externalBin` dos 2 outros .exe, `embedBootstrapper` do WebView2, PT-BR. **Fora do `tauri.conf.json` de propósito**: o `tauri-build` valida `externalBin` no `build.rs`, e `cargo test` quebraria num clone limpo |
| `app/windows/hooks.nsh` | `POSTINSTALL`: `ai-pulse-bar.exe --setup-install`. `PREUNINSTALL` (fora de `/UPDATE`): pergunta se remove os hooks (silencioso = sim) e chama `--setup-uninstall [--remove-hooks]`. Atalhos e valor do Run (`AI Pulse Bar`) já são apagados pelo desinstalador do Tauri; o "apagar dados" dele só toca `%APPDATA%\com.aipulsebar.desktop`, **nunca** `%APPDATA%\ai-pulse-bar` |
| `app/src/setup.rs` | Lógica testável do instalador: `path_add_front`/`path_remove` (sem caixa, sem `\` final, sem duplicar, não expande `%VAR%`), leitura/gravação do PATH do usuário como `REG_EXPAND_SZ` por `windows-sys` (não por `reg.exe`: o código de página OEM estragaria "Área"), `WM_SETTINGCHANGE`. Flags tratadas em `main()` antes do Tauri e da porta |
| `core::hooks_installer::points_to_sender` | O `uninstall_all` também apaga os hooks do app Node (marcador `ai-pulse-bar`); o desinstalador só o chama se algum hook aponta para o `ai-pulse-bar-hook.exe` desta instalação |
| `app/icons/make-icon.js` | Ícone final (quadrado arredondado azul-noite + linha de pulso ciano→violeta), `icon.ico` com 7 tamanhos (16–256) e `icon.png` 512. Bandeja = `app.default_window_icon()` (apagado o desenho provisório em código) |
| `portable/LEIA-ME.txt`, `scripts/package.ps1` | Conteúdo do zip (3 .exe + LEIA-ME + LICENSE) e o script que gera tudo (apaga o app antes de religar: o bundler "carimba" o .exe do instalador, o do zip sai limpo) |

Decisões: **NSIS, não MSI** (o MSI do Tauri é por máquina e pede administrador; NSIS instala em `%LOCALAPPDATA%\AI Pulse Bar` sem UAC e permite ganchos). **`pulse` mantém o nome**: o instalador põe a pasta na FRENTE do PATH do usuário, e o `pulse.cmd` do npm (`%APPDATA%\npm`) fica depois; `package.json` → `bin` não mudou (o app Node segue igual). Identificador do app mudou para `com.aipulsebar.desktop` (o `.app` conflitava com a extensão do macOS; ainda não havia release).

Validado sem tocar no sistema: build release; conteúdo do zip (5 arquivos); `installer.nsi` gerado (3 `File`, `Delete` dos 3, atalhos, Run, dados só de `com.aipulsebar.desktop`); o portátil rodou numa pasta temporária com `USERPROFILE`/`APPDATA` temporários e `hookPort` 47999 (o app em desenvolvimento do usuário seguiu na 47891): `/health` ok, hooks gravados só na casa temporária apontando para a pasta do zip, `pulse.exe --dry` ok.

### Atalhos conscientes (`shortcut:`) da fase 5

- Sem assinatura de código: SmartScreen avisa (README explica). Assinar exige certificado.
- Sem atualização automática: atualizar = rodar o instalador novo por cima (o gancho `/UPDATE` mantém PATH e hooks).
- Portátil não mexe no PATH nem no registro; mover a pasta exige "Reinstalar Hooks".
- O instalador leva o *bootstrapper* do WebView2 (baixa o runtime só se faltar; precisa de internet nesse caso).
- Só x64 (sem ARM64).
- O app Node e o Rust usam a mesma porta e o mesmo bot: um por vez (já era regra). O instalador não fecha nem detecta o app Node.

### Para o usuário validar (fase 5)

Instalar e desinstalar de verdade (registro, PATH, atalhos, Run; o `--setup-install/--setup-uninstall` só foi testado em chave de teste, nunca no PATH real); atualizar por cima (`/UPDATE`); `where pulse` com o `pulse.cmd` do npm instalado; **Windows 10** e **outro PC sem Node/Rust/WebView2**; SmartScreen; o ícone na bandeja a 100%/125%/150% e no instalador; hooks com caminho com espaço (`...\AI Pulse Bar\ai-pulse-bar-hook.exe`) no Claude Code real; "Iniciar com o Windows" depois de instalado.

### O que ainda separa o app Rust de substituir o Node

Nada em código conhecido. Falta o que só uma pessoa valida: as listas "Para o usuário validar" das fases 3, 4 e 5 (Telegram real, Claude real no `pulse`, IAs reais, DPI/monitor secundário, instalação real) e o PR `rust → dev → main` + release. O app Node continua no repositório (`src/`, `bin/`) até lá.

### Invariantes (não quebre)

1. **Protocolo do servidor de hooks igual ao do Node.** O `scripts/hook-sender.mjs` e o `pulse` (Node) já falam assim: `/hook*` aceita qualquer content-type (512 KB, JSON ruim ainda responde 200); `/router/*` POST só com `application/json` (415 senão, 400 "JSON inválido", 256 KB); id de aprovação `[\w-]{1,40}`; `/router/permission` pode ficar aberta por minutos (nenhum timeout).
2. **Nunca fatie texto com `&s[..n]`.** O Rust entra em pânico no meio de `ç`, `ã`, emoji. Use `cut_chars`/`tail_chars`. Todo limite (4000, 3500, 2800, 1500, 800, 140, 90, 50, 190, 600, 6000) conta caracteres.
3. **Config é `Value`, não struct.** App Node e Rust compartilham `%APPDATA%\ai-pulse-bar\config.json`; uma struct apagaria chaves desconhecidas (`useForCode`, `dailyLimit`, `baseUrl`, `router`...).
4. **Arquivos de estado no mesmo formato do Node** (`router-usage.json`, `telegram-alerts.json`): os dois apps podem ler o mesmo.
5. `callback_data` do Telegram ≤ 64 bytes (há teste).
6. Só o chat configurado manda comando ou clica em botão. Texto solto é ignorado.
7. Na 1ª volta do `getUpdates` o polling só marca o ponto de partida: **não executa** o que ficou parado com o app fechado (bug achado e corrigido nos dois lados).
8. Roteador: arquivo sigiloso nunca vai para IA externa (regras `--disallowedTools` + desfeito no diff; o diff só vê o que o git vê, então um `.env` no `.gitignore` depende só das regras do Claude, igual ao Node); o git só muda arquivos no Descartar (com a checagem de foto `t1`) e na barreira dos sigilosos; nada é commitado. Trabalho de código nunca vai para modelo free.
9. Nenhum teste chega ao `claude` real: engine e `pulse` usam o claude falso (ver "Estado depois da fase 4").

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
- ~~Razões da calibração sem consumidor~~ → ligadas à política na fase 4 (`policy::with_calibration`), com a metade "política" do teste "calibração: custo da semanal".
- ~~Testes do roteador de `src/router/policy.test.js`~~ → portados na fase 4 (classificação, grande→Opus, pequena→Sonnet+revisão, código nunca free, pergunta→free, cota apertada, sem margem, 429, criar sistema, arquivo do projeto, sigilosos, Pool, cota do dia, esperas do `RouterEngine` sobrevivem ao reinício).
- ~~Fase 5: empacotar os 3 binários~~ → feito (`scripts/package.ps1`).
- ~~Conflito do nome `pulse` com o npm~~ → PATH do usuário com a nossa pasta na frente (fase 5).
- ~~Ícone provisório~~ → ícone final (fase 5).
- Telegram real, Antigravity real e o `pulse` com IAs reais ficam para o usuário (ver as listas "Para o usuário validar").

---

## Prompt da fase 5 (copie e cole em um chat novo)

```
Estou migrando o AI Pulse Bar (app de barra de tarefas do Windows em Electron/Node, em c:\Projetos\ai-pulse-bar) para Rust + Tauri, em 5 fases, uma por chat. Esta é a FASE 5 (a última). Responda em português.

LEIA PRIMEIRO: rust/FASES.md (estado, módulos, invariantes, regras de convivência/teste, atalhos e pendências, regras do usuário) e o código de rust/ (core, hook-sender, app, pulse). As FASES 1 a 4 estão prontas: `cd rust && cargo test` = 111 testes passando (+ `cargo clippy --all-targets --workspace` limpo); `npm test` na raiz = 20. O app Node continua funcionando: não o quebre.

O QUE JÁ EXISTE E ESTÁ TESTADO: núcleo `aipulse_core` (config como Value, sessões, servidor de hooks, Telegram, decisões, uso das IAs free, cota do Claude, Antigravity, calibração, instalador de hooks, temporizadores, layout da barra, roteador completo em `router::*`); 3 binários: `ai-pulse-bar.exe` (casca Tauri: barra, painel, bandeja, IPC, instância única, autostart), `ai-pulse-bar-hook.exe` (ponte dos hooks; TEM de ficar ao lado do exe do app, o instalador de hooks aponta para ele) e `pulse.exe` (roteador no terminal; mesma saída do `node bin/pulse.js --dry`, testado de ponta a ponta com claude falso). `cargo build --workspace --release` gera os três em `rust/target/release/`.

OBJETIVO DA FASE 5: entregar o app para quem não tem o repositório.
1. Instalador do Windows (bundler do Tauri: NSIS por usuário, sem pedir admin, ou MSI; escolha e justifique) que instala os 3 binários juntos, coloca o `pulse` no PATH do usuário, cria atalho e desinstala limpo (inclusive o valor do Run do autostart e, se o usuário quiser, os hooks). Resolver o conflito do nome `pulse` com o `pulse` do npm (`package.json` → `bin`).
2. Versão portátil: zip com os 3 .exe + README curto; roda de qualquer pasta (dados continuam em %APPDATA%\ai-pulse-bar, os mesmos do app Node).
3. Ícone final (app, bandeja, instalador) no lugar do provisório de `app/icons/make-icon.js`.
4. README do projeto: instalar (instalador e zip), primeiro uso, hooks do Claude Code/Antigravity, Telegram, `pulse`, migrar do app Node (mesma config; rodar só um app por vez), desinstalar.
5. Versão única em todos os crates (e coerente com o package.json), CHANGELOG, e o release vX.Y.Z SÓ quando eu pedir, no formato do FASES.md.
6. Validar sem tocar nos dados reais nem no sistema: build release, conferir o conteúdo do zip/instalador, rodar o portátil numa pasta temporária com o app Node fechado. Instalar de verdade (registro, PATH, atalhos) só com a minha autorização; diga o que ficou para eu testar (instalar/desinstalar, Windows 10, outro PC sem Node/Rust, SmartScreen sem assinatura de código).

REGRAS: respeite todos os invariantes do FASES.md. Uma peça por vez com `cargo test` entre elas. `cargo clippy --all-targets --workspace` limpo. Teste em tudo que for lógica nova. No fim `cargo test` e `npm test` devem passar. Token e credenciais nunca em log/teste/commit/zip/README. Só um app (Node ou Rust) roda por vez (porta 47891 e polling do Telegram). Nenhum teste chega ao Claude real, ao bot real do Telegram nem à chave real de uma IA.
BRANCHES: trabalhe SEMPRE na branch `rust` (confira com `git branch --show-current` antes de qualquer commit; se não estiver nela, `git checkout rust`). Fluxo: rust → dev → main. Nunca commite direto na `dev` nem na `main`; só passam para elas por PR depois de eu testar e aprovar.
NÃO faça commit/push sem eu pedir. Se eu pedir release, siga o formato do FASES.md (título `vX.Y.Z: tema`, notas do CHANGELOG, tag anotada).

AO TERMINAR: (a) atualize rust/FASES.md (marque a fase 5 como feita, atualize "Estado", módulos/artefatos, nº de testes, atalhos e pendências, e deixe claro o que ainda separa o app Rust de substituir o Node); (b) entregue o resumo final da migração: o que está pronto e testado, o que só eu posso validar e os próximos passos (PR rust → dev → main, release).
```
