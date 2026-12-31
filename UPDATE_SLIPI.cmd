@echo off
cd /d "%~dp0"
node "%~dp0scripts\source-update.mjs" apply --root "%~dp0."
pause
