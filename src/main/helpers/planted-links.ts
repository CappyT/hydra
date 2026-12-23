import fs from "node:fs";
import path from "node:path";

/**
 * Removes the links that a game left in its persistent home on the way to a bind
 * target. bwrap follows such a link: the bind then lands on another path of the
 * sandbox, and with bwrap before 0.12 outside of it.
 */
export const removePlantedLinks = (
  homePersistDir: string,
  home: string,
  targets: (string | null | undefined)[]
): void => {
  for (const target of targets) {
    if (!target) continue;
    const relative = path.relative(home, target);
    if (!relative || relative.startsWith("..") || path.isAbsolute(relative))
      continue;
    let current = homePersistDir;
    for (const part of relative.split(path.sep)) {
      current = path.join(current, part);
      const stat = fs.lstatSync(current, { throwIfNoEntry: false });
      if (!stat) break;
      if (stat.isSymbolicLink()) {
        fs.unlinkSync(current);
        break;
      }
    }
  }
};
