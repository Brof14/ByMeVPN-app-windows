# Agent notes — ByMeVPN Windows client

Tauri 2 + Rust backend (`src-tauri/src`), plain HTML/CSS/module JS frontend (`ui/`).
All user-facing text is Russian, plain language: no error codes, log paths or
internal process names.

## Verify a change

```sh
node --test tests/*.test.mjs          # source-contract + UI behaviour tests
cd src-tauri && cargo fmt --check && cargo check
```

The Linux worktree cannot compile the Tauri backend (no WebKitGTK/glib); the
Windows workflow `.github/workflows/release.yml` is the only place a real
`cargo test --release` / bundling run happens. Keep Rust edits reviewable by eye.

## Structural rules (deslop-please)

https://github.com/deterministic-machines/deslop-please

Run the linter before proposing structural work:

```sh
deslop-please --lang rust      # from src-tauri/
deslop-please --lang js        # from ui/ (module resolution needs a jsconfig.json)
```

- Do not create chains of single-use functions with no state of their own and
  nothing hidden behind them ("shallow modules").
- `src-tauri/src/service.rs` and `ui/app.js` are known long-file findings. Do not
  make them longer: put new behaviour in a focused module (`updater.rs`,
  `tunnel_runtime.rs`) or a new `ui/` module. Splitting them requires updating the
  contract tests that read those exact files.
- Keep modules to one job; a module whose behaviour cannot be described in one
  sentence is a candidate for splitting, not for more helpers.
