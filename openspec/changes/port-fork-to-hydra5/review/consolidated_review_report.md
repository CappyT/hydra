# Consolidated review report

Reviews of 2026-12-23. The stage reports are local files in this folder and are not in git. Ids: `Z` zoom-out, `I` inventive catalyst, `C` comprehension, `D` design critic, `S` structural, `Y` style of the design, `Z2` second zoom-out, `R` implementation readiness, `K` codebase details, `T` style of the tasks.

No reviewer failed. The first round (Z, I, C, D, S, Y) read the first draft. The second round (Z2, R, K, T) read the revised design and the first tasks.

## Findings and resolution

| # | Priority | Finding | Raised by | Resolution |
| --- | --- | --- | --- | --- |
| 1 | Blocker | The tag does not build without `hydra-save-stats` | Z-B1, D-N4 | Fixed in D1 and task 1.1. Verified: the workspace compiles after the removal |
| 2 | Blocker | Both apps share prefixes and homes but not the sync state; rollback and lock rules contradict each other | I-1..4, D-B2, D-M6, S-1, S-2, Y-M1, Y-M2, C-5, C-6 | Owner's decision: one-way migration. D13 and the profile-migration spec rewritten |
| 3 | Blocker | The lint covers constructors, not starts, and can be passed by wrappers, blanket exceptions and `open_url` | D-B1, I-5, Z-M1, K-M6 | Fixed in D4: sinks, typed functions, exception list, samples that must fail |
| 4 | Blocker | The sandbox policy is not described | C-1 | Fixed: table "Containment policy" |
| 5 | Blocker | D12 cannot be understood | C-2 | Rewritten |
| 6 | Blocker | `ManagedLaunches` is asked after the process match and only for Epic | K-B1, Z2-M1 | Verified in `watcher.rs:429-479`. Fixed in D6 and task 3.10 |
| 7 | Blocker | The lint task cannot end before later groups | R-B1 | Fixed: temporary list, tasks 3.3, 4.5 and 9.6 |
| 8 | Blocker | Recompiled ports can start without a sandbox after group 3 | T-L5, R-M1 | Fixed: the limit ends after group 4, and task 3.2 turns native decoders off |
| 9 | Major | A set-up failure inside the sandbox is silent and can start Wine | D-M2, Z2-M5, R-M6, K-M5 | Fixed in D7: a status channel for every start |
| 10 | Major | The audio endpoint has the same parent-death problem as the sandbox | Z-M2, D-M3, I-7 | Fixed in D5 |
| 11 | Major | The registry mixes games, installers and tools; games with the sandbox off have no tracking | D-M7, Z-M3, Z2-M2, K-M9 | Fixed in D6 |
| 12 | Major | The sandbox off switch is not defined | D-M1 | Kept, as the opt-out policy of `AGENTS.md` says. Policy text and game-sandbox spec extended |
| 13 | Major | A game with isolation ends when its first program ends, but the spec says otherwise | D-M8, Z2-M3 | Behaviour of the reference kept, spec scenario changed |
| 14 | Major | ROM tools have two policies | Z2-M6, K-M1 | Game profile, as in the reference |
| 15 | Major | Extraction arguments cannot equal the reference with a seccomp filter | R-M7, K-M2 | Named parity exception |
| 16 | Major | The fixtures depend on the host | R-M10, K-M3 | Host facts are recorded input |
| 17 | Major | Upstream imports the real profile at every first start | R-M8 | Task 1.2 turns it off first; completion marker in D13 |
| 18 | Major | Ludusavi follows links | D-M4 | Scan profile in D11 |
| 19 | Major | Device id, backup location and ludusavi configuration are not imported | D-M5 | Fixed in D13 and task 8.3 |
| 20 | Major | Imported unlocks do not appear | Z2-M4 | Same database key as the reference |
| 21 | Major | The rule "newer than the marker" causes false conflicts and has no reason after the one-way migration | Z2-M7 | Removed |
| 22 | Major | Saves of classics have no rule | Z2-M9 | Bounded exception in D11 and the local-saves spec |
| 23 | Major | Shared IPC, extra paths and the scope of the audit mode are missing | Z2-M10, K-M8, R-M12 | Fixed in the policy text and task 8.1 |
| 24 | Major | The instance lock breaks the X11 retry | K-M11, R-M5 | The parent passes the open lock |
| 25 | Major | Sounds, clips and strips use FFmpeg too | Z-M5, D-M11, R-M9 | Fixed in D9 and tasks 9.2 and 9.3 |
| 26 | Major | `hydra-webview` has no requirement and no decision | Z-M4, S-4, Z2-N3 | D16 and a launch-routing requirement |
| 27 | Major | `/features` has six readers | Z-M7 | Filter in `HydraApi`, sixth reader off |
| 28 | Major | Local collections have no design | Z-M6 | D17 |
| 29 | Major | `openat2` by hand | Z-M8 | `rustix` |
| 30 | Major | The list of folders for `hostile_fs` is incomplete | D-M9 | Inventory, task 4.3 |
| 31 | Major | The place and time of each check are not defined | D-M10, I-6, C-9, R-N1 | D3 and task 2.12 |
| 32 | Major | Key custody and feed protocol are open | D-M12, S-8, C-7 | Owner's decision: GitHub Actions secret. Spare key and feed in D14 |
| 33 | Major | Alternatives are missing | D-M13, S-7 | Added for the decisions with a real choice. D10, D12 and D15 to D18 follow the reference or upstream |
| 34 | Major | Two homes for trusted lookups | Z2-M8 | One lookup in `hydra-sandbox` |
| 35 | Major | Task order, missing files, weak verifications | R-M2, R-M3, R-M9, R-M11, R-M12, K-M4, K-M7, K-M10, K-M12, T | Tasks rewritten. File lists are added when a group starts, because upstream merges move them |
| 36 | Major | The helper is a large subsystem that can wait | Z-M5 | Contested: the owner asked for it. It stays last, and its features are off until then |
| 37 | Major | Terms are not defined or have two meanings | C-3, C-4, C-8, C-10..17, S-3, S-5, S-6, Y-M3..M11 | Terms section and rewritten text |
| 38 | Nit | Wording, sentence length, citations | all | Applied where the text still exists |

## Changes after the reviews

- The mirror of `gpui-ce` was planned and then withdrawn by the owner. The risk is recorded in design.md.
