# Security

KalkiDB is in beta. [docs/security.md](docs/security.md) says how to run it safely.

## Which versions get fixes

Only the newest one. There are no fixes for older versions, so [update](docs/docker.md#look-after-it) when there is a new one. `kalkidb --version` says which you have.

## Tell us about a weakness

**In private, please:** not in an issue, a pull request, a branch or a commit message, because others could read it before there is a fix.

Use [Report a vulnerability](https://github.com/vinitkumargoel/kalkidb/security/advisories/new) on the repository's page Security. If GitHub doesn't offer it to you, write to the owner of the repository directly.

Say which version you have, how the server was started, and the shortest way to see it. Try it on a server of your own only. There is no reward.

## For those who fix one

- Give each weakness a test that fails without the fix: `tests/bugs/` has one program for each.
- Look for the same cause elsewhere before you call it done.
- Until the fix is merged, commit messages and pull requests say what changed, not how to use the weakness.
