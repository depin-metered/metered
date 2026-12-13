---
name: status
description: Report progress on the program core phase against the Dec 16 and Dec 20 checkpoints.
disable-model-invocation: true
---

Give me a phase status in under 15 lines:

1. For each of the five instructions: spec done, processor done, tests passing (count), reviewed. Check the code and run `cargo test -p metered` (rebuild with `cargo build-sbf` first) rather than guessing.
2. Whether `settle_session` passes its tests (Wed Dec 16 checkpoint) and whether the exit test passes (Sun Dec 20).
3. Today's date versus those checkpoints, and the one next task.
4. Open `GUESS:` markers: `grep -rn "GUESS" programs docs CLAUDE.md`.
5. If settle is not passing and it is Dec 16 or later, remind me of the fallback: ship settle against a fixed test signature first, then harden.
