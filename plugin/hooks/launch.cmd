@echo off
rem Manual launcher used by the /pet command and for troubleshooting.
rem   --bound : tie the pet to ZCode's lifetime (it exits when ZCode exits).
rem Mirrors the two layouts supported by notify.mjs (new exe name first, the
rem pre-rename electron.exe second, so older runtime copies still launch):
rem   installed plugin: <plugin>\runtime\zcode-pet.exe + <plugin>\app
rem   source checkout:  <repo>\node_modules\electron\dist\zcode-pet.exe + <repo>
setlocal
if /i "%~1"=="--bound" set "ZCODE_PET_BOUND_TO_ZCODE=1"
set "ELECTRON_RUN_AS_NODE="
set "EXE="
set "APP="
if exist "%~dp0..\runtime\zcode-pet.exe" (
  set "EXE=%~dp0..\runtime\zcode-pet.exe"
  set "APP=%~dp0..\app"
) else if exist "%~dp0..\runtime\electron.exe" (
  set "EXE=%~dp0..\runtime\electron.exe"
  set "APP=%~dp0..\app"
) else if exist "%~dp0..\..\node_modules\electron\dist\zcode-pet.exe" (
  set "EXE=%~dp0..\..\node_modules\electron\dist\zcode-pet.exe"
  set "APP=%~dp0..\.."
) else if exist "%~dp0..\..\node_modules\electron\dist\electron.exe" (
  set "EXE=%~dp0..\..\node_modules\electron\dist\electron.exe"
  set "APP=%~dp0..\.."
)
rem The plugin ships Electron's default_app.asar as .asar.pack because ZCode's
rem Electron-based UI marketplace refresh treats a .asar path as a virtual directory
rem and fails with "Invalid package". Restore it before starting the exe.
if not exist "%~dp0..\runtime\resources\default_app.asar" if exist "%~dp0..\runtime\resources\default_app.asar.pack" copy /y "%~dp0..\runtime\resources\default_app.asar.pack" "%~dp0..\runtime\resources\default_app.asar" >nul 2>nul
if defined EXE start "" "%EXE%" "%APP%"
exit /b 0
