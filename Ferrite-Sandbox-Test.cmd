@echo off
setlocal
cd /d "%~dp0." || exit /b 1
title Ferrite Sandbox checks
"target\FerriteSandbox.exe" --test-job
if not "%errorlevel%"=="0" goto failed
"target\FerriteSandbox.exe" --test
if not "%errorlevel%"=="0" goto failed
echo All process and file checks passed.
pause
exit /b 0
:failed
echo Isolation checks failed. Do not rely on this sandbox.
pause
exit /b 1
