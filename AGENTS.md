# tarn agent guidance

tarn keeps Rust build artifacts correct and bounded across many git worktrees. It is one binary with two faces: Cargo's `build.rustc-wrapper`, and a CLI for agents. Windows comes first, then Linux and macOS. Every agent reads this file directly.

## Rules

Read [RULES.md](RULES.md) before any change, and cite its IDs. It wins over this file and over the PRD; change it only when @arthjean asks. This file holds what the code does not say: the commands, the traps, and why each boundary exists.

## Gates

Run from the repository root before every commit:

```bash
cargo fmt --all --check
cargo clippy --all-targets --no-deps -- -D warnings
cargo test --all-targets
```

- `tests/hygiene.rs` enforces R6.1 and R6.3: put intent into names, types, and tests, and measurements into the task's commit message or the PRD Changelog.
- `tests/overhead.rs` times the wrapper against a minimal passthrough wrapper (R3.1), on a `rustc -vV` call, which records nothing, and on a recorded compilation whose root comes from the Cargo config, as in production. It stays in its own test binary, and a lock runs its two tests one at a time, so nothing competes for the CPU while it measures.

## Work plan

Work is planned as a brief and numbered tasks in `tasks/bounded-artifacts/brief.md` and `tasks/bounded-artifacts/tasks.md`. The frozen `tasks/prd-tarn.md` records EP-001 to EP-004 and holds the evidence and spike reports the brief cites. A task's measurements, proof, and departures go into its commit message, and `tasks.md` keeps only its state; a spike's report there holds its setup, raw numbers, toolchain version, and verdict.

## The wrapper path

Cargo runs `tarn <rustc> <args>` for every compilation, so this path is the hot loop.

- `main` dispatches to the wrapper before anything else, and the wrapper reads no configuration and touches no tarn root before rustc starts. Whatever it adds is paid on every compilation (R3.1) and can change a build's outcome (R1.1, R1.2).
- While rustc runs, the wrapper prepares the record (`src/record.rs`): its own unit from `--out-dir`, the units named by `-L` and `--extern`, read through Cargo's `@argfile` response files too, and an empty file in `<tarn root>/spool/`. After rustc exits it only writes that file, one JSON line. It never opens `index.sqlite`: opening SQLite alone costs about 1 ms on Windows, the whole R3.1 margin. Every `Index::open` ingests the spool, so readers see every finished compilation. The wrapper prints nothing and keeps rustc's exit code; a recording failure only appends a line to `<tarn root>/errors.log`, which `tarn status` counts as `errors_total` (R1.2).- A call is a wrapper call when its first argument is a path named `rustc` or `clippy-driver`, or any existing file. Cargo puts a workspace wrapper such as `clippy-driver` first. Subcommand names are never wrapper calls: add every new subcommand to `SUBCOMMANDS` in `src/wrapper.rs`, or a file of that name in the working directory turns `tarn <name>` into a wrapper call.
- `.cargo/config.toml` links the C runtime statically on Windows: skipping the vcruntime DLL load saved about 1 ms per compilation. `tests/common` builds its fake tools with the same linkage, so the overhead comparison stays fair.

## Commands and output

Every command goes through the method catalog in `src/api.rs`, so `tarn <command>` and `tarn api call <method>` share one handler and one schema; a new command is a new method there first. Every command returns through `src/output.rs`, which owns the output contract of US-002: the verdict on the first line, TOON for lists of uniform records, a final `next:` line for the follow-up, a 200-line cap lifted by `--all`, and with `--json` one object holding `schema_version`, `command`, and `ok`. The exit codes (0, 1, 2) and the JSON shape are public: bump `schema_version` on any breaking change. Values read from files pass through its sanitizer (R5.1).

The tarn root resolves from `TARN_ROOT`, then from the `build.build-dir` that `tarn init` wrote into the global Cargo config, then the platform default. That Cargo key is the single source of truth for the root.

## Tests

- Every test that runs tarn or cargo uses a sandbox from `tests/common` under `<repo>/.test-tmp`, with Cargo home, tarn root, home, and data directories redirected and inherited build overrides removed. The sandbox sits inside the repository because Cargo reads `.cargo/config.toml` in every ancestor of its working directory, and the home directory holds the real `~/.cargo`.
- Run `tarn init --yes` only inside a sandbox: on the host it rewrites the real `~/.cargo/config.toml`. Preview with `tarn init --check`.
- Each file directly under `tests/` starts with `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`: the exemptions in `clippy.toml` cover `#[test]` functions, not the helpers of integration tests.
- The primary machine's only volume is NTFS `C:`, which cannot clone blocks, so its tests see deduplication off (`dedup-off`). Clone work (EP-005) needs a ReFS Dev Drive, btrfs or XFS with reflink, or APFS.
- A global `build.target-dir` can put binaries outside `target/`: run tarn with `cargo run --`, or locate it with `cargo metadata`.

## Commits

Messages follow `type(scope): summary` (`feat`, `fix`, `refactor`, `test`, `docs`, `chore`), with the epic or story ID in parentheses when there is one. Delivery rules are in RULES.md section 8.
