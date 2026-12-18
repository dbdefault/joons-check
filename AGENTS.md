# Contributor guide

Keep this repository independently buildable and usable on Windows and Linux x86_64. Write all code comments, CLI help, error messages, manifests, and documentation in English. Never commit private host inventories, SSH keys, credentials, or local build artifacts.

Work on an isolated branch or worktree. Keep `schema/` and `fixtures/` stable; review incompatible wire changes under a new `schema_version`. Run `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --release --locked`, and `python3 tests/contracts.py`.

Include `[skip ci]` in commit messages and do not add GitHub Actions workflows. Report the tested commit, target platforms, measured timings, and test results. Only maintainers publish releases.
