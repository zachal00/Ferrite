@echo off
setlocal
set "ROOT=%~dp0."
if not exist "%ROOT%\target\debug\servoshell.exe" (
    echo Ferrite build missing from "%ROOT%\target\debug".
    pause
    exit /b 1
)
start "Ferrite" /D "%ROOT%" "%ROOT%\target\debug\servoshell.exe" "servo:newtab"
