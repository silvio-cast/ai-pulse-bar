//! Classifica um pedido sem gastar tokens: tipo (trabalho de código / pergunta de código / pergunta rápida),
//! tamanho (grande / pequena) e estimativa de tokens. Porta de `router/classify.js`.
//! Os padrões são os mesmos do JS; `js()` traduz `\b` e `\w` para a versão ASCII (como no JS sem a flag `u`):
//! no JS, "alteração" tem fronteira de palavra entre "a" e "ç", e no Rust Unicode não teria.

use regex::Regex;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

fn js(src: &str) -> Regex {
    Regex::new(&format!("(?i){}", src.replace(r"\b", r"(?-u:\b)").replace(r"\w", "[0-9A-Za-z_]"))).unwrap()
}

static ACTION: LazyLock<Regex> = LazyLock::new(|| {
    js(r"\b(cri[ae]r?|crie|fa[çc]a|faz|fazer|desenvolv\w*|constru\w*|mont[ae]r?|ger[ae]r?|program\w*|build|make|develop|edit[ae]r?|alter[ae]r?|mud[ae]r?|refator\w*|corrij\w*|corrig\w*|consert\w*|implement\w*|adicion\w*|remov\w*|exclu\w*|renome\w*|migr\w*|reescrev\w*|escrev\w*|atualiz\w*|ajust\w*|instal\w*|configur\w*|create|edit|fix|add|remove|refactor|implement|write|rewrite|update|migrate)\b")
});
static CODE_HINT: LazyLock<Regex> = LazyLock::new(|| {
    js(r"(\.(js|mjs|cjs|ts|tsx|jsx|py|rs|css|scss|html|json|md|go|java|cs|sql|yml|yaml|toml|sh|ps1)\b|```|\bfun[çc][ãa]o\b|\bm[ée]todo\b|\bclasse\b|\bcomponente\b|\bc[óo]digo\b|\bbug\b|\berro\b|\barquivo\w*\b|\bapi\b|\bendpoint\b|\bteste\w*\b|\bscript\b|\bprojeto\b|\bm[óo]dulo\b|\brepo\w*\b|\bbanco\b|\bquery\b|\bhook\w*\b|\bbarra\b|\bpainel\b|\btela\b|\bp[áa]gina\b|\bfunction\b|\bclass\b|\bcode\b|\bfile\b)")
});
const SYSTEM_NOUNS: &str = "sistema|app|aplicativo|aplica[çc][ãa]o|site|plataforma|software|backend|front-?end|dashboard|crud|bot|jogo|game|e-?commerce|loja virtual|landing ?page|saas|erp|crm|servidor|extens[ãa]o|programa";
static SYSTEM: LazyLock<Regex> = LazyLock::new(|| js(&format!(r"\b({SYSTEM_NOUNS})\b")));
// criar um sistema/app/site novo é escopo grande por definição
static NEW_SYSTEM: LazyLock<Regex> = LazyLock::new(|| {
    js(&format!(
        r"\b(cri[ae]r?|crie|fa[çc]a|faz|fazer|desenvolv\w*|constru\w*|mont[ae]r?|ger[ae]r?|build|make|develop)\s+(?:(?:um|uma|o|a|os|as|meu|minha|nosso|nossa|esse|essa|este|esta|novo|nova)\s+)*(?:[\wçãõáéíóúâê-]+\s+)?({SYSTEM_NOUNS})\b"
    ))
});
static QUESTION: LazyLock<Regex> =
    LazyLock::new(|| js(r"(\?\s*$|^\s*(o que|oq|como|por ?que|pq|qual|quais|quando|onde|quem|explic\w*|me diga|me explica|what|how|why|which|explain)\b)"));
static LARGE: LazyLock<Regex> = LazyLock::new(|| {
    js(r"(\b(inteir[oa]|complet[oa]|do come[çc]o ao fim)\b|projeto inteiro|todo o projeto|o projeto todo|arquitetura|migra[çc][ãa]o|migrar|reescrev|do zero|v[áa]rios arquivos|todos os arquivos|sistema completo|refatora[çc][ãa]o (geral|completa)|end-to-end|whole project|architecture|from scratch)")
});
static FILE_REF: LazyLock<Regex> = LazyLock::new(|| js(r"[\w./\\-]+\.(js|mjs|cjs|ts|tsx|jsx|py|rs|css|scss|html|json|md|go|java|cs|sql|yml|yaml|toml|sh|ps1)\b"));
static STEPS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*(\d+[.)-]|[-*•])\s+").unwrap());
static ASKS: LazyLock<Regex> = LazyLock::new(|| js(r"\b(pode|consegue|poderia|can you|could you)\b"));
static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9_-]{4,}").unwrap());

/// (prefixo, tipo forçado, tamanho forçado, só free)
const OVERRIDES: [(&str, Option<&str>, Option<&str>, bool); 5] = [
    ("!grande", Some("code_work"), Some("large"), false),
    ("!pequena", Some("code_work"), Some("small"), false),
    ("!rapida", Some("quick_question"), Some("small"), false),
    ("!rápida", Some("quick_question"), Some("small"), false),
    ("!free", None, None, true),
];

// shortcut: multiplicadores fixos de consumo (iguais ao Node); trocar pela média real quando o engine registrar execuções
const LARGE_TOKENS: u64 = 6000;
const CODE_WORK_FACTOR: u64 = 8;
const PROJECT_READ_TOKENS: u64 = 30000; // medido: pergunta que lê o projeto gastou ~29k

/// `Math.ceil(text.length / 4)`: o JS conta unidades UTF-16 (emoji = 2).
pub fn estimate_tokens(text: &str) -> u64 {
    (text.encode_utf16().count() as u64).div_ceil(4)
}

#[derive(Debug, Clone)]
pub struct Classification {
    /// "code_work" | "code_question" | "quick_question"
    pub kind: &'static str,
    /// "large" | "small"
    pub size: &'static str,
    pub input_tokens: u64,
    pub est_tokens: u64,
    pub force_free: bool,
    pub needs_project: bool,
    /// pedido sem os prefixos (`!grande`...)
    pub text: String,
    pub signals: Vec<String>,
}

/// Termos do projeto citados no texto (ex.: "telegram" ↔ telegram.js).
fn project_mentions(text: &str, terms: Option<&HashSet<String>>) -> Vec<String> {
    let Some(terms) = terms.filter(|t| !t.is_empty()) else { return vec![] };
    let lower = text.to_lowercase();
    let mut out: Vec<String> = vec![];
    for w in WORDS.find_iter(&lower).map(|m| m.as_str()) {
        if terms.contains(w) && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

/// `project_terms`: nomes de arquivos/pastas do projeto em minúsculas (`None` = fora de um projeto).
pub fn classify(input: &str, context_tokens: u64, project_terms: Option<&HashSet<String>>) -> Classification {
    let mut text = input.trim().to_string();
    let (mut f_kind, mut f_size, mut force_free) = (None, None, false);
    for (flag, kind, size, free) in OVERRIDES {
        if text.to_lowercase().contains(flag) {
            f_kind = kind.or(f_kind);
            f_size = size.or(f_size);
            force_free |= free;
            text = Regex::new(&format!("(?i){}", regex::escape(flag))).unwrap().replace_all(&text, "").trim().to_string();
        }
    }

    let input_tokens = estimate_tokens(&text) + context_tokens;
    let files = FILE_REF.find_iter(&text).map(|m| m.as_str().to_lowercase()).collect::<BTreeSet<_>>().len();
    let steps = STEPS.find_iter(&text).count();
    let has_action = ACTION.is_match(&text);
    let mentions = project_mentions(&text, project_terms);
    let has_code = CODE_HINT.is_match(&text) || files > 0 || !mentions.is_empty();
    let is_system = SYSTEM.is_match(&text);
    let is_question = QUESTION.is_match(&text);
    // "como criar X?" é pergunta; "pode criar X?" é pedido para fazer
    let asks_to_do = !(is_question && !ASKS.is_match(&text));
    let new_system = asks_to_do && NEW_SYSTEM.is_match(&text);

    let mut kind = if asks_to_do && (new_system || (has_action && has_code)) {
        "code_work"
    } else if has_code || is_system {
        "code_question"
    } else {
        "quick_question"
    };
    if let Some(k) = f_kind {
        kind = k;
    }
    let mut size = if new_system || LARGE.is_match(&text) || files >= 3 || steps >= 4 || input_tokens > LARGE_TOKENS { "large" } else { "small" };
    if let Some(s) = f_size {
        size = s;
    }

    // precisa ler arquivos do projeto: modelos free (só texto) não servem
    let needs_project = kind != "code_work" && (!mentions.is_empty() || files > 0) && project_terms.is_some();
    let est_tokens = if kind == "code_work" {
        input_tokens * CODE_WORK_FACTOR + if size == "large" { 60000 } else { 15000 }
    } else if needs_project {
        input_tokens * 2 + PROJECT_READ_TOKENS
    } else {
        input_tokens * 2 + 500
    };

    let mut signals = vec![];
    if f_kind.is_some() || f_size.is_some() {
        signals.push("forçado pelo prefixo".to_string());
    }
    if has_action {
        signals.push("verbo de ação".into());
    }
    if has_code || is_system {
        signals.push(if files > 0 { format!("{files} arquivo(s) citado(s)") } else { "termos de código".into() });
    }
    if !mentions.is_empty() {
        signals.push(format!("cita o projeto: {}", mentions.iter().take(3).cloned().collect::<Vec<_>>().join(", ")));
    }
    if is_question {
        signals.push("formato de pergunta".into());
    }
    if new_system {
        signals.push("criar sistema/app novo".into());
    } else if size == "large" && f_size.is_none() {
        signals.push("escopo grande".into());
    }

    Classification { kind, size, input_tokens, est_tokens, force_free, needs_project, text, signals }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(t: &str) -> Classification {
        classify(t, 0, None)
    }

    /// Teste do Node "classificação".
    #[test]
    fn classificacao() {
        assert_eq!(c("corrige o bug no bar.js").kind, "code_work");
        assert_eq!(c("corrige o bug no bar.js").size, "small");
        assert_eq!(c("migrar o projeto inteiro para Tauri").size, "large");
        assert_eq!(c("como funciona essa função?").kind, "code_question");
        assert_eq!(c("qual a capital da França?").kind, "quick_question");
        assert_eq!(c("pode corrigir o erro no main.js?").kind, "code_work");
        assert_eq!(c("!grande explica isso").size, "large");
        assert_eq!(c("qual a cor do sol?").kind, "quick_question");
        for t in ["cria um sistema inteiro", "faz um app de delivery com login e pagamento", "desenvolva um site para minha empresa", "quero que você crie um sistema completo de gestão de imóveis"] {
            let x = c(t);
            assert_eq!((x.kind, x.size), ("code_work", "large"), "{t}");
        }
        assert_eq!(c("monte uma API de usuários").kind, "code_work");
        assert_eq!(c("crie um novo sistema de vendas").size, "large");
        assert_ne!(c("me gera uma ideia de nome pro meu app").kind, "code_work");
        assert_eq!(c("o que é um sistema operacional?").kind, "code_question");
    }

    /// Teste do Node "pergunta sobre criar sistema não vira tarefa".
    #[test]
    fn pergunta_sobre_criar_sistema_nao_vira_tarefa() {
        assert_eq!(c("como criar um sistema de login?").kind, "code_question");
        let x = c("você pode criar um sistema de login?");
        assert_eq!((x.kind, x.size), ("code_work", "large"));
    }

    /// Valores tirados do `classify.js` (`node -e`): acentos, emoji, prefixos, passos, arquivos.
    #[test]
    fn paridade_com_o_node() {
        let cases: [(&str, &str, &str, u64, bool, &str); 18] = [
            ("alteração no login", "quick_question", "small", 510, false, "alteração no login"),
            ("criação de tela de cadastro", "code_work", "small", 15056, false, "criação de tela de cadastro"),
            ("atualização do bar.js", "code_work", "small", 15048, false, "atualização do bar.js"),
            ("refatoração geral do código", "code_work", "large", 60056, false, "refatoração geral do código"),
            ("FUNÇÃO quebrada no main.js?", "code_question", "small", 514, false, "FUNÇÃO quebrada no main.js?"),
            ("explica o 🟢 status 😀😀", "quick_question", "small", 512, false, "explica o 🟢 status 😀😀"),
            ("😀😀😀😀", "quick_question", "small", 504, false, "😀😀😀😀"),
            ("corrige a.js b.ts c.py", "code_work", "large", 60048, false, "corrige a.js b.ts c.py"),
            ("!rápida corrige o bug no main.js", "quick_question", "small", 512, false, "corrige o bug no main.js"),
            ("!RAPIDA corrige o bug", "quick_question", "small", 508, false, "corrige o bug"),
            ("!free qual o clima?", "quick_question", "small", 508, true, "qual o clima?"),
            ("1. a\n2. b\n3. c\n- d\ncorrige o bug", "code_work", "large", 60064, false, "1. a\n2. b\n3. c\n- d\ncorrige o bug"),
            ("desenvolvimento do site", "code_work", "large", 60048, false, "desenvolvimento do site"),
            ("o que é um arquivo?", "code_question", "small", 510, false, "o que é um arquivo?"),
            ("pode criar uma tela de login?", "code_work", "small", 15064, false, "pode criar uma tela de login?"),
            ("ajustar o painel", "code_work", "small", 15032, false, "ajustar o painel"),
            ("configuração do servidor", "code_question", "small", 512, false, "configuração do servidor"),
            ("me explica o hook-server.js", "code_question", "small", 514, false, "me explica o hook-server.js"),
        ];
        for (t, kind, size, est, free, text) in cases {
            let x = c(t);
            assert_eq!((x.kind, x.size, x.est_tokens, x.force_free, x.text.as_str()), (kind, size, est, free, text), "{t}");
        }
        let terms: HashSet<String> = ["telegram", "hook-server"].map(String::from).into();
        let x = classify("como funciona o telegram?", 0, Some(&terms));
        assert_eq!((x.kind, x.est_tokens, x.needs_project), ("code_question", 30014, true));
        let x = classify("ajusta o telegram", 0, Some(&terms));
        assert_eq!((x.kind, x.est_tokens, x.needs_project), ("code_work", 15040, false));
    }
}
