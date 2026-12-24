@echo off
title Hustler by CoinToss - Setup
setlocal
set "HERE=%~dp0"
echo Hustler by CoinToss - setup
echo.
if not exist "%HERE%game-dir.txt" goto ask
set /p "GAME="<"%HERE%game-dir.txt"
if not exist "%GAME%\game_scarlett_master.exe" goto ask
echo Game folder is already set to: %GAME%
choice /C YN /M "Use this game folder"
if errorlevel 2 goto ask
goto build

:ask
set /p "GAME=Folder of your game (with game_scarlett_master.exe): "
set "GAME=%GAME:"=%"
if not exist "%GAME%\game_scarlett_master.exe" (
  echo There is no game_scarlett_master.exe in that folder.
  pause
  exit /b 1
)

:build
echo.
echo Setting up Hustler (building bin\hustler.exe from your game copy)...
"%HERE%bin\hustler_builder.exe" pc-program "%GAME%\game_scarlett_master.exe" "%HERE%bin\hustler.exe" "d137"
if errorlevel 1 (
  echo Could not build bin\hustler.exe.
  pause
  exit /b 1
)
>"%HERE%game-dir.txt" echo %GAME%
echo Setup done. Starting Hustler...
call "%HERE%START.cmd"
