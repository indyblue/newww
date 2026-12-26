# newww

Rust JS engine, Node-style runtime and HTML/CSS renderer for desktop apps. Track milestones in `TODO.md`.

- Keep the JS engine and renderer independent. Apps run from source without a bundler. Use Rust or our own JS engine, including for tooling. Builds must work without `refs/`.
- No other JS or browser engines, GPL code, or required bundled C/C++ except ring. Keep QuickJS notices and regex interruption. Document any unavoidable unsafe code in place and in the README.
- Waiting is waste. Code changes authorize focused regression tests and the builds needed to run them. Match checks to the change. Before merging run `scripts/check.sh`, adding `--engine` for js, syntax or regexp changes.
- Reserve clean builds, startup counts and long stress tests for releases or explicit requests. Linux targets are 60s dev, 90s release, 25 MB downloads and within 5% of `crates/shell/tests/startup.rs`. Parallel workers use separate target dirs, up to 6 GB each.
- Run external apps and packages in `bwrap` without personal files. Only read your own files in `/tmp`. Use `set -euo pipefail` in scripts. Restrict recursive copies and deletes to verified paths in your worktree and stop only processes you started.
- Commit only your own changes. Never push.
