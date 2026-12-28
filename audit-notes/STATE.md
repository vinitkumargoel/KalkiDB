# Where the audit stands
Steps 1 to 6 are done at commit 062e1b4. The report waits for the owner's OK (one stop, after the report); no source file is changed.
Next, after the OK: PLAN.md with lanes that share no file (start from CONNECT.md, "Suggested order"), reviewed by a top-tier agent; then wave 0 (shared helpers), then the lanes, each in a thread of its own (the coordinator starts them when it gets the briefs).
Baseline: all CI checks pass; clippy has 3 errors and 171 warnings, cargo fmt 265 differences. Remove audit-notes/ before the pull request.
MongoDB comparison before any change: harness-before.json, for `tests/harness/run.py --against` (debug build, 8 minutes). MongoDB comes from Docker Hub, which this environment reaches; fastdl.mongodb.org is not needed.
Step 7 is running: PLAN.md, LANES.md, LANE.md.
Wave 0 is commit 3cbbbc2. The lane threads (titles "Fix audit findings: <lane>") work from it on their own branches and message the lead when done; next is wave 2 of PLAN.md. Old release build for comparisons: made from 6b06598.
| Lane | Thread |
|---|---|
| commands | cmsg_01E6jUqFb7DmUKnniBr92KFxLLzmWorBtT5j76uGorCG5s |
| admin | cmsg_01E6jUqFb7DmUKnniBr92KFxMSCXRkENMGHaRPD1eFsQvh |
| storage | cmsg_01E6jUqFb7DmUKnniBr92KFx7PxE1zF7FWgNqZWoPZoEM2 |
| queries | cmsg_01E6jUqFb7DmUKnniBr92KFxJ2p7toniySrsgXuvywGBh1 |
| values | cmsg_01E6jUqFb7DmUKnniBr92KFxRbt9fno8fChJDXm7M13rsw |
| scripts | cmsg_01E6jUqFb7DmUKnniBr92KFxQZ7EMmbGUSosD4eKRN7ZUg |
| cluster | cmsg_01E6jUqFb7DmUKnniBr92KFxKhpXyUWWattKQwNbNrH2nV |
| replication | cmsg_01E6jUqFb7DmUKnniBr92KFxRbWJTrXUEjjSV4AcMwEvDE |
| tests-suites | cmsg_01E6jUqFb7DmUKnniBr92KFxJYpzPGxs24QmgGDEakRFP2 |
| tests-programs | cmsg_01E6jUqFb7DmUKnniBr92KFxDeFjR4ciAPn2NRjurRsDqo |
| packages | cmsg_01E6jUqFb7DmUKnniBr92KFxMLRKWPKcbc4577vxBXM75E |
Finished: packages claude/project-thread-90ykbg 6de0e70; scripts claude/project-thread-r2yno7 ed18576.
Finished: admin claude/project-thread-l5sip9 9779f2d.
Finished and merged: packages, scripts, admin, cluster. Reviews are in audit-notes/reviews/.
