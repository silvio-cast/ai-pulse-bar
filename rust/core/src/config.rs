//! config.json: guardado como JSON solto (`Value`), não como struct. O app Node e o Rust compartilham o arquivo,
//! e uma struct apagaria em silêncio as chaves que ela não conhece (useForCode, dailyLimit, baseUrl, router...).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub fn default_config() -> Value {
    let provider = |id: &str, name: &str, short: &str, color: &str, p_label: &str| {
        json!({
            "id": id, "name": name, "short": short, "tier": "FREE", "color": color,
            "primaryLabel": p_label, "primaryPct": 0, "secondaryLabel": "dia", "secondaryPct": 0, "apiKey": ""
        })
    };
    json!({
        "hookPort": 47891,
        "barPosition": null,
        "quotaIntervalSecs": 120,
        "startWithWindows": true,
        "antigravity": {
            "enterpriseUnlimited": true,
            "fiveHourTokenBudget": 12_500_000,
            "weeklyTokenBudget": 72_700_000,
            "inputWeight": 1.0,
            "outputWeight": 6.0,
            "cacheReadWeight": 0.25,
            "fiveHourAnchorIso": "2026-12-01T18:48:24Z",
            "weeklyAnchorIso": "2026-12-01T12:22:24Z"
        },
        "claude": { "keepLoginAlive": true },
        "customProviders": [
            provider("groq", "Groq (Llama 3.3)", "GROQ", "#34d399", "rpm"),
            provider("gemini-free", "Gemini API Free", "GEM-FREE", "#818cf8", "rpm"),
            provider("openrouter", "OpenRouter Free", "OR-FREE", "#f472b6", "5h"),
        ],
        "router": {
            "enabled": true,
            "models": {
                "claude": { "large": "opus", "medium": "sonnet", "small": "haiku" },
                "antigravity": { "large": "Gemini Pro", "medium": "Gemini Flash" }
            },
            "ceilings": { "fiveHour": 80, "fiveHourLarge": 70, "weekly": 90 },
            "tokensPerPct": 20000,
            "tokensPerPctWeekly": null,
            "freeOrder": ["groq", "gemini-free", "openrouter"],
            "freeMaxTokens": 6000
        },
        "telegram": {
            "enabled": false,
            "botToken": "",
            "chatId": "",
            "notifyOnDone": true,
            "notifyOnWaiting": true,
            "notifyOnQuotaWarning": true,
            "quotaWarningThreshold": 85,
            "minDurationSecs": 8
        }
    })
}

/// Objetos se fundem; arrays e valores simples do `patch` substituem; `null` do patch é ignorado só se for
/// "undefined" no JS, e como o JSON não tem undefined, `null` explícito vale (igual ao JS: `v !== undefined`).
pub fn deep_merge(base: &Value, patch: &Value) -> Value {
    let (Value::Object(b), Value::Object(p)) = (base, patch) else {
        return if patch.is_object() { patch.clone() } else { base.clone() };
    };
    let mut out = b.clone();
    for (k, v) in p {
        match (out.get(k), v) {
            (Some(cur), Value::Object(_)) if cur.is_object() => {
                let merged = deep_merge(cur, v);
                out.insert(k.clone(), merged);
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(out)
}

/// `%APPDATA%\ai-pulse-bar` (ou `~/AppData/Roaming/ai-pulse-bar`). Só o app usa; testes passam um diretório próprio.
pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        home.join("AppData").join("Roaming")
    });
    base.join("ai-pulse-bar")
}

pub fn config_path(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

pub fn load_config(dir: &Path) -> Value {
    let parsed = std::fs::read_to_string(config_path(dir)).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    match parsed {
        Some(p) => deep_merge(&default_config(), &p),
        None => default_config(),
    }
}

pub fn save_config(dir: &Path, next: &Value) -> std::io::Result<Value> {
    let merged = deep_merge(&default_config(), next);
    std::fs::create_dir_all(dir)?;
    let path = config_path(dir);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&merged).unwrap_or_default())?;
    std::fs::rename(&tmp, &path)?;
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_funde_objetos_e_substitui_arrays() {
        let base = json!({"a": {"x": 1, "y": 2}, "l": [1, 2], "k": 1});
        let patch = json!({"a": {"y": 9}, "l": [3], "novo": true});
        assert_eq!(deep_merge(&base, &patch), json!({"a": {"x": 1, "y": 9}, "l": [3], "k": 1, "novo": true}));
    }

    #[test]
    fn salvar_nao_apaga_chaves_que_o_rust_nao_conhece() {
        let dir = tempfile::tempdir().unwrap();
        let user = json!({
            "customProviders": [{"id": "x", "apiKey": "k", "useForCode": true, "dailyLimit": 50, "baseUrl": "http://x"}],
            "router": {"ceilings": {"weekly": 77}}, "telegram": {"chatId": "1", "summarizeReply": false}
        });
        std::fs::write(config_path(dir.path()), user.to_string()).unwrap();
        let cfg = load_config(dir.path());
        assert_eq!(cfg["customProviders"][0]["useForCode"], true);
        assert_eq!(cfg["router"]["ceilings"]["weekly"], 77);
        assert_eq!(cfg["router"]["ceilings"]["fiveHour"], 80); // padrão preservado
        let saved = save_config(dir.path(), &cfg).unwrap();
        let disk: Value = serde_json::from_str(&std::fs::read_to_string(config_path(dir.path())).unwrap()).unwrap();
        assert_eq!(saved, disk);
        assert_eq!(disk["customProviders"][0]["dailyLimit"], 50);
        assert_eq!(disk["telegram"]["summarizeReply"], false);
    }

    #[test]
    fn arquivo_ruim_volta_ao_padrao() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(config_path(dir.path()), "{ quebrado").unwrap();
        assert_eq!(load_config(dir.path()), default_config());
    }
}
