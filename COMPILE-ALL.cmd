@echo off
title Hustler - compile all pipelines
setlocal
set "HERE=%~dp0"
if not exist "%HERE%game-dir.txt" (
  echo Start MAKE.cmd first.
  pause
  exit /b 1
)
if not exist "%HERE%bin\render.pack" (
  echo bin\render.pack is missing, see README.md.
  pause
  exit /b 1
)
set /p LARP_GAME_DIR=<"%HERE%game-dir.txt"
set "LARP_DATA_DIR=%LOCALAPPDATA%\Hustler\data"
set "LARP_CACHE_DIR=%LOCALAPPDATA%\Hustler\cache"
set "LARP_NO_MODS=1"
set "LARP_DISPLAY_MODE=borderless"
set "LARP_FRAME_RATE=120"
set "LARP_DSTORAGE_CACHE_GB=15"
rem Compile every pipeline the engine is known to make (not only the ones drawn),
rem on all CPU threads, then exit before the title starts.
set "LARP_PC_RENDER_COMPILE=%NUMBER_OF_PROCESSORS%"
rem game-derived data must stay outside the source tree (.larp-root)
if not exist "%LARP_DATA_DIR%" mkdir "%LARP_DATA_DIR%"
if not exist "%LARP_CACHE_DIR%" mkdir "%LARP_CACHE_DIR%"
if not exist "%HERE%logs" mkdir "%HERE%logs"
cd /d "%HERE%"
echo Compiling all pipeline programs on %NUMBER_OF_PROCESSORS% CPU threads...
echo Log: "%HERE%logs\compile.log"
"%HERE%bin\hustler.exe" > "%HERE%logs\compile.log" 2>&1
echo Compile ended with code %errorlevel%
pause
