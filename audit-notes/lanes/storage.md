# Lane storage

Branch `claude/project-thread-ycgfuq`, from 3cbbbc2. Every id of the lane is done; two have a note.

| Id | State | Commit | Note |
|---|---|---|---|
| a02-1 high | done | 06dad16 | tests/bugs/rename_clean.py: 5227 and 5495 of 6000 came back before, 0 after (standalone and set) |
| a02-3 high | done | 7c8958e | tests/bugs/batch_by_id.py |
| a02-2 | done | 276ceb9 | tests/bugs/rename_build.py; replay.rs drops the unfinished by_id too |
| a03-1 | done | 62b61fb | tests/bugs/repair_marker.py |
| a05-1 | done | 3572d75, b2ac8f1 | tests/bugs/wildcard_paths.py: 5.9 s before, 0.13 s after |
| a02-12 | done | da35e34 | tests/bugs/repair_inside.py |
| a03-2, a03-4, a03-5 | done | b6e762b | unit tests in log.rs, seen failing |
| a03-3 | done | b6e762b | no test: the window is a few instructions |
| a02-5, a02-6, a02-8, a02-9, a02-10, a02-11, a06-8, a07-10, a13-10, a13-11 | done | e39a800 | storage files only |
| a03-6, a03-9, a03-12, a03-14, a12-12, a05-2, a05-4, a05-9, a12-11, a15-7, a16-8 | done | e39a800 | |
| a04-6 | done | wave 0 | `Data::index` is there; the calls are in other lanes' files |
| a16-4 | done | e39a800 | geokeys.rs only |
| a02-4 | partly | fcb1c2b | `changed()` keeps its own list over a slice; repl.rs belongs to replication. Old and new write the same bytes (checked on a standalone; on a set only `ts` and the sum differ) |
| a02-7 | done | 527771c | moves only: store/{users,catalog,clean,write,build}.rs |
| a03-15 | done | 3523cfe | moves only: log/{memory,recover}.rs |

## A user could notice
- The cleaner leaves a segment for the next round when its collection is renamed or capped anew meanwhile.
- An index build (not `_id`'s on a member that applies the change) under way during a rename or convertToCapped ends with error 27 "index ... was dropped while it was built".
- While the `_id` order is being built, insertMany stores its documents one by one.
- The 2d "point not in interval" error gives the bounds with six digits, as %g does.
- A `<number>.seg` file of 8192 or more is left alone at startup.
- --repairTo refuses a target that reaches the damaged directory through a link or `..`.

## Checks
All pass: cargo test --workspace (164 + 7), cargo check --all-targets (also with tiny-segments), cargo check -p kalkidb-library, clippy (same 3 errors as before, no new warning), tests/bugs/run.py (7 ok, tiny-segments), upgrade.py --kept, upgrade.py against the base build, sweep.py, disk.py fail damage, crash.py (120 s), repair.py (60 rounds), saved.py (120 s), faults.py damage catalog power page plan copy, catalog.py, builds.py (60 s), sameindex.py, geoscan.py, indexscan.py.

Not run: disk.py full memory cold and faults.py memory, shrink.py (root or cgroups); comparisons with MongoDB; chaos; speed.

## Needs from others
- Lead: `check::shown` is no longer used by geokeys.rs (failpoint.rs and check.rs belong to admin).
- replication: repl.rs may use `store::sealed` and `write_doc` (a02-4).
- `store::uuid` stays for upkeep.rs.
