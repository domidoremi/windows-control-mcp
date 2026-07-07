import { spawn } from "node:child_process";
import { once } from "node:events";
import { extname } from "node:path";

function sanitizeEnv(env = process.env) {
  const sanitized = {};
  for (const [key, value] of Object.entries(env)) {
    if (value !== undefined) {
      sanitized[key] = String(value);
    }
  }
  return sanitized;
}

function isWindowsCommandScript(command) {
  const extension = extname(command).toLowerCase();
  return process.platform === "win32" && (extension === ".cmd" || extension === ".bat");
}

function preview(text, maxLength = 4000) {
  if (text.length <= maxLength) {
    return text;
  }
  return `${text.slice(0, maxLength)}...<truncated ${text.length - maxLength} chars>`;
}

export class StdioClientTransport {
  constructor({ command, args = [], cwd, env = process.env } = {}) {
    if (!command) {
      throw new Error("StdioClientTransport requires command.");
    }
    this.command = command;
    this.args = Array.isArray(args) ? args : [];
    this.cwd = cwd;
    this.env = sanitizeEnv(env);
    this.child = null;
    this.pid = null;
    this.stderr = "";
  }

  start(onMessage, onClose) {
    if (this.child) {
      throw new Error("StdioClientTransport already started.");
    }
    this.child = spawn(this.command, this.args, {
      cwd: this.cwd,
      env: this.env,
      shell: isWindowsCommandScript(this.command),
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true
    });
    this.pid = this.child.pid ?? null;

    this.child.stdout.setEncoding("utf8");
    this.child.stderr.setEncoding("utf8");

    let stdoutBuffer = "";
    this.child.stdout.on("data", (chunk) => {
      stdoutBuffer += chunk;
      while (stdoutBuffer.includes("\n")) {
        const index = stdoutBuffer.indexOf("\n");
        const line = stdoutBuffer.slice(0, index).trim();
        stdoutBuffer = stdoutBuffer.slice(index + 1);
        if (line.length === 0) {
          continue;
        }
        try {
          onMessage(JSON.parse(line));
        } catch (error) {
          onClose(new Error(`mcp_stdio_response_parse_failed: ${error instanceof Error ? error.message : String(error)}; line=${preview(line)}`));
        }
      }
    });

    this.child.stderr.on("data", (chunk) => {
      this.stderr = preview(`${this.stderr}${chunk}`, 8000);
    });

    this.child.once("error", (error) => {
      onClose(error);
    });
    this.child.once("exit", (code, signal) => {
      if (stdoutBuffer.trim().length > 0) {
        try {
          onMessage(JSON.parse(stdoutBuffer.trim()));
        } catch {
          // The process is already exiting; expose the unparsed tail through the close error.
        }
      }
      if (code === 0 || code === null) {
        onClose(null);
        return;
      }
      onClose(new Error(`mcp_stdio_process_exit: code=${code} signal=${signal ?? "none"} stderr=${preview(this.stderr)}`));
    });
  }

  send(message) {
    if (!this.child?.stdin?.writable) {
      throw new Error("mcp_stdio_transport_not_writable");
    }
    this.child.stdin.write(`${JSON.stringify(message)}\n`, "utf8");
  }

  async close() {
    if (!this.child) {
      return;
    }
    const child = this.child;
    if (!child.killed && child.stdin.writable) {
      child.stdin.end();
    }
    const timeout = new Promise((resolve) => {
      setTimeout(() => {
        if (!child.killed) {
          child.kill();
        }
        resolve();
      }, 3000);
    });
    await Promise.race([
      once(child, "exit").catch(() => undefined),
      timeout
    ]);
  }
}

export class Client {
  constructor({ name = "windows-control-mcp-local-client", version = "0.1.0" } = {}) {
    this.name = name;
    this.version = version;
    this.transport = null;
    this.nextId = 1;
    this.pending = new Map();
    this.closed = false;
  }

  async connect(transport) {
    this.transport = transport;
    transport.start(
      (message) => this.handleMessage(message),
      (error) => this.handleClose(error)
    );
    await this.request("initialize", {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: {
        name: this.name,
        version: this.version
      }
    });
    this.notify("notifications/initialized", {});
  }

  async listTools() {
    return this.request("tools/list", {});
  }

  async callTool({ name, arguments: args = {} }) {
    return this.request("tools/call", {
      name,
      arguments: args
    });
  }

  async close() {
    this.closed = true;
    for (const pending of this.pending.values()) {
      pending.reject(new Error("mcp_stdio_client_closed"));
    }
    this.pending.clear();
    await this.transport?.close();
  }

  notify(method, params = {}) {
    this.transport.send({
      jsonrpc: "2.0",
      method,
      params
    });
  }

  request(method, params = {}) {
    const id = this.nextId++;
    const request = {
      jsonrpc: "2.0",
      id,
      method,
      params
    };
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      try {
        this.transport.send(request);
      } catch (error) {
        this.pending.delete(id);
        reject(error);
      }
    });
  }

  handleMessage(message) {
    const pending = this.pending.get(message.id);
    if (!pending) {
      return;
    }
    this.pending.delete(message.id);
    if (message.error) {
      const error = new Error(message.error.message ?? "mcp_jsonrpc_error");
      error.code = message.error.code;
      error.data = message.error.data;
      pending.reject(error);
      return;
    }
    pending.resolve(message.result);
  }

  handleClose(error) {
    if (this.closed) {
      return;
    }
    this.closed = true;
    const closeError = error ?? new Error("mcp_stdio_process_closed");
    for (const pending of this.pending.values()) {
      pending.reject(closeError);
    }
    this.pending.clear();
  }
}
