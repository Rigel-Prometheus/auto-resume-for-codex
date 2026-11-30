@echo off
rem Removes auto-resume from this computer: "Open at login", the program files
rem in this folder and, if you choose, your schedules and settings.
rem Installed copies hand over to the installer's own uninstaller (which also
rem removes the Start menu entry); portable copies delete only their own files,
rem then the folder if nothing else is left in it.
setlocal
set "DIR=%~dp0"
set "DIR=%DIR:~0,-1%"

echo This removes auto-resume from this computer:
echo   - "Open at login"
echo   - the program in %DIR%
echo.
choice /c YN /n /m "Continue? [Y/N] "
if errorlevel 2 exit /b 0
echo.
echo Your schedules and settings are in %LOCALAPPDATA%\auto-resume.
choice /c YN /n /m "Delete them too? [Y/N] "
if errorlevel 2 (set "ALL=") else (set "ALL=--all")
echo.

rem Quit the app first: it holds its files and the data folder open.
taskkill /im auto-resume-desktop.exe /f >nul 2>&1
timeout /t 2 /nobreak >nul

"%DIR%\auto-resume.exe" uninstall %ALL%
if errorlevel 1 (
  echo.
  echo Nothing else was removed.
  pause
  exit /b 1
)

if exist "%DIR%\unins000.exe" (
  start "" "%DIR%\unins000.exe" /SILENT
  exit /b 0
)

echo.
echo auto-resume has been removed.
pause
cd /d "%TEMP%"
for %%f in (auto-resume-desktop.exe auto-resume.exe m1b-detect.exe README.txt LICENSE.txt) do del /q "%DIR%\%%f" 2>nul
rem Last: this script itself, then the folder if it is now empty.
(goto) 2>nul & del /q "%DIR%\uninstall.cmd" & rd "%DIR%" 2>nul
