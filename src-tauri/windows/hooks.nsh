; Anvil installer hooks.
;
; PREINSTALL runs right after `SetOutPath $INSTDIR` and before any `File` copy,
; so it is the place to close a leftover pi node.exe that would otherwise hold
; runtime\pi\node\node.exe and make NSIS fail with "Error opening file for
; writing".
;
; Every step writes a diagnostic log to %TEMP%\anvil-install-diagnostic.log.
; Three rounds of quoting fixes failed on the target machine, so from now on
; the log is the source of truth: it says whether the hook ran, which processes
; it saw, and whether the kill worked. Please attach it if the install still
; fails.

; Inside a macro, ${__FILEDIR__} points at the generated script's directory,
; not this hook's. Capture the hook's own directory at the top level so the
; helper script can be found.
!define HOOK_FILE_DIR "${__FILEDIR__}"

!macro NSIS_HOOK_PREINSTALL

  ; ---- diagnostic log -------------------------------------------------------
  FileOpen $9 "$TEMP\anvil-install-diagnostic.log" w
  FileWrite $9 "=== Anvil install diagnostic ===$\r$\n"
  FileWrite $9 "INSTDIR=$INSTDIR$\r$\n"
  FileWrite $9 "TEMP=$TEMP$\r$\n"

  ; Is the file NSIS is about to overwrite actually there, and is it locked?
  IfFileExists "$INSTDIR\runtime\pi\node\node.exe" 0 no_node
    FileWrite $9 "target node.exe: exists$\r$\n"
    Goto node_checked
  no_node:
    FileWrite $9 "target node.exe: MISSING (fresh install or different path)$\r$\n"
  node_checked:

  ; ---- snapshot the processes before killing --------------------------------
  nsExec::ExecToStack 'tasklist /FI "IMAGENAME eq node.exe" /FO CSV /NH'
  Pop $0
  Pop $1
  FileWrite $9 "--- node.exe before ---$\r$\n$1$\r$\n"

  nsExec::ExecToStack 'tasklist /FI "IMAGENAME eq Anvil.exe" /FO CSV /NH'
  Pop $0
  Pop $1
  FileWrite $9 "--- Anvil.exe before ---$\r$\n$1$\r$\n"

  ; ---- kill only Anvil's own processes --------------------------------------
  ; The command lives in a separate .ps1 file next to this hook. Embedding it
  ; in an NSIS string was the source of two failed rounds: NSIS ate `$_` as a
  ; variable, and nested double quotes did not survive cmd.exe. A script file
  ; has none of those problems.
  InitPluginsDir
  ; NOTE: `SetOutPath` sets NSIS's global output directory for every following
  ; `File` command. The generated installer copies application files right
  ; after this hook, so we MUST restore $INSTDIR before returning. Previously
  ; leaving it at $PLUGINSDIR made every app file land in Temp\nsz*.tmp and
  ; the install died with "Error opening file for writing: ...nsz*.tmp\...css".
  SetOutPath $PLUGINSDIR
  File "${HOOK_FILE_DIR}\kill-stale.ps1"
  SetOutPath $INSTDIR
  nsExec::ExecToStack 'powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\kill-stale.ps1" "$INSTDIR"'
  Pop $0
  Pop $1
  FileWrite $9 "--- cleanup script exit=$0 ---$\r$\n$1$\r$\n"

  ; ---- verify the kill ------------------------------------------------------
  Sleep 500
  nsExec::ExecToStack 'tasklist /FI "IMAGENAME eq node.exe" /FO CSV /NH'
  Pop $0
  Pop $1
  FileWrite $9 "--- node.exe after ---$\r$\n$1$\r$\n"

  ; Clear a stale read-only attribute that would also block the copy.
  IfFileExists "$INSTDIR\runtime\pi\node\node.exe" 0 skip_attr
    SetFileAttributes "$INSTDIR\runtime\pi\node\node.exe" NORMAL
  skip_attr:

  FileWrite $9 "=== end diagnostic ===$\r$\n"
  FileClose $9

  ; Belt and braces: whatever the branches above did, hand the installer back
  ; its real output directory before it starts copying app files.
  SetOutPath $INSTDIR

!macroend
