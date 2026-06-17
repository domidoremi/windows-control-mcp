import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const cliPath = resolve(root, "scripts", "windows-control-agent-native.cmd");
const runtimeDir = resolve(root, ".tmp-agent-lifecycle-runtime");
const env = {
  ...process.env,
  WINDOWS_CONTROL_MCP_RUNTIME_DIR: runtimeDir,
  WINDOWS_CONTROL_MCP_AGENT_PORT: "43130"
};

function log(step, data = {}) {
  console.log(JSON.stringify({ step, ...data }));
}

async function run(command) {
  const child = spawn("cmd.exe", ["/d", "/s", "/c", cliPath, command], { cwd: root, env, windowsHide: true });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => {
    stdout += chunk;
  });
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
  });
  const [code] = await once(child, "exit");
  assert.equal(code, 0, `${command} failed: ${stderr}`);
  return JSON.parse(stdout);
}

const stopped = await run("stop");
assert.notEqual(stopped.status, "running");

const started = await run("start");
assert.equal(started.status, "running");

const secondStart = await run("start");
assert.equal(secondStart.status, "running");
assert.equal(secondStart.info.pid, started.info.pid, "duplicate agent was started");

const status = await run("status");
assert.equal(status.status, "running");
assert.equal(status.info.pid, started.info.pid);

const stoppedAgain = await run("stop");
assert.equal(stoppedAgain.stopped, true);

log("agent-lifecycle-smoke-ok", { pid: started.info.pid });
