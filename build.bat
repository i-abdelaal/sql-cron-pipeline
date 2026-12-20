@echo off
rem Builds SQL Cron Pipeline from the Rust source in the "app" folder.
rem Run this again after any change to app\src, ui.html or run_pipeline.bat / .sh,
rem because the finished program holds its own copy of them.
rem
rem Needs Rust on this computer (free, from https://rustup.rs).
rem For the Linux version, also type this once:
rem     rustup target add x86_64-unknown-linux-musl
cd /d "%~dp0app"
rem The build's working files go to the temporary folder, so this folder stays small.
set "CARGO_TARGET_DIR=%TEMP%\sql_pipeline_build"

echo Building the Windows version...
cargo build --release
if errorlevel 1 goto failed
copy /y "%CARGO_TARGET_DIR%\release\sql-cron-pipeline.exe" "..\SQL Cron Pipeline.exe" >nul
echo   Made: SQL Cron Pipeline.exe

echo Building the Linux version...
cargo build --release --target x86_64-unknown-linux-musl
if errorlevel 1 goto failed
copy /y "%CARGO_TARGET_DIR%\x86_64-unknown-linux-musl\release\sql-cron-pipeline" "..\sql-cron-pipeline-linux-x64" >nul
echo   Made: sql-cron-pipeline-linux-x64

rem The files to upload for an update. Made only when your secret key exists.
rem See "Publishing a release" under "For Developers" in README.md.
if "%SQL_PIPELINE_RELEASE_KEY%"=="" set "SQL_PIPELINE_RELEASE_KEY=%USERPROFILE%\sql_pipeline_release_key.txt"
echo The publisher's helper is at: %CARGO_TARGET_DIR%\release\sql-cron-pipeline-release.exe
if exist "%SQL_PIPELINE_RELEASE_KEY%" (
  echo Preparing the update files...
  "%CARGO_TARGET_DIR%\release\sql-cron-pipeline-release.exe" make "%SQL_PIPELINE_RELEASE_KEY%" "..\release" "..\SQL Cron Pipeline.exe" "..\sql-cron-pipeline-linux-x64"
  if errorlevel 1 goto failed
) else (
  echo No update files were made: there is no key file at %SQL_PIPELINE_RELEASE_KEY%
)
echo Done.
goto end

:failed
echo The build failed. Read the lines above.

:end
if "%~1"=="" pause
