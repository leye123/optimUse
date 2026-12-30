@echo off
setlocal
set "EXE=%~dp0..\target\release\SystemOptimizerService.exe"
if not exist "%EXE%" (
    echo Error: "%EXE%" not found. Build release binaries first with: cargo build --release --workspace
    exit /b 1
)
"%EXE%" install --account local-system
if errorlevel 1 exit /b %errorlevel%
"%EXE%" start
"%EXE%" status
endlocal
