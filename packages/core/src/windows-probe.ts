import { createHash } from "node:crypto";
import { execFile, spawn } from "node:child_process";
import { promisify } from "node:util";

import type { JsonObject } from "./types.js";

const execFileAsync = promisify(execFile);

export type WindowSummary = {
  processId: number;
  processName: string;
  title: string;
  handleHash: string;
  bounds: null;
  windowState: "visible" | "occluded" | "minimized" | "offscreen" | "secureDesktop" | "unknown";
  minimized: boolean | null;
  maximized: boolean | null;
  integrityHint: "unknown";
};

function hashHandle(handle: string | number | undefined): string {
  return createHash("sha256").update(String(handle ?? "0")).digest("hex").slice(0, 16);
}

function normalizeArray(value: unknown): JsonObject[] {
  if (!value) {
    return [];
  }
  return Array.isArray(value) ? value as JsonObject[] : [value as JsonObject];
}

async function runPowerShellJson(script: string, timeoutMs = 2000): Promise<unknown> {
  const command = [
    "-NoLogo",
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-Command",
    `$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[System.Text.Encoding]::UTF8; ${script}`
  ];
  const { stdout } = await execFileAsync("powershell.exe", command, {
    timeout: timeoutMs,
    windowsHide: true,
    maxBuffer: 1024 * 1024
  });
  const text = stdout.trim();
  if (!text) {
    return null;
  }
  return JSON.parse(text);
}

async function runPowerShellJsonWithArgs(script: string, args: string[], timeoutMs = 5000): Promise<unknown> {
  const command = [
    "-NoLogo",
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-Command",
    `& { $ErrorActionPreference='Stop'; [Console]::OutputEncoding=[System.Text.Encoding]::UTF8; ${script} }`,
    ...args
  ];
  const { stdout } = await execFileAsync("powershell.exe", command, {
    timeout: timeoutMs,
    windowsHide: true,
    maxBuffer: 1024 * 1024
  });
  const text = stdout.trim();
  if (!text) {
    return null;
  }
  return JSON.parse(text);
}

async function runPowerShellJsonWithInput(script: string, input: string, timeoutMs = 3000): Promise<unknown> {
  const command = [
    "-NoLogo",
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-Command",
    `$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[System.Text.Encoding]::UTF8; ${script}`
  ];

  return await new Promise((resolve, reject) => {
    const child = spawn("powershell.exe", command, {
      windowsHide: true,
      stdio: ["pipe", "pipe", "pipe"]
    });
    let stdout = "";
    let stderr = "";
    const timer = setTimeout(() => {
      child.kill();
      reject(new Error(`PowerShell probe timed out after ${timeoutMs}ms`));
    }, timeoutMs);

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("error", (error) => {
      clearTimeout(timer);
      reject(error);
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      if (code !== 0) {
        reject(new Error(stderr.trim() || `PowerShell probe exited with code ${code}`));
        return;
      }
      const text = stdout.trim();
      resolve(text ? JSON.parse(text) : null);
    });
    child.stdin.end(input, "utf8");
  });
}

export async function listWindows(limit = 50, includeUntitled = false): Promise<WindowSummary[]> {
  const safeLimit = Math.max(1, Math.min(limit, 200));
  const script = `
    $items = Get-Process |
      Where-Object { $_.MainWindowHandle -ne 0 } |
      Select-Object -First ${safeLimit} `
    + `@{n='processId';e={$_.Id}},@{n='processName';e={$_.ProcessName}},@{n='title';e={$_.MainWindowTitle}},@{n='handle';e={[string]$_.MainWindowHandle}};
    $items | ConvertTo-Json -Compress
  `;
  const raw = normalizeArray(await runPowerShellJson(script));
  return raw
    .map((item) => ({
      processId: Number(item.processId ?? 0),
      processName: String(item.processName ?? ""),
      title: String(item.title ?? ""),
      handleHash: hashHandle(String(item.handle ?? "")),
      bounds: null,
      windowState: "unknown" as const,
      minimized: null,
      maximized: null,
      integrityHint: "unknown" as const
    }))
    .filter((item) => includeUntitled || item.title.length > 0);
}

export async function activeWindow(): Promise<WindowSummary | null> {
  const script = `
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class WcmNative {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
}
"@;
    $handle = [WcmNative]::GetForegroundWindow();
    $pidValue = 0;
    [void][WcmNative]::GetWindowThreadProcessId($handle, [ref]$pidValue);
    $process = if ($pidValue -gt 0) { Get-Process -Id $pidValue -ErrorAction SilentlyContinue } else { $null };
    [pscustomobject]@{
      processId = $pidValue;
      processName = if ($process) { $process.ProcessName } else { "" };
      title = if ($process) { $process.MainWindowTitle } else { "" };
      handle = [string]$handle
    } | ConvertTo-Json -Compress
  `;
  const item = await runPowerShellJson(script) as JsonObject | null;
  if (!item || Number(item.processId ?? 0) <= 0) {
    return null;
  }
  return {
    processId: Number(item.processId ?? 0),
    processName: String(item.processName ?? ""),
    title: String(item.title ?? ""),
    handleHash: hashHandle(String(item.handle ?? "")),
    bounds: null,
    windowState: "unknown",
    minimized: null,
    maximized: null,
    integrityHint: "unknown"
  };
}

export async function readClipboard(maxChars = 200000, includeText = true): Promise<JsonObject> {
  const safeMax = Math.max(0, Math.min(maxChars, 200000));
  const script = `
    $text = Get-Clipboard -Raw -ErrorAction Stop;
    if ($null -eq $text) { $text = "" }
    [pscustomobject]@{
      type = "text";
      length = $text.Length;
      text = $text.Substring(0, [Math]::Min($text.Length, ${safeMax}))
    } | ConvertTo-Json -Compress
  `;
  const result = await runPowerShellJson(script, 3000) as JsonObject;
  if (!includeText) {
    delete result.text;
  }
  return result;
}

export async function writeClipboard(text: string): Promise<JsonObject> {
  const script = `
    $inputText = [Console]::In.ReadToEnd();
    Set-Clipboard -Value $inputText -ErrorAction Stop;
    [pscustomobject]@{
      type = "text";
      length = $inputText.Length
    } | ConvertTo-Json -Compress
  `;
  return await runPowerShellJsonWithInput(script, text, 3000) as JsonObject;
}

export async function captureDesktopScreenshot(outputPath: string): Promise<JsonObject> {
  const script = `
    param([string]$outputPath)
    Add-Type -AssemblyName System.Windows.Forms;
    Add-Type -AssemblyName System.Drawing;
    $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen;
    $bitmap = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height;
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap);
    try {
      $graphics.CopyFromScreen($bounds.Left, $bounds.Top, 0, 0, $bitmap.Size);
      $bitmap.Save($outputPath, [System.Drawing.Imaging.ImageFormat]::Png);
    } finally {
      $graphics.Dispose();
      $bitmap.Dispose();
    }
    $file = Get-Item -LiteralPath $outputPath;
    [pscustomobject]@{
      path = $file.FullName;
      bytes = $file.Length;
      width = $bounds.Width;
      height = $bounds.Height;
      left = $bounds.Left;
      top = $bounds.Top;
      captureMethod = "desktop-copy-from-screen";
      captureReliable = $true;
      windowState = "visible"
    } | ConvertTo-Json -Compress
  `;
  return await runPowerShellJsonWithArgs(script, [outputPath], 10_000) as JsonObject;
}

export function isWindows(): boolean {
  return process.platform === "win32";
}
