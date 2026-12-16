# Brief: tarn, bounded Rust build artifacts for the agent era

**Why:** agents run dozens of cargo builds a day in short-lived worktrees, each worktree grows its own build output, and Cargo never collects build directories. The owner reports deleting about 500 GB of build output by hand almost every day (A0, not measured); on 2026-12-14, the day after a cleanup, Cargo build caches already held 55 GB. Sharing one `target-dir` to save space is unsafe: a worktree can be served another worktree's binary (reproduced with cargo 1.100.1).

**Built so far:** per-worktree build directories, `tarn init`, `tarn doctor` and the size profile (EP-001); the spikes that settled A1, A2, A3 and A5 (EP-002); recorded compilations, the self-describing API, `status` and `explain` (EP-003); evidence-based garbage collection, implemented and reviewed but not yet landed (EP-004, task T1). Their record is the frozen [PRD](../prd-tarn.md), Changelog included.

**Outcome:** the owner stops cleaning build output by hand. tarn keeps every worktree's builds correct and isolated, keeps their disk use under a budget on any filesystem, stores identical dependency bytes once on a copy-on-write volume, and lets an agent ask it anything in one call.

**Done when:**
- Over a 7-day trial of at least 20 cargo invocations a day across at least 3 worktrees, the owner deletes no build output by hand, and accounted bytes sampled hourly with `tarn status --json` never exceed 110% of the budget.
- On a Windows Dev Drive, two worktrees of Paneflow at one commit occupy their shared dependency bytes once: accounted bytes match the volume's free-space drop within 5 percentage points, and the saving matches the identical eligible bytes within 5%.
- `tarn do` runs a read-only JavaScript question against the API in one call, `tarn api types` declares it for TypeScript, and `tarn skill setup --yes` installs a skill that defers to the binary.
- The same clone and deduplication hold on Linux (btrfs or XFS) and on macOS (APFS).

**Not now:** a compiler cache (R1.3); hardlinks (R1.4); a daemon or OS service (R2.3); managing `target-dir` or deleting an existing shared one; `~/.cargo` garbage collection; remote, team or CI caches; Cargo's unstable `storage/v1` format; deletion by branch merge state; raw SQL; chaining another `rustc-wrapper` (R2.4); packaging beyond `cargo install --path .`; a TUI; telemetry (R2.5).

## Decisions

| Decision | Choice | Why |
|---|---|---|
| Deduplication scope | Registry and git dependencies only; path dependencies count as workspace members and are left out | A1 false: 4.45% of member bytes are identical across worktrees, against 66.83% for dependencies (US-008, PRD Changelog) |
| Clone primitive | In-house `FSCTL_DUPLICATE_EXTENTS_TO_FILE` on Windows with cluster alignment, `FICLONE` on Linux, `clonefile` on macOS; files under one cluster are never deduplicated | `reflink-copy`'s Windows path is self-declared untested; A3 is true on Windows and Linux (US-010, US-011) |
| Index | The wrapper writes one spool file per compilation and never opens SQLite; every reader ingests the spool first | Opening SQLite costs about 1 ms per compilation on Windows, the whole R3.1 margin (EP-003 review) |
| Eviction | Orphans in grace, then idle worktrees, then active ones; least recently referenced first, ties to more bytes freed, down to 90% of the budget | kache's hysteresis and freed-bytes rule; EP-004's tiers |
| Code mode | JavaScript on QuickJS through `rquickjs`, read-only unless `tarn do --write`, 30 s and 256 MiB per script | Model fluency, TypeScript declarations, a small binary; the limits of Pydantic's published setup |
| Agent skill | A stub that runs `tarn __internal skill`, so the guide always matches the installed binary | Rex's design |

**References:** the frozen PRD [`tasks/prd-tarn.md`](../prd-tarn.md) for the evidence, the technical decisions, the assumptions A0 to A7, the edge cases, and the acceptance criteria of US-012 and US-020 to US-029 that this brief replaces; `RULES.md`, which wins over this brief; the kache, Cargo and rustc sources the PRD cites.

**Unknowns:**
- ReFS keeps no access times, so on a Dev Drive the build-script units and the host-only dependencies of proc-macros have no liveness evidence (EP-002 review). The owner chooses another source of evidence.
- A 10-minute maintenance interval does not bound growth between two passes: a fast stream of builds can pass 110% of the budget first. The EP-004 run recommends an adaptive interval; the owner decides.
- Cargo takes no build lock on NFS, so GC cannot see a running build there: refuse GC on NFS? The owner decides.
- Turning incremental compilation off for workspace members would lift their identical bytes from 4.45% to 36.8%, at the cost of slower member rebuilds: a product decision for the owner.
- `units.list` rewrites fingerprint access times inside build-dirs to arm the atime evidence, which the PRD's list of files not to modify does not name: the owner accepts or rejects it.
- Should worktrees move to the Dev Drive? Cargo uplifts final artifacts by hardlink only on the same volume. It changes the gain, not the design.
