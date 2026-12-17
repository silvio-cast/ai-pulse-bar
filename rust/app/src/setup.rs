//! Passos que o instalador (NSIS) pede ao próprio app: `--setup-install` e `--setup-uninstall [--remove-hooks]`.
//! Rodam sem janela e saem antes do Tauri e da porta dos hooks. A lógica fica aqui (e não no .nsh) para ser testável.

use aipulse_core::hooks_installer::HooksInstaller;
use std::path::Path;

pub enum Step {
    Install,
    Uninstall { remove_hooks: bool },
}

pub fn parse(args: &[String]) -> Option<Step> {
    let has = |f: &str| args.iter().any(|a| a == f);
    if has("--setup-install") {
        Some(Step::Install)
    } else if has("--setup-uninstall") {
        Some(Step::Uninstall { remove_hooks: has("--remove-hooks") })
    } else {
        None
    }
}

fn norm(s: &str) -> String {
    s.trim().trim_end_matches(['\\', '/']).to_lowercase()
}

/// Tira `dir` do PATH (sem diferenciar maiúsculas nem `\` final) e descarta segmentos vazios.
pub fn path_remove(path: &str, dir: &str) -> String {
    let d = norm(dir);
    path.split(';').filter(|p| !p.trim().is_empty() && norm(p) != d).collect::<Vec<_>>().join(";")
}

/// `dir` na FRENTE do PATH do usuário: o `pulse` daqui ganha do `pulse.cmd` do npm (`%APPDATA%\npm`), que vem depois.
pub fn path_add_front(path: &str, dir: &str) -> String {
    let rest = path_remove(path, dir);
    if rest.is_empty() { dir.to_string() } else { format!("{dir};{rest}") }
}

#[cfg(windows)]
mod reg {
    use std::io::{Error, Result};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    /// Abre (ou cria) `HKCU\<subkey>`.
    fn open(subkey: &str) -> Result<HKEY> {
        let mut h: HKEY = std::ptr::null_mut();
        // SAFETY: ponteiros para dados locais válidos durante a chamada; `h` é fechado por quem chama.
        let r = unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, wide(subkey).as_ptr(), 0, std::ptr::null(), 0, KEY_READ | KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) };
        if r == ERROR_SUCCESS { Ok(h) } else { Err(Error::from_raw_os_error(r as i32)) }
    }

    /// Lê o valor sem expandir `%VAR%`. `None` se não existir ou não for texto.
    pub fn read(subkey: &str, name: &str) -> Result<Option<String>> {
        let h = open(subkey)?;
        let (mut kind, mut len) = (0u32, 0u32);
        let n = wide(name);
        // SAFETY: duas chamadas (tamanho, depois dados) com buffer do tamanho pedido; `h` fechado no fim.
        let out = unsafe {
            let r = RegQueryValueExW(h, n.as_ptr(), std::ptr::null(), &mut kind, std::ptr::null_mut(), &mut len);
            if r != ERROR_SUCCESS || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
                None
            } else {
                let mut buf = vec![0u16; len as usize / 2 + 1];
                let r = RegQueryValueExW(h, n.as_ptr(), std::ptr::null(), &mut kind, buf.as_mut_ptr().cast(), &mut len);
                (r == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&buf[..len as usize / 2]).trim_end_matches('\0').to_string())
            }
        };
        unsafe { RegCloseKey(h) };
        Ok(out)
    }

    /// Grava como REG_EXPAND_SZ (o PATH do usuário costuma ter `%USERPROFILE%`).
    pub fn write_expand(subkey: &str, name: &str, value: &str) -> Result<()> {
        let h = open(subkey)?;
        let v = wide(value);
        // SAFETY: `v` vive até o fim da chamada; o tamanho é em bytes, com o zero final.
        let r = unsafe { RegSetValueExW(h, wide(name).as_ptr(), 0, REG_EXPAND_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) };
        unsafe { RegCloseKey(h) };
        if r == ERROR_SUCCESS { Ok(()) } else { Err(Error::from_raw_os_error(r as i32)) }
    }

    #[cfg(test)]
    pub fn delete_key(subkey: &str) {
        // SAFETY: string UTF-16 terminada em zero.
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, wide(subkey).as_ptr()) };
    }

    /// Avisa os programas abertos de que o ambiente mudou (terminais novos enxergam o PATH).
    pub fn broadcast_environment() {
        let mut res = 0usize;
        // SAFETY: "Environment" é a string UTF-16 que o Windows espera em lParam.
        unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, wide("Environment").as_ptr() as isize, SMTO_ABORTIFHUNG, 3000, &mut res) };
    }
}

/// Aplica `f` ao PATH em `HKCU\<subkey>` e grava só se mudou.
#[cfg(windows)]
fn edit_path(subkey: &str, f: impl Fn(&str) -> String) -> std::io::Result<()> {
    let old = reg::read(subkey, "Path")?.unwrap_or_default();
    let new = f(&old);
    if new != old {
        reg::write_expand(subkey, "Path", &new)?;
    }
    Ok(())
}

#[cfg(windows)]
pub fn run(step: Step) -> std::io::Result<()> {
    let dir = std::env::current_exe()?.parent().map(Path::to_path_buf).unwrap_or_default();
    let dir_s = dir.to_string_lossy().to_string();
    match step {
        Step::Install => edit_path("Environment", |p| path_add_front(p, &dir_s))?,
        Step::Uninstall { remove_hooks } => {
            edit_path("Environment", |p| path_remove(p, &dir_s))?;
            if remove_hooks {
                let hooks = HooksInstaller::for_current_user();
                if hooks.points_to_sender() {
                    hooks.uninstall_all()?;
                }
            }
        }
    }
    reg::broadcast_environment();
    Ok(())
}

#[cfg(not(windows))]
pub fn run(_: Step) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const D: &str = r"C:\Users\x\AppData\Local\AI Pulse Bar";

    #[test]
    fn adiciona_na_frente_sem_duplicar() {
        assert_eq!(path_add_front(r"C:\a;C:\b", D), format!(r"{D};C:\a;C:\b"));
        assert_eq!(path_add_front(&format!(r"C:\a;{D}\;C:\b"), D), format!(r"{D};C:\a;C:\b")); // já tinha (com `\` final): sobe para a frente
        assert_eq!(path_add_front("", D), D);
        assert_eq!(path_add_front(r"C:\a;;", D), format!(r"{D};C:\a")); // segmentos vazios somem
    }

    #[test]
    fn remove_sem_ligar_para_caixa_e_deixa_o_resto_intacto() {
        let p = format!(r"%USERPROFILE%\bin;{};C:\Users\X\AppData\Roaming\npm", D.to_uppercase());
        assert_eq!(path_remove(&p, D), r"%USERPROFILE%\bin;C:\Users\X\AppData\Roaming\npm"); // `%VAR%` não é expandido
        assert_eq!(path_remove(r"C:\a", D), r"C:\a");
        assert_eq!(path_remove(D, D), "");
    }

    #[test]
    fn nao_confunde_pasta_parecida() {
        let outra = format!("{D} Beta");
        assert_eq!(path_remove(&outra, D), outra);
    }

    #[test]
    fn flags() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(matches!(parse(&a(&["x.exe", "--setup-install"])), Some(Step::Install)));
        assert!(matches!(parse(&a(&["x.exe", "--setup-uninstall", "--remove-hooks"])), Some(Step::Uninstall { remove_hooks: true })));
        assert!(matches!(parse(&a(&["x.exe", "--setup-uninstall"])), Some(Step::Uninstall { remove_hooks: false })));
        assert!(parse(&a(&["x.exe", "--autostart"])).is_none());
    }

    /// Registro de verdade, mas numa chave de teste (HKCU\Software\...) que some no fim: o PATH real não é tocado.
    #[cfg(windows)]
    #[test]
    fn grava_o_path_como_expand_sz_sem_expandir() {
        let key = format!(r"Software\ai-pulse-bar-teste-{}", std::process::id());
        reg::write_expand(&key, "Path", r"%USERPROFILE%\bin;C:\Área Útil").unwrap();
        edit_path(&key, |p| path_add_front(p, D)).unwrap();
        assert_eq!(reg::read(&key, "Path").unwrap().unwrap(), format!(r"{D};%USERPROFILE%\bin;C:\Área Útil"));
        edit_path(&key, |p| path_remove(p, D)).unwrap();
        assert_eq!(reg::read(&key, "Path").unwrap().unwrap(), r"%USERPROFILE%\bin;C:\Área Útil");
        assert_eq!(reg::read(&key, "Nao-existe").unwrap(), None);
        reg::delete_key(&key);
    }
}
