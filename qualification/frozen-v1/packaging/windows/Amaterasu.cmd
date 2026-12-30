@echo off
"%~dp0vibeshine-core.exe" serve --portable %*
exit /b %errorlevel%
