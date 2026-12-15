@echo off
rem Optional: FSR 4 on RX 6000 cards (bin\fsr-full and bin\fsr-lite). These are modified AMD files made
rem by a third party (zgauthier2000/fsr4-shader-performance-overrides), checked against a pinned SHA-256.
rem Run Baixar-Componentes.cmd first.
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File ".\scripts\setup-fsr4-models.ps1" -BinDir ".\bin" -Download
if errorlevel 1 (echo. & echo  Algo falhou. Rode antes o Baixar-Componentes.cmd; se ja rodou, instale o 7-Zip e tente de novo.) else (echo. & echo  Pronto.)
pause
