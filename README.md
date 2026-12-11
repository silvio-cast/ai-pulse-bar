# AI Pulse Bar

Barra fininha na barra de tarefas do Windows que mostra, ao vivo, o que o **Claude Code** e o **Antigravity** estão fazendo e quanto resta das cotas. Inclui o **`pulse`**, um roteador de IAs para o terminal que escolhe o modelo certo para cada pedido, com aprovação pelo **Telegram**, que também responde com as IAs free e decide permissões do Claude Code.

## O que faz

- **Barra:** status dos agentes (pensando, usando ferramenta, parado) e cota de 5h e semanal do Claude.
- **Painel** (clique na barra):
  - **Pool de IAs:** cadastre IAs grátis ou pagas (Groq, Gemini, NVIDIA, OpenRouter, DeepSeek...) com chave própria e teste a conexão.
  - **Ao Vivo:** sessões e ferramentas em uso.
  - **Telegram & Config:** alertas de cota (5h e semanal), aviso de "terminou" com resumo e aprovação por botão. Veja [Telegram](#telegram).

## Roteador no terminal (`pulse`)

Para quem usa IA pelo prompt de comando. Roda na pasta onde você está e usa as IAs cadastradas no Pool do painel.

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

- Windows 10/11
- [Node.js](https://nodejs.org) 20 ou mais novo
- [Claude Code](https://docs.claude.com/claude-code) instalado e logado (é ele que o roteador usa para executar)
- Git, opcional: necessário para o roteador editar código com desfazer

## Instalação

```bash
git clone https://github.com/silvio-cast/ai-pulse-bar.git
cd ai-pulse-bar
npm install
npm start
```

Para ter o comando `pulse` em qualquer pasta, rode uma vez dentro da pasta do projeto:

```bash
npm link
```

Na primeira execução, os hooks do Claude Code (`~/.claude/settings.json`) e do Antigravity (`~/.gemini/config/hooks.json`) são instalados sozinhos. Para reinstalar (necessário ao atualizar para a 0.4.0, por causa do hook de permissão), use **Telegram & Config → Reinstalar Hooks**.

Para iniciar com o Windows, ative a opção no painel. Para reiniciar o app, dê dois cliques em `Iniciar-AI-Pulse.bat`. Ele fecha só esta instância; os outros apps continuam abertos.

## Testes

```bash
npm test
```

## Estrutura

```
src/main.js            processo principal (janelas, IPC, timers)
src/services/          cotas, hooks, servidor local (127.0.0.1:47891), Telegram, config
bin/pulse.js           comando pulse (roteador no terminal)
src/router/            roteador: classify → policy (decisão pura, testável) → engine (execução)
src/renderer/          barra e painel
scripts/hook-sender.mjs  ponte dos hooks para o app
```

## Licença

MIT. Veja [LICENSE](LICENSE).
