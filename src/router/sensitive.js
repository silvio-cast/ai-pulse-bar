// Arquivos sigilosos: a IA não pode ler nem editar. Bloqueados no Claude (regras de permissão)
// e conferidos de novo no diff (qualquer mudança neles é desfeita automaticamente).
const SENSITIVE_GLOBS = [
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

const SENSITIVE_RE =
  /(^|[\\/])(\.env[^\\/]*|[^\\/]*\.(pem|key|p12|pfx|keystore)|id_rsa[^\\/]*|id_ed25519[^\\/]*|\.npmrc|\.pypirc|\.netrc|credentials[^\\/]*|[^\\/]*secret[^\\/]*|serviceaccount[^\\/]*\.json)$|(^|[\\/])\.(aws|ssh)[\\/]/i;

function isSensitive(filePath) {
  return SENSITIVE_RE.test(String(filePath || ""));
}

// Regras para --disallowedTools do Claude Code.
function claudeDenyRules() {
  return SENSITIVE_GLOBS.flatMap((g) => [`Read(${g})`, `Edit(${g})`, `Write(${g})`]);
}

module.exports = { isSensitive, claudeDenyRules };
