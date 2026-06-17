@echo off
setlocal

set "SCRIPT_DIR=%~dp0"
set "NATIVE_GO_DIR=%SCRIPT_DIR%..\native\go"
set "GO_COMMAND="

if not exist "%NATIVE_GO_DIR%\cmd\windows-control-agent\main.go" (
  echo windows-control-mcp native Go agent entrypoint was not found at "%NATIVE_GO_DIR%" 1>&2
  exit /b 1
)

if not "%WINDOWS_CONTROL_MCP_GO_COMMAND%"=="" (
  set "GO_COMMAND=%WINDOWS_CONTROL_MCP_GO_COMMAND%"
) else if exist "G:\dev\managers\mise\data\installs\go\1.26.4\bin\go.exe" (
  set "GO_COMMAND=G:\dev\managers\mise\data\installs\go\1.26.4\bin\go.exe"
) else (
  for /f "delims=" %%I in ('where.exe go.exe 2^>nul') do (
    if not defined GO_COMMAND set "GO_COMMAND=%%~fI"
  )
)

if not defined GO_COMMAND (
  set "GO_COMMAND=go"
)

if /i "%GO_COMMAND%"=="go" (
  where.exe go >nul 2>nul
  if errorlevel 1 (
    echo windows-control-mcp native Go agent launcher could not resolve a usable go executable. 1>&2
    exit /b 9009
  )
)

if not exist "%GO_COMMAND%" if /i not "%GO_COMMAND%"=="go" (
  echo windows-control-mcp native Go agent launcher resolved a missing go executable: "%GO_COMMAND%" 1>&2
  exit /b 9009
)

cd /d "%NATIVE_GO_DIR%" || exit /b 1
"%GO_COMMAND%" run ./cmd/windows-control-agent %*
