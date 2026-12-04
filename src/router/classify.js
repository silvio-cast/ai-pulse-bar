// Classifica um pedido sem gastar tokens: tipo (trabalho de código / pergunta de código / pergunta rápida),
// tamanho (grande / pequena) e estimativa de tokens.

const ACTION =
  /\b(cri[ae]r?|crie|fa[çc]a|faz|fazer|desenvolv\w*|constru\w*|mont[ae]r?|ger[ae]r?|program\w*|build|make|develop|edit[ae]r?|alter[ae]r?|mud[ae]r?|refator\w*|corrij\w*|corrig\w*|consert\w*|implement\w*|adicion\w*|remov\w*|exclu\w*|renome\w*|migr\w*|reescrev\w*|escrev\w*|atualiz\w*|ajust\w*|instal\w*|configur\w*|create|edit|fix|add|remove|refactor|implement|write|rewrite|update|migrate)\b/i;
const CODE_HINT =
  /(\.(js|mjs|cjs|ts|tsx|jsx|py|rs|css|scss|html|json|md|go|java|cs|sql|yml|yaml|toml|sh|ps1)\b|```|\bfun[çc][ãa]o\b|\bm[ée]todo\b|\bclasse\b|\bcomponente\b|\bc[óo]digo\b|\bbug\b|\berro\b|\barquivo\w*\b|\bapi\b|\bendpoint\b|\bteste\w*\b|\bscript\b|\bprojeto\b|\bm[óo]dulo\b|\brepo\w*\b|\bbanco\b|\bquery\b|\bhook\w*\b|\bbarra\b|\bpainel\b|\btela\b|\bp[áa]gina\b|\bfunction\b|\bclass\b|\bcode\b|\bfile\b)/i;
const SYSTEM_NOUNS =
  "sistema|app|aplicativo|aplica[çc][ãa]o|site|plataforma|software|backend|front-?end|dashboard|crud|bot|jogo|game|e-?commerce|loja virtual|landing ?page|saas|erp|crm|servidor|extens[ãa]o|programa";
const SYSTEM = new RegExp(`\\b(${SYSTEM_NOUNS})\\b`, "i");
// criar um sistema/app/site novo é escopo grande por definição
const NEW_SYSTEM = new RegExp(
  `\\b(cri[ae]r?|crie|fa[çc]a|faz|fazer|desenvolv\\w*|constru\\w*|mont[ae]r?|ger[ae]r?|build|make|develop)\\s+(?:(?:um|uma|o|a|os|as|meu|minha|nosso|nossa|esse|essa|este|esta|novo|nova)\\s+)*(?:[\\wçãõáéíóúâê-]+\\s+)?(${SYSTEM_NOUNS})\\b`,
  "i"
);
const QUESTION =
  /(\?\s*$|^\s*(o que|oq|como|por ?que|pq|qual|quais|quando|onde|quem|explic\w*|me diga|me explica|what|how|why|which|explain)\b)/i;
const LARGE =
  /(\b(inteir[oa]|complet[oa]|do come[çc]o ao fim)\b|projeto inteiro|todo o projeto|o projeto todo|arquitetura|migra[çc][ãa]o|migrar|reescrev|do zero|v[áa]rios arquivos|todos os arquivos|sistema completo|refatora[çc][ãa]o (geral|completa)|end-to-end|whole project|architecture|from scratch)/i;
const FILE_REF = /[\w./\\-]+\.(js|mjs|cjs|ts|tsx|jsx|py|rs|css|scss|html|json|md|go|java|cs|sql|yml|yaml|toml|sh|ps1)\b/gi;

const OVERRIDES = {
  "!grande": { kind: "code_work", size: "large" },
  "!pequena": { kind: "code_work", size: "small" },
  "!rapida": { kind: "quick_question", size: "small" },
  "!rápida": { kind: "quick_question", size: "small" },
  "!free": { forceFree: true },
};

// shortcut: multiplicadores fixos de consumo; trocar pela média real quando o engine registrar execuções
const LARGE_TOKENS = 6000;
const CODE_WORK_FACTOR = 8;
const CODE_WORK_BASE = { large: 60000, small: 15000 };
const PROJECT_READ_TOKENS = 30000; // medido: pergunta que lê o projeto gastou ~29k

function estimateTokens(text) {
  return Math.ceil(String(text || "").length / 4);
}

// Termos do projeto citados no texto (ex.: "telegram" ↔ telegram.js). projectTerms: Set de nomes em minúsculas.
function projectMentions(text, projectTerms) {
  if (!projectTerms || projectTerms.size === 0) return [];
  const words = String(text).toLowerCase().match(/[a-z0-9_-]{4,}/g) || [];
  return [...new Set(words.filter((w) => projectTerms.has(w)))];
}

function classify(input, { contextTokens = 0, projectTerms = null } = {}) {
  let text = String(input || "").trim();
  let forced = {};
  for (const [flag, value] of Object.entries(OVERRIDES)) {
    if (text.toLowerCase().includes(flag)) {
      forced = { ...forced, ...value };
      text = text.replace(new RegExp(flag.replace("!", "\\!"), "ig"), "").trim();
    }
  }

  const inputTokens = estimateTokens(text) + Math.max(0, Number(contextTokens) || 0);
  const files = new Set((text.match(FILE_REF) || []).map((f) => f.toLowerCase())).size;
  const steps = (text.match(/^\s*(\d+[.)-]|[-*•])\s+/gm) || []).length;
  const hasAction = ACTION.test(text);
  const mentions = projectMentions(text, projectTerms);
  const hasCode = CODE_HINT.test(text) || files > 0 || mentions.length > 0;
  const isQuestion = QUESTION.test(text);
  // "como criar X?" é pergunta; "pode criar X?" é pedido para fazer
  const asksToDo = !(isQuestion && !/\b(pode|consegue|poderia|can you|could you)\b/i.test(text));
  const newSystem = asksToDo && NEW_SYSTEM.test(text);

  let kind;
  if (asksToDo && (newSystem || (hasAction && hasCode))) {
    kind = "code_work";
  } else if (hasCode || SYSTEM.test(text)) {
    kind = "code_question";
  } else {
    kind = "quick_question";
  }
  if (forced.kind) kind = forced.kind;

  let size = "small";
  if (newSystem || LARGE.test(text) || files >= 3 || steps >= 4 || inputTokens > LARGE_TOKENS) size = "large";
  if (forced.size) size = forced.size;

  // precisa ler arquivos do projeto: modelos free (só texto) não servem
  const needsProject = kind !== "code_work" && (mentions.length > 0 || files > 0) && Boolean(projectTerms);
  const estTokens =
    kind === "code_work"
      ? inputTokens * CODE_WORK_FACTOR + CODE_WORK_BASE[size]
      : needsProject
      ? inputTokens * 2 + PROJECT_READ_TOKENS
      : inputTokens * 2 + 500;

  const signals = [];
  if (forced.kind || forced.size) signals.push("forçado pelo prefixo");
  if (hasAction) signals.push("verbo de ação");
  if (hasCode || SYSTEM.test(text)) signals.push(files > 0 ? `${files} arquivo(s) citado(s)` : "termos de código");
  if (mentions.length) signals.push(`cita o projeto: ${mentions.slice(0, 3).join(", ")}`);
  if (isQuestion) signals.push("formato de pergunta");
  if (newSystem) signals.push("criar sistema/app novo");
  else if (size === "large" && !forced.size) signals.push("escopo grande");

  return { kind, size, inputTokens, estTokens, forceFree: Boolean(forced.forceFree), needsProject, text, signals };
}

module.exports = { classify, estimateTokens };
