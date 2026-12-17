//! Instala/remove os hooks do Claude Code (`settings.json`) e do Antigravity (`hooks.json`). Porta de `services/hooks-installer.js`.
//! Nossas entradas são as que têm "ai-pulse-bar" no comando (o executável `ai-pulse-bar-hook.exe` e a pasta do app Node)
//! ou "hook-sender.mjs" (o sender antigo do Node, mesmo se a pasta tiver outro nome). Hooks de terceiros e as demais
//! chaves do arquivo ficam intactos. Arquivo existente mas ilegível NÃO é sobrescrito (o Node recomeçava do zero e perdia tudo).

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

pub const MARKER: &str = "ai-pulse-bar";
const OLD_NODE_SENDER: &str = "hook-sender.mjs";
const AGY_KEY: &str = "ai-pulse-bar";

pub struct HooksInstaller {
    pub agy_path: PathBuf,
    pub claude_path: PathBuf,
    /// caminho do `ai-pulse-bar-hook.exe`
    pub sender: PathBuf,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HooksStatus {
    pub antigravity: bool,
    pub claude: bool,
    pub antigravity_path: String,
    pub claude_path: String,
}

fn is_ours(h: &Value) -> bool {
    let c = h["command"].as_str().unwrap_or("");
    c.contains(MARKER) || c.contains(OLD_NODE_SENDER)
}

fn entry_has_ours(e: &Value) -> bool {
    e["hooks"].as_array().is_some_and(|a| a.iter().any(is_ours))
}

/// Tira nossos handlers de cada entrada (e a entrada, se só tinha os nossos). `true` se mudou algo.
fn strip_ours(entries: &mut Vec<Value>) -> bool {
    let mut changed = false;
    entries.retain_mut(|e| {
        let Some(h) = e["hooks"].as_array_mut() else { return true };
        let n = h.len();
        h.retain(|x| !is_ours(x));
        changed |= h.len() != n;
        h.len() == n || !h.is_empty()
    });
    changed
}

/// Arquivo ausente = `{}`; existente mas que não é um objeto JSON = erro (não sobrescreve).
fn read_object(p: &Path) -> Result<Map<String, Value>> {
    let raw = match std::fs::read_to_string(p) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e),
    };
    match serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(Error::new(ErrorKind::InvalidData, format!("{} não é um JSON válido; não mexi nele", p.display()))),
    }
}

fn write_atomic(p: &Path, obj: Map<String, Value>) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&Value::Object(obj)).unwrap_or_default() + "\n")?;
    std::fs::rename(&tmp, p)
}

impl HooksInstaller {
    /// `home` = pasta do usuário (`C:\Users\x`; uma pasta temporária nos testes).
    pub fn for_home(home: &Path, sender: PathBuf) -> Self {
        Self { agy_path: home.join(".gemini").join("config").join("hooks.json"), claude_path: home.join(".claude").join("settings.json"), sender }
    }

    /// Usuário real, com o hook-sender ao lado do executável atual.
    pub fn for_current_user() -> Self {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default();
        let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)).unwrap_or_default();
        Self::for_home(&home, dir.join("ai-pulse-bar-hook.exe"))
    }

    fn command(&self, source: &str, port: u16) -> String {
        format!("\"{}\" --{source} --port={port}", self.sender.to_string_lossy().replace('\\', "/"))
    }

    pub fn status(&self) -> HooksStatus {
        let agy = read_object(&self.agy_path).unwrap_or_default();
        let claude = read_object(&self.claude_path).unwrap_or_default();
        let claude_on = claude.get("hooks").and_then(Value::as_object).is_some_and(|h| h.values().any(|v| v.as_array().is_some_and(|a| a.iter().any(entry_has_ours))));
        HooksStatus {
            antigravity: agy.get(AGY_KEY).is_some_and(|v| v.is_object() && v["enabled"] != false),
            claude: claude_on,
            antigravity_path: self.agy_path.to_string_lossy().into_owned(),
            claude_path: self.claude_path.to_string_lossy().into_owned(),
        }
    }

    pub fn install_antigravity(&self, port: u16) -> Result<()> {
        let h = json!({"type": "command", "command": self.command("antigravity", port), "timeout": 5});
        let mut agy = read_object(&self.agy_path)?;
        agy.insert(
            AGY_KEY.into(),
            json!({
                "enabled": true,
                "SessionStart": [{"hooks": [h]}],
                "PreInvocation": [{"hooks": [h]}],
                "PreToolUse": [{"matcher": "*", "hooks": [h]}],
                "PostToolUse": [{"matcher": "*", "hooks": [h]}],
                "Stop": [{"hooks": [h]}],
            }),
        );
        write_atomic(&self.agy_path, agy)
    }

    pub fn install_claude(&self, port: u16) -> Result<()> {
        let cmd = self.command("claude", port);
        let mut settings = read_object(&self.claude_path)?;
        if !settings.get("hooks").is_some_and(Value::is_object) {
            settings.insert("hooks".into(), json!({}));
        }
        let hooks = settings["hooks"].as_object_mut().unwrap();
        // PermissionRequest espera o Telegram (permissão ~30 s, pergunta até 10 min): precisa de timeout grande
        let events = [("PermissionRequest", Some("*"), 660), ("UserPromptSubmit", None, 5), ("PreToolUse", Some("*"), 5), ("PostToolUse", Some("*"), 5), ("Notification", Some("*"), 5), ("SubagentStart", None, 5), ("SubagentStop", None, 5), ("Stop", None, 5)];
        for (name, matcher, timeout) in events {
            let mut list = hooks.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
            strip_ours(&mut list);
            let handler = json!({"type": "command", "command": cmd, "timeout": timeout});
            list.push(match matcher {
                Some(m) => json!({"matcher": m, "hooks": [handler]}),
                None => json!({"hooks": [handler]}),
            });
            hooks.insert(name.into(), Value::Array(list));
        }
        // sobras dos nossos em eventos que não instalamos mais
        for (name, v) in hooks.iter_mut() {
            if !events.iter().any(|e| e.0 == name) {
                if let Some(a) = v.as_array_mut() {
                    strip_ours(a);
                }
            }
        }
        write_atomic(&self.claude_path, settings)
    }

    pub fn install_all(&self, port: u16) -> Result<HooksStatus> {
        self.install_antigravity(port)?;
        self.install_claude(port)?;
        Ok(self.status())
    }

    /// Algum hook aponta para o NOSSO `sender`? (o `uninstall_all` também apaga os do app Node; o desinstalador só o chama se for este)
    pub fn points_to_sender(&self) -> bool {
        let needle = self.sender.to_string_lossy().replace('\\', "/").to_lowercase();
        [&self.agy_path, &self.claude_path].iter().any(|p| std::fs::read_to_string(p).is_ok_and(|s| s.replace("\\\\", "/").to_lowercase().contains(&needle)))
    }

    pub fn uninstall_all(&self) -> Result<HooksStatus> {
        if self.agy_path.exists() {
            let mut agy = read_object(&self.agy_path)?;
            agy.shift_remove(AGY_KEY);
            write_atomic(&self.agy_path, agy)?;
        }
        if self.claude_path.exists() {
            let mut s = read_object(&self.claude_path)?;
            if let Some(hooks) = s.get_mut("hooks").and_then(Value::as_object_mut) {
                let mut gone = vec![];
                for (k, v) in hooks.iter_mut() {
                    if let Some(a) = v.as_array_mut() {
                        if strip_ours(a) && a.is_empty() {
                            gone.push(k.clone());
                        }
                    }
                }
                for k in gone {
                    hooks.shift_remove(&k);
                }
                if hooks.is_empty() {
                    s.shift_remove("hooks");
                }
                write_atomic(&self.claude_path, s)?;
            }
        }
        Ok(self.status())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, HooksInstaller) {
        let dir = tempfile::tempdir().unwrap(); // sempre pasta temporária: nunca ~/.claude nem ~/.gemini reais
        let inst = HooksInstaller::for_home(dir.path(), PathBuf::from("C:\\Apps\\ai-pulse-bar\\ai-pulse-bar-hook.exe"));
        (dir, inst)
    }
    fn read(p: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }
    fn write(p: &Path, v: Value) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v.to_string()).unwrap();
    }
    fn cmds(entries: &Value) -> Vec<String> {
        entries.as_array().unwrap().iter().flat_map(|e| e["hooks"].as_array().unwrap().iter().map(|h| h["command"].as_str().unwrap().to_string())).collect()
    }

    #[test]
    fn so_reconhece_hook_que_aponta_para_este_sender() {
        let (_d, i) = setup();
        assert!(!i.points_to_sender()); // nada instalado
        write(&i.claude_path, json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "node C:/x/ai-pulse-bar/scripts/hook-sender.mjs --claude"}]}]}}));
        assert!(!i.points_to_sender()); // hook do app Node: não é nosso sender
        i.install_all(47891).unwrap();
        assert!(i.points_to_sender());
        let outro = HooksInstaller::for_home(_d.path(), PathBuf::from("D:\\Portatil\\ai-pulse-bar-hook.exe"));
        assert!(!outro.points_to_sender()); // instalação em outra pasta
    }

    #[test]
    fn instala_nos_dois_com_timeouts_e_status() {
        let (_d, i) = setup();
        assert_eq!((i.status().claude, i.status().antigravity), (false, false));
        let st = i.install_all(47891).unwrap();
        assert!(st.claude && st.antigravity);
        let s = read(&i.claude_path);
        let perm = &s["hooks"]["PermissionRequest"][0];
        assert_eq!(perm["hooks"][0]["timeout"], 660);
        assert_eq!(perm["matcher"], "*");
        assert_eq!(perm["hooks"][0]["command"], "\"C:/Apps/ai-pulse-bar/ai-pulse-bar-hook.exe\" --claude --port=47891");
        assert_eq!(s["hooks"]["Stop"][0]["hooks"][0]["timeout"], 5);
        assert!(s["hooks"]["Stop"][0].get("matcher").is_none());
        assert_eq!(s["hooks"].as_object().unwrap().len(), 8);
        let a = read(&i.agy_path);
        assert_eq!(a["ai-pulse-bar"]["enabled"], true);
        assert!(a["ai-pulse-bar"]["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap().contains("--antigravity --port=47891"));
    }

    #[test]
    fn reinstalar_nao_duplica_e_troca_o_sender_antigo_do_node() {
        let (_d, i) = setup();
        let old = "node \"C:/outra-pasta/scripts/hook-sender.mjs\" --claude --port=47891";
        let old2 = "node \"C:/Projetos/ai-pulse-bar/scripts/hook-sender.mjs\" --claude --port=47891";
        write(&i.claude_path, json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": old}]}], "PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": old2}]}]}}));
        i.install_claude(47891).unwrap();
        i.install_claude(50000).unwrap();
        let s = read(&i.claude_path);
        for ev in ["Stop", "PreToolUse"] {
            let c = cmds(&s["hooks"][ev]);
            assert_eq!(c.len(), 1, "{ev}: {c:?}");
            assert!(c[0].contains("ai-pulse-bar-hook.exe") && c[0].contains("--port=50000"));
        }
    }

    #[test]
    fn preserva_terceiros_e_outras_chaves_inclusive_na_mesma_entrada() {
        let (_d, i) = setup();
        write(&i.claude_path, json!({
            "theme": "dark", "permissions": {"allow": ["Bash(ls)"]},
            "hooks": {
                "Stop": [{"hooks": [{"type": "command", "command": "meu-notificador.exe"}]}],
                "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "guard.exe"}, {"type": "command", "command": "node C:/x/ai-pulse-bar/scripts/hook-sender.mjs --claude"}]}],
                "SessionStart": [{"hooks": [{"type": "command", "command": "ola.exe"}]}]
            }
        }));
        i.install_claude(47891).unwrap();
        let s = read(&i.claude_path);
        assert_eq!(s["theme"], "dark");
        assert_eq!(s["permissions"]["allow"][0], "Bash(ls)");
        assert_eq!(cmds(&s["hooks"]["SessionStart"]), ["ola.exe"]);
        let stop = cmds(&s["hooks"]["Stop"]);
        assert_eq!(stop[0], "meu-notificador.exe");
        assert_eq!(stop.len(), 2);
        let pre = cmds(&s["hooks"]["PreToolUse"]);
        assert_eq!(pre[0], "guard.exe"); // o terceiro da mesma entrada ficou
        assert_eq!(pre.len(), 2);
        // desinstalar leva só os nossos e apaga eventos que ficaram vazios
        let st = i.uninstall_all().unwrap();
        assert!(!st.claude);
        let s = read(&i.claude_path);
        assert_eq!(cmds(&s["hooks"]["Stop"]), ["meu-notificador.exe"]);
        assert_eq!(cmds(&s["hooks"]["PreToolUse"]), ["guard.exe"]);
        assert!(s["hooks"].get("PermissionRequest").is_none());
        assert_eq!(s["theme"], "dark");
    }

    #[test]
    fn desinstalar_remove_a_chave_hooks_vazia_e_a_do_antigravity() {
        let (_d, i) = setup();
        write(&i.agy_path, json!({"outro": {"enabled": true}}));
        i.install_all(47891).unwrap();
        assert_eq!(read(&i.agy_path)["outro"]["enabled"], true);
        let st = i.uninstall_all().unwrap();
        assert_eq!((st.claude, st.antigravity), (false, false));
        assert!(read(&i.claude_path).get("hooks").is_none());
        let a = read(&i.agy_path);
        assert!(a.get("ai-pulse-bar").is_none() && a["outro"]["enabled"] == true);
    }

    #[test]
    fn arquivo_ilegivel_nao_e_sobrescrito() {
        let (_d, i) = setup();
        std::fs::create_dir_all(i.claude_path.parent().unwrap()).unwrap();
        std::fs::write(&i.claude_path, "{ isso nao e json").unwrap();
        assert!(i.install_claude(47891).is_err());
        assert!(i.uninstall_all().is_err());
        assert_eq!(std::fs::read_to_string(&i.claude_path).unwrap(), "{ isso nao e json");
    }

    #[test]
    fn antigravity_desligado_nao_conta_como_instalado() {
        let (_d, i) = setup();
        write(&i.agy_path, json!({"ai-pulse-bar": {"enabled": false}}));
        assert!(!i.status().antigravity);
    }
}
