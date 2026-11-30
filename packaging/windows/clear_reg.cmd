@echo off
rem Removes auto-resume's "Open at login" entry (the value "auto-resume" under
rem HKCU\Software\Microsoft\Windows\CurrentVersion\Run). It deletes no files:
rem run it before deleting a portable folder. The installed copy's uninstaller
rem (Settings > Apps) removes the entry itself.
setlocal
reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v auto-resume >nul 2>&1
if errorlevel 1 (
  echo "Open at login" is not set; nothing to remove.
) else (
  reg delete "HKCU\Software\Microsoft\Windows\CurrentVersion\Run" /v auto-resume /f >nul
  if errorlevel 1 (
    echo Could not remove "Open at login".
  ) else (
    echo Removed "Open at login".
  )
)
echo.
pause
