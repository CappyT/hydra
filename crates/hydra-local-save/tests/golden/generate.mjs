// Writes the backup in steam-1/ in the way of cloud-sync.ts and
// local-directory-backend.ts of the Electron fork, with its tar library.
// npm install tar@7.5.21 && USER=deck node generate.mjs <folder>
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import * as tar from "tar";

const id = "0c0de000-0000-4000-8000-000000000001";
const prefix = "/home/deck/.config/hydralauncher/wine-prefixes/1";
const save = `${prefix}/drive_c/users/steamuser/AppData/Roaming/Game With A Rather Long Folder Name/slot one.sav`;

const tree = fs.mkdtempSync(path.join(os.tmpdir(), "backup-"));
const copy = path.join(tree, "1", `drive-0${save}`);
fs.mkdirSync(path.dirname(copy), { recursive: true });
fs.writeFileSync(copy, "saved on the deck");
fs.writeFileSync(
  path.join(tree, "1/mapping.yaml"),
  `---
name: "1"
drives:
  drive-0: ""
backups:
  - name: "."
    when: "2026-10-01T10:00:00.000000000Z"
    os: linux
    files:
      "${save}":
        hash: 5c0c1f7b6e3b0f0d2a1b2c3d4e5f60718293a4b5
        size: 17
    registry:
      hash: ~
    children: []
`
);

const dir = path.join(process.argv[2], "steam-1");
fs.mkdirSync(dir, { recursive: true });
const file = path.join(dir, `${id}.tar`);
await tar.create({ gzip: false, file, cwd: tree }, ["."]);
const artifact = {
  id,
  shop: "steam",
  objectId: "1",
  hostname: "steamdeck",
  deviceId: "deck",
  platform: "linux",
  homeDir: "C:/users/steamuser",
  winePrefixPath: prefix,
  downloadOptionTitle: null,
  sizeBytes: fs.statSync(file).size,
  isFrozen: false,
  createdAt: "2026-10-01T10:00:00.000Z",
};
fs.writeFileSync(
  path.join(dir, `${id}.json`),
  JSON.stringify(artifact, null, 2)
);
fs.rmSync(tree, { recursive: true });
