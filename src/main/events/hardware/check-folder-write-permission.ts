import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { registerEvent } from "../register-event";

const checkFolderWritePermission = async (
  _event: Electron.IpcMainInvokeEvent,
  testPath: string
) => {
  const testFilePath = path.join(
    testPath,
    `.hydra-write-test-${crypto.randomUUID()}`
  );

  try {
    // a new file only: a link that a game left must not empty a file of the user
    fs.writeFileSync(testFilePath, "", { flag: "wx" });
    fs.rmSync(testFilePath);
    return true;
  } catch (err) {
    return false;
  }
};

registerEvent("checkFolderWritePermission", checkFolderWritePermission);
