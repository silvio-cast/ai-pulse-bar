# Gera dist/: instalador NSIS (por usuário, sem admin) e zip portátil. Uso (em rust/): powershell -File scripts/package.ps1
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot)
$ver = [regex]::Match((Get-Content Cargo.toml -Raw), 'version\s*=\s*"([^"]+)"').Groups[1].Value
$tri = "x86_64-pc-windows-msvc"
$rel = "target\release"
$dist = "dist"

# apaga o app para o cargo religar: o bundler do Tauri "carimba" o .exe e o do zip tem de sair limpo
Remove-Item "$rel\ai-pulse-bar.exe" -ErrorAction SilentlyContinue
cargo build --workspace --release
if ($LASTEXITCODE) { throw "cargo build falhou" }

Remove-Item $dist -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $dist, "$dist\portable" | Out-Null
foreach ($f in "ai-pulse-bar.exe", "ai-pulse-bar-hook.exe", "pulse.exe") { Copy-Item "$rel\$f" "$dist\portable\$f" }
Copy-Item portable\LEIA-ME.txt "$dist\portable\"
Copy-Item ..\LICENSE "$dist\portable\"
Compress-Archive "$dist\portable\*" "$dist\AI-Pulse-Bar_${ver}_x64-portable.zip"
Remove-Item "$dist\portable" -Recurse -Force

# sidecars do instalador (tauri-build exige o nome com o triplo); app\binaries está no .gitignore
New-Item -ItemType Directory app\binaries -Force | Out-Null
Copy-Item "$rel\ai-pulse-bar-hook.exe" "app\binaries\ai-pulse-bar-hook-$tri.exe"
Copy-Item "$rel\pulse.exe" "app\binaries\pulse-$tri.exe"
Push-Location app
npx -y "@tauri-apps/cli@2.13.1" build -c tauri.bundle.json --bundles nsis
$ok = $LASTEXITCODE
Pop-Location
if ($ok) { throw "tauri build falhou" }
Copy-Item "$rel\bundle\nsis\AI Pulse Bar_${ver}_x64-setup.exe" "$dist\AI-Pulse-Bar_${ver}_x64-setup.exe"
Get-ChildItem $dist | Format-Table Name, Length
