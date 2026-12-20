@echo off
setlocal
cd /d "%~dp0\..\..\.."
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 exit /b 1
cl /nologo /EHsc /O2 /std:c++17 /W4 /MT /guard:cf /DUNICODE /D_UNICODE /Fo:target\grove-sandbox.obj /Fe:target\FerriteSandbox.exe support\windows\grove\launcher.cpp advapi32.lib ole32.lib userenv.lib /link /DYNAMICBASE /NXCOMPAT /guard:cf
