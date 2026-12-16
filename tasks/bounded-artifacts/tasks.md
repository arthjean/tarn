# Tasks: tarn, bounded Rust build artifacts for the agent era

Brief: [brief.md](brief.md) · Branch: feat/bounded-artifacts · Status: todo → running → to review → accepted → delivered, or blocked

Wave 1 lands garbage collection (EP-004 of the frozen PRD, implemented and reviewed there) and builds deduplication (EP-005). Earlier work (EP-001 to EP-003) is done and on `main`.

## T1 · Collect build artifacts from evidence under a budget
Status: to review
`tarn gc` reclaims what no build needs: orphaned worktree build-dirs after a 10-minute grace, units and incremental directories unreferenced for 7 days, and, over budget, the least recently referenced units of idle worktrees first, down to 90% of the budget. A wrapper call that records a compilation starts a detached `tarn gc --auto` at most once per 10 minutes.
Done when: `tarn gc` previews each deletion with its bytes and deletes nothing without `--yes`; with `--yes` it deletes orphans past their grace, stale units and incremental directories, keeps busy and in-grace build-dirs and lists them as `busy` and `grace`, never deletes outside the tarn root through a link or a `..` path, and evicts over budget in the brief's order; an over-budget end with every candidate busy exits 1 with `over_budget` and the shortfall; a detached run outlives cargo, opens no console window, and a failed run shows in `tarn status`.
Depends on: none
Review: read
Notes:
- Changed: US-016 to US-019 of the PRD (`src/gc.rs`, `src/maintenance.rs`, `src/managed.rs`, the `gc` method of the API), with `tests/gc.rs` (17 tests) and `tests/maintenance.rs`. Implemented on 2026-12-14, reviewed on 2026-12-15 (PRD Changelog): the review fixed three defects red then green, a `..` path and a link midway leading GC outside the tarn root, and an aside counted against the budget.
- Proof: every criterion of US-016 to US-019 names its test in the PRD; `cargo fmt --all --check`, `cargo clippy --all-targets --no-deps -- -D warnings` and `cargo test --all-targets` pass after the last change, on Windows only (R4.2), and again on commit `54557fe` in a separate worktree on 2026-12-16 (124 tests passed, 1 ignored). R3.1 after the change: 0.36 ms above the floor on `rustc -vV`, 0.75 ms on a recorded compilation.
- Pending: the 20-worktree Definition of Done run on the final code (T2); the Unix lock gap (T3); `explain` naming eviction (T4).
- Branch: `feat/t1-evidence-gc`, commit `54557fe`, from the uncommitted tree the review certified.
- Deviations: incremental directories are judged by their own last write, since they carry no unit hash; eviction runs in three tiers; a build-dir's locks are released before its rename, which Windows requires (PRD Changelog, EP-004 entries).

## T2 · Replay the 20-worktree budget run on the final code
Status: todo
The run that proves the budget holds was made before the review's fixes, and its replay stopped at build 14 when the machine ran low on memory (build 10 failed in `link.exe` with no message, outside any collection).
Done when: 20 Paneflow worktrees at one commit are created, built through tarn with automatic maintenance on, and deleted one after the other, with the budget at half their total accounted bytes; every build exits 0; accounted bytes sampled every 10 s never exceed 110% of the budget; the notes hold the setup, the samples' peak and each maintenance pass, run below normal priority and alone on the machine.
Depends on: T1
Review: read

## T3 · Hold Cargo's build lock through the rename on Unix
Status: todo
To collect an orphaned build-dir, GC releases Cargo's build lock before the rename, because Windows refuses to rename a directory holding an open file. On Linux and macOS a build can take the lock in that window and fail.
Done when: on Linux, a build that takes the lock while GC collects an orphaned build-dir never fails, with a test that fails before the change; Windows keeps its current order; the notes state which platforms ran it.
Depends on: T1
Review: read

## T4 · Make `explain` name over-budget eviction
Status: todo
`tarn explain` says why a path is kept or reclaimable, but not when a unit goes because the budget is exceeded, so a rebuild after eviction looks unexplained.
Done when: `tarn explain` on a unit that a budget pass would evict, or did evict, names the over-budget rule with its tier and last reference, in text and `--json`.
Depends on: T1
Review: read

## T5 · Clone a file on Windows behind `tarn __internal clone`
Status: todo
Deduplication replaces a file with a copy-on-write clone, which on Windows needs a ReFS volume and cluster-aligned block cloning written in house (PRD US-020).
Done when: on a Dev Drive, 10 clones of a 1 GiB file lower free space by less than 1% of 10 GiB, read once the value is stable (ReFS updates it late, US-010); files of one cluster, one cluster plus a byte and 4 GiB plus a byte clone with equal BLAKE3; a 0-byte or under-one-cluster file, and any file on NTFS, exits 1 with `unsupported`, leaves no destination and keeps the source's hardlink count at 1.
Depends on: none
Review: read

## T6 · Clone a file on Linux
Status: todo
The same primitive on btrfs or XFS through `FICLONE` (PRD US-021).
Done when: on btrfs or XFS, 10 clones of a 1 GiB file lower free space by less than 1% of 10 GiB; on ext4, `tarn __internal clone` exits 1 with `unsupported` and the source's hardlink count stays 1.
Depends on: T5
Review: read

## T7 · Keep each unique output once in a content-addressed store
Status: todo
Objects live at `<tarn root>/store/objects/<hash[0..2]>/<hash>`, named by BLAKE3, and an object whose bytes drift is never cloned again (PRD US-023).
Done when: `tarn __internal store-put FILE` creates the object; two concurrent puts of the same bytes leave exactly one; `tarn doctor` reports `quarantined-object` for an object whose bytes no longer match its name, and a quarantined object is never named by `tarn explain`; `tarn gc --yes` deletes an object no recorded file references.
Depends on: T1, T5
Review: read

## T8 · Deduplicate dependency outputs after each compilation
Status: todo
After rustc exits 0, the wrapper stores each eligible output of a registry or git dependency and swaps it for a clone of the stored object, keeping mtime and permissions (PRD US-024, scoped by A1 false). A swap that cannot happen leaves the file as rustc wrote it, and nothing changes the build's result (R1.2, R1.4).
Done when: `tarn explain` on each eligible output of a dependency unit names its store object, and the replaced file keeps its mtime, permissions and BLAKE3; a failed compilation, a workspace member and a path dependency get no store object; an output held open by another process stays byte-identical and the exit code stays rustc's; the R3.1 overhead tests still pass, output hashing excluded.
Depends on: T7
Review: read

## T9 · Count shared objects once in accounted bytes
Status: todo
With clones, two worktrees' files share blocks, so the budget must count each store object once (PRD US-025).
Done when: `tarn status --json` counts each shared object's size once across worktrees, an output whose replacement failed counts at full size, and over-budget eviction ranks units by the bytes they alone hold.
Depends on: T8
Review: read

## T10 · Report Cargo's own shared storage in `tarn doctor`
Status: todo
Cargo's unstable `-Zshared-object-storage` could take dependency deduplication over once stable (PRD US-026).
Done when: `tarn doctor` reports whether the installed cargo accepts `-Zshared-object-storage`, warns `cargo-dedup-available` when a stable cargo accepts it without `-Z`, and reports `cargo-missing` when the probe cannot start cargo.
Depends on: none
Review: read

## T11 · Measure deduplication on a Dev Drive
Status: todo
The proof that deduplication saves what it should and that accounted bytes tell the truth (EP-005's Definition of Done).
Done when: on a Dev Drive, after two Paneflow worktrees at one commit are built, accounted bytes in `tarn status --json` match the volume's free-space drop within 5 percentage points; the saving (both build-dirs' logical sizes minus accounted bytes) matches, within 5%, the eligible bytes with identical BLAKE3 across the pair, counted with the US-008 method; the notes hold the setup, toolchain and raw numbers (R3.2).
Depends on: T6, T9
Review: trust (the US-008 count of identical bytes on the same pair)

## Later

- Code mode: `tarn do` on QuickJS, generated TypeScript declarations, and the skill stub (PRD US-027 to US-029).
- macOS: prove clone replacement on APFS, then the clone primitive (PRD US-012, US-022), once a Mac is available.
