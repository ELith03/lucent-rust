@echo off
:: One-time UAC helper to switch LucentRustInstantStart to "Run with highest privileges"
:: so clicking elevated Admin windows (like Task Manager) minimizes & restores them cleanly.
net session >nul 2>&1
if %errorlevel% neq 0 (
    powershell -NoProfile -Command "Start-Process -FilePath '%~f0' -Verb RunAs"
    exit /b
)
echo Stopping current Lucent Rust instance...
taskkill /F /IM lucent-rust.exe >nul 2>&1
timeout /t 1 /nobreak >nul

echo Registering elevated instant-start task...
start /wait "" "%~dp0lucent-rust.exe" --install-autostart-elevated
if %errorlevel% neq 0 (
    echo ERROR: Failed to register elevated task!
    pause
    exit /b 1
)

echo Launching Lucent Rust elevated...
schtasks /Run /TN "LucentRustInstantStart"
echo Done! Lucent Rust is now running elevated (and will auto-start cleanly at login).
timeout /t 2 >nul
