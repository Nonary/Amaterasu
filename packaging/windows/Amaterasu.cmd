@echo off
setlocal
set "VIBESHINE_WEB_DIR=%~dp0web"
set "STATE_DIR=%LOCALAPPDATA%\Amaterasu"
if not exist "%STATE_DIR%\" (
    mkdir "%STATE_DIR%" || exit /b 1
)
"%~dp0vibeshine-core.exe" serve "%STATE_DIR%\state.sqlite" %*
if errorlevel 1 (
    echo Start Amaterasu as administrator in the desktop session you want to stream.
    pause
    exit /b 1
)
