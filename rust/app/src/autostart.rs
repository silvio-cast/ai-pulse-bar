//! "Iniciar com o Windows": valor em HKCU\...\Run (sem instalador, sem privilégio de administrador).

use std::path::Path;

const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "AI Pulse Bar";

/// `--autostart` deixa o app calado se já houver outra instância (ex.: o app Node também iniciado com o Windows).
pub fn run_value(exe: &Path) -> String {
    format!("\"{}\" --autostart", exe.display())
}

pub fn apply(enabled: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("reg");
        if enabled {
            let Ok(exe) = std::env::current_exe() else { return };
            cmd.args(["add", KEY, "/v", NAME, "/t", "REG_SZ", "/d", &run_value(&exe), "/f"]);
        } else {
            cmd.args(["delete", KEY, "/v", NAME, "/f"]);
        }
        let _ = cmd.creation_flags(0x0800_0000).output(); // sem janela de console; apagar o que não existe não é erro
    }
    #[cfg(not(windows))]
    let _ = enabled;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valor_do_run_tem_aspas_e_o_marcador_de_inicio_automatico() {
        assert_eq!(run_value(Path::new(r"C:\Program Files\AI Pulse\ai-pulse-bar.exe")), r#""C:\Program Files\AI Pulse\ai-pulse-bar.exe" --autostart"#);
    }
}
