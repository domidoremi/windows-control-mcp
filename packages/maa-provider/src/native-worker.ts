import { maaCapture, maaClick, maaHealth, maaScroll, type JsonObject, type RuntimeEnv } from "./index.js";

function asObject(value: unknown): JsonObject {
  return value && typeof value === "object" && !Array.isArray(value) ? value as JsonObject : {};
}

async function main(): Promise<void> {
  const request = JSON.parse(process.argv[2] ?? "{}") as JsonObject;
  const command = String(request.command ?? "");
  const env = {
    ...asObject(request.env),
    WINDOWS_CONTROL_MCP_MAA_NATIVE_IN_PROCESS: "1"
  } as RuntimeEnv;
  const target = asObject(request.target);
  const args = asObject(request.args);

  let data: JsonObject;
  if (command === "health") {
    data = await maaHealth(env);
  } else if (command === "capture") {
    data = await maaCapture(target, String(args.outputPath ?? ""), env);
  } else if (command === "click") {
    data = await maaClick(target, env);
  } else if (command === "scroll") {
    data = await maaScroll(target, String(args.direction ?? "down"), Number(args.amount ?? 3), env);
  } else {
    throw new Error(`Unknown Maa native worker command: ${command}`);
  }

  console.log(JSON.stringify({ ok: true, data }));
}

main().catch((error) => {
  console.log(JSON.stringify({
    ok: false,
    error: {
      name: error instanceof Error ? error.name : typeof error,
      message: error instanceof Error ? error.message : String(error),
      evidence: asObject((error as { evidence?: unknown }).evidence)
    }
  }));
  process.exitCode = 1;
});
