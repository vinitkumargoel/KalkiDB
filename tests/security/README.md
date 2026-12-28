# Security tests

Programs that attack a server of ours and a real MongoDB in the same way and compare what comes of it. They start their own servers.
Run one with `python3 tests/security/<name>.py --show`; add `--binary <program>` for another build.

| Program | What it does | Time |
| --- | --- | --- |
| `grid.py` | Runs about 230 commands as every built-in role, every single right, and nobody, and compares who is refused | 1 to 2 min |
| `first_user.py` | What a server without any user allows, and whether that door closes behind the first one | 3 s |
| `tls.py` | Encrypted connections, good and bad certificates, start-up options, changing certificates while it runs, certificate sign-in | 20 s |
| `hostile.py` | Broken lengths, documents, sections and checksums, deep nesting, old and compressed messages, half connections, floods, random changes (`--seconds`, `--seed`) | 35 s |
| `dashboard.py` | The dashboard's web server, which MongoDB has no match for: sign-in, guessing, other websites, rights, broken requests, connections that stay open, floods, memory | 80 s |
| `agents.py` | The door for AI agents (`--mcp`): keys, other collections, hidden fields, limits, the log of what they did, the protocol, a replica set | 15 s |
| `agent_writes.py` | What agents may change: switches, approvals, two at the same moment, a crash in the middle, a replica set, and a trail that nobody can change | 20 s |
| `agent_trail.py` | Kills, power cuts, freezes, splits and failovers while agents and others change the same documents: the trail has to know all that agents changed, exactly as it was before (root, as for `tests/chaos`; `--seconds`, `--seed`) | 3 min |

They print one JSON object per check, for `tests/harness/run.py --include`. `tls.py`, `dashboard.py` and the programs for agents need the Python package `cryptography`.

To check the tests themselves, except `dashboard.py` and those for agents, give a real `mongod` as `--binary`: everything must pass.
