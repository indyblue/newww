# newww

A clean-sheet JS engine, Node-style runtime and HTML/CSS renderer in Rust, for building Electron-like desktop apps.

## Iteration speed (top priority)

Waiting is waste. Match the size of the check to the size of the change.

| Step | Target | When |
|---|---|---|
| `cargo check -p <crate>` | 1-3s | every edit |
| build + one focused test or script | under 10s | every fix |
| the affected test262 folder or test module | under 20s | a feature is done |
| full test262, all crates, clean-build timing | background only | checkpoints only |

- Never run a full suite or a clean/release build to verify a small change.
- Always use `-p <crate>` and a test filter. Do not build the whole workspace in the edit loop.
- Reproduce a bug with the smallest script or test first, then fix it against that.
- Batch related fixes before rebuilding: read all the errors, fix them all, then compile once.
- Issue independent tool calls together. Keep working while anything slow runs in the background.
- Cap foreground commands at about 20s. Every test runner needs parallelism, a filter, and a per-test timeout.
- If the edit-to-result loop exceeds 10s twice in a row, stop and fix the loop before continuing.
- Parallel workers each set their own `CARGO_TARGET_DIR=target-<worker>`, so they never wait on a build lock.
- In dev mode, load embedded JS from disk so changing it needs no compile.

## Build budgets

Record these at each checkpoint. If one is exceeded, cut something or explain why not.

- Clean default dev build: 60s or less on this machine (16 cores).
- Crate downloads for the default Linux build: 25 MB or less.
- Keep `target` small: trim debug info. `cargo build --offline` must work after `cargo fetch`.

## Dependencies

- A crate must be worth its compile time and download. Turn off unused features. Avoid duplicate versions.
- Never: other JS or regex engines, Servo, Blitz, Stylo, WebKit/Blink/V8 bindings, tokio, GPU stacks, GPL code.
- No bundled C/C++ libraries. The one exception is `ring`, for TLS.
- TypeScript/JSX support (`oxc`) sits behind an off-by-default cargo feature.
- No Node, npm or Python anywhere, including scaffolding and tooling. Write tools in Rust or run them on our own engine.

## Code

- About 8-12 crates in a wide, shallow graph. The JS engine and the renderer must not depend on each other.
- Avoid `unsafe`. If it is unavoidable, isolate it, comment why, and list it in the README.
- `refs/` holds gitignored reference material (QuickJS, test262, html5lib-tests). Nothing may need it to build.
- Commit at working checkpoints, only the paths you own. Never push.
