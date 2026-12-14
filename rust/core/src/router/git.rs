//! Git sem commits: "fotos" do projeto viram objetos tree (índice temporário), então dá para tirar diff e desfazer
//! sem tocar no índice nem no histórico do usuário. Porta de `router/git.js`; os únicos comandos que mudam
//! arquivos são `restore --worktree` e a remoção dos criados, chamados só pelo Descartar (com checagem) e pela
//! barreira dos sigilosos.
//! Melhoria sobre o Node: `--name-status -z`. Sem o `-z`, caminho com acento vem entre aspas e com escapes
//! (`"a\303\247/x.pem"`): o filtro de sigilosos não reconhecia e o restore falhava.

use crate::util::cut_chars;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq)]
pub struct FileChange {
    /// "A" | "M" | "D" (primeira letra do `--name-status`)
    pub status: String,
    pub path: String,
}

#[derive(Debug, Clone, Default)]
pub struct Diff {
    pub files: Vec<FileChange>,
    pub stat: String,
    pub patch: String,
}

fn git(cwd: &Path, args: &[&str], index: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(cwd).stdin(Stdio::null());
    if let Some(i) = index {
        cmd.env("GIT_INDEX_FILE", i);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(cut_chars(err.trim(), 300));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn is_repo(cwd: &Path) -> bool {
    git(cwd, &["rev-parse", "--is-inside-work-tree"], None).is_ok_and(|s| s.trim() == "true")
}

/// Apaga o índice temporário mesmo se um comando falhar no meio.
struct TempIndex(std::path::PathBuf);
impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Estado atual da pasta (respeita .gitignore) como tree, sem commit e sem mexer no índice real.
pub fn snapshot(cwd: &Path) -> Result<String, String> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let idx = TempIndex(std::env::temp_dir().join(format!("pulse-idx-{}-{}-{seq}", std::process::id(), crate::util::now_ms())));
    git(cwd, &["add", "-A"], Some(&idx.0))?;
    Ok(git(cwd, &["write-tree"], Some(&idx.0))?.trim().to_string())
}

pub fn diff(cwd: &Path, t0: &str, t1: &str) -> Result<Diff, String> {
    if t0 == t1 {
        return Ok(Diff::default());
    }
    let ns = git(cwd, &["diff", "--name-status", "--no-renames", "-z", t0, t1], None)?;
    let parts: Vec<&str> = ns.split('\0').filter(|s| !s.is_empty()).collect();
    let files = parts.chunks(2).filter(|c| c.len() == 2).map(|c| FileChange { status: cut_chars(c[0], 1), path: c[1].to_string() }).collect();
    let stat = git(cwd, &["diff", "--stat", "--no-renames", t0, t1], None)?.trim().to_string();
    let patch = git(cwd, &["diff", "--no-renames", "-U3", t0, t1], None)?;
    Ok(Diff { files, stat, patch })
}

/// Volta arquivos ao estado da foto `t0`: modificados/apagados são restaurados, criados são removidos.
pub fn restore_files(cwd: &Path, t0: &str, files: &[FileChange]) -> Result<(), String> {
    let restore: Vec<&str> = files.iter().filter(|f| f.status != "A").map(|f| f.path.as_str()).collect();
    if !restore.is_empty() {
        let source = format!("--source={t0}");
        let mut args = vec!["restore", source.as_str(), "--worktree", "--"];
        args.extend(restore);
        git(cwd, &args, None)?;
    }
    for f in files.iter().filter(|f| f.status == "A") {
        let _ = std::fs::remove_file(cwd.join(&f.path));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"], None).unwrap();
        git(dir.path(), &["config", "core.autocrlf", "false"], None).unwrap(); // conteúdo idêntico em qualquer máquina
        std::fs::write(dir.path().join("a.js"), "um\n").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "ignorado/\n").unwrap();
        dir
    }

    #[test]
    fn foto_diff_e_restore_sem_tocar_no_indice_nem_no_historico() {
        let dir = repo();
        let p = dir.path();
        assert!(is_repo(p));
        assert!(!is_repo(tempfile::tempdir().unwrap().path()));
        let t0 = snapshot(p).unwrap();
        assert_eq!(snapshot(p).unwrap(), t0); // mesma pasta = mesma foto

        std::fs::write(p.join("a.js"), "dois\n").unwrap();
        std::fs::create_dir_all(p.join("seção")).unwrap();
        std::fs::write(p.join("seção").join("chave.pem"), "x").unwrap();
        std::fs::create_dir_all(p.join("ignorado")).unwrap();
        std::fs::write(p.join("ignorado").join("z.js"), "z").unwrap();
        std::fs::remove_file(p.join(".gitignore")).unwrap();
        std::fs::write(p.join(".gitignore"), "ignorado/\n").unwrap(); // reescrito igual: não conta
        let t1 = snapshot(p).unwrap();
        let d = diff(p, &t0, &t1).unwrap();
        let mut got: Vec<(String, String)> = d.files.iter().map(|f| (f.status.clone(), f.path.clone())).collect();
        got.sort();
        // caminho com acento sai cru (sem aspas/escapes) graças ao -z, e o filtro de sigilosos reconhece
        assert_eq!(got, vec![("A".into(), "seção/chave.pem".into()), ("M".into(), "a.js".into())]);
        assert!(super::super::sensitive::is_sensitive(&got[0].1));
        assert!(d.stat.contains("a.js") && d.patch.contains("+dois"));

        restore_files(p, &t0, &d.files).unwrap();
        assert_eq!(std::fs::read_to_string(p.join("a.js")).unwrap(), "um\n");
        assert!(!p.join("seção").join("chave.pem").exists());
        assert!(p.join("ignorado").join("z.js").exists()); // ignorado pelo .gitignore: intocado
        assert_eq!(snapshot(p).unwrap(), t0);

        // nada foi commitado nem adicionado ao índice real
        assert!(git(p, &["rev-parse", "--verify", "HEAD"], None).is_err());
        assert_eq!(git(p, &["ls-files"], None).unwrap(), "");
        assert!(diff(p, &t0, &t0).unwrap().files.is_empty());
    }

    #[test]
    fn apagado_volta() {
        let dir = repo();
        let p = dir.path();
        let t0 = snapshot(p).unwrap();
        std::fs::remove_file(p.join("a.js")).unwrap();
        let d = diff(p, &t0, &snapshot(p).unwrap()).unwrap();
        assert_eq!(d.files, vec![FileChange { status: "D".into(), path: "a.js".into() }]);
        restore_files(p, &t0, &d.files).unwrap();
        assert_eq!(std::fs::read_to_string(p.join("a.js")).unwrap(), "um\n");
    }
}
