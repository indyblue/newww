# newww

Clean-sheet JS engine, Node-style runtime and HTML/CSS renderer in Rust, for Electron-like apps. The plan is in `TODO.md`; tick items off as they land.

## Speed

Waiting is waste. Match the size of the check to the size of the change.

- Full test262, whole-workspace and clean builds run only at checkpoints, in the background.
- Parallel workers each set `CARGO_TARGET_DIR=target-<worker>`.
- If edit-to-result exceeds 10s twice in a row, fix the loop before continuing.

## Budgets (default Linux build, recorded at checkpoints)

- Clean dev build: 60s. Crate downloads: 25 MB.

## Dependencies

- A crate must be worth its compile time and download size.
- Never: other JS or regex engines, browser engines (including Servo, Blitz, Stylo), tokio, GPU stacks, GPL code, bundled C/C++ (except `ring`, for TLS).
- No Node, npm or Python, even for tooling. Use Rust or our own engine.

## Code

- The JS engine and the renderer must not depend on each other.
- Avoid `unsafe`. Where unavoidable, comment why and list it in the README.
- `refs/` is gitignored reference material. The build must not need it.
- Commit only paths you own. Never push.
