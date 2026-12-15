@echo off
rem Downloads the parts this package does not carry, from their publishers, into bin\:
rem VODKA 0.7.0's replacement shaders, Microsoft's Direct3D 12 runtime, AMD FidelityFX and SDL3.
rem scripts\get-runtimes.ps1 checks every file against a pinned SHA-256.
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -Command "& '.\scripts\get-runtimes.ps1' -Destination '.\bin' -Components Shaders,D3D12,FSR,SDL3"
if errorlevel 1 (echo. & echo  Algo falhou. Confira a internet e rode de novo: o que ja baixou fica guardado.) else (echo. & echo  Pronto. Agora rode configure.cmd.)
pause
