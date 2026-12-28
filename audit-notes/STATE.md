# Where the audit stands
Steps 1 to 6 are done at commit 062e1b4. The report waits for the owner's OK (one stop, after the report); no source file is changed.
Next, after the OK: PLAN.md with lanes that share no file (start from CONNECT.md, "Suggested order"), reviewed by a top-tier agent; then wave 0 (shared helpers), then the lanes, each in a thread of its own (the coordinator starts them when it gets the briefs).
Baseline: all CI checks pass; clippy has 3 errors and 171 warnings, cargo fmt 265 differences. Remove audit-notes/ before the pull request.
MongoDB comparison before any change: harness-before.json, for `tests/harness/run.py --against` (debug build, 8 minutes). MongoDB comes from Docker Hub, which this environment reaches; fastdl.mongodb.org is not needed.
Step 7 is running: PLAN.md, LANES.md, LANE.md.
