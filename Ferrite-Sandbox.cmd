@echo off
setlocal
cd /d "%~dp0." || exit /b 1
title Ferrite Sandbox
if not exist "target\FerriteSandbox.exe" (
  echo Ferrite Sandbox is not built.
  pause
  exit /b 1
)
"target\FerriteSandbox.exe"
if not "%errorlevel%"=="0" (
  echo The isolated session did not complete normally.
  pause
  exit /b 1
)
