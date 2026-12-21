@echo off
setlocal EnableExtensions

set "SCRIPT_DIR=%~dp0"
if "%VIDEOSIM_HOST%"=="" set "VIDEOSIM_HOST=0.0.0.0"
if "%VIDEOSIM_PORT%"=="" set "VIDEOSIM_PORT=8088"
if "%VIDEOSIM_DB%"=="" set "VIDEOSIM_DB=%SCRIPT_DIR%data\videosim.db"

set "ACTION=run"
if /I "%~1"=="start" (set "ACTION=start" & shift) else if /I "%~1"=="stop" (set "ACTION=stop" & shift) else if /I "%~1"=="restart" (set "ACTION=restart" & shift) else if /I "%~1"=="status" (set "ACTION=status" & shift) else if /I "%~1"=="run" (set "ACTION=run" & shift)

set "EXTRA_ARGS="
:collect_args
if "%~1"=="" if [%1]==[] goto args_done
set "EXTRA_ARGS=%EXTRA_ARGS% %1"
shift
goto collect_args
:args_done

if /I "%ACTION%"=="stop" goto do_stop
if /I "%ACTION%"=="status" goto do_status

set "VIDEOSIM=%SCRIPT_DIR%videosim.exe"
if exist "%VIDEOSIM%" goto ready

for %%I in ("%SCRIPT_DIR%..") do set "ROOT=%%~fI"
if exist "%ROOT%\target\release\videosim.exe" (
  set "VIDEOSIM=%ROOT%\target\release\videosim.exe"
  goto ready
)
if not exist "%ROOT%\Cargo.toml" goto missing_binary
if not exist "%ROOT%\web\package-lock.json" goto missing_binary

where npm.cmd >nul 2>&1 || goto missing_tools
where cargo.exe >nul 2>&1 || goto missing_tools

pushd "%ROOT%" || exit /b 1
call npm.cmd ci --prefix web
if errorlevel 1 goto build_failed
call npm.cmd run build --prefix web
if errorlevel 1 goto build_failed
cargo.exe build --locked --release --package videosim --target-dir target
if errorlevel 1 goto build_failed
popd
set "VIDEOSIM=%ROOT%\target\release\videosim.exe"

:ready
if /I "%ACTION%"=="restart" (
  taskkill /F /IM videosim.exe >nul 2>&1
  goto do_start
)
if /I "%ACTION%"=="start" goto do_start

"%VIDEOSIM%" --host "%VIDEOSIM_HOST%" --port "%VIDEOSIM_PORT%" --db "%VIDEOSIM_DB%"%EXTRA_ARGS%
exit /b %ERRORLEVEL%

:do_start
start "VideoSim" /B "%VIDEOSIM%" --host "%VIDEOSIM_HOST%" --port "%VIDEOSIM_PORT%" --db "%VIDEOSIM_DB%"%EXTRA_ARGS%
echo VideoSim started in background on http://%VIDEOSIM_HOST%:%VIDEOSIM_PORT%
exit /b 0

:do_stop
taskkill /F /IM videosim.exe >nul 2>&1
if errorlevel 1 (
  echo VideoSim is not running.
) else (
  echo VideoSim stopped.
)
exit /b 0

:do_status
tasklist /FI "IMAGENAME eq videosim.exe" | find /I "videosim.exe" >nul
if errorlevel 1 (
  echo VideoSim is stopped.
  exit /b 3
) else (
  echo VideoSim is running ^(configured http://%VIDEOSIM_HOST%:%VIDEOSIM_PORT%^).
  exit /b 0
)

:build_failed
set "BUILD_EXIT=%ERRORLEVEL%"
popd
exit /b %BUILD_EXIT%

:missing_binary
>&2 echo Cannot find videosim.exe next to the launcher or a complete source checkout.
exit /b 1

:missing_tools
>&2 echo Building from source requires Node.js 24 with npm and Rust 1.94 or newer.
exit /b 127
