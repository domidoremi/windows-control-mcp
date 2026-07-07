import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";

const root = resolve(new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1"));
const goCoreDir = join(root, "native", "go", "internal", "core");

let cachedContractPromise = null;

function extractGoStringSlice(text, varName) {
  const match = text.match(new RegExp(`var\\s+${varName}\\s*=\\s*\\[]string\\s*\\{([\\s\\S]*?)\\n\\}`, "m"));
  assert.ok(match, `Missing Go string slice: ${varName}`);
  return [...match[1].matchAll(/"([^"]+)"/g)].map((entry) => entry[1]);
}

export async function loadGoContract() {
  cachedContractPromise ??= Promise.all([
    readFile(join(goCoreDir, "catalog.go"), "utf8"),
    readFile(join(goCoreDir, "types.go"), "utf8")
  ]).then(([catalogText, typesText]) => ({
    defaultToolNames: extractGoStringSlice(catalogText, "DefaultToolNames"),
    hiddenToolNames: extractGoStringSlice(catalogText, "HiddenToolNames"),
    toolErrorCodes: extractGoStringSlice(typesText, "ToolErrorCodes")
  }));
  return cachedContractPromise;
}
