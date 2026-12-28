# Brief for a lane

KalkiDB is a MongoDB-compatible database in Rust. An audit found 378 things to fix; Shubham, the owner, approved fixing them ("Let's do it all and create a single pull request"). You own one lane: a set of files that no other lane edits. The lead merges all lanes into one pull request. **Don't open a pull request yourself, don't merge, don't deploy.**

## Start
1. `git fetch origin claude/project-thread-45b18m` and make your own thread's branch from it (`git checkout -B <your branch> origin/claude/project-thread-45b18m`). It holds the shared helpers already.
2. Read in `audit-notes/`: this file, `PLAN.md`, `WAVE0.md` (the helpers and `lab.py`), the head and your part of `LANES.md` with its cautions, the sections of `CONNECT.md` that name your files, and for each of your ids the finding (`all.json`: why, fix, risk) AND the second opinion (`verdicts/*.jsonl`: `note` corrects the finding and its fix; where they differ, the note wins). `repro/` has scripts that show the bugs.
3. `cargo build --locked` (2 minutes). One heavy command at a time. `python3 -m venv /tmp/venv && /tmp/venv/bin/pip install pymongo` for the Python scripts.

## Rules
- Edit only files your lane owns (`LANES.md`; new files next to them are yours too). If a fix needs a line elsewhere, don't make it: list it under "needs from others" in your report. For a finding shared by lanes do only the part in your files.
- A bug gets a failing test first: a Rust unit test in the file's own `tests` module where that is enough, else a program `tests/bugs/<short_name>.py` made from the script in `repro/` (argument: path of the server program; exit 0 when right, 1 when the bug is there, 2 when it could not be tested, 3 when this build can't show it; first line a sentence saying what must hold; uses `tests/bugs/lab.py`). See it fail before the fix and pass after it. Races: say how many runs you did.
- Nothing but the listed bugs may change behaviour, public APIs, stored data or formats. If code you restructure has no test, add a small one first that pins what it does today.
- Error texts and codes stay byte for byte the same unless the finding is about them.
- House style: small modules with a `//!` header, plain-English comments that say why, 220 columns, no new dependencies, no new `unsafe` without need. Match the code around you. Don't run `cargo fmt` over whole files (the repo isn't formatted by it) and don't fix clippy nits. Never loosen, skip or delete a check to get green.
- When you delete "dead" code, grep first for callers in `library/`, `packages/`, `tests/` and under `#[cfg(...)]`; the crate is also built with the features `embed` and `c` (`cargo check -p kalkidb-library`) and `tiny-segments`. A name in the list at the head of `LANES.md`, or any `pub` name that a file outside your lane uses, stays: list it under "needs from others".
- Bugs of the storage, replication and cluster files can lose data. Read the cautions, write down the order of locks before you change it, and if the fix needs more than the caution allows, stop and ask the lead.
- If a finding turns out wrong, not worth it or riskier than told, skip it and say why. Better skipped than broken.

## Order
Bugs, high first, one commit each. Then the small clean-ups, grouped into a few commits. Last, only where PLAN.md names a file of yours, the split of a big file, as commits of their own that only move code: `foo.rs` keeps its name and gets `mod part;` children in `src/foo/part.rs` (as `store.rs` with `store/repair.rs` does), re-exporting what others use, so that no other file changes. Use `pub(super)` and `pub(crate)` rather than wider. Check that a split moves only: the sorted lines before and after differ just in `use`, `mod`, visibility and headers.

Push after each step, as your machine can vanish. End each commit message with the attribution lines of your own session.

## Before you say done
`cargo check --all-targets`, `cargo check -p kalkidb-library`, no compiler warnings that weren't there, `cargo clippy` with no more errors than before in your files, `cargo test --workspace`, every `tests/bugs/` program of yours (`tests/bugs/run.py`, with the tiny-segments build), and the test programs in `docs/testing.md` that fit your files and need neither root nor hours. If a test fails, rerun only what failed while you fix it. Then write `audit-notes/lanes/<lane>.md`: a table with every id of your lane (done, partly or skipped, with the reason and the commit), behaviour changes a user could notice, checks run with their results, checks not run, and "needs from others". Commit, push, and message the thread "Audit and clean up whole codebase" with the branch name, the commit and a summary in five lines.
