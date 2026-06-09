@echo off
setlocal

set "SCRIPT_DIR=%~dp0"
set "NATIVE_GO_DIR=%SCRIPT_DIR%..\native\go"

if not exist "%NATIVE_GO_DIR%\cmd\windows-control-mcp-native\main.go" (
  echo windows-control-mcp native Go entrypoint was not found at "%NATIVE_GO_DIR%" 1>&2
  exit /b 1
)

cd /d "%NATIVE_GO_DIR%" || exit /b 1
go run ./cmd/windows-control-mcp-native %*
