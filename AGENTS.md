# newww

Clean-sheet JS engine, Node-style runtime and HTML/CSS renderer in Rust, for Electron-like apps. The plan is in `TODO.md`; tick items off as they land.

## Speed

Waiting is waste. Match the size of the check to the size of the change.

- Before a merge: `scripts/check.sh`, with `--engine` if `crates/js`, `regexp` or `syntax` changed. Nothing in it needs a second run by hand.
- Clean builds, start-up counts and the long stress test only before a release, in the background.
- Parallel workers each set `CARGO_TARGET_DIR=target-<worker>`.
- If edit-to-result exceeds 10s twice in a row, fix the loop before continuing.

## Safety

- Scripts start with `set -euo pipefail`.
- `rm -r`, `cp -r` and `kill` only take literal or just checked paths in your own worktree, and PIDs you started.
- Apps and packages from elsewhere run in `bwrap`, without the user's files. Read nothing in `/tmp` that you did not make.
- At most 6 GB of build output per worker.

## Budgets (default Linux build, recorded at checkpoints)

- Clean dev build: 60s. Clean release build: 90s. Crate downloads: 25 MB.
- Start-up in million instructions, at most 5% above what `crates/shell/tests/startup.rs` records: `cargo test --release -p newww --test startup -- --ignored --nocapture`. Record new numbers when they improve.

## Dependencies

- Any crate is fine if it is worth its compile time and download size.
- Never: other JS engines, browser engines (including Servo, Blitz, Stylo), GPL code.
- Avoid: tokio, GPU stacks.
- Required dependencies must not bundle C/C++, except `ring` for TLS. Optional off-by-default features may (e.g. SQLite).
- Regex is our own port of QuickJS `libregexp`, because matches must be interruptible (`regress` has no way to do that).
- Keep QuickJS's MIT notice with any code ported from it.
- No Node, npm or Python, even for tooling. Use Rust or our own engine.

## Code

- The JS engine and the renderer must not depend on each other.
- Clean code first. If something needs a convoluted solution, propose it with its gain and cost instead of merging it.
- Avoid `unsafe`. Where unavoidable, comment why and list it in the README.
- `refs/` is gitignored reference material. The build must not need it.
- Commit only paths you own. Never push.
