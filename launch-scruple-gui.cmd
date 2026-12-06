@echo off
setlocal
set "DATA_DIR=%LOCALAPPDATA%\scruple\mainnet-data"
if not exist "%DATA_DIR%" mkdir "%DATA_DIR%"
start "" "%~dp0target\release\scruple-gui.exe" --network mainnet --no-listen --prune 2000 --data-dir "%DATA_DIR%"
