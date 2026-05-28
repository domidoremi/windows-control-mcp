import assert from "node:assert/strict";
import test from "node:test";

import { isProcessAlive } from "../src/index.js";

test("isProcessAlive recognizes the current process", () => {
  assert.equal(isProcessAlive(process.pid), true);
});
