//! Arquivos sigilosos: a IA não pode ler nem editar. Bloqueados no Claude (regras de permissão) e conferidos
//! de novo no diff (qualquer mudança neles é desfeita automaticamente). Porta de `router/sensitive.js`.

use regex::Regex;
use std::sync::LazyLock;

const SENSITIVE_GLOBS: [&str; 16] = [
    "**/.env*",
    "**/*.pem",
    "**/*.key",
    "**/*.p12",
    "**/*.pfx",
    "**/id_rsa*",
    "**/id_ed25519*",
    "**/.npmrc",
    "**/.pypirc",
    "**/.netrc",
    "**/credentials*",
    "**/*secret*",
    "**/*.keystore",
    "**/serviceAccount*.json",
    "**/.aws/**",
    "**/.ssh/**",
];

static SENSITIVE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(^|[\\/])(\.env[^\\/]*|[^\\/]*\.(pem|key|p12|pfx|keystore)|id_rsa[^\\/]*|id_ed25519[^\\/]*|\.npmrc|\.pypirc|\.netrc|credentials[^\\/]*|[^\\/]*secret[^\\/]*|serviceaccount[^\\/]*\.json)$|(^|[\\/])\.(aws|ssh)[\\/]").unwrap()
});

pub fn is_sensitive(path: &str) -> bool {
    SENSITIVE_RE.is_match(path)
}

/// Regras para `--disallowedTools` do Claude Code.
pub fn claude_deny_rules() -> Vec<String> {
    SENSITIVE_GLOBS.iter().flat_map(|g| [format!("Read({g})"), format!("Edit({g})"), format!("Write({g})")]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Teste do Node "arquivos sigilosos".
    #[test]
    fn arquivos_sigilosos() {
        for p in [".env", "api/.env.local", "certs/server.pem", "id_rsa", "config/credentials.json", "app/client_secret.json", ".ssh/config", ".npmrc", "a\\B\\Server.PEM"] {
            assert!(is_sensitive(p), "{p}");
        }
        for p in ["src/main.js", "src/router/sensitive.js", "README.md", "env.example.md", "src/environment.ts"] {
            assert!(!is_sensitive(p), "{p}");
        }
        assert_eq!(claude_deny_rules().len(), 48);
        assert_eq!(claude_deny_rules()[0], "Read(**/.env*)");
    }
}
