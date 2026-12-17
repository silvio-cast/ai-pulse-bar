# AI Pulse Bar

Barra fininha na barra de tarefas do Windows que mostra, ao vivo, o que o **Claude Code** e o **Antigravity** estão fazendo e quanto resta das cotas. Inclui o **`pulse`**, um roteador de IAs para o terminal que escolhe o modelo certo para cada pedido, com aprovação pelo **Telegram**, que também responde com as IAs free e decide permissões do Claude Code.

## O que faz

- **Barra:** status dos agentes (pensando, usando ferramenta, parado) e cota de 5h e semanal do Claude.
- **Painel** (clique na barra):
  - **Pool de IAs:** cadastre IAs grátis ou pagas (Groq, Gemini, NVIDIA, OpenRouter, DeepSeek...) com chave própria e teste a conexão.
  - **Ao Vivo:** sessões e ferramentas em uso.
  - **Telegram & Config:** alertas de cota (5h e semanal), aviso de "terminou" com resumo e aprovação por botão. Veja [Telegram](#telegram).

## Roteador no terminal (`pulse`)

Para quem usa IA pelo prompt de comando. Roda na pasta onde você está e usa as IAs cadastradas no Pool do painel. Vem junto com o instalador (`pulse.exe`, já no PATH).

```bash
pulse                                    # modo interativo (digite os pedidos, /ajuda para os comandos)
pulse "como funciona o hook-server?"     # pergunta (lê o projeto da pasta atual)
pulse "corrige o bug do login"           # trabalho de código
pulse --dry "pedido"                     # só mostra quem executaria
```

- Tarefa grande de código: o modelo grande executa e revisa o próprio trabalho.
- Tarefa pequena de código: o modelo médio executa e o grande revisa só o diff.
- Pergunta: tenta as IAs grátis primeiro e só depois as pagas.
- Respeita a margem da cota: se uma IA não tiver folga, passa para a próxima.
- Ao fim de uma tarefa de código, pergunta Manter/Descartar no terminal. Com o app aberto, a pergunta também chega no Telegram e vale a que você responder primeiro.

O app da barra é opcional para o `pulse`: sem ele, a cota do Claude é lida direto e a aprovação fica só no terminal.

## Telegram

Configure o Bot Token e o Chat ID em **Telegram & Config**. Só o chat configurado é atendido.

- **Aviso de "terminou":** traz o que o agente respondeu. Respostas longas são resumidas por uma IA free do Pool; as curtas vão inteiras.
- **`/ask pergunta`:** pergunta a uma IA free e a resposta volta no chat. `/ia` mostra qual responde e `/ia groq` (ou `/ia auto`) troca. Texto solto é ignorado, para não gastar cota sem querer.
- **Permissões do Claude Code:** pedido de comando ou edição chega com ✅ Permitir / ⛔ Negar. Sem resposta em 30 s, segue no terminal.
- **Perguntas do Claude Code:** múltipla escolha chega com um botão por opção (5 min para responder). Seleção múltipla e texto livre ficam no terminal.
- **Mudanças do `pulse`:** ✅ Manter / ↩️ Descartar, como antes.

Opções em `config.json` (seção `telegram`): `summarizeReply`, `permissionWaitSecs`, `questionWaitSecs`, `remotePermissions` (`false` desliga permissões e perguntas), `notifyOnDone`, `minDurationSecs`.

Quem controla o seu chat do Telegram passa a aprovar comandos no seu PC: mantenha o bot privado e fora de grupos. Se outro programa ler o mesmo bot, um dos dois falha. Para limpar o histórico, use o auto-apagar do próprio Telegram.

## Segurança

- O roteador **nunca faz commit nem push**. Ele tira um snapshot do Git sem commit e mostra o diff. Você mantém ou descarta.
- Arquivos sigilosos (`.env*`, `*.pem`, `*.key`, `*secret*`...) ficam bloqueados para leitura e edição. Se algum for alterado mesmo assim, a mudança é revertida.
- As chaves de API e o token do Telegram ficam só em `%APPDATA%\ai-pulse-bar\config.json`, fora do repositório.

## Requisitos

- Windows 10/11 (precisa do WebView2, que já vem no Windows 11 e no Windows 10 atualizado; o instalador leva o dele)
- [Claude Code](https://docs.claude.com/claude-code) instalado e logado (é ele que o `pulse` usa para executar)
- Git, opcional: necessário para o `pulse` editar código com desfazer
- Node.js 20+ **só** se for rodar o app Node a partir do código-fonte

## Instalar

Baixe na página de [Releases](https://github.com/silvio-cast/ai-pulse-bar/releases). Os arquivos **não são assinados**: o SmartScreen avisa "O Windows protegeu o computador". Clique em *Mais informações → Executar assim mesmo*.

### Instalador (recomendado)

`AI-Pulse-Bar_<versão>_x64-setup.exe`. Instala só para o seu usuário, **sem pedir administrador**, em `%LOCALAPPDATA%\AI Pulse Bar`:

- `ai-pulse-bar.exe` (o app), `ai-pulse-bar-hook.exe` (ponte dos hooks) e `pulse.exe`, lado a lado;
- atalhos no Menu Iniciar e na Área de Trabalho;
- a pasta entra no **PATH do usuário**, para o `pulse` funcionar em qualquer terminal novo (abra um terminal novo depois de instalar).

Atualizar = rodar o instalador da versão nova por cima. Seus dados e hooks ficam como estão.

### Versão portátil

`AI-Pulse-Bar_<versão>_x64-portable.zip`: extraia a pasta inteira onde quiser e abra `ai-pulse-bar.exe`. Não mexe no registro nem no PATH (para usar o `pulse` em qualquer pasta, ponha a pasta no PATH). Se mover a pasta depois, use **Telegram & Config → Reinstalar Hooks**: os hooks apontam para o caminho dela.

### Primeiro uso

1. Abra o **AI Pulse Bar**. A barra aparece na barra de tarefas; clique nela para abrir o painel (ou use o ícone da bandeja).
2. Os **hooks** do Claude Code (`~/.claude/settings.json`) e do Antigravity (`~/.gemini/config/hooks.json`) são instalados sozinhos na primeira abertura, se ainda não existirem. Para reinstalar: **Telegram & Config → Reinstalar Hooks**. Reinstale ao atualizar de uma versão anterior à 0.4.0 (entrou o hook de permissão).
3. Em **Pool de IAs**, cadastre as IAs com chave própria e use **Testar**.
4. Em **Telegram & Config**, informe Bot Token e Chat ID (veja [Telegram](#telegram)).
5. Para abrir com o Windows, ative a opção no painel.

### Migrar do app Node

O app Rust usa a **mesma configuração e os mesmos dados** (`%APPDATA%\ai-pulse-bar`) do app Node: não é preciso reconfigurar nada. Só **um app roda por vez**: os dois usam a porta 47891 e leem o mesmo bot do Telegram. Feche o app Node (e tire "iniciar com o Windows" dele) antes de abrir o novo. Se o app Node já tinha instalado os hooks, o novo os mantém até você clicar em **Reinstalar Hooks** (aí passam a apontar para o `ai-pulse-bar-hook.exe`).

**`pulse` do npm x `pulse` novo:** se você usou `npm link`, existe um `pulse.cmd` em `%APPDATA%\npm`. O instalador põe a pasta do app **na frente** do PATH, então o `pulse` novo vence. Confira com `where pulse` (a primeira linha é a que roda). Para tirar o antigo: `npm unlink -g ai-pulse-bar`.

### Desinstalar

*Configurações → Aplicativos → AI Pulse Bar → Desinstalar*. Ele remove os programas, os atalhos, a entrada no PATH e o "iniciar com o Windows", e pergunta se remove também os hooks do Claude Code/Antigravity que apontam para este app (os do app Node ou de outros programas não são tocados). A configuração em `%APPDATA%\ai-pulse-bar` **fica** (tokens e chaves inclusive): apague a pasta se quiser tirar tudo. Na versão portátil, feche o app (bandeja → Sair) e apague a pasta; os hooks continuam nos dois arquivos acima: apague as entradas com `ai-pulse-bar-hook.exe`.

## Do código-fonte

App Node (Electron), o original:

```bash
git clone https://github.com/silvio-cast/ai-pulse-bar.git
cd ai-pulse-bar
npm install
npm start
```

Para ter o `pulse` do Node em qualquer pasta: `npm link` (veja acima o conflito de nome com o `pulse` do instalador).

App Rust (precisa de [Rust](https://rustup.rs)): `cd rust && cargo build --workspace --release` gera os três `.exe` em `rust/target/release/`. Para gerar o instalador e o zip: `powershell -File rust/scripts/package.ps1` (resultado em `rust/dist/`; a primeira vez baixa o NSIS).

Para reiniciar o app Node, dê dois cliques em `Iniciar-AI-Pulse.bat`. Ele fecha só esta instância; os outros apps continuam abertos.

## Testes

```bash
npm test                 # roteador do app Node
cd rust && cargo test    # núcleo, hooks, Telegram, roteador, casca e pulse (nenhum teste usa o Claude, o bot ou as chaves reais)
```

## Estrutura

```
src/                     app Node: main.js, services/ (cotas, hooks, servidor 127.0.0.1:47891, Telegram, config), router/, renderer/ (barra e painel)
bin/pulse.js             comando pulse do app Node
scripts/hook-sender.mjs  ponte dos hooks do app Node
rust/core/               núcleo em Rust (estado, hooks, Telegram, IAs free, roteador)
rust/app/                casca Tauri (reaproveita src/renderer); rust/hook-sender/ e rust/pulse/ são os outros 2 executáveis
rust/scripts/package.ps1 instalador + zip portátil;  rust/FASES.md = histórico da migração
```

## Licença

MIT. Veja [LICENSE](LICENSE).
