; Ganchos do instalador. A lógica (PATH, hooks) fica no próprio app: ai-pulse-bar.exe --setup-install / --setup-uninstall.
; O valor do Run (iniciar com o Windows) e os atalhos já são apagados pelo desinstalador padrão do Tauri.
; Atualização (/UPDATE) não passa por aqui: o PATH e os hooks ficam como estão.

!macro NSIS_HOOK_POSTINSTALL
  ; `pulse` no PATH do usuário, na frente do pulse.cmd do npm
  nsExec::Exec '"$INSTDIR\ai-pulse-bar.exe" --setup-install'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    StrCpy $1 "--setup-uninstall --remove-hooks"
    ; modo silencioso (/S) assume Sim: hook apontando para um .exe que sumiu só gera erro no Claude Code
    MessageBox MB_YESNO|MB_ICONQUESTION "Remover também os hooks do Claude Code e do Antigravity que apontam para este app?$\n$\nSem isso eles ficam em ~\.claude\settings.json e ~\.gemini\config\hooks.json apontando para um programa que não existe mais. Hooks de outros programas (e do app Node) não são tocados." /SD IDYES IDYES +2
    StrCpy $1 "--setup-uninstall"
    nsExec::Exec '"$INSTDIR\ai-pulse-bar.exe" $1'
    Pop $0
  ${EndIf}
!macroend
