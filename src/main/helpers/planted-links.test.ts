import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { it } from "node:test";

import { removePlantedLinks } from "./planted-links.ts";

it("removes only the links on the way to a bind target", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "hydra-planted-"));
  const own = path.join(root, "own");
  fs.mkdirSync(path.join(own, "real/deep"), { recursive: true });
  fs.symlinkSync("/usr", path.join(own, "Games"));
  fs.symlinkSync("/", path.join(own, "real/deep/Foo"));
  fs.symlinkSync("/etc", path.join(own, "other"));
  removePlantedLinks(own, "/home/u", [
    "/home/u/Games/bin",
    "/home/u/real/deep/Foo/x",
    "/home/u/missing/x",
    "/mnt/other",
    "/home/u",
    null,
  ]);
  assert.deepEqual(fs.readdirSync(own).sort(), ["other", "real"]);
  assert.deepEqual(fs.readdirSync(path.join(own, "real/deep")), []);
  assert.ok(fs.existsSync("/etc") && fs.existsSync("/usr/bin"));
  fs.rmSync(root, { recursive: true });
});
