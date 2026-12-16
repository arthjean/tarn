[PRD]
# PRD: tarn, bounded Rust build artifacts for the agent era

> **Frozen on 2026-12-16.** EP-001 to EP-003 are done and recorded here; EP-004 is reviewed and waits to land as task T1. The remaining work moved to [`bounded-artifacts/brief.md`](bounded-artifacts/brief.md) and [`bounded-artifacts/tasks.md`](bounded-artifacts/tasks.md); this file stays as the reference for the evidence, the decisions and the spike reports.

## Problem Statement

AI coding agents run dozens of `cargo build`, `cargo test` and `cargo check` invocations a day, most of them in short-lived git worktrees. Every worktree grows its own build output, and Cargo never garbage-collects build directories. The owner of this machine reports reclaiming close to 500 GB by hand almost every day. This affects developers who run several agents in parallel on Rust codebases, on Windows first, then Linux and macOS.

Evidence:
- On 2026-12-14, the day after a manual cleanup, Cargo build caches on this machine already took 55 GB. The gap with the reported 500 GB is unexplained (other days, other machines, or other output such as `target/` folders deleted with worktrees) and is kept as assumption A0. 45 GB of that sat in one shared `target-dir` (`C:\Users\Arthur\.cargo-target`, measured), which grew by 4 GB during a single working session. Inside it, `debug/build` held 24 GB and `debug/incremental` held 13.5 GB.
- Cargo garbage-collects only `~/.cargo` (registry and git caches). Nothing tracks or collects the units of a target or build directory by last use (`cargo/src/workspace/gc.rs`, `global_cache_tracker.rs`, `cargo/src/ops/cargo_clean.rs:54-136`).
- rustc's own incremental GC only touches the directory of the crate it is compiling (`rust/compiler/rustc_incremental/src/persist/fs.rs:577`). Incremental directories of other crate versions accumulate without bound.
- The common workaround, one shared `target-dir` for every worktree, is unsafe:
  - Cargo derives a workspace member's unit identity from its path relative to the workspace root (`cargo/src/workspace/source_id.rs:578-589`). Two worktrees of one repository therefore map to the same unit directory, and Cargo judges freshness by modification times.
  - Reproduced on 2026-12-14 with cargo 1.100.1: after building worktree A, building worktree B (older mtimes) printed `Finished` without compiling, and B's binary printed A's output.
  - kache documents the same failure (`kache/src/cargo_proxy.rs:271-276`, issue #760).
  - Result: an agent can test a binary that does not contain its own code.

**Why now:** Agents multiplied build volume and worktree churn. Cargo has also just shipped the primitives a safe tool can stand on:
- `build.build-dir` with per-workspace templates, stable since 1.91 (`cargo/src/workspace/features.rs:1411`);
- a per-unit build-dir layout, stable since 1.100 (`features.rs:1415`);
- `trim-paths`, stable since 1.101 (`features.rs:1418`).

## Overview

`tarn` is a single Rust binary with two faces: a thin `rustc` wrapper that Cargo calls for every compilation, and a CLI with a code mode for agents. It keeps Rust build artifacts correct and bounded with three mechanisms, none of which changes what Cargo compiles.

1. **Isolate, so builds are correct.** `tarn init` points Cargo's `build.build-dir` at `<tarn root>/build/{workspace-path-hash}`, which gives each worktree its own build directory and its own lock. This removes the stale-artifact bug and the global build lock (`cargo/src/compiler/layout.rs:172-189`). `tarn doctor` detects any configuration that shares a build directory across worktrees.
2. **Collect from evidence, under a budget.**
   - Every compilation records its worktree, its unit, and the dependency units named in its rustc arguments.
   - tarn deletes:
     - a worktree's build directory once the worktree is gone;
     - unit and incremental directories that no build has referenced for 7 days;
     - when over budget, the least recently referenced units of idle worktrees first.
   - Maintenance runs opportunistically: a wrapper spawns a detached `tarn gc --auto` at most once per interval. There is no daemon and no service (kache's daemon, by contrast, depends on Windows Task Scheduler: `kache/docs/daemon/lifecycle.mdx:45`).
3. **Deduplicate, so identical bytes are stored once.**
   - After rustc exits, the wrapper hashes each output file (BLAKE3) and stores one copy in a content-addressed store. It then replaces the file with a copy-on-write clone of the stored object, keeping its modification time and permissions.
   - A file is only ever replaced by a clone with identical bytes, so a wrong hit is impossible by construction.
   - That is the key difference from a compiler cache such as kache. kache must prove two compilations equivalent before serving one: its Rust key and wrapper code spans about 85k lines including tests (line counts of `kache/src/cache_key*`, `path_normalizer*`, `native_link_key*`, `extra_inputs*` and `wrapper*`, taken 2026-12-14).
   - The design mirrors Cargo's unstable `-Zshared-object-storage` (`cargo/src/compiler/shared_storage.rs:140-182`), and also covers workspace members, which Cargo excludes (`cargo/src/compiler/mod.rs:689-699`).
   - Why `trim-paths` matters: without remapping, rustc writes absolute paths into metadata and debuginfo (`rust/compiler/rustc_span/src/lib.rs:323-330`). `trim-paths` makes Cargo remap package, build-dir and sysroot paths (`cargo/src/compiler/trim_paths.rs:126-145`), which is what can make a workspace crate's bytes identical across worktrees.

Copy-on-write needs a filesystem that clones blocks: ReFS (Windows Dev Drive), btrfs or XFS with reflink on Linux, APFS on macOS. Hardlinks are never used: a write through one link corrupts the store, and on NTFS hardlinks share the read-only attribute (`kache-store/src/link.rs:526-538`). On a filesystem without cloning, tarn runs isolation and collection only, and says so.

The epics ship in that order: isolation first, then evidence and collection, which meet the disk goal on any filesystem, then deduplication on copy-on-write volumes.

**The agent interface** follows the evidence on agent tooling:
- **Default output is compact text:** one fact per line, the verdict first, and a literal `next:` line.
- **Lists of uniform records use TOON.** It cuts roughly 50-70% of tokens on such lists ([TOON](https://github.com/toon-format/toon), [ImprovingAgents](https://www.improvingagents.com/blog/is-toon-good-for-table-data)), and Google's agent CLI uses it by default ([Gemini API CLI](https://aistudio.google.com/docs/cli)).
- **`--json` emits JSON, for programs.** The format barely matters for accuracy on frontier models ([arXiv 2602.05447](https://arxiv.org/abs/2602.05447), p=0.484); response shaping matters more ([Anthropic](https://www.anthropic.com/engineering/writing-tools-for-agents)).
- **One self-describing API serves every face** (CLI commands, `tarn api call`, and code mode), borrowed from Rex by Superlogical. `tarn api describe` returns input and output JSON Schemas, request and response examples, and error codes. Mutating methods accept an idempotency key.
- **The code mode, `tarn do`,** runs JavaScript on QuickJS with the API exposed as a global `tarn` object and described by generated TypeScript declarations that include return types. This is what Cloudflare and Codex ship (Codex: `codex-rs/code-mode-protocol/src/description.rs:579-643`). Return-shape hints moved code-mode success by up to 39.5 points ([arXiv 2611.19123](https://arxiv.org/abs/2611.19123)).
- **The agent skill is a stub** that runs `tarn __internal skill`, so the guide always matches the installed binary. This is also Rex's design.

**Definitions used throughout:**
- **tarn root:** the directory holding the config, index, store and build directories. Default `%LOCALAPPDATA%\tarn` on Windows, `$XDG_DATA_HOME/tarn` (or `~/.local/share/tarn`) on Linux, `~/Library/Application Support/tarn` on macOS. Overridden by `TARN_ROOT` or `tarn init --root PATH`. Dedup works only if the tarn root is on a copy-on-write volume.
- **Managed build-dir:** a directory two levels under `<tarn root>/build/`, because Cargo expands `{workspace-path-hash}` to `<2 hex>/<14 hex>` (for example `build/bc/2c435826265c0f`; observed on cargo 1.100.1, 2026-12-14). Two workspaces share the first level about once in 256.
- **Accounted bytes:** the sum of file sizes under managed build-dirs and the store. Every file recorded as a clone of a store object counts once per distinct object, not once per file. This is tarn's measure of disk use, because no supported filesystem exposes a cheap per-file count of shared blocks. A3 checks it against the volume's real free-space change.
- **Budget:** the ceiling on accounted bytes, set by `tarn config set budget <size>`.
- **Idle worktree:** a worktree whose build-dir has seen no compilation for 60 minutes.

## Research Findings

| Finding | Source |
|---|---|
| A shared `target-dir` across worktrees serves another worktree's binary | Reproduced 2026-12-14, cargo 1.100.1; `cargo/src/workspace/source_id.rs:578-589`; kache #760 |
| Unit metadata hash is path-relative for workspace members, URL-based for registry deps | `cargo/src/workspace/source_id.rs:578-599` |
| Freshness uses mtimes by default; content hashing (`-Zchecksum-freshness`) is nightly-only | `cargo/src/compiler/fingerprint/mod.rs:1600-1602`; `features.rs:879` |
| Build-dir layout: `<profile>/build/<pkg>/<hash>/{out,fingerprint,run}`; `incremental/` at profile level | `cargo/src/compiler/layout.rs:51-105` |
| The `{workspace-path-hash}` template gives each workspace its own build-dir | `cargo/src/context/mod.rs:735-759`; probed on cargo 1.100.1 |
| Each build-dir profile has an exclusive `.cargo-build-lock`; fine-grained locking is nightly-only | `cargo/src/compiler/layout.rs:172-189`; `features.rs:885` |
| Cargo's shared object storage: BLAKE3, reflink then hardlink, staged rename, mtime preserved, local units excluded; a rename on Windows may fail when the file is open | `cargo/src/compiler/shared_storage.rs:140-182`; `compiler/mod.rs:689-699` |
| Cargo runs children in a Windows job object that kills them on close, and allows breakaway | `cargo/src/util/job.rs:63-105` |
| rustc embeds absolute paths unless remapped; `--remap-path-scope` is stable | `rust/compiler/rustc_span/src/lib.rs:323-330`; `rustc_session/src/config.rs:1968-1975` |
| `trim-paths` is stable in 1.101 and remaps package, build-dir and sysroot | `cargo/src/workspace/features.rs:1418`; `cargo/src/compiler/trim_paths.rs:126-145` |
| rustc's incremental GC is per crate directory only | `rust/compiler/rustc_incremental/src/persist/fs.rs:577,687-707` |
| Windows block clone requires cluster alignment; small files fall back | `kache-fs/src/copy.rs:102-200` |
| The `reflink-copy` crate calls its Windows path "currently untested and probably buggy" | [docs.rs](https://docs.rs/reflink-copy/0.1.28/src/reflink_copy/lib.rs.html) |
| On NTFS without a Dev Drive, kache restores by full copy, so it saves no space | `kache-store/src/link.rs:526-538`; `kache/docs/how-it-works/architecture.mdx:129` |
| kache evicts down to 90% of its limit, and runs SQLite in WAL mode with a 5 s busy timeout | `kache-store/src/eviction.rs:29-52`; `kache-store/src/store.rs:2146-2153` |
| kache's destructive commands preview unless `--yes` | `kache/docs/commands/reference.mdx:12` |
| Code mode: JS with TS declarations (Cloudflare, Codex) or Python (Anthropic, Pydantic Monty); Lua counts as low-resource for LLMs | [Cloudflare](https://blog.cloudflare.com/code-mode/); [MultiPL-T](https://arxiv.org/html/2308.09895v6) |
| Code-mode limits in a published eval: 30 s and 256 MiB per script; tools needing approval stay outside the script | [Pydantic code mode](https://pydantic.dev/models/codemode/) |
| QuickJS executable is about 620 KB, against 27-28 MB for V8 | [bellard.org](https://bellard.org/quickjs/bench.html) |
| Rex: Lua code mode (`rex do`); self-describing API with input/output schemas, examples, error codes and idempotency keys; skill stub that runs the binary | `rex.exe` strings and `rex api describe` output, 2026-12-14; [Rex Lua scripts](https://www.superlogical.com/rex/docs/automate/lua-scripts.md) |
| Claude Code caps a tool response at 25,000 tokens by default | [Anthropic](https://www.anthropic.com/engineering/writing-tools-for-agents) |
| Frontier models write Rust on par with Python; Zig changes its APIs every release and models write outdated Zig | [AutoCodeBench](https://arxiv.org/html/2508.09101v1); [Zig 0.16 notes](https://ziglang.org/download/0.16.0/release-notes.html) |
| Skill directories present on the primary machine: `~/.claude/skills`, `~/.codex/skills`, `~/.agents/skills` | Listed 2026-12-14 |

## Goals

| Goal | Baseline | Target | Measured by |
|---|---|---|---|
| No manual cleanup | About 500 GB deleted by hand almost daily (A0) | Zero manual deletions of build output during a 7-day trial of at least 20 cargo invocations a day across at least 3 worktrees | Owner log over the trial |
| Bounded disk | 45 GB shared target-dir after one session; growth unbounded | Accounted bytes never exceed 110% of the budget | `tarn status --json`, sampled hourly during the trial |
| No cross-worktree stale artifacts | Reproducible with a shared target-dir | `tarn doctor` reports no error finding after `tarn init` | `tarn doctor` exit code |
| Dedup gain | Unknown | Reported, not targeted | US-008 report |

## Non-Goals

- **No compiler cache.** tarn never skips a compilation or restores an artifact into a build directory. With mtime-based freshness, restoring recreates the stale-artifact bug, and freshness becomes safe only with `-Zchecksum-freshness`, which is nightly-only. Build-time savings are left to Cargo's cross-workspace cache goal ([Rust goals 2026](https://rust-lang.github.io/goals/2026/cargo-cross-workspace-cache.html)).
- **No management of `target-dir`.** Final `.exe`, `.pdb` and library copies stay in each worktree's `./target`, and disappear with the worktree.
- **No deletion of an existing shared target-dir.** `tarn init` reports its size and prints the command to delete it, but leaves the decision to the user.
- **No GC of `~/.cargo`.** Cargo's own auto-GC already covers it (`cargo/src/workspace/gc.rs:35-40`).
- **No remote or team cache, no CI cache.** The problem is one machine's disk.
- **No daemon or OS service.**
- **No hardlinks,** in any configuration.
- **No change to rustc arguments.** The wrapper passes arguments through untouched. Size reductions go through Cargo configuration that `tarn init` previews and writes.
- **No C/C++, CUDA or non-Cargo build systems.**
- **No interoperation with Cargo's `storage/v1` format** in this version: it is unstable, and US-026 tracks it.
- **No deletion based on branch merge state.** A worktree that still exists keeps its artifacts until the idle rules apply.
- **No raw SQL interface.** The code mode replaces the SQL idea discussed during research.
- **No chaining with another `rustc-wrapper`** such as sccache. `tarn init` refuses to replace one.
- **No packaging or distribution** beyond `cargo install --path .` in this version.
- **No TUI, no telemetry.**

## Technical Decisions

| Decision | Options considered | Choice and evidence |
|---|---|---|
| Implementation language | Rust, Zig, Odin, OCaml, C | **Rust.** There are crates for every need (`rusqlite`, `blake3`, `rquickjs`, `windows`), and models write it at Python level ([AutoCodeBench](https://arxiv.org/html/2508.09101v1)). Zig 0.16 rewrote all I/O and keeps breaking APIs ([notes](https://ziglang.org/download/0.16.0/release-notes.html)). |
| Interception point | `rustc-wrapper`, `rustc-workspace-wrapper`, cargo proxy | **`build.rustc-wrapper`**: it sees every unit. The workspace wrapper's path is hashed into members' metadata (`compilation_files.rs:792-797`), and a cargo proxy shadows the user's `cargo`. |
| Config scope | Global `~/.cargo/config.toml`, per-repository `.cargo/config.toml` | **Global.** Agents create worktrees anywhere, and a per-repository file is committed and shared with collaborators. The owner already keeps build settings globally (`build.target-dir` found in `~/.cargo/config.toml`, 2026-12-14). |
| Dedup vs cache | Content dedup after compile; key-based restore | **Dedup**: correct by construction (see Non-Goals). |
| Clone primitive | Reflink or clone, hardlink, copy | **Clone only.** On Windows, `FSCTL_DUPLICATE_EXTENTS_TO_FILE` is written in-house with cluster alignment, because `reflink-copy`'s Windows path is self-declared untested. Linux uses `FICLONE`, macOS `clonefile`. |
| Index | SQLite in WAL mode, custom files | **SQLite in WAL mode with a 5 s busy timeout**, kache's setting for many concurrent wrappers (`store.rs:2146-2153`). Revised in the EP-003 review (2026-12-14): the wrapper never opens it. It writes one spool file per compilation, which every reader ingests first, because opening SQLite costs about 1 ms per compilation on Windows, the whole R3.1 margin (Changelog). |
| Hash | BLAKE3, SHA-256 | **BLAKE3**, as Cargo's shared storage and kache use. |
| Liveness evidence | Paths in rustc arguments; atime arming; `-Zbuild-analysis` | **Paths in rustc arguments** for library and proc-macro units; US-009 found them incomplete (A2 false). Fallback for build-script units and the host-only dependencies of proc-macros: kache's atime arming (`kache/src/unit_prune.rs:1-47`), which works on the primary machine's NTFS volume but not on its ReFS Dev Drive (EP-002 review, 2026-12-14): the liveness evidence for those units on ReFS is an open decision. `-Zbuild-analysis` is nightly-only (`features.rs:874`). |
| Eviction order | LRU, cost-weighted score, freed bytes | **Least recently referenced first, ties broken by more bytes freed, down to 90% of the budget.** This is kache's hysteresis (`eviction.rs:29-52`), plus its insight that only bytes not shared elsewhere count as freed (`eviction.rs:104-120`). |
| Code-mode language | JS on QuickJS, JS on V8, Lua 5.4, Python subset | **JS on QuickJS via `rquickjs`**, for model fluency, TypeScript declarations and a small footprint. Rex chose Lua, but its own agent guide leads with the CLI and `--json`. |
| Code-mode writes | Writes allowed, writes behind a flag | **Read-only unless `tarn do --write`.** It follows kache's preview-unless-`--yes` rule, and Pydantic keeps approval-gated tools outside scripts. |
| Output | JSON default, TOON default, compact text | **Compact text by default, TOON for uniform lists, `--json` for programs** (see Overview). |
| Maintenance trigger | Daemon, scheduled task, opportunistic spawn | **Opportunistic detached spawn,** like Cargo's once-a-day auto-gc (`gc.rs:268-285`). On Windows the spawn uses `CREATE_BREAKAWAY_FROM_JOB`, because Cargo's job object kills its children on close but allows breakaway (`cargo/src/util/job.rs:63-105`). |
| Deletion | Direct delete, rename-aside | **Rename-aside, re-check, delete,** under a non-blocking try of Cargo's build lock. kache does the rename (`target_cleanup.rs:831-904`), and `cargo clean` takes the same lock (`cargo_clean.rs:202`). |
| Workspace root of a compilation | Walk up the tree, invoke `cargo locate-project`, invert Cargo's hash | **Walk up from `CARGO_MANIFEST_DIR`** to the nearest ancestor holding `Cargo.lock`, stopping at the first directory that holds `.git`. Compilations whose `CARGO_MANIFEST_DIR` lies under `$CARGO_HOME` (registry and git dependencies) never set a root. A build-dir keeps every distinct root recorded for it and counts as orphaned only when all of them are gone. Invoking cargo inside every rustc call costs a process start; inverting the hash is impossible. |

## Assumptions & Constraints

**Assumptions (unvalidated):**
- **A0:** the "about 500 GB a day" baseline is the owner's statement. It is not measured.
- **A1** (validated false on 2026-12-14, US-008, raw numbers in the Changelog: 4.45% of workspace-member bytes identical): with `trim-paths = "all"`, a workspace crate built in two worktrees at the same commit produces byte-identical `.rlib` and `.rmeta` files. The `.rmeta` files match (92.6%), but every member `.rlib` differs, because incremental compilation names its object files after the session.
- **A2** (validated false on 2026-12-14, US-009, raw numbers in the Changelog): Cargo 1.100 passes every transitive dependency's unit directory to rustc as `-L dependency=` or `--extern`, so a rebuilt crate reveals its whole dependency closure. The arguments name every library unit the crate links, but no build-script compile unit and not the host-only dependencies of its proc-macros.
- **A3** (high risk, US-010, US-011, US-012; validated true on Windows and Linux on 2026-12-14, US-010 and US-011; macOS open): two claims about replacing a build-dir file with a same-bytes clone that keeps its mtime and permissions.
  - It keeps Cargo's fingerprints fresh.
  - Accounted bytes track the volume's real free-space change within 5 percentage points.

  Cargo's shared storage relies on the first claim (`shared_storage.rs:162-182`), but only behind a nightly flag.
- **A4:** Rust 1.101, the first stable with `trim-paths`, ships around 2026-12-24 on the six-week cadence after 1.100. Until then, deduplicating workspace crates is expected to find little.
- **A5** (validated true on 2026-12-14, US-008, raw numbers in the Changelog: build-dir -46% on Paneflow): reducing debuginfo (`debug = "line-tables-only"` for members, `debug = false` for dependencies) shrinks a debug build-dir by at least 20%. US-008 measures it, and US-007 offers the debug settings only if A5 holds.
- **A6:** Codex reads skills from `~/.codex/skills` (or `$CODEX_HOME/skills`), and other agents from `~/.agents/skills`. Inferred from the directories present on the machine.
- **A7:** these defaults are tunable starting points, not evidence-derived optima:

  | Setting | Default |
  |---|---|
  | Budget | 100 GiB, or 25% of the tarn volume's free space at init, whichever is smaller |
  | Overshoot tolerance | 10% of the budget |
  | Maintenance interval | 10 minutes |
  | Orphan grace | 10 minutes without compilation after the workspace path disappears |
  | Unit idle limit | 7 days |
  | Idle worktree | 60 minutes without compilation |
  | Idempotency window | 10 minutes |
  | Wrapper overhead | p50 at most 1 ms above a minimal passthrough wrapper measured in the same run (revised 2026-12-14: any extra process costs about 5.7 ms on the primary Windows machine), excluding the hashing of outputs |
  | Text output cap | 200 lines, well under Claude Code's 25,000-token tool cap |
  | Dedup go/no-go threshold for workspace members | 20% of eligible bytes identical |
  | Concurrency test load | twice the machine's logical CPU count of wrapper processes |
  | Clone proof | 10 clones of a 1 GiB file lower free space by less than 1% of 10 GiB |
  | Trial workload | at least 20 cargo invocations a day across at least 3 worktrees, for 7 days |

**Constraints:**
- The primary Windows machine has only an NTFS `C:` volume (checked 2026-12-14). Dedup there needs a Dev Drive (ReFS) to hold the tarn root.
- Clone ranges on Windows must align to the volume cluster size, so files smaller than one cluster are never deduplicated.
- The minimum supported toolchain is cargo 1.100, the first with the per-unit layout tarn parses.

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior | Message |
|---|---|---|---|
| tarn fails internally during a build | Index locked, store full, clone error | Compile result and exit code unchanged; dedup skipped for that unit; error counted | `tarn status` shows the error count |
| Output file open by another process | A downstream rustc reads a pipelined `.rmeta` on Windows | Replacement skipped; the file stays as rustc wrote it | Debug log only |
| Volume without cloning | Tarn root on NTFS or ext4 | Isolation and GC run; dedup is off | `tarn doctor` warns `dedup-off` |
| Build running during GC | Cargo holds `.cargo-build-lock` | GC skips that build-dir this pass | `tarn gc` lists it as `busy` |
| Existing rustc-wrapper | `build.rustc-wrapper` already set | `tarn init` writes nothing | Names the existing wrapper |
| Store corruption | An object's BLAKE3 differs from its name | Object quarantined, never cloned again | `tarn doctor` error `quarantined-object` |
| Link inside a build-dir | Symlink or junction | GC never follows links and never deletes outside the tarn root | `tarn gc` lists a skipped link |
| Build-dir outside the tarn root | User override of `build.build-dir` | Wrapper records nothing for it | `tarn doctor` warns `unmanaged-build-dir` |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|---|---|---|---|
| Few identical bytes (A1 false) | Medium | Dedup costs time for little gain | US-008 measures it before US-024. Below the 20% threshold, US-024 deduplicates only registry and git dependencies. Isolation and GC still meet the Goals. |
| Clone replacement causes rebuilds (A3 false) | Low | Every build recompiles | Each OS's spike (US-010, US-011, US-012) blocks that OS's clone story (US-020, US-021, US-022) |
| Hand-written Windows clone corrupts data | Low | Wrong bytes in an artifact | BLAKE3 of the clone verified before the rename; tests across cluster-boundary sizes |
| GC deletes a unit a build is about to use | Medium | A rebuild, never a wrong binary | Build-lock try-lock plus rename-aside re-check |
| `trim-paths` degrades debugging | Medium | Debugger cannot find sources | Shown in the `tarn init` preview; `--no-trim-paths` opt-out |
| A code-mode script hangs or exhausts memory | Medium | Agent blocked | 30 s and 256 MiB limits, from Pydantic's published setup |
| Prompt injection drives a script to delete | Low | Lost build time only | Read-only unless `--write`; GC never leaves the tarn root |

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --all --check` - formatting
- `cargo clippy --all-targets --no-deps -- -D warnings` - lints, including the project lint policy
- `cargo test --all-targets` - unit and integration tests

## Epics & User Stories

### EP-001: Correct, isolated builds

After this epic, every worktree builds in its own build directory through the tarn wrapper, and `tarn doctor` catches any configuration that shares one.

**Definition of Done:** On Windows, after `tarn init --yes`, the two-worktree reproduction from the Problem Statement prints each worktree's own output, and `tarn doctor` exits 0.

#### US-001: Project skeleton and exit codes
**Description:** As the tarn author, I want a Rust project with the lint policy and a command frame with stable exit codes so that every later story plugs into one CLI.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the repository, when `Cargo.toml` is read, then `[lints.clippy]` sets `panic`, `unimplemented` and `dbg_macro` to `deny`
- [x] Given the repository, when `clippy.toml` is read, then it allows unwrap, expect and panic in tests
- [x] Given `tarn --help`, when run, then it lists the subcommands and exits 0
- [x] Given an unknown flag, when tarn parses arguments, then it exits 2
- [x] Given a command that fails, when it exits, then the exit code is 1

#### US-002: Output contract
**Description:** As an agent, I want every command to share one output contract so that I read any result the same way.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given any command without `--json`, when it succeeds, then the first stdout line is a one-line verdict
- [x] Given a command that suggests a follow-up, when it prints text, then the last line starts with `next: `
- [x] Given a `next:` line that names a tarn command, when run as printed, then tarn accepts its arguments (reworded 2026-12-14: US-006 deliberately prints a shell deletion command after `next:`)
- [x] Given a list whose records share the same fields, when printed without `--json`, then it is printed in TOON
- [x] Given any command with `--json`, when it succeeds, then stdout is one JSON object containing `schema_version`, `command` and `ok: true`
- [x] Given any command with `--json`, when it fails, then stdout holds `ok: false` and an `error.code`
- [x] Given text output longer than 200 lines, when printed without `--all`, then only 200 lines are printed
- [x] Given truncated text output, when printed, then a `next:` line names the same command with `--all`

#### US-003: Tarn root and configuration
**Description:** As a developer, I want one tarn root and a small config file so that every tarn process agrees on paths and limits.

**Priority:** P0
**Dependencies:** Blocked by US-002

**Acceptance Criteria:**
- [x] Given no `TARN_ROOT`, when `tarn config get root` runs on Windows, then it prints `%LOCALAPPDATA%\tarn` expanded
- [x] Given `TARN_ROOT=/x`, when `tarn config get root` runs, then it prints `/x`
- [x] Given `tarn config set budget 80GiB`, when `tarn config get budget` runs, then it prints `80GiB`
- [x] Given `tarn config set budget banana`, when run, then it exits 1 with `error.code = "bad_value"`
- [x] Given no config file, when `tarn config get budget` runs, then it prints the A7 default computed for the tarn volume

#### US-004: Wrapper passthrough
**Description:** As a developer, I want tarn installed as `build.rustc-wrapper` to run rustc exactly as Cargo asked so that my builds behave identically.

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given tarn invoked with a rustc path as its first argument, when it runs, then that rustc receives the remaining arguments unchanged
- [x] Given rustc exits with code N, when the wrapper returns, then its exit code is N
- [x] Given rustc writes JSON diagnostics to stderr, when the wrapper runs, then Cargo receives them byte for byte
- [x] Given a tarn root that is not writable, when the wrapper runs, then the compilation exit code is unchanged
- [x] Given 200 runs of `rustc -vV` through the wrapper on Windows, when timed against direct runs and against a minimal passthrough wrapper built with the same flags, then tarn's p50 overhead is at most 1 ms above the minimal wrapper's (revised 2026-12-14 with the owner: the original 5 ms bound is below Windows process-creation cost; measured: minimal wrapper 6.10 ms, tarn 6.24 ms)

#### US-005: Doctor
**Description:** As a developer, I want `tarn doctor` to report every configuration problem with a severity so that I know what to fix.

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given `build.target-dir` set and no `build.build-dir`, when `tarn doctor` runs, then it reports the error `shared-build-dir`
- [x] Given `build.build-dir` set without `{workspace-path-hash}` (or `{workspace-root}`, which is per-worktree too), when `tarn doctor` runs, then it reports the error `shared-build-dir`
- [x] Given `CARGO_TARGET_DIR` in the environment and no build-dir, when `tarn doctor` runs, then it reports the error `shared-build-dir`
- [x] Given `build.build-dir` containing `{workspace-path-hash}`, when `tarn doctor` runs, then no `shared-build-dir` finding appears
- [x] Given cargo older than 1.100, when `tarn doctor` runs, then it reports the error `cargo-too-old` with the detected version
- [x] Given cargo not on PATH, when `tarn doctor` runs, then it reports the error `cargo-missing`
- [x] Given a tarn root on a volume without block cloning, when `tarn doctor` runs, then it reports the warning `dedup-off` naming the volume
- [x] Given at least one error finding, when `tarn doctor` exits, then the exit code is 1
- [x] Given only warning findings, when `tarn doctor` exits, then the exit code is 0

#### US-006: Init
**Description:** As a developer, I want `tarn init` to configure Cargo for per-worktree builds through tarn so that setup is one reviewed step.

**Priority:** P0
**Dependencies:** Blocked by US-004, US-005

**Acceptance Criteria:**
- [x] Given `tarn init --check`, when run, then it prints the TOML it would write
- [x] Given `tarn init --check`, when run, then no file changes
- [x] Given `tarn init --yes`, when run, then `build.rustc-wrapper` in `~/.cargo/config.toml` equals the tarn binary path
- [x] Given `tarn init --yes`, when run, then `build.build-dir` equals `<tarn root>/build/{workspace-path-hash}`
- [x] Given a config that sets `build.target-dir`, when `tarn init --yes` runs, then the key is removed
- [x] Given `tarn init --yes` changes a config file, when it finishes, then a backup of the original exists next to it
- [x] Given a removed `build.target-dir` that still exists on disk, when `tarn init --yes` finishes, then it prints the directory's size
- [x] Given a removed `build.target-dir` that still exists on disk, when `tarn init --yes` finishes, then a `next:` line names a deletion command
- [x] Given a removed `build.target-dir` that still exists on disk, when `tarn init --yes` finishes, then the directory still exists
- [x] Given no terminal and no `--yes`, when `tarn init` would change a file, then no file changes
- [x] Given no terminal and no `--yes`, when `tarn init` would change a file, then it exits 1
- [x] Given `tarn init --yes` run twice, when the second run ends, then the config file is byte-identical to the first result
- [x] Given an existing `build.rustc-wrapper` that is not tarn, when `tarn init --yes` runs, then no file changes
- [x] Given an existing `build.rustc-wrapper` that is not tarn, when `tarn init --yes` runs, then it exits 1 with a message naming that wrapper
- [x] Given the two-worktree reproduction after `tarn init --yes`, when each worktree is built and run, then each binary prints its own worktree's output

#### US-007: Size-reduction profile
**Description:** As a developer, I want `tarn init` to offer the Cargo profile settings that shrink build output so that less is written at all.

**Priority:** P1
**Dependencies:** Blocked by US-006, US-008

**Acceptance Criteria:**
- [x] Given cargo 1.101 or newer, when `tarn init --check` runs, then the preview includes `[profile.dev] trim-paths = "all"`
- [x] Given cargo 1.100, when `tarn init --check` runs, then the preview omits `trim-paths`
- [x] Given cargo 1.100, when `tarn init --check` runs, then the output states that `trim-paths` needs 1.101
- [x] Given US-008 marked A5 true, when `tarn init --check` runs, then the preview includes `[profile.dev] debug = "line-tables-only"`
- [x] Given US-008 marked A5 true, when `tarn init --check` runs, then the preview includes `[profile.dev.package."*"] debug = false`
- [x] Given US-008 marked A5 false, when `tarn init --check` runs, then the preview holds no `debug` key (not live: A5 is true; the false and no-verdict branches are unit-tested in `src/init.rs`)
- [x] Given `--no-trim-paths`, when `tarn init --yes` runs, then `trim-paths` is not written
- [x] Given `--keep-debuginfo`, when `tarn init --yes` runs, then neither debug setting is written
- [x] Given a `[profile.dev]` key the user already set, when `tarn init --yes` runs, then the user's value is unchanged
- [x] Given a `[profile.dev]` key the user already set, when `tarn init --yes` runs, then the output names that key as kept

---

### EP-002: Validation spikes

This epic tests the high-risk assumptions before any code depends on them. Each story ends in a report: an entry in this PRD's Changelog that holds the setup, the raw numbers, the exact toolchain version and a verdict. No report lives in a separate file (RULES.md R6.3). The fixture is the Paneflow workspace (`C:\dev\paneflow`, 30+ crates), so the numbers come from a real agent workload.

**Definition of Done:** the Changelog holds four reports, and each states a true or false verdict (the macOS report moved to EP-007 on 2026-12-14):
- A1 and A5 (US-008);
- A2 (US-009);
- A3 on Windows (US-010) and Linux (US-011).

#### US-008: Measure identical bytes and debuginfo savings
**Description:** As the tarn author, I want to measure how many build-dir bytes are identical across two worktrees so that dedup is built only if it pays.

**Priority:** P0
**Dependencies:** Blocked by US-006

**Acceptance Criteria:**
- [x] Given two Paneflow worktrees at one commit built with `trim-paths = "all"` into separate build-dirs, when compared, then the report gives the share of eligible bytes (files at least one cluster in size under `out/`) with identical BLAKE3 for registry and git dependencies (Changelog, US-008 A1 entry: 66.83%)
- [x] Given the same pair, when compared, then the report gives that share for workspace members (4.45%)
- [x] Given the same pair built without `trim-paths`, when compared, then the report gives both shares again (46.40% and 0.20%)
- [x] Given one worktree built with and without the debug settings named in A5, when compared, then the report gives both build-dir sizes (Changelog, 2026-12-14 A5 entry: 7.68 GB baseline, 4.12 GB with the A5 settings)
- [x] Given cargo 1.101 is not yet released, when the spike runs, then the report names the beta or nightly toolchain used (`nightly-2026-11-20`, cargo 1.102.0-nightly)
- [x] Given the workspace-member share is below 20%, when the verdict is written, then A1 is marked false (applied: 4.45%)
- [x] Given the debug settings shrink the build-dir by less than 20%, when the verdict is written, then A5 is marked false (applied: -46%, so A5 is marked true)

#### US-009: Prove dependency liveness from rustc arguments
**Description:** As the tarn author, I want to confirm that rustc arguments name every dependency unit directory so that GC can trust them as liveness evidence.

**Priority:** P0
**Dependencies:** Blocked by US-004

**Acceptance Criteria:**
- [x] Given Paneflow's main binary crate rebuilt through a logging wrapper, when logged, then the report lists the unit directories named in `-L dependency=` and `--extern` (Changelog, US-009 entry: 396 and 90, counted by kind rather than listed one by one)
- [x] Given the same build, when the build-dir is listed, then the report lists the units in the binary's dependency closure from `cargo tree` (661 units, by kind)
- [x] Given both lists, when compared, then the report states how many closure units are missing from the arguments (206 by package name; 149 on the exact unit graph)
- [x] Given at least one missing unit, when the verdict is written, then A2 is marked false (applied)
- [x] Given A2 marked false, when the report ends, then it names atime arming as the fallback
- [x] Given `cargo check` and `cargo build` in the same worktree, when both are logged, then the report states whether their unit sets overlap (they share 42 units, none compiled by both)

#### US-010: Prove clone replacement on Windows
**Description:** As the tarn author, I want to prove on a Windows Dev Drive that same-bytes clones keep Cargo fresh and save real space so that EP-005 rests on fact.

**Priority:** P0
**Dependencies:** Blocked by US-004

**Acceptance Criteria:**
- [x] Given a Paneflow build on a Dev Drive whose `.rlib` and `.rmeta` files were replaced by clones with preserved mtime and permissions, when `cargo build -v` runs again, then every unit prints `Fresh` (Changelog, US-010 entry: 466 of 466)
- [x] Given clones whose mtime was not preserved, when `cargo build -v` runs, then the report lists which units rebuilt (275)
- [x] Given a 1 GiB file cloned 10 times, when free space is read before and after, then the report gives the drop (49,152 bytes)
- [x] Given a file smaller than one cluster, when cloning is attempted, then the report records the returned error code (50, `ERROR_NOT_SUPPORTED`, for a range not rounded to the cluster; success for a range rounded up to it)
- [x] Given a unit that rebuilds after clones with preserved mtime, when the verdict is written, then A3 is marked false for Windows (no unit rebuilt, so A3 is marked true for Windows)
- [x] Given the 10 clones, when the free-space drop differs from the size counted once per distinct content by more than 5 percentage points, then A3 is marked false for Windows (applied: the drop matches, so A3 stays true)

#### US-011: Prove clone replacement on Linux
**Description:** As the tarn author, I want the same proof on btrfs or XFS so that dedup behaves the same on Linux.

**Priority:** P1
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given the US-010 replacement procedure on btrfs or XFS, when `cargo build -v` runs again, then every unit prints `Fresh` (Changelog, US-011 entry: 569 of 569 on btrfs; the procedure is written out there)
- [x] Given a 1 GiB file cloned 10 times, when free space is read before and after, then the report gives the drop (0 bytes)
- [x] Given a unit that rebuilds, when the verdict is written, then A3 is marked false for Linux (no unit rebuilt, so A3 is marked true for Linux)

---

### EP-003: Evidence and visibility

After this epic, every compilation is recorded, and an agent can see where disk space goes through a self-describing API.

**Definition of Done:** After building two Paneflow worktrees, `tarn api call units.list --json` returns the units of both build-dirs with a non-null `last_referenced`, and every method in `tarn api list` has a describe document containing all five keys listed in US-013.

#### US-013: API catalog
**Description:** As an agent, I want each operation exposed as a described method so that I call it correctly the first time.

**Priority:** P0
**Dependencies:** Blocked by US-002

**Acceptance Criteria:**
- [x] Given `tarn api list`, when run, then it lists `status`, `config.get`, `config.set`, `worktrees.list`, `units.list`, `explain.path`, `doctor.run`, `gc.plan` and `gc.apply`, each with a one-line description (`tests/api.rs`, `list_names_every_method_with_a_one_line_description`)
- [x] Given a method not yet implemented by a later story, when `tarn api call` invokes it, then it exits 1 with `error.code = "not_implemented"` (`gc.plan` and `gc.apply`, until EP-004). Since EP-004 every method is implemented; the handler path stays for later methods, and `every_method_is_implemented_once_gc_lands` replaced the test
- [x] Given `tarn api describe <method> --json`, when run, then the output holds `input_schema`, `output_schema`, `request_example`, `response_example` and `errors` (every method; a unit test also validates each example against its schema)
- [x] Given `tarn api describe` for an unknown method, when run, then it exits 1 with `error.code = "not_found"`
- [x] Given `tarn api call` with arguments that violate the input schema, when run, then it exits 1 with `error.code = "bad_request"` naming the field (in the message and in `field`)
- [x] Given `config.set` called twice with the same `idempotency_key` within 10 minutes and different values, when `config.get` runs, then it returns the first call's value

#### US-014: Record compilations
**Description:** As the tarn author, I want every compilation recorded with its worktree and referenced units so that GC acts on evidence.

**Priority:** P0
**Dependencies:** Blocked by US-009, US-013

**Acceptance Criteria:**
- [x] Given a compilation of a workspace member in a managed build-dir, when it finishes, then `tarn api call worktrees.list --json` maps that build-dir to the workspace root found by the walk-up rule
- [x] Given a compilation of a registry dependency, when it finishes, then no new workspace root is recorded for its build-dir
- [x] Given a compilation, when it finishes, then `tarn api call units.list --json` shows its own unit with `last_referenced` within the last minute
- [x] Given a compilation, when it finishes, then every unit directory named in its rustc arguments shows `last_referenced` within the last minute (`-L` of every kind and `--extern`, also read from Cargo's `@argfile`)
- [x] Given twice the logical CPU count of concurrent wrapper processes, when they finish, then `tarn api call units.list --json` contains every unit they compiled
- [x] Given a compilation whose build-dir is outside the tarn root, when it finishes, then no unit is recorded for it
- [x] Given US-009 marked A2 false, when units are recorded, then `last_referenced` also follows the atime-arming fallback (EP-002 review, 2026-12-14: reads do not move access times on a ReFS Dev Drive, so this fallback is inert there; open decision in the Changelog). Proven on NTFS `C:` (`a_unit_never_named_in_arguments_follows_atime_arming`); on ReFS such a unit keeps only its fingerprint write time as evidence, and the choice of another source is still the owner's

#### US-015: Status and explain
**Description:** As an agent, I want to see where disk space goes and why something is kept so that I can act without guessing.

**Priority:** P0
**Dependencies:** Blocked by US-014

**Acceptance Criteria:**
- [x] Given `tarn status`, when run, then the first line states the budget, the accounted bytes and their percentage of the budget
- [x] Given `tarn status`, when worktrees exist, then they are listed in TOON with workspace root, accounted bytes, last compilation and state (`active`, `idle`, `orphaned`)
- [x] Given `tarn status --json`, when run, then it includes `errors_total` and `last_maintenance`
- [x] Given `tarn explain <path>` on a file inside a managed build-dir, when run, then it prints the worktree, the unit, its `last_referenced`, and the rule that keeps it or would delete it
- [x] Given `tarn explain` on a path outside the tarn root, when run, then it exits 1 with `error.code = "not_managed"`

---

### EP-004: Evidence-based garbage collection

After this epic, accounted bytes stay within the budget without manual cleanup, on any filesystem.

**Definition of Done:** A scripted run creates, builds and deletes 20 worktrees of Paneflow, with the budget set to half of their total accounted bytes. During that run, accounted bytes never exceed 110% of the budget, and every build exits 0.

#### US-016: Collect orphaned worktrees
**Description:** As a developer, I want a deleted worktree's build-dir reclaimed soon after so that agent churn leaves nothing behind.

**Priority:** P0
**Dependencies:** Blocked by US-015

**Acceptance Criteria:**
- [x] Given a recorded workspace root that no longer exists and no compilation in its build-dir for 10 minutes, when `tarn gc --yes` runs, then that build-dir no longer exists (`tests/gc.rs`, `an_orphaned_build_dir_past_the_grace_is_deleted`)
- [x] Given a missing workspace root with a compilation in the last 10 minutes, when `tarn gc --yes` runs, then the build-dir still exists (`an_orphan_compiled_within_the_grace_is_kept_and_listed_as_grace`)
- [x] Given a missing workspace root with a compilation in the last 10 minutes, when `tarn gc --yes` runs, then the output lists the build-dir as `grace` (text: a `kept` TOON row ending in `,grace`; JSON: `grace`)
- [x] Given a build-dir whose `.cargo-build-lock` is held, when `tarn gc --yes` runs, then the build-dir still exists (`a_build_dir_whose_lock_is_held_is_kept_and_listed_as_busy`; the lock is taken with `File::lock`, which uses the same `LockFileEx` and `flock` calls as Cargo)
- [x] Given a build-dir whose `.cargo-build-lock` is held, when `tarn gc --yes` runs, then the output lists it as `busy`
- [x] Given `tarn gc` without `--yes`, when run, then it prints each planned deletion with its reclaimable bytes (`gc_without_yes_previews_each_deletion_with_its_bytes_and_deletes_nothing`)
- [x] Given `tarn gc` without `--yes`, when run, then nothing is deleted

#### US-017: Collect stale units and incremental directories
**Description:** As a developer, I want unit and incremental directories that no build references reclaimed so that live worktrees stop growing.

**Priority:** P0
**Dependencies:** Blocked by US-015

**Acceptance Criteria:**
- [x] Given a unit directory whose `last_referenced` is older than 7 days, when `tarn gc --yes` runs, then the directory no longer exists (`a_unit_unreferenced_for_seven_days_is_deleted_and_a_recent_one_kept`)
- [x] Given an incremental directory whose crate unit has not been referenced for 7 days, when `tarn gc --yes` runs, then it no longer exists (`an_incremental_dir_untouched_for_seven_days_is_deleted`). Reworded evidence, see the EP-004 Changelog entry: an incremental directory carries no unit hash, so its evidence is its own last write (the directory and its session directories), which rustc makes on every compilation of that crate
- [x] Given `TARN_GC_PAUSE_MS=5000` makes GC pause between the rename and the delete, when a cargo build takes the lock during the pause, then the directory is back under its original name after GC ends (`a_directory_renamed_aside_comes_back_when_a_build_takes_the_lock_during_the_pause`; the test takes `.cargo-build-lock` itself during the pause, with the lock call Cargo uses, so the timing is deterministic)
- [x] Given a symlink or junction inside a build-dir, when GC runs, then no file outside the tarn root is deleted (`links_inside_a_build_dir_never_lead_gc_outside_the_tarn_root`: NTFS junctions in a stale unit, as a unit directory, and in an orphaned build-dir; `a_link_midway_down_a_build_dir_never_leads_gc_outside_the_tarn_root`: a junction at `debug/incremental`; `a_recorded_path_that_climbs_out_of_the_tarn_root_is_never_deleted`: a `-L dependency=` path holding `..`, both added in the EP-004 review)
- [x] Given a deleted unit, when its worktree is built again, then the build exits 0 (`a_worktree_builds_again_after_gc_deleted_its_units`, real cargo 1.100.1: the app units are evicted, then `cargo run` prints the right value)

#### US-018: Enforce the budget
**Description:** As a developer, I want tarn to evict when over budget so that disk use stays bounded.

**Priority:** P0
**Dependencies:** Blocked by US-016, US-017

**Acceptance Criteria:**
- [x] Given accounted bytes above the budget, when `tarn gc --yes` runs, then it evicts units until accounted bytes are at or below 90% of the budget (`over_budget_evicts_the_least_recently_referenced_units_down_to_ninety_percent`; `an_aside_left_outside_every_build_dir_does_not_count_toward_the_budget`, added in the EP-004 review)
- [x] Given candidates in idle and active worktrees, when evicting, then every unit of an idle worktree goes before any unit of an active worktree (`every_unit_of_an_idle_worktree_goes_before_any_unit_of_an_active_one`)
- [x] Given two candidates with equal `last_referenced`, when ranked, then the one that frees more unshared bytes goes first (`equal_last_references_evict_the_unit_that_frees_more_bytes_first`; without dedup every byte of a unit is unshared, EP-005 refines it)
- [x] Given a unit referenced by the latest compilation of an active worktree, when evicting, then it is never chosen (`units_of_the_latest_compilation_of_an_active_worktree_are_never_evicted`)
- [x] Given all candidates busy, when `tarn gc --yes --json` ends over budget, then it exits 1 with `error.code = "over_budget"` (`all_candidates_busy_ends_over_budget_with_the_shortfall`)
- [x] Given all candidates busy, when `tarn gc --yes --json` ends over budget, then the output includes the shortfall in bytes (`shortfall_bytes`)

#### US-019: Opportunistic maintenance
**Description:** As a developer, I want maintenance to run by itself during builds so that I never schedule anything.

**Priority:** P0
**Dependencies:** Blocked by US-018

**Acceptance Criteria:**
- [x] Given the last maintenance ended more than 10 minutes ago, when a wrapper invocation finishes, then one detached `tarn gc --auto` starts (`tests/maintenance.rs`, `a_wrapper_finishing_after_the_interval_starts_one_detached_gc`; `a_fresh_stamp_starts_no_run`)
- [x] Given a detached run is started, when the wrapper returns, then its exit code does not wait for that run (`the_wrapper_exits_without_waiting_for_the_detached_run`)
- [x] Given a maintenance run in progress, when another wrapper finishes, then no second run starts (`no_second_run_starts_while_one_is_in_progress`: a real `tarn gc --auto` paused mid-run, then a held GC lock)
- [x] Given a detached run on Windows, when the cargo process that triggered it exits, then the run continues to completion (`a_detached_run_outlives_the_cargo_process_that_triggered_it`, real cargo 1.100.1: cargo returns before the 15 s pause ends, and the run then deletes the orphan)
- [x] Given a detached run on Windows, when it starts, then no console window appears (`maintenance::tests::detached_runs_have_no_console_window`: the detached child reports `GetConsoleWindow() == NULL`)
- [x] Given a failed `tarn gc --auto`, when `tarn status` runs, then it shows the failure time and error code (`a_failed_auto_run_shows_its_time_and_code_in_status`)

---

### EP-005: Content-addressed deduplication

After this epic, identical output bytes across worktrees occupy disk once on copy-on-write volumes.

**Definition of Done:**
- On a Dev Drive, after two Paneflow worktrees at one commit are built, accounted bytes in `tarn status --json` match the volume's free-space drop within 5 percentage points.
- In the same setup, the saving (sum of both build-dirs' logical sizes minus accounted bytes) equals, within 5%, the bytes of eligible files with identical BLAKE3 across the two build-dirs, counted with the US-008 method on the same pair. "Eligible" covers registry and git dependencies, plus workspace members when A1 is true.
- Every criterion of US-021 passes on Linux (US-022, for macOS, moved to EP-007 on 2026-12-14).

#### US-020: Clone primitive on Windows
**Description:** As the tarn author, I want a Windows clone function behind `tarn __internal clone` so that the rest of tarn never handles block-clone details.

**Priority:** P0
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [ ] Given a 1 GiB file on a Dev Drive, when `tarn __internal clone` copies it 10 times, then free space drops by less than 1% of 10 GiB
- [ ] Given files of cluster, cluster+1 and 4 GiB+1 bytes, when `tarn __internal clone` copies each, then each destination's BLAKE3 equals its source's
- [ ] Given a 0-byte or a cluster−1-byte file, when `tarn __internal clone` runs, then it exits 1 with `error.code = "unsupported"`
- [ ] Given a 0-byte or a cluster−1-byte file, when `tarn __internal clone` runs, then no destination file exists
- [ ] Given an NTFS volume, when `tarn __internal clone` runs, then it exits 1 with `error.code = "unsupported"`
- [ ] Given an NTFS volume, when `tarn __internal clone` runs, then the source's hardlink count is still 1

#### US-021: Clone primitive on Linux
**Description:** As the tarn author, I want the clone function on btrfs and XFS so that dedup works on Linux.

**Priority:** P1
**Dependencies:** Blocked by US-011, US-020

**Acceptance Criteria:**
- [ ] Given a 1 GiB file on btrfs or XFS, when `tarn __internal clone` copies it 10 times, then free space drops by less than 1% of 10 GiB
- [ ] Given an ext4 volume, when `tarn __internal clone` runs, then it exits 1 with `error.code = "unsupported"`
- [ ] Given an ext4 volume, when `tarn __internal clone` runs, then the source's hardlink count is still 1

#### US-023: Store
**Description:** As the tarn author, I want a content-addressed store so that each unique output is kept once.

**Priority:** P0
**Dependencies:** Blocked by US-014, US-018, US-020

**Acceptance Criteria:**
- [ ] Given a file, when `tarn __internal store-put FILE` runs, then an object exists at `<tarn root>/store/objects/<hash[0..2]>/<hash>`
- [ ] Given two concurrent `store-put` runs on files with the same bytes, when both finish, then exactly one object exists for that hash
- [ ] Given an object whose bytes no longer match its name, when `tarn doctor` runs, then it reports the error `quarantined-object`
- [ ] Given a quarantined object, when a compilation produces matching bytes, then `tarn explain` on that output names no store object
- [ ] Given an object that no recorded file references, when `tarn gc --yes` runs, then the object no longer exists

#### US-024: Deduplicate outputs after each compilation
**Description:** As a developer, I want the wrapper to swap each fresh output for a clone of the stored object so that identical bytes share blocks.

**Priority:** P0
**Dependencies:** Blocked by US-008, US-023

**Acceptance Criteria:**
- [ ] Given rustc exits 0, when the wrapper finishes, then `tarn explain` on each eligible output of the unit names its store object
- [ ] Given a replaced file, when its metadata is read, then its mtime equals the original's
- [ ] Given a replaced file, when its metadata is read, then its permissions equal the original's
- [ ] Given a replaced file, when hashed, then its BLAKE3 equals the original's
- [ ] Given rustc exits non-zero, when the wrapper returns, then `tarn explain` on that unit's outputs names no store object
- [ ] Given an output held open by another process, when the wrapper finishes, then that output is byte-identical to what rustc wrote
- [ ] Given an output held open by another process, when the wrapper finishes, then its exit code equals rustc's
- [ ] Given US-008 marked A1 false, when a workspace member compiles, then `tarn explain` on its outputs names no store object

#### US-025: Accounted bytes with dedup
**Description:** As a developer, I want `tarn status` to count shared objects once so that the budget reflects real disk use.

**Priority:** P0
**Dependencies:** Blocked by US-024

**Acceptance Criteria:**
- [ ] Given two worktrees whose outputs share store objects, when `tarn status --json` runs, then each shared object's size counts once in accounted bytes
- [ ] Given an output whose replacement failed, when `tarn status --json` runs, then it counts at full size

#### US-026: Track Cargo's shared storage
**Description:** As the tarn author, I want to know when Cargo's `storage/v1` stabilizes so that tarn can hand dependency dedup over to Cargo.

**Priority:** P2
**Dependencies:** Blocked by US-005

**Acceptance Criteria:**
- [ ] Given the installed cargo, when `tarn doctor` runs, then it reports whether `-Zshared-object-storage` is accepted on this toolchain
- [ ] Given a stable cargo that accepts shared object storage without `-Z`, when `tarn doctor` runs, then it reports the warning `cargo-dedup-available`
- [ ] Given the probe cargo command fails to start, when `tarn doctor` runs, then it reports `cargo-missing`

---

### EP-006: Code mode and agent integration

After this epic, an agent can script any read-only question in one call, and agents learn tarn from the installed binary.

**Definition of Done:**
- The three scripts in `examples/` run through `tarn do` and exit 0.
- `tsc --noEmit` passes on the `tarn api types` output together with those scripts.
- `tarn __internal skill` exits 0 after `tarn skill setup --yes`.

#### US-027: `tarn do` on QuickJS
**Description:** As an agent, I want to run a JavaScript snippet against the tarn API so that loops and filters happen in code, not in my context.

**Priority:** P1
**Dependencies:** Blocked by US-015, US-018

**Acceptance Criteria:**
- [ ] Given `tarn do -e 'return tarn.worktrees.list()'`, when run, then the return value is printed as JSON
- [ ] Given `tarn do -` with a script on stdin, when run, then the script executes
- [ ] Given a script that calls `tarn.gc.apply` without `--write`, when run, then the call throws with `code = "read_only"`
- [ ] Given a script that calls `tarn.gc.apply` without `--write`, when it ends, then every build-dir that existed before still exists
- [ ] Given a script running longer than 30 seconds, when the limit passes, then tarn exits 1 with `error.code = "timeout"`
- [ ] Given a script allocating more than 256 MiB, when the limit is hit, then tarn exits 1 with `error.code = "out_of_memory"`
- [ ] Given a script, when it inspects its globals, then none gives file, network or process access
- [ ] Given a tarn method that fails, when called from a script, then the thrown error carries the method's `error.code`
- [ ] Given the repository, when `examples/` is listed, then it holds `reclaimable.js`, `largest-units.js` and `explain-largest.js`

#### US-028: Generated TypeScript declarations
**Description:** As an agent, I want TypeScript declarations for the API, return types included, so that I write correct scripts.

**Priority:** P1
**Dependencies:** Blocked by US-027

**Acceptance Criteria:**
- [ ] Given `tarn api types`, when run, then it prints a `.d.ts` declaring every catalog method with argument and return types
- [ ] Given that output and the `examples/` scripts, when checked with `tsc --noEmit`, then no error is reported
- [ ] Given a catalog method without an output schema, when `tarn api types` runs, then it exits 1 naming that method

#### US-029: Skill stub
**Description:** As a developer, I want `tarn skill setup` to install a skill that defers to the binary so that agents never read a stale guide.

**Priority:** P1
**Dependencies:** Blocked by US-028

**Acceptance Criteria:**
- [ ] Given `tarn skill setup --yes`, when run, then `tarn/SKILL.md` is written into each existing directory among `~/.claude/skills` (or `$CLAUDE_CONFIG_DIR/skills`), `~/.codex/skills` (or `$CODEX_HOME/skills`) and `~/.agents/skills`
- [ ] Given the installed `SKILL.md`, when read, then its body tells the agent to run `tarn __internal skill`
- [ ] Given `tarn __internal skill`, when run, then every tarn command it names exists in `tarn --help`
- [ ] Given a `tarn` skill that tarn did not install, when `tarn skill setup --yes` runs, then that skill's files are unchanged
- [ ] Given a `tarn` skill that tarn did not install, when `tarn skill setup --yes` runs, then the output reports it as a conflict
- [ ] Given `tarn skill remove --yes`, when run, then only files tarn installed are removed

---

### EP-007: macOS support

Every macOS-specific story, gathered at the end of the plan on 2026-12-14 at the owner's request: no Mac is available to the primary workflow, so macOS waits until Windows and Linux are done.

**Definition of Done:**
- The Changelog holds the A3 report for macOS (US-012), with a true or false verdict.
- Every criterion of US-022 passes on macOS.

#### US-012: Prove clone replacement on macOS
**Description:** As the tarn author, I want the same proof on APFS so that dedup behaves the same on macOS.

**Priority:** P1
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [ ] Given the US-010 replacement procedure on APFS, when `cargo build -v` runs again, then every unit prints `Fresh`
- [ ] Given a 1 GiB file cloned 10 times, when free space is read before and after, then the report gives the drop
- [ ] Given a unit that rebuilds, when the verdict is written, then A3 is marked false for macOS

#### US-022: Clone primitive on macOS
**Description:** As the tarn author, I want the clone function on APFS so that dedup works on macOS.

**Priority:** P1
**Dependencies:** Blocked by US-012, US-020

**Acceptance Criteria:**
- [ ] Given a 1 GiB file on APFS, when `tarn __internal clone` copies it 10 times, then free space drops by less than 1% of 10 GiB
- [ ] Given an HFS+ volume, when `tarn __internal clone` runs, then it exits 1 with `error.code = "unsupported"`

## Files NOT to Modify

- `~/.cargo/config.toml`, except through `tarn init --yes`: it is the user's configuration. The only edits allowed are the keys in US-006 and US-007, always preceded by a backup file written next to it.
- Files inside a managed build-dir, except under the rules of US-016, US-017, US-018 and US-024:
  - replacing an output with a same-bytes clone that keeps mtime and permissions;
  - deleting a whole build-dir, unit directory or incremental directory.
- Any path outside the tarn root, except:
  - `~/.cargo/config.toml` and its backup;
  - the `tarn` skill directories that `tarn skill setup` creates.

## Open Questions

- Should the worktrees themselves move to the Dev Drive? Cargo uplifts final artifacts from build-dir to target-dir by hardlink only on the same volume, so with worktrees on `C:` each `.exe` and `.pdb` is copied. The answer depends on the owner's workflow. It changes the gain, not the design.

## Changelog

- 2026-12-14: Initial PRD.
  - kache, rustc and Cargo sources were read locally and spot-checked.
  - The agent-interface and language research was verified against primary sources.
  - Rex was analyzed from its binary's strings, the output of `rex api`, and its public docs. No decompiler was available, so Rex internals beyond those sources are unverified.
- 2026-12-14: Revised after the rubric review:
  - defined tarn root, accounted bytes, budget and idle worktree;
  - moved deduplication after GC so that the disk goal does not depend on it;
  - split the multi-OS stories;
  - added Windows job-object breakaway (`cargo/src/util/job.rs:63-105`);
  - listed every default as an assumption.
- 2026-12-14: Second revision after the rubric recheck:
  - added the API method list and the `__internal` entry points;
  - split the Linux and macOS stories;
  - fixed the walk-up rule for registry dependencies;
  - added the A5 threshold;
  - renumbered the stories to US-001..US-029.
- 2026-12-14: Third revision: US-007 now follows the A5 verdict from US-008; US-027 waits for `gc.apply` (US-018); clone spikes gate clone stories per OS. Status set to READY.
[/PRD]
- 2026-12-14: EP-001 implemented (US-001 to US-006 in review, US-007 blocked on US-008):
  - US-004: the 5 ms p50 overhead bound was replaced, with the owner's approval, by "at most 1 ms above a minimal passthrough wrapper measured in the same run". Measured on the primary machine: an empty executable starts in about 4 ms, a five-line passthrough wrapper adds 5.7-5.8 ms, and tarn matches it (6.24 ms against 6.10 ms). A7 updated. The C runtime is linked statically on Windows (`.cargo/config.toml`), which cut about 1 ms.
  - US-002: the "`next:` runs as printed" criterion now covers `next:` lines naming a tarn command, because US-006 prints a shell deletion command there.
  - US-005: a `build.build-dir` holding `{workspace-root}` is per-worktree too, so it is not reported as `shared-build-dir` (it gets `unmanaged-build-dir` instead).
  - US-003: `tarn init --root PATH` needs no extra state file: the root is read back from the `build.build-dir` that init writes into the global Cargo config. Precedence: `TARN_ROOT`, that value, then the platform default. `tarn init --yes` also persists the A7 default budget.
  - US-006: added a guard found while previewing on the primary machine: `tarn init --yes` refuses (`binary_in_target_dir`) when the running tarn binary lives inside the `build.target-dir` it removes, because deleting that directory would break every build. Install tarn elsewhere first (`cargo install --path .`).
  - US-007: trim-paths gating, `--no-trim-paths`, `--keep-debuginfo` and kept user keys are implemented and tested. The three A5-dependent criteria stay open until US-008 sets `A5_DEBUGINFO_VERDICT` in `src/init.rs`.
  - Doctor findings beyond the PRD list: `wrapper-missing`, `foreign-wrapper` (warnings), `cargo-config-invalid` (error), `cargo-version-unknown` (warning).
- 2026-12-14: A5 measured ahead of the rest of US-008, with the owner's approval, to unblock US-007:
  - Verdict A5 true: Paneflow's debug build-dir went from 7.68 GB to 4.12 GB (-46%) and its target-dir from 0.94 GB to 0.38 GB (-60%), cargo 1.100.0, one cold build per variant. `tarn init` now writes both debug settings, with the trade-off named in its preview.
  - Setup: Paneflow at commit `f5c81cb706f6eb31a7b58963dc3ecef8f216c9df`, extracted with `git archive` (its untracked prebuilt native libraries copied in, as its build scripts require); `cargo 1.100.0 (3acc79c0c 2026-11-05)`, pinned by Paneflow's `rust-toolchain.toml`; Windows 11, x86_64-pc-windows-msvc, NTFS, 16 logical CPUs. Each variant ran `cargo build --locked --offline` from a cold build-dir, with its own `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR`. The A5 variant added `--config 'profile.dev.debug="line-tables-only"'` and `--config 'profile.dev.package."*".debug=false'`. Neither Paneflow nor `~/.cargo/config.toml` was modified. Sizes are `du -sb` apparent sizes.
  - Raw numbers:

    | Measure | Baseline (bytes) | A5 (bytes) | Change |
    |---|---:|---:|---:|
    | build-dir total | 7,678,558,941 | 4,123,525,092 | -46.3% |
    | build-dir `debug/build` | 4,537,695,864 | 2,480,623,235 | -45.3% |
    | build-dir `debug/incremental` | 2,962,960,619 | 1,465,001,115 | -50.6% |
    | target-dir total | 942,059,947 | 375,159,187 | -60.2% |
    | build time (s) | 139 | 112 | -19.4% |

  - Limits: one cold build per variant. Incremental directories grow with repeated builds, so the long-run saving may differ; the share should hold because debuginfo dominates both the `build` and `incremental` trees.
  - US-008 stays in progress: the A1 criteria (identical bytes with and without `trim-paths`) need a cargo 1.101 beta or nightly.
  - Definition corrected: `{workspace-path-hash}` expands to two directory levels, so a managed build-dir sits two levels under `<tarn root>/build/`. Found through an intermittent test failure (two worktrees sharing the first level, about 1 in 256). EP-003 and EP-004 must walk two levels.
  - EP-001 moved to IN_REVIEW.
- 2026-12-14: EP-001 reviewed and certified DONE (US-001 to US-007):
  - Fixed (US-005): `tarn doctor` reported "ok" when `build.rustc-wrapper` named a file that no longer exists, although every cargo build then fails to start (reproduced with cargo 1.100.1). It now reports the error `wrapper-not-found`, resolving the value as Cargo does (paths relative to the config file, bare names on `PATH`).
  - Fixed (US-006): `tarn init --yes` wrote the config while `RUSTC_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` named another wrapper, which overrides the file, so tarn would never run. It now refuses with `foreign_wrapper`, naming the variable, like a foreign wrapper in the file.
  - Fixed (US-006): a symlinked `~/.cargo/config.toml` (dotfile managers) was replaced by a regular file. Init now writes through the link; the backup still sits next to the link.
  - Added (US-006): `tarn init` warns when the running tarn binary sits in Cargo build output (a `.cargo-lock` beside it), since `cargo clean` would delete it and break every build. `wrapper-not-found` catches the aftermath.
  - US-007 is certified although US-008 is still in progress: it depends only on the A5 verdict, which US-008 already recorded.
- 2026-12-14: Security fix (US-002): text output and error messages could carry raw control characters (ESC, BEL) from untrusted values, such as a repository's `.cargo/config.toml` shown by `tarn doctor`, and so inject terminal sequences. Text output now replaces every control character except newline and tab with U+FFFD; TOON quoting does the same, because TOON defines no other escape. `--json` keeps exact values, escaped by the JSON encoder.
- 2026-12-14: RULES.md R6.3 allows no documentation file besides this PRD and its tracker:
  - EP-002 reports are now Changelog entries instead of files under `docs/spikes/`; the Definition of Done and US-008's A5 criterion are reworded accordingly.
  - The A5 report (`docs/spikes/us-008-a5.md`) and its measurement script were folded into the A5 entry above, then deleted.
- 2026-12-14: EP-002 restructured at the owner's request: every macOS story (US-012, US-022) moved to a new final epic, EP-007. The EP-002 and EP-005 Definitions of Done no longer name macOS.
- 2026-12-14: US-008 A1 report. Verdict **A1 false**: 4.45% of workspace-member eligible bytes are identical across two worktrees with `trim-paths = "all"`, under the 20% threshold. Registry and git dependencies reach 66.83%.
  - Setup: Paneflow at `f5c81cb706f6eb31a7b58963dc3ecef8f216c9df` (the A5 commit), extracted twice with `git archive` into two directories with different paths, its untracked prebuilt native libraries copied into each. Toolchain `nightly-2026-11-20` (`cargo 1.102.0-nightly (f93c676e3 2026-11-15)`, `rustc 1.102.0-nightly (6905905bb 2026-11-19)`), because cargo 1.101 is not released; `profile.dev.trim-paths` is accepted there without a `-Z` flag. Windows 11, x86_64-pc-windows-msvc, NTFS with 4096-byte clusters, 16 logical CPUs. Each build ran `cargo build --locked --offline` from a cold build-dir, with its own `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR`, and with the profile `tarn init` writes: `debug = "line-tables-only"`, `package."*".debug = false`, plus `trim-paths = "all"` for the first pair. Build times: 103 s and 111 s with `trim-paths`, 119 s and 109 s without.
  - Method: eligible files are those of at least 4096 bytes with an `out` path component; a file is a member's when its `build/<package>` directory names a workspace package. Each file of the first build-dir is hashed with BLAKE3 and compared with the file at the same relative path in the second. Matching by content anywhere in the second build-dir gave exactly the same bytes in every case.
  - Raw numbers:

    | Pair | Class | Eligible bytes | Identical bytes | Share |
    |---|---|---:|---:|---:|
    | `trim-paths` | dependencies | 1,285,921,265 | 859,337,075 | 66.83% |
    | `trim-paths` | members | 671,785,333 | 29,869,637 | 4.45% |
    | no `trim-paths` | dependencies | 1,286,765,614 | 597,115,541 | 46.40% |
    | no `trim-paths` | members | 672,960,721 | 1,346,384 | 0.20% |
    | `trim-paths`, members rebuilt with `incremental = false` | members | 630,317,227 | 231,933,722 | 36.80% |

    | Pair | Class | `.rlib` identical | `.rmeta` identical | other files identical |
    |---|---|---:|---:|---:|
    | `trim-paths` | dependencies | 92.3% of 437,650,366 | 97.2% of 468,171,599 | 0.1% of 380,099,300 |
    | `trim-paths` | members | 0.0% of 218,253,066 | 92.6% of 30,812,970 | 0.3% of 422,719,297 |
    | no `trim-paths` | dependencies | 52.6% of 437,750,622 | 78.2% of 468,757,036 | 0.1% of 380,257,956 |
    | no `trim-paths` | members | 0.0% of 218,915,478 | 0.0% of 30,865,054 | 0.3% of 423,180,189 |
    | `trim-paths`, `incremental = false` | members | 97.6% of 207,030,302 | 97.4% of 29,309,892 | 0.3% of 393,977,033 |

  - Cause of the member gap: a member `.rlib` differs only in its archive's object names, which carry the incremental session suffix (`paneflow_minisign-6b158a6b7271ab71.0or2xbbf4jk9ngigwayxhfh2y.16w208b.rcgu.o` in one worktree, `.1tuf495.rcgu.o` in the other); the object bytes match. With `incremental = false` (27 units recompile under new unit hashes: 26 workspace members and the vendored path dependency `portable-pty`), 97.6% of member `.rlib` bytes become identical. The rest of the member bytes are `.pdb` and `.exe` files, which almost never match (0.3%). Dependency files that differ are build-script executables and their `.pdb`, `.dll`, `.o`, `.a` and `.lib` files from C code, which `trim-paths` does not remap.
  - Consequence, per the Risks table: US-024 deduplicates only registry and git dependencies. Turning incremental compilation off for members would lift their share to 36.8%, at the cost of slower member rebuilds; that is a product decision for the owner, not taken here.
- 2026-12-14: US-009 report. Verdict **A2 false**: the rustc arguments of a rebuilt crate name every library unit it links, but not the build-script units of its dependencies nor the host-only dependencies of its proc-macros. Fallback for those units: kache's atime arming (`kache/src/unit_prune.rs:1-47`).
  - Setup: Paneflow at `f5c81cb`, extracted with `git archive` as for US-008; `cargo 1.100.0 (3acc79c0c 2026-11-05)` pinned by Paneflow; default dev profile; own build-dir and target-dir. A logging `RUSTC_WRAPPER` recorded every rustc call: a cold `cargo build` (667 calls, 605 units), then `src-app/src/main.rs` touched and `cargo build -v` (1 call: the `paneflow` binary of `paneflow-app`), then `cargo check` (504 calls). `cargo tree -p paneflow-app -e normal` gives the closure: 445 packages.
  - Finding for US-014: on Windows, Cargo 1.100 passes long argument lists through a response file (`@C:\Users\...\Temp\cargo-argfile.XXXX`, one argument per line), deleted when the build ends. The binary's whole argument list arrived that way. A recorder that reads only `argv` sees no dependency at all; it must read the response file while rustc runs.
  - Arguments of the binary: `-L dependency=` names 396 unit directories, `--extern` 90, `-L native=` 21 (build-script `out` directories with native libraries); no named unit lies outside the closure.
  - Closure units in the build-dir (units created by the build, before `cargo check` ran), matched by package name: 661 = 468 library, 28 proc-macro, 84 build-script compile, 73 build-script run, 8 binary. Missing from the arguments: 206 = 60 library, 2 proc-macro, 84 build-script compile, 52 build-script run, 8 binary. Name matching over-counts, because a package compiled for both host and target has two units.
  - Exact unit graph, rebuilt from the `--extern` edges of every call in the cold build: the binary's target-side closure holds 434 units (libraries plus the proc-macro units themselves), and all 434 are named. Missing: the 21 host-only units that proc-macros depend on, and 128 of the 149 build-script units of closure packages (79 compile units, none named; 70 run units, 21 named through `-L native=`).
  - `cargo check` against `cargo build` in the same worktree: no unit is compiled by both (504 and 605 compiled units, disjoint). They share 42 units that one compiles and the other names in its arguments: 20 libraries, 3 proc-macros and 19 build-script run directories.
- 2026-12-14: US-011 report. Verdict **A3 true on Linux**: after every `.rlib` and `.rmeta` file of a Paneflow build-dir is replaced by a same-bytes reflink clone with preserved mtime and permissions, `cargo build -v` prints `Fresh` for all 569 units and compiles nothing; 10 reflink clones of a 1 GiB file lower free space by 0 bytes.
  - Setup: WSL 2 on the primary machine, Ubuntu 26.04, kernel `6.18.58.1-microsoft-standard-WSL2`, `btrfs-progs v6.17.1`; an 80 GB btrfs file system on a loop device backed by a file in the distribution's ext4 disk, 4096-byte blocks. Paneflow at `f5c81cb` copied onto it; `cargo 1.100.0 (3acc79c0c 2026-11-05)`; default dev profile, `-j 8`, build-dir and target-dir on the btrfs volume; cold build 3 min 45 s.
  - Replacement procedure (the same one US-010 ran on a Dev Drive): for each `.rlib` and `.rmeta` file larger than 3 KiB under the build-dir, hash it, copy it into a store directory named by its hash unless already there (`cp --reflink=always --preserve=all`), reflink-clone the store object to `<file>.tarn-tmp`, check the bytes with `cmp`, copy the original's mode (`chmod --reference`) and mtime (`touch -r`), then rename over the original. 1,245 files were replaced.
  - Freshness: `cargo build -v` printed `Fresh` 569 times before the replacement and 569 times after it, with no `Compiling` line.
  - Free space (`df -B1` after `sync` and `btrfs filesystem sync`): writing the 1 GiB source lowered it by 1,073,741,824 bytes; 10 reflink clones lowered it by 0 bytes; a control full copy (`cp --reflink=never`) lowered it by 1,073,741,824 bytes. Accounted bytes for the 11 files (1 GiB, counted once per distinct content) match the real drop exactly, inside the 5-point bound. `btrfs filesystem du` agrees: 12,884,901,888 bytes total, 1,073,741,824 exclusive.
  - The run whose mtime is not preserved is a US-010 criterion only; it was not run on Linux.
- 2026-12-14: US-010 report. Verdict **A3 true on Windows**: after every `.rlib` and `.rmeta` file of a Paneflow build-dir is replaced by a same-bytes block clone with preserved mtime and permissions, `cargo build -v` prints `Fresh` for all 466 units and compiles nothing; 10 block clones of a 1 GiB file lower free space by 49,152 bytes.
  - Setup: Windows 11 Pro 10.0.26300, x86_64-pc-windows-msvc; a Dev Drive created through Settings as a 60 GB dynamically expanding VHDX (`C:\DevDrive\tarn.vhdx`), GPT, volume `D:` labeled `tarn`, ReFS with 4096-byte clusters, antivirus filter in the default Dev Drive protection mode. Paneflow at `f5c81cb` copied onto `D:`; `cargo 1.100.0 (3acc79c0c 2026-11-05)`; default dev profile; build-dir and target-dir on `D:`; cold build 2 min 10 s.
  - Clone primitive used by the spike: `FSCTL_DUPLICATE_EXTENTS_TO_FILE` through `DeviceIoControl`, in chunks of at most 1 GiB, on a destination first extended to the source's length, with the byte count rounded up to the cluster; the destination's mtime and permissions copied from the source. The replacement procedure is the one in the US-011 entry, with that primitive in place of `cp --reflink=always` and a BLAKE3 check in place of `cmp`. 1,060 files were replaced, none failed.
  - Freshness: `cargo build -v` printed `Fresh` 466 times before the replacement and 466 times after it, with no `Dirty` or `Compiling` line.
  - mtime not preserved: the same replacement, leaving each clone with its creation time, made `cargo build -v` compile 275 units (24 of them workspace members, plus the vendored path dependency `portable-pty`) and keep 191 `Fresh`. Every `Dirty` line names a rebuilt dependency (`the dependency X was rebuilt`): a newer output mtime cascades to every dependent. Packages rebuilt (259 names: 16 packages built two units each): accesskit, accesskit_consumer, accesskit_windows, aho-corasick, anstream, anstyle-parse, anstyle-query, anstyle-wincon, async-channel, async-executor, async-fs, async-io, async-lock, async-net, async-process, backtrace, block-buffer, blocking, bstr, cc, chrono, clap, clap_builder, clap_derive, collections, concurrent-queue, convert_case, core_maths, crossbeam-deque, crossbeam-epoch, crypto-common, ctrlc, derive_more, derive_more-impl, derive_refineable, digest, dirs, dirs-sys, displaydoc, embed-resource, enumn, env_filter, env_logger, erased-serde, errno, etagere, euclid, event-listener, event-listener-strategy, exr, fdeflate, filedescriptor, flate2, flume, fontdb, form_urlencoded, futures, futures-channel, futures-executor, futures-lite, futures-macro, futures-util, generic-array, gif, globset, gpui, gpui_macros, gpui_platform, gpui_shared_string, gpui_util, gpui_windows, half, heapless, http, http-body, http_client, hybrid-array, icu_collections, icu_locale_core, icu_locale_fallback, icu_normalizer, icu_properties, icu_provider, icu_segmenter, idna, idna_adapter, ignore, image, image-webp, imara-diff, indexmap, interprocess, jiff, kurbo, lock_api, log, lua-src, luajit-src, lyon_geom, lyon_path, mime_guess, miniz_oxide, mlua, mlua-sys, moxcms, nix, notify, notify-rust, num-complex, num-traits, ordered-float, paneflow-agent-config, paneflow-agent-integrations, paneflow-api, paneflow-app, paneflow-config, paneflow-git, paneflow-highlights, paneflow-home, paneflow-host, paneflow-ipc-client, paneflow-launch, paneflow-layout, paneflow-libghostty-sys, paneflow-lsp, paneflow-peer, paneflow-process, paneflow-program-resume, paneflow-script, paneflow-scroll, paneflow-serve, paneflow-telemetry, paneflow-terminal-ghostty, paneflow-textdiff, paneflow-wire, parking_lot, parking_lot_core, pin-project, pin-project-internal, png, polling, portable-pty, potential_utf, ppv-lite86, proc-macro2, profiling, profiling-procmacros, pulldown-cmark, pulp, quote, rand, rand_chacha, rayon, rayon-core, ref-cast, ref-cast-impl, refineable, regex, regex-automata, resvg, ring, ropey, rust-embed, rust-embed-impl, rust-embed-utils, rustc_version, rustix, rustls, rustls-pki-types, rustls-webpki, rustybuzz, same-file, scheduler, schemars, schemars_derive, serde, serde-value, serde_derive, serde_derive_internals, serde_json, serde_spanned, serde_urlencoded, serial2, sha1, sha2, simplecss, slotmap, smol, spin, strum, strum_macros, sum_tree, svgtypes, syn, synstructure, taffy, tauri-winrt-notification, tempfile, thiserror, thiserror-impl, tiff, tiny-skia, tinystr, toml, toml_datetime, toml_edit, toml_parser, tracing, tracing-attributes, tree-sitter, tree-sitter-bash, tree-sitter-c, tree-sitter-cpp, tree-sitter-css, tree-sitter-go, tree-sitter-html, tree-sitter-java, tree-sitter-json, tree-sitter-md, tree-sitter-python, tree-sitter-ruby, tree-sitter-rust, tree-sitter-toml-ng, tree-sitter-typescript, tree-sitter-yaml, tree-sitter-zig, ttf-parser, tungstenite, ureq, ureq-proto, url, usvg, value-bag, value-bag-serde1, vswhom, vswhom-sys, walkdir, webpki-roots, win32job, winapi-util, windows, windows-collections, windows-core, windows-future, windows-implement, windows-interface, windows-numerics, windows-registry, winresource, yoke, yoke-derive, zerocopy, zerocopy-derive, zerofrom, zerofrom-derive, zerotrie, zerovec, zerovec-derive, ztracing.
  - Free space (`Get-Volume` `SizeRemaining`): with the 1 GiB source present, 10 block clones lowered it by 49,152 bytes; a control byte-for-byte copy (Python `shutil.copyfileobj`) lowered it by 1,073,610,752 bytes; deleting the 10 clones then freed nothing (-81,920 bytes). Accounted bytes (1 GiB, counted once per distinct content) match the real drop within 0.01%, inside the 5-point bound.
  - Measurement trap, needed by EP-005's Definition of Done: ReFS updates `SizeRemaining` late. A first reading taken right after the clones showed a 9,665,769,472-byte drop, and a second run with a 10-second settle showed 10,737,647,616 bytes; in both cases free space came back on its own over the next minutes, with nothing deleted. The numbers above are taken once the value stays unchanged across three reads 20 seconds apart (399 s for the whole run).
  - Files smaller than one cluster: a clone of a 100-byte file whose byte count is not rounded fails with error 50 (`ERROR_NOT_SUPPORTED`). Rounded up to the 4096-byte cluster, the same call succeeds for 100-byte and 4095-byte files and the copies are byte-identical. A 0-byte file needs no call. US-020 still refuses files under one cluster, per the Constraints, since such a clone cannot save a cluster.
- 2026-12-14: EP-002 reviewed and certified DONE (US-008 to US-011):
  - Every report was checked against its raw data, still on disk. US-008: an independent recount (byte equality at the same relative path) gives the five share rows exactly. US-009: 396 `-L dependency=` units and 90 `--extern` units recounted; together they name 434 distinct units, the closure the report states. US-010: the logs show 466 `Fresh` after the replacement, then 275 compiled and 191 `Fresh` without preserved mtime, every `Dirty` line naming a rebuilt dependency. US-011: the btrfs image, mounted read-only, shows 569 `Fresh` and no `Compiling` line.
  - US-010 replayed on the Dev Drive with the spike's clone tool: 10 block clones of the 1 GiB file lowered free space by 196,608 bytes once `SizeRemaining` settled (reported: 49,152); both are under 0.002% of 10 GiB, so the A3 verdict holds. A 100-byte clone with an unrounded byte count failed again with error 50, and succeeded rounded to 4096 bytes.
  - Corrected: the US-008 `incremental = false` rebuild and the US-010 rebuild each counted the vendored path dependency `portable-pty` as a workspace member (26 and 24 members, not 27 and 25). US-008's dependency class also holds that path dependency, not only registry and git ones; without it the shares become 66.91% (`trim-paths`) and 46.47% (none), so A1 and the US-024 scope are unchanged. Path dependencies compile incrementally like members, so US-024 must treat them as members.
  - Found (US-009, for US-014): the atime-arming fallback does not work on ReFS. A file whose access time was set two days below its mtime, then read, kept that access time after 30 s on the Dev Drive `D:`, while the same probe on NTFS `C:` (`DisableLastAccess = 2`, updates on) moved it. Windows dedup needs the tarn root on ReFS, so there the 149 closure units that rustc arguments do not name (build-script units and host-only proc-macro dependencies) have no liveness evidence. US-014's atime criterion cannot pass on a Dev Drive as written; choosing another source of evidence for those units is the owner's decision.

- 2026-12-14: EP-003 implemented (US-013 to US-015 in review):
  - Definition of Done run: two copies of Paneflow at `944a4984e5cf62451e3c25d2d913712b193ace0f` (extracted with `git archive`, its untracked prebuilt native libraries copied in), built one after the other with `cargo build --locked --offline` through the tarn debug binary, `cargo 1.100.0` pinned by Paneflow, Windows 11, NTFS, 16 logical CPUs; `RUSTC_WRAPPER`, `CARGO_BUILD_BUILD_DIR` and `TARN_ROOT` set in the environment so that `~/.cargo/config.toml` stayed untouched. Builds took 149 s and 149 s. `tarn api call units.list --json` then listed 1,458 units across the 2 build-dirs (729 each), none with a null `last_referenced`: 1,112 by `arguments`, 169 by `compilation`, 177 by `fingerprint` (build-script units never compiled nor named, as US-009 predicted). `worktrees.list` mapped each build-dir to its own copy; `status` reported 15,477,454,974 accounted bytes and `errors_total` 0; all 9 methods of `tarn api list` have a describe document with the five keys. `units.list` took 1.22 s over both build-dirs.
  - Wrapper overhead after the recorder and SQLite were added (R3.1, `tests/overhead.rs`, 200 runs of `rustc -vV`, same machine, cargo 1.100.1): tarn 5.89 ms and 6.01 ms above direct rustc, against 5.51 ms and 5.49 ms for the minimal passthrough wrapper, so 0.38 ms and 0.51 ms above the floor. The debug binary grew from 2,894,336 to 5,761,536 bytes (bundled SQLite). `rustc -vV` carries no `--out-dir`, so it measures the start-up cost only; recording runs after rustc exits and is not timed by this test.
  - Index: `<tarn root>/index.sqlite`, WAL, 5 s busy timeout, `synchronous = NORMAL`. A build-dir is keyed by its `{workspace-path-hash}` (`ee/8d94deb4eae6e3`), a unit by its path inside it (`debug/build/<pkg>/<hash>`, any target triple prefix kept). Cargo 1.100.1 passes these paths with mixed separators (`.../build/07\2f4dbab2fd58af\debug\build\app/fc4bbfbe4e6a1539\out`); the recorder normalizes them.
  - Recording failures never reach the build (R1.2): the wrapper prints nothing, keeps rustc's exit code, and appends one line to `<tarn root>/errors.log`; `errors_total` counts those lines, since a locked or broken index cannot count its own failures.
  - Atime arming (US-014), after kache: `units.list` reads each unit's fingerprint files, takes the latest of their access and modification times as evidence, writes it to the index, and only then sets each file's access time one second below its modification time, so the next read by Cargo moves it. Departure: a listing method writes the index and file access times; it changes no content and nothing Cargo reads for freshness. Units with no fingerprint fall back to their directory's modification time. On ReFS the evidence is the fingerprint's last write only; the open decision of the EP-002 review stands.
  - Added beyond the criteria: `tarn api call` takes one JSON object, `name=value` pairs typed by the input schema, or `-` for JSON on stdin (PowerShell mangles quoted JSON); `describe` also returns `mutating` and `implemented`; every unit carries `evidence` (`compilation`, `arguments`, `fingerprint`) and `package`; every worktree carries `id`, which `units.list` accepts as a filter; `status` also returns `root`. `tarn doctor`, `tarn config`, `tarn status` and `tarn explain` run through the same catalog, so each CLI command and its method share one handler and one schema; their JSON `command` values are unchanged (`doctor`, `config.get`, `explain`).
  - Explain rules, for EP-004 to apply: `recent-unit` and `stale-unit` (7-day unit idle limit), `recent-incremental` and `stale-incremental` (an incremental directory's modification time), `orphaned-worktree` and `orphan-grace` (every recorded workspace root gone; 10-minute grace after the last compilation), `build-dir-metadata`, and `tarn-state` for a path in the tarn root outside every build-dir. Budget eviction (US-018) is not reported by explain yet.
  - Verified on Windows only. Linux and macOS compile paths exist (`open_for_times` behind `cfg`) but were not run.
- 2026-12-14: EP-003 reviewed and certified DONE (US-013 to US-015):
  - Fixed (US-014, R3.1): the wrapper opened `index.sqlite` after every compilation. With a recorded compilation (fake rustc, 40 `-L` arguments, 200 runs, Windows 11, NTFS), recording added 2.3-2.9 ms and put tarn 2.7 ms (release) to 3.5 ms (debug) above the minimal passthrough wrapper. The implementation's 0.38-0.51 ms timed `rustc -vV`, which records nothing. Release profile of one record: opening SQLite 1.2-1.7 ms (the first read opens the `-wal` and `-shm` files, about 0.9 ms), closing 0.35 ms, the upserts 0.1 ms.
  - The wrapper now prepares the record while rustc runs, including an empty file in `<tarn root>/spool/`, and after rustc exits only writes one JSON line into it. Every `Index::open` ingests the spool first. A spool file written entirely after rustc exits still measured 1.45 ms (debug) and 1.0 ms (release) above the floor, so both halves are needed. This departs from the Index decision, revised in Technical Decisions.
  - New test `p50_overhead_of_a_recorded_compilation_stays_at_the_process_floor` (root read from the Cargo config, real `rustc -vV` with `--out-dir` and 40 `-L`, cargo 1.100.1, debug binary): 3.13 ms above the floor before the fix, 0.55 to 0.66 ms after it over four runs. The `rustc -vV` test stayed at 0.40 to 0.51 ms.
  - Spool rules: a record is complete when its file ends with a newline. An unfinished file younger than one hour waits for the next reader. Past that, an empty file (a build interrupted while rustc ran) is dropped silently, and a cut one is dropped and counted in `errors_total`.
  - Fixed (US-014, R7.2): the Definition of Done test failed intermittently. Cargo writes a unit's fingerprint after the wrapper exits; when the two straddled a second boundary, `units.list` relabeled a compiled unit `fingerprint` (failing run: recorded at second 1797272203, fingerprint written at 1797272204). A fingerprint written within 10 s after the recorded reference now belongs to that reference, in `units.list` and `explain` alike. Ten consecutive runs pass.
  - Fixed (US-015): `tarn explain <root>\build\..\..\x` answered `keep: tarn-state` instead of `not_managed`, because the prefix check was textual. Explain now resolves `.` and `..` first.
  - Definition of Done replayed after the fixes: Paneflow at `944a4984e5cf62451e3c25d2d913712b193ace0f`, two copies extracted with `git archive` plus its prebuilt native libraries, outside the tarn repository, built one after the other through the repaired debug binary with the implementation run's environment (`cargo 1.100.0`): 132 s and 128 s. The first `units.list` ingested 1,304 spool records and listed 1,458 units, 729 per build-dir, none with a null `last_referenced`: 1,142 `arguments`, 184 `compilation`, 132 `fingerprint`. `worktrees.list` mapped each build-dir to its own copy; `status` reported 15,477,896,848 accounted bytes and `errors_total` 0; all 9 methods describe the five keys.
  - Not fixed (non-blocking): that first `units.list` took 5.6 s against 1.0 s for later ones, so ingestion costs about 3.5 ms per record in the debug binary. EP-004's maintenance pass will usually ingest before an agent reads.
  - Still open for the owner: the ReFS liveness decision of the EP-002 review, and the implementation's departure that lets `units.list` rewrite fingerprint access times inside build-dirs, which the Files NOT to Modify list does not name.
  - Verified on Windows only.
- 2026-12-14: EP-004 implemented (US-016 to US-019 in review):
  - Departure (US-017): an incremental directory carries no unit hash, so its evidence is its own last write, the latest mtime of the directory and its child directories (`managed::incremental_evidence`); `explain` reads the same value.
  - Departure (US-018): eviction runs in three tiers, orphaned build-dirs still within their grace, then idle worktrees, then active ones; within a tier the least recently referenced unit goes first, a unit without evidence before any other, and ties go to the unit with more bytes. "The latest compilation" of an active worktree means every unit whose `last_referenced` is at or after the worktree's `last_compilation`. Incremental directories are eviction candidates only in worktrees that are not active. Until EP-005, a unit's unshared bytes are its bytes.
  - Departure (US-016, R2.2): a whole build-dir's locks are released before its rename, because Windows refuses to rename a directory holding an open file; the lock is then tried again on the renamed path, and a build that took it during the pause gets the directory back under its original name. A build-dir found busy is skipped for the whole pass. Asides left by an interrupted run (`.<name>.tarn-gc-<pid>`) are swept under the rule `interrupted-gc`.
  - New environment variables: `TARN_NO_AUTO_GC` turns maintenance off (every test sandbox sets it), `TARN_GC_PAUSE_MS` stretches the gap between rename and recheck for tests. `tarn gc --auto` implies `--yes`. Only a wrapper call that records a compilation can start maintenance. `status` gains `last_maintenance_failure` (`at`, `code`, `message`), recorded only by `--auto` runs and cleared by the next success.
  - Fixed (US-019), red then green: the first detached start used `std::process::Command`, whose child inherits every inheritable handle, including the pipe of whatever captured cargo's output. With `TARN_GC_PAUSE_MS=15000`, a `cargo build` run under captured output returned after 15.43 s, waiting for the collection. Marking the standard handles non-inheritable was not enough. The start now calls `CreateProcessW` with handle inheritance off, `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB`, and a retry without breakaway; `a_detached_run_outlives_the_cargo_process_that_triggered_it` passes.
  - US-013's `not_implemented` criterion held "until EP-004": `methods_of_later_stories_are_not_implemented` is replaced by `every_method_is_implemented_once_gc_lands`.
  - Not done: `explain` does not yet name over-budget eviction as a reason a unit was rebuilt.
  - Definition of Done run: Paneflow at `944a4984e5cf62451e3c25d2d913712b193ace0f`, 20 copies extracted with `git archive` plus its prebuilt native libraries, outside the tarn repository; each built with `cargo build --locked --offline` under Paneflow's pinned toolchain (host default `cargo 1.100.1`) through the tarn debug binary with automatic maintenance on, then deleted, one after the other. `RUSTC_WRAPPER`, `CARGO_BUILD_BUILD_DIR` and `TARN_ROOT` came from the environment, so `~/.cargo/config.toml` stayed untouched. The first build accounted 7,736,878,412 bytes; the budget was set to 77,368,784,120 bytes, half of the 20 builds' total. All 20 builds exited 0, in 121 to 132 s each (19:01 to 19:45 UTC). `status` sampled every 10 s (208 samples) peaked at 79,136,987,253 accounted bytes, 102.3% of the budget, during a build; maintenance ran at 19:01, 19:11, 19:22, 19:33 and 19:44 and each deleted the orphaned build-dirs past their grace, leaving 39.7 to 43.9 GB right after the pass. The run never exceeded the budget at a maintenance pass, so over-budget eviction was exercised only by the `tests/gc.rs` suite. One deletion failed with `Accès refusé. (os error 5)` at 19:22 (`errors_total` 1, no `last_maintenance_failure`); the next pass removed that build-dir, and no aside was left. After an 11-minute wait, `status` reported 46,420,165,288 accounted bytes (60.0%) and 6 orphaned build-dirs, which no pass collected because only a wrapper call starts maintenance.
  - R3.1 after the change: p50 overhead above the minimal passthrough wrapper is 0.36 ms on `rustc -vV` (5.87 ms against 5.51 ms) and 0.75 ms on a recorded compilation (6.87 ms against 6.12 ms), which now includes the stamp check.
  - Open for the owner: the 10-minute interval does not bound growth between two passes; a fast stream of builds can exceed 110% of the budget before the next pass. Recommended: an adaptive interval, where each pass sets the stamp's age from the remaining headroom so the next pass comes sooner when little room is left. Still open from EP-002 and EP-003: the ReFS liveness decision.
  - Verified on Windows only (R4.2).
- 2026-12-15: EP-004 reviewed. US-016 to US-019 certified DONE; the epic stays IN_REVIEW because its Definition of Done has not been replayed in full on the final code:
  - Fixed (US-017, R2.1), red then green: a `-L dependency=` or `--out-dir` path holding `..`, which a repository's `build.rustflags` can inject, was recorded as a unit, and `tarn gc --yes` deleted the directory it pointed to outside the tarn root (`a_recorded_path_that_climbs_out_of_the_tarn_root_is_never_deleted`). `managed::locate` now refuses such paths, `units.list` skips recorded units that are not plain relative paths, and the plan drops every deletion that does not sit lexically under `<tarn root>/build`.
  - Fixed (US-017, R2.1), red then green: GC checked only the last component of a path for a link, so a junction midway (`debug/incremental` pointing to another drive) led it to delete stale directories in the link's target (`a_link_midway_down_a_build_dir_never_leads_gc_outside_the_tarn_root`). Every component between `<tarn root>/build` and the target is now checked without following links, at plan time and again before the rename; such paths are listed as `link`.
  - Fixed (US-018), red then green: an aside left at the top level by an interrupted collection (`build/<xx>/.<id>.tarn-gc-<pid>`) is not part of accounted bytes, yet its size was subtracted from the projection, so a pass could evict nothing and report itself under budget while staying over it (`an_aside_left_outside_every_build_dir_does_not_count_toward_the_budget`). Its bytes still count in `freed_bytes`, not in `accounted_bytes`.
  - Not fixed (Unix only, not verifiable on the primary machine): for an orphaned build-dir, GC releases Cargo's build lock before the rename, which Windows requires; on Linux and macOS a build that takes the lock in that window could fail. Holding the lock through the rename on Unix closes it. On NFS Cargo takes no lock at all, so GC cannot see a running build there; refusing GC on NFS is a decision for the owner.
  - Not fixed (non-blocking): `explain` still does not name over-budget eviction.
  - Definition of Done replay on the final code, interrupted: same setup as the implementation run (Paneflow at `944a4984e5cf62451e3c25d2d913712b193ace0f`, `cargo 1.100.0` pinned by Paneflow, debug tarn binary, `RUSTC_WRAPPER`, `CARGO_BUILD_BUILD_DIR` and `TARN_ROOT` from the environment, automatic maintenance on), with `CARGO_TARGET_DIR` set to a scratch directory so the owner's shared target-dir stayed untouched. First build accounted 7,739,007,666 bytes; budget 77,390,076,660 bytes. Builds 1 to 14 ran from 06:47 to 07:18 UTC (128 to 159 s each); maintenance passes at 06:47, 06:57 and 07:08; 121 `status` samples peaked at 70,696,368,173 bytes (91.4% of the budget); `errors_total` 0. Build 10 exited 101 after 20 s: `link.exe` returned "an unexpected error" with no message while linking a build script in its fresh build-dir, at 07:09:15, when no collection was running (the 07:08 pass ended at 07:08:19 and the next was not due before 07:18). The run was then stopped by the session because the machine ran low on memory, which also fits a transient linker failure. The criterion "every build exits 0" is therefore not proven on the final code; the implementation run (20 of 20 builds, peak 102.3%) predates the review's fixes.
  - Gates after the last change: `cargo fmt --all --check`, `cargo clippy --all-targets --no-deps -- -D warnings`, `cargo test --all-targets` (12 test binaries, `tests/gc.rs` 17 tests, `tests/overhead.rs` 2 tests) pass. Verified on Windows only (R4.2).

- 2026-12-16: Frozen. EP-004 to EP-007 (US-012, US-016 to US-029) are superseded by `tasks/bounded-artifacts/brief.md` and its `tasks.md`, which plan the work in waves of reviewable tasks. EP-004, reviewed above, becomes task T1, committed on `feat/t1-evidence-gc` and waiting for review; its Definition of Done replay, the Unix lock gap and `explain` for eviction become T2 to T4, and wave 1 continues with EP-005. Measurements from here on go into each task's notes (RULES.md R6.3, amended the same day). The status file is removed.
