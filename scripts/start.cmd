@echo off
setlocal DisableDelayedExpansion

set "VIDEOSIM=%~dp0videosim.exe"
if exist "%VIDEOSIM%" goto run

for %%I in ("%~dp0..") do set "ROOT=%%~fI"
if not exist "%ROOT%\Cargo.toml" goto missing_binary
if not exist "%ROOT%\web\package-lock.json" goto missing_binary

where npm.cmd >nul 2>&1 || goto missing_tools
where cargo.exe >nul 2>&1 || goto missing_tools

rem Build in the checkout, then restore cwd so relative database paths work.
pushd "%ROOT%" || exit /b 1
call npm.cmd ci --prefix web
if errorlevel 1 goto build_failed
call npm.cmd run build --prefix web
if errorlevel 1 goto build_failed
cargo.exe build --locked --release --package videosim --target-dir target
if errorlevel 1 goto build_failed
popd
set "VIDEOSIM=%ROOT%\target\release\videosim.exe"

:run
"%VIDEOSIM%" %*
exit /b %ERRORLEVEL%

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
