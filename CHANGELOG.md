# Changelog

Mudanças de cada versão. Formato: [SemVer](https://semver.org/lang/pt-BR/). `MAIOR.MENOR.CORREÇÃO`.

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
