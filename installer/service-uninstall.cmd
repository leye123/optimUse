@echo off
setlocal
set "EXE=%~dp0..\target\release\SystemOptimizerService.exe"
if not exist "%EXE%" (
    echo Error: "%EXE%" not found.
    exit /b 1
)
"%EXE%" uninstall
endlocal
