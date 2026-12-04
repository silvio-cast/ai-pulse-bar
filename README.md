# AI Pulse Bar

Barra fininha na barra de tarefas do Windows que mostra, ao vivo, o que o **Claude Code** e o **Antigravity** estão fazendo e quanto resta das cotas. Inclui um **roteador de IAs** que escolhe o modelo certo para cada pedido e avisa no **Telegram**.

## O que faz

- **Barra:** status dos agentes (pensando, usando ferramenta, parado) e cota de 5h e semanal do Claude.
- **Painel** (clique na barra):
  - **Pool de IAs:** cadastre IAs grátis ou pagas (Groq, Gemini, NVIDIA, OpenRouter, DeepSeek...) com chave própria e teste a conexão.
  - **Ao Vivo:** sessões e ferramentas em uso.
  - **Router:** digite um pedido e ele decide quem faz:
    - Tarefa grande de código: o modelo grande executa e revisa o próprio trabalho.
    - Tarefa pequena de código: o modelo médio executa e o grande revisa só o diff.
    - Pergunta: tenta as IAs grátis primeiro e só depois as pagas.
    - Respeita a margem da cota: se uma IA não tiver folga, passa para a próxima.
  - **Telegram & Config:** alertas de cota (5h e semanal) e aprovação das mudanças de código por botão (✅ Manter / ↩️ Descartar).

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

Na primeira execução, os hooks do Claude Code (`~/.claude/settings.json`) e do Antigravity (`~/.gemini/config/hooks.json`) são instalados sozinhos. Para reinstalar, use **Telegram & Config → Reinstalar Hooks**.

Para iniciar com o Windows, ative a opção no painel. Para reiniciar o app, dê dois cliques em `Iniciar-AI-Pulse.bat`. Ele fecha só esta instância; os outros apps continuam abertos.

## Testes

```bash
npm test
```

## Estrutura

```
src/main.js            processo principal (janelas, IPC, timers)
src/services/          cotas, hooks, servidor local (127.0.0.1:47891), Telegram, config
src/router/            roteador: classify → policy (decisão pura, testável) → engine (execução)
src/renderer/          barra e painel
scripts/hook-sender.mjs  ponte dos hooks para o app
```

## Licença

MIT. Veja [LICENSE](LICENSE).
