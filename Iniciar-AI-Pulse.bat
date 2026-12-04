@echo off
rem Restarts AI Pulse Bar from this folder only (other Electron apps are left alone)
set "APPDIR=%~dp0"
powershell -NoProfile -Command "$d=$env:APPDIR; Get-CimInstance Win32_Process -Filter \"Name='electron.exe'\" | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($d, 'OrdinalIgnoreCase') } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }; Start-Sleep -Seconds 1"
start "" wscript.exe "%APPDIR%start-ai-pulse.vbs"
