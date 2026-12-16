# RULES.md

Every change to tarn keeps these rules. They win over every other document in the repository, the PRD included. Cite the IDs in plans, reviews, and pull requests.

## 0. This file

- **R0.1** Do not change this file unless @arthjean asks. No agent opens, marks ready, or merges a change to it on its own initiative.
- **R0.2** Never weaken or skip a rule to make a change pass. Propose the change to the rule in its own PR.

## 1. Build correctness

- **R1.1** tarn never changes what Cargo compiles. The wrapper hands rustc its arguments unchanged, passes its output through byte for byte, and returns its exit code. Size reductions go only through the Cargo configuration that `tarn init` previews and writes. (`arguments_reach_rustc_unchanged`, `json_diagnostics_pass_through_byte_for_byte`, `exit_code_is_rustc_exit_code`)
- **R1.2** A tarn failure never fails a build: an unwritable root, a locked index, a full store, or a clone error leaves the compilation result and its exit code unchanged. (`unwritable_tarn_root_leaves_the_exit_code_unchanged`)
- **R1.3** tarn is not a compiler cache. It never skips a compilation and never restores an artifact into a build directory.
- **R1.4** A file in a build directory is replaced only by a copy-on-write clone whose BLAKE3 matches the original, checked before the swap, with the original's modification time and permissions. Never a hardlink, in any configuration. On a volume that cannot clone, deduplication is off and tarn says so.
- **R1.5** Two worktrees never share a managed build directory. (`tarn doctor`, finding `shared-build-dir`)

## 2. Boundaries

- **R2.1** tarn writes and deletes only inside the tarn root. The exceptions are `~/.cargo/config.toml`, edited only by `tarn init --yes`, through any symlink, after a backup written next to it, and the skill directories `tarn skill setup` creates. Garbage collection never follows a link. (`yes_sets_wrapper_and_build_dir_and_removes_target_dir_with_a_backup`, `symlinked_config_is_edited_through_the_link`)
- **R2.2** Garbage collection never deletes a build directory while Cargo holds its build lock: it renames the directory aside, checks again, then deletes it.
- **R2.3** tarn runs no daemon, OS service, or scheduled task. Maintenance runs only in a detached process that a wrapper spawns.
- **R2.4** tarn never replaces or chains another `rustc-wrapper`, whether it comes from a config file or the environment. (`foreign_wrapper_is_refused`)
- **R2.5** No telemetry. Nothing tarn reads or records leaves the machine.

## 3. Responsiveness

- **R3.1** The wrapper's p50 overhead stays at most 1 ms above a minimal passthrough wrapper measured in the same run, output hashing excluded. (`p50_overhead_of_rustc_vv_stays_at_the_process_floor`)
- **R3.2** A performance or size claim rests on a measurement, recorded with its raw numbers and toolchain version in the PRD Changelog. Do not ship a number you did not measure.

## 4. Platforms

- **R4.1** tarn targets Windows x86_64 first, then Linux and macOS, on cargo 1.100 or later. Never hardcode a POSIX path, shell command, or separator. Code for one OS sits behind a `cfg` with a working path for the others.
- **R4.2** State which platforms you verified, and say so when one is not. A fix verified on one OS needs no replay on another to land.

## 5. Security

- **R5.1** Values tarn did not produce (config files, paths, rustc output it reports) are data, never terminal instructions. Text output replaces every control character except newline and tab with U+FFFD; `--json` escapes them through the encoder. (`control_characters_in_config_values_never_reach_the_terminal`)
- **R5.2** A command that writes or deletes previews first and runs unattended only with `--yes`. `tarn do` is read-only unless `--write`.

## 6. Code

- **R6.1** First-party Rust, shell, PowerShell, and TOML carry no comments and no doc comments: no `//`, `/* */`, `///`, `//!`, or `#` comment, `SAFETY` notes included. Only what a tool reads stays: shebangs, `# shellcheck` directives, `#Requires`, and generator headers. Intent goes into names, types, and tests. (`no_first_party_source_carries_a_comment`)
- **R6.2** CLI help text is product output, not documentation: it goes through `#[command(about = ...)]` and `#[arg(help = ...)]`, never through doc comments, which clap derive would turn into help. The same holds for the skill guide and the API descriptions tarn prints.
- **R6.3** The repository holds no documentation: no README, no `docs/`, no rustdoc pages, no guide, design note, or spike report. The only prose files are this file, agent guidance files, the PRD under `tasks/` with its status tracker, and the brief and task list of each feature planned as tasks (`tasks/<feature>/brief.md` and `tasks/<feature>/tasks.md`). Measurements, spike verdicts, and decisions go into the PRD Changelog or the message of the task's commit. (`the_repository_holds_no_document_besides_the_rules_agent_guidance_and_plans`)
- **R6.4** `cargo fmt --all --check` and `cargo clippy --all-targets --no-deps -- -D warnings` are clean. The lint policy in `Cargo.toml` and `clippy.toml` is only tightened, never loosened.

## 7. Tests

- **R7.1** A bug fix lands with a test that fails before the fix and reads the value where the user sees it: the command's output, its exit code, or the file it writes. A feature lands with its tests.
- **R7.2** Never skip, delete, or loosen a test to pass. A flaky test is a bug. A test whose prerequisite is missing is marked ignored with the reason, or prints why it skips; it never passes silently.

## 8. Delivery

- **R8.1** Commits written by @arthjean, or by an agent working for him, carry no AI attribution: no AI author, no generated-by note, no `Co-authored-by` trailer. Outside contributors keep their own authorship.
- **R8.2** Only @arthjean closes an issue, by hand. Commit messages and pull request bodies link with `Refs #...`, never with a closing keyword.
- **R8.3** A release ships only when @arthjean asks for it. A published release's tag never moves and is never deleted: the fix ships as a patch version.
- **R8.4** One commit does one thing: one story or one fix.
