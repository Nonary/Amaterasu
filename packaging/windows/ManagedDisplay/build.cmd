@echo off
setlocal
cd /d "%~dp0"
if not defined VSCMD_VER call "%USERPROFILE%\sources\.tools\vs-buildtools\VC\Auxiliary\Build\vcvars64.bat" || exit /b 1
cl /nologo /std:c++20 /EHsc /MT /O2 /W4 /DUNICODE /D_UNICODE /LD seat_display.cpp /link /DEF:seat_display.def /OUT:SunshineSeatDisplay.dll ole32.lib uuid.lib || exit /b 1
cl /nologo /std:c++20 /EHsc /MT /O2 /W4 /DUNICODE /D_UNICODE check.cpp /link ole32.lib uuid.lib || exit /b 1
check.exe
