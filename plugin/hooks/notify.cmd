@echo off
rem ZCode hook entry. Prefer the Electron runtime shipped with the plugin so
rem the hook does not depend on a system-wide Node install.
rem ELECTRON_RUN_AS_NODE=1 runs the Electron binary as plain Node (no Chromium boot).
rem The exe is renamed to zcode-pet.exe at build time (scripts/brand-electron.mjs)
rem so Task Manager does not show "electron.exe"; older plugin builds still ship
rem the original name, so try that second.
setlocal
if exist "%~dp0..\runtime\zcode-pet.exe" (
  set "ELECTRON_RUN_AS_NODE=1"
  "%~dp0..\runtime\zcode-pet.exe" "%~dp0notify.mjs" 2>nul
) else if exist "%~dp0..\runtime\electron.exe" (
  set "ELECTRON_RUN_AS_NODE=1"
  "%~dp0..\runtime\electron.exe" "%~dp0notify.mjs" 2>nul
) else (
  rem Source checkout without a bundled runtime: fall back to system Node.
  node "%~dp0notify.mjs" 2>nul
)
rem Always exit 0. A non-zero hook exit code blocks the ZCode tool call.
exit /b 0
