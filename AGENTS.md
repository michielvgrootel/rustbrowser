# AGENTS.md

## Stack & Layout
- Rust edition / MSRV: `<edition>` (e.g., 2024), `rust-version = "<msrv>"` (respect `rust-toolchain.toml` if present).
- Workspace: `<crate-a>` (library/core), `<crate-b>` (CLI/service); shared versions live in `[workspace.dependencies]`.
- Nested `AGENTS.md` files in subdirectories override or specialize rules for that scope.

## Build, Lint & Test Commands
Run the tightest check first while iterating, then the full gate before finishing:
- Single test (fast loop): `cargo test -p <crate> <test_name>`
- Build workspace: `cargo build --workspace`
- Tests (all targets & doc tests): `cargo test --workspace --all-targets`
- Feature matrix CI checks:
  - `cargo check --workspace --no-default-features`
  - `cargo check --workspace --all-features`
- Lint (warnings fail): `cargo clippy --workspace --all-targets -- -D warnings`
- Formatting check: `cargo fmt --all -- --check`
- git diff check: use --no-pager parameter to prevent stalls due to interactive prompts

## Rust Conventions & Guardrails
- Keep changes minimal and scoped to the task; don't refactor unrelated modules.
- Errors: use `thiserror` (or typed enums) in library crates, `anyhow` in binaries; propagate with `?` and add context at boundaries.
- Avoid `.unwrap()` / `.expect()` in library code and hot paths (tests are fine).
- Prefer borrowing over `.clone()`; if a clone is needed, leave a brief reason.
- Features must be additive—enabling a feature shouldn't break `--no-default-features` or remove functionality.
- Async (if applicable): never block (`std::fs`, `std::net`, `std::thread::sleep`) or hold `MutexGuard` across `.await`.
- Respect MSRV (`incompatible_msrv` / pinned toolchain) and don't edit generated files or lockfiles unless requested.

## Boundaries
- Never commit secrets, `.env` files, or credentials.
- Ask before adding new dependencies, changing public APIs/wire formats, or running destructive/networked commands.
