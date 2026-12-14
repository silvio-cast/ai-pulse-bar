# Migração do AI Pulse Bar para Rust: fases

Meta: sair do Electron + Node e entregar **um `.exe`** (Tauri + núcleo em Rust) que o usuário instala sem copiar o repositório.
A interface atual (`src/renderer/*.html|js`) é reaproveitada. O app Node continua sendo o principal até o Rust igualar o comportamento dele.

| Fase | Conteúdo | Estado |
|------|----------|--------|
| 1 | Núcleo: config, estado das sessões, servidor de hooks, Telegram (avisos, resumo, `/ask`, permissões, perguntas), decisões, uso das IAs free | **feita** |
| 2 | Cotas e hooks no núcleo: leitura da cota do Claude e do Antigravity, calibração, instalador de hooks, `hook-sender` em Rust, temporizadores | **feita** |
| 3 | Casca Tauri: barra, painel, bandeja, IPC. **Corrigir a barra que sai do lugar (fica acima da barra de tarefas) e deixar as bordas arredondadas** | **feita** |
| 4 | Roteador (classify, policy, engine, git, claude-cli, sensitive) e o comando `pulse` em Rust | próxima |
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

- `testProvider` com `api: "anthropic"` devolve erro "fase 4" (depende do claude-cli); o compatível com OpenAI funciona.
- `/reload` recarrega as páginas, mas os assets estão embutidos no .exe: arquivo novo de `src/renderer` só entra recompilando.
- Cabeçalho do painel não arrasta (`-webkit-app-region` não existe no Tauri); o painel é posicionado pelo app.
- O autostart só é gravado quando o usuário muda a opção no painel (o Node regravava a cada abertura; faria o app de desenvolvimento entrar no Run). Cada app usa um nome de valor diferente no Run: com os dois ligados, o 2º a subir sai calado (`--autostart`).
- Com hooks do Node já instalados, o app Rust não reinstala (`status()` reconhece o `hook-sender.mjs`). "Reinstalar hooks" no painel aponta para o `ai-pulse-bar-hook.exe` ao lado do exe em uso (em dev: `target/debug`).
- Ícone do app/bandeja: círculo com degradê (`app/icons/make-icon.js` gera o `.ico`); trocar por arte final na fase 5.

### Para o usuário validar (não dá sem uma pessoa)

Telegram real (avisos, botões, `/ask`, permissões); arrastar/salvar posição na prática; mudar DPI/resolução/lado da barra de tarefas com o app aberto; Windows 10; monitor secundário; "iniciar com o Windows"; ESC (o teste automatizado não distinguiu ESC de clique); itens da bandeja.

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
- O `ai-pulse-bar-hook.exe` e o `ai-pulse-bar.exe` ainda não são empacotados (fase 5). Por ora: `cargo build -p aipulse-hook-sender --release` gera em `rust/target/release/`.
- Cota real do Claude e sessão por hook foram vistas funcionando na fase 3; Antigravity real e Telegram real ficam para o usuário (ver "Para o usuário validar").

### Pendente da fase 1 que vai para outras fases

Os ~11 testes do roteador/calibração de `src/router/policy.test.js` (classify, policy, 429, cota apertada, sigilosos, calibração, cooldown do `RouterEngine`) **não** foram portados; a calibração entrou na fase 2; o resto, na fase 4.

---

## Prompt da fase 4 (copie e cole em um chat novo)

```
Estou migrando o AI Pulse Bar (app de barra de tarefas do Windows em Electron/Node, em c:\Projetos\ai-pulse-bar) para Rust + Tauri, em 5 fases, uma por chat. Esta é a FASE 4. Responda em português.

LEIA PRIMEIRO: rust/FASES.md (estado, módulos, invariantes, regras de convivência/teste, atalhos e pendências, regras do usuário) e o código de rust/core/src e rust/app/src. As FASES 1, 2 e 3 estão prontas: `cd rust && cargo test` = 71 testes passando (+ `cargo clippy --all-targets` limpo); `npm test` na raiz = 20. O app Node continua sendo o principal até o Rust igualar o comportamento dele: não o quebre.

O QUE JÁ EXISTE: núcleo (`aipulse_core::Core`: config como Value, estado das sessões, servidor de hooks, Telegram, decisões/aprovações do `pulse`, uso das IAs free, cota do Claude, varredura do Antigravity, calibração `QuotaCalibrator` com `ratios()`, instalador de hooks, `ai-pulse-bar-hook.exe`, temporizadores), `layout` (posição da barra) e a casca Tauri em rust/app (barra, painel, bandeja, IPC, instância única, autostart), validada com o app Node fechado.
FASES QUE FALTAM: 4 (esta) roteador em Rust + comando `pulse`; 5 empacotar (instalador/.exe portátil, zip, README, release).

OBJETIVO DA FASE 4: portar o roteador do Node (src/router: classify, policy, engine, git, claude-cli [providers], sensitive, e bin/pulse.js) para Rust, como módulos de rust/core (testáveis, sem janela) e um binário `pulse.exe` (novo crate, ex.: rust/pulse, mesmo estilo do hook-sender: fala com o servidor local /router/*, protocolo e invariantes do FASES.md).
1. Portar os ~11 testes de src/router/policy.test.js ainda pendentes (classificação, grande→Opus, pequena→Sonnet+revisão, código nunca vai para free, pergunta→free, cota apertada→fallback, sem margem→bloqueia, 429 tira o free, pergunta sobre criar sistema não vira tarefa, pergunta que cita arquivo, sigilosos, IAs do Pool) e a metade "política" do teste "calibração: custo da semanal": ligar `QuotaCalibrator::ratios()` (`tokensPerPct`/`tokensPerPctWeekly`) à política.
2. `testProvider` com `api: "anthropic"` (hoje devolve "fase 4" em rust/app/src/ipc.rs) passa a usar o claude-cli em Rust.
3. Respeitar: limites de texto por caractere (cut_chars), config como Value, protocolo do servidor (/router/* só application/json), id de aprovação [\w-]{1,40}, arquivos de estado no mesmo formato do Node, git sem comandos destrutivos fora do que o Node já faz (restore de arquivos só com a checagem de mudança), arquivos sigilosos nunca vão para IA externa.
4. Validar sem tocar nos dados reais: pasta temporária, repositório git temporário, servidor falso; o bot real do Telegram e a chave real de nenhuma IA entram em teste automatizado. Se algo só dá para validar com o usuário (rodar `pulse` de verdade, IA paga/free real), diga o que ficou para ele.

REGRAS: respeite todos os invariantes do FASES.md. Uma peça por vez com `cargo test` entre elas. `cargo clippy --all-targets` limpo. Teste em tudo que for lógica nova. No fim `cargo test` e `npm test` devem passar. Token e credenciais nunca em log/teste/commit. Só um app (Node ou Rust) roda por vez (porta 47891 e polling do Telegram).
BRANCHES: trabalhe SEMPRE na branch `rust` (confira com `git branch --show-current` antes de qualquer commit; se não estiver nela, `git checkout rust`). Fluxo: rust → dev → main. Nunca commite direto na `dev` nem na `main`; só passam para elas por PR depois de eu testar e aprovar.
NÃO faça commit/push sem eu pedir. Se eu pedir release, siga o formato do FASES.md.

AO TERMINAR: (a) atualize rust/FASES.md (marque a fase 4 como feita, atualize "Estado", módulos, nº de testes, atalhos e pendências); (b) escreva o prompt da FASE 5 (empacotar: instalador/.exe portátil com app + hook + pulse, zip, README, ícone final, release vX.Y.Z) no mesmo formato deste, com contexto do que está pronto e testado, as regras (inclusive a regra de BRANCHES acima) e ESTA MESMA instrução de, no final, atualizar o FASES.md e entregar o resumo final; (c) cole o prompt da fase 5 na resposta final para eu copiar.
```
