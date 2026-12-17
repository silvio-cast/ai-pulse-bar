# Changelog

Mudanças de cada versão. Formato: [SemVer](https://semver.org/lang/pt-BR/). `MAIOR.MENOR.CORREÇÃO`.


## [0.5.0] - Não lançado

App em Rust (Tauri): um `.exe` que se instala sem Node, Electron nem o repositório. O app Node continua funcionando, com a mesma configuração.

### Instalar
- **Instalador do Windows** (NSIS, por usuário, sem pedir administrador): instala `ai-pulse-bar.exe`, `ai-pulse-bar-hook.exe` e `pulse.exe` lado a lado, cria os atalhos e põe a pasta no PATH do usuário (na frente, para o `pulse` novo ganhar do `pulse.cmd` do npm). Desinstala limpo: programas, atalhos, PATH e "iniciar com o Windows"; pergunta se remove também os hooks, e só remove os que apontam para este app (os do app Node ficam). A configuração em `%APPDATA%\ai-pulse-bar` nunca é apagada.
- **Versão portátil** (zip): os 3 programas e um LEIA-ME; roda de qualquer pasta.
- Ícone novo (linha de pulso em degradê) no app, na bandeja, nos atalhos e no instalador.
- Gerados por `rust/scripts/package.ps1`. Os arquivos não são assinados (o SmartScreen avisa).

### O que o app Rust faz (mesmo comportamento do Node)
- Barra e painel (reaproveitam `src/renderer`), bandeja, cotas do Claude e do Antigravity, hooks, Telegram e Pool de IAs.
- `pulse` no terminal, com o mesmo roteador (classificação, política de cota, revisão, Manter/Descartar no terminal ou no Telegram).
- **Barra no lugar certo:** acompanha mudança de DPI, resolução e posição da barra de tarefas, em vez de ficar acima dela. Cantos arredondados.
- Dois apps ao mesmo tempo não rodam: o segundo avisa e sai (porta 47891 e polling do Telegram são exclusivos).

### Melhorias sobre o Node
- O instalador de hooks não sobrescreve um `settings.json`/`hooks.json` ilegível e só remove o nosso handler de uma entrada compartilhada.
- `git diff -z`: arquivo sigiloso com acento no nome (`seção/chave.pem`) agora é reconhecido e revertido.
- O `pulse` ignora o proxy do sistema ao falar com `127.0.0.1`.

### Versão
- Uma versão só: os 4 crates Rust herdam de `rust/Cargo.toml` e um teste confere com o `package.json`.
## [0.4.0] - 2026-12-11

Telegram de verdade: o aviso de "terminou" traz o que o agente respondeu, as IAs free respondem pelo bot e dá para decidir permissões e perguntas do Claude Code de longe.

### Aviso de "terminou" com resumo
- A mensagem passa a trazer a resposta do agente. Resposta longa (600 caracteres ou mais) é resumida por uma IA free do Pool (a primeira com chave que responder); resposta curta vai como está.
- O resumo só usa o que está no texto, em lista, com `código` e **negrito** formatados. Sem IA free disponível, vai o começo da resposta.
- O prompt no cabeçalho vira uma linha só e perde as tags de colagem.
- Desligue o resumo com `telegram.summarizeReply: false`.

### IAs free pelo bot
- `/ask pergunta` envia para uma IA free e devolve a resposta. `/ia` mostra qual responde; `/ia groq` escolhe; `/ia auto` volta ao automático.
- Texto solto é ignorado. Só o chat configurado manda comandos; o resto é ignorado.
- Resumos e `/ask` entram na contagem de uso do Pool (requisições, tokens e limite do dia).

### Permissões e perguntas do Claude Code
- Pedido de permissão (rodar comando, editar arquivo) chega com ✅ Permitir / ⛔ Negar. Sem resposta em 30 s (`telegram.permissionWaitSecs`), segue no terminal.
- Pergunta de múltipla escolha chega com um botão por opção, uma mensagem por pergunta. Prazo de 5 min (`telegram.questionWaitSecs`). Seleção múltipla e resposta em texto livre continuam no terminal.
- Desligue com `telegram.remotePermissions: false`. Precisa reinstalar os hooks (**Telegram & Config → Reinstalar Hooks**) para entrar o `PermissionRequest`.
- O app agora escuta o bot o tempo todo (antes só com aprovação pendente). Comandos e botões antigos, de quando o app estava fechado, são descartados ao abrir.

### Correções
- Uso das IAs free: app e `pulse` gravavam o mesmo `router-usage.json` e um apagava o que o outro tinha anotado. Agora o arquivo é relido antes de cada gravação.

## [0.3.0] - 2026-12-04

Roteador no terminal: o roteador sai do painel e vira o comando `pulse`, para quem usa IA pelo prompt de comando.

### `pulse`
- `pulse` sozinho abre o modo interativo: mostra a pasta, as cotas e se o app está conectado, e você digita um pedido atrás do outro
  (`/dry`, `/cota`, `/limpar`, `/ajuda`, `/sair`).
- `pulse "pedido"` roteia e executa na pasta atual; `pulse --dry "pedido"` só mostra a decisão.
- Instala com `npm link` na pasta do projeto.
- Funciona com ou sem o app aberto: com o app, a tarefa aparece na barra e os tokens do Claude entram na calibração da cota.

### Aprovação pelo Telegram continua no app
- Mudança de código do `pulse` pergunta Manter/Descartar no terminal e no Telegram ao mesmo tempo; vale a primeira resposta.
- Decidiu no terminal: os botões do Telegram mudam para o resultado. Se o Descartar falhar, chega um aviso.

### Painel
- Sai a aba Router (o roteador agora é o `pulse`). O Pool continua mostrando o uso de cada IA.

### Correções
- Claude Code parado no prompt ("Claude is waiting for your input") aparecia como "Aprovar?" na barra e mandava aviso no
  Telegram. Agora aparece como Livre.

## [0.2.0] - 2026-12-04

Precisão: o roteador decide com números medidos, e reiniciar o app não perde o estado.

### Calibração da cota do Claude
- Mede quantos tokens custam 1% da cota de 5h e da semanal: a cada leitura da cota, soma os tokens gastos
  desde a anterior (transcrições do Claude Code + execuções do roteador) e compara com quanto o % subiu.
- O roteador troca o valor fixo (20 mil tokens por 1%) pelo medido assim que houver dados suficientes.
- A semanal tem custo próprio, então o roteador não bloqueia o Opus antes da hora quando a semana está alta.

### Estado que sobrevive ao reinício
- Alertas de cota do Telegram já enviados não se repetem depois de reiniciar o app.
- IAs em espera após erro ou limite continuam em espera depois de reiniciar.

## [0.1.0] - 2026-12-04

Primeira versão publicada.

### Barra e painel
- Barra na barra de tarefas com status ao vivo do Claude Code e do Antigravity (via hooks).
- Cotas de 5h e semanal do Claude, sem oscilar nem zerar quando a API falha.
- Painel com abas Pool de IAs, Ao Vivo, Router e Telegram & Config.
- Inicia com o Windows.

### Roteador de IAs
- Classifica o pedido: trabalho de código (grande/pequeno), pergunta de código ou pergunta rápida.
- Código grande: Opus executa e se revisa. Código pequeno: Sonnet executa e Opus revisa o diff.
- Perguntas: IAs grátis primeiro (Groq, Gemini, NVIDIA...), depois pagas, depois Haiku.
- Troca de IA pela margem da cota e pela espera após erro ou limite.
- Mudanças de código sem commit: snapshot do Git, diff e Manter/Descartar no painel ou no Telegram.
- Arquivos sigilosos (`.env`, chaves, certificados) bloqueados e revertidos se alterados.

### Pool de IAs
- Cadastro de IAs pelo painel (formato OpenAI ou Anthropic), com teste de conexão.
- Uso real por IA: requisições de hoje, média de tokens por requisição e quanto resta do limite diário
  (informado pelo provedor, digitado por você ou aprendido no primeiro limite atingido).

### Telegram
- Alertas de cota de 5h e semanal.
- Aprovação de mudanças de código com botões.
