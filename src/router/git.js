// Git sem commits: "fotos" do projeto viram objetos tree (índice temporário), então
// dá para tirar diff e desfazer sem tocar no índice nem no histórico do usuário.
const { execFile } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

function git(cwd, args, { env, maxBuffer = 32 * 1024 * 1024 } = {}) {
  return new Promise((resolve, reject) => {
    execFile("git", args, { cwd, env: { ...process.env, ...env }, windowsHide: true, maxBuffer }, (err, stdout, stderr) => {
      if (err) return reject(Object.assign(new Error(String(stderr || err.message).trim().slice(0, 300)), { code: "git" }));
      resolve(stdout);
    });
  });
}

async function isRepo(cwd) {
  try {
    return (await git(cwd, ["rev-parse", "--is-inside-work-tree"])).trim() === "true";
  } catch {
    return false;
  }
}

async function init(cwd) {
  await git(cwd, ["init"]);
}

// Estado atual da pasta (respeita .gitignore) como tree, sem commit e sem mexer no índice real.
async function snapshot(cwd) {
  const idx = path.join(os.tmpdir(), `pulse-idx-${process.pid}-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`);
  const env = { GIT_INDEX_FILE: idx };
  try {
    await git(cwd, ["add", "-A"], { env });
    return (await git(cwd, ["write-tree"], { env })).trim();
  } finally {
    fs.rmSync(idx, { force: true });
  }
}

async function diff(cwd, t0, t1) {
  if (t0 === t1) return { files: [], stat: "", patch: "" };
  const nameStatus = await git(cwd, ["diff", "--name-status", "--no-renames", t0, t1]);
  const files = nameStatus
    .split(/\r?\n/)
    .filter(Boolean)
    .map((l) => {
      const [status, ...rest] = l.split("\t");
      return { status: status[0], path: rest.join("\t") };
    });
  const stat = (await git(cwd, ["diff", "--stat", "--no-renames", t0, t1])).trim();
  const patch = await git(cwd, ["diff", "--no-renames", "-U3", t0, t1]);
  return { files, stat, patch };
}

// Volta arquivos ao estado da foto t0: modificados/apagados são restaurados, criados são removidos.
async function restoreFiles(cwd, t0, files) {
  const restore = files.filter((f) => f.status !== "A").map((f) => f.path);
  const created = files.filter((f) => f.status === "A").map((f) => f.path);
  if (restore.length) await git(cwd, ["restore", `--source=${t0}`, "--worktree", "--", ...restore]);
  for (const p of created) fs.rmSync(path.join(cwd, p), { force: true });
}

module.exports = { isRepo, init, snapshot, diff, restoreFiles };
