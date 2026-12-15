@echo off
rem Teste noturno da v5.6: igual ao Jogar-SeriesS-ComRT.cmd, com o medidor de shaders ligado.
rem O log sai em logs\play-noite.log e nao apaga o logs\play.log.
setlocal
echo.
echo  TESTE NOTURNO (Series S, com RT, medidor de shaders ligado)
echo   1. Na primeira vez, espere os shaders compilarem.
echo   2. Jogue uns 10 minutos A NOITE, passando sob postes e lampadas da cidade.
echo   3. Se puder, repita um trecho que ja jogou na v5.5.
echo   4. Feche o jogo e avise: o log fica em logs\play-noite.log
echo.
set "USER_FSR_VERSION="
set "USER_RT_MODE=hardware"
call "%~dp0series-s.cmd" -CardTimes -Log play-noite.log %*
