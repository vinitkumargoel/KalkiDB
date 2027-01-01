#!/usr/bin/env python3
"""What a release is made of: the versions that the instructions name, what is fixed by digest or commit, and what the service may do.
usage: release.py          It reads files only, and needs no server.

The instructions once named an image that was a thousand commits old, and nothing noticed. Prints what is wrong and exits with 1."""
import os
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
wrong = []


def read(p):
    return open(os.path.join(ROOT, p), encoding="utf-8", errors="replace").read()


def check(fine, what):
    if not fine:
        wrong.append(what)


files = subprocess.run(["git", "ls-files", "--cached", "--others", "--exclude-standard"], cwd=ROOT, capture_output=True, text=True, check=True).stdout.splitlines()
version = re.search(r'^version = "(.+)"', read("Cargo.toml"), re.M)[1]

# the image that people are told to run is this version
for p in files:
    if p.startswith(("docker/", "docs/", "installer/", "website/content/", "README")) and p.endswith((".md", ".yaml", ".yml", ".sh")) and "/scenarios/" not in p:
        for v in re.findall(r"vinitkumargoel/kalkidb:(\d[\w.]*)", read(p).split("## Make a new version")[0]):
            check(v == version, f"{p}: names the image {v}, and Cargo.toml has {version}")
check(f"| `{version}` | this version" in read("docs/docker.md"), f"docs/docker.md: its table of tags does not have {version}")

# what others can change under the same name is fixed
for p in files:
    if os.path.basename(p) == "Dockerfile" and not p.startswith("tests/") or p == "installer/other.Dockerfile":
        stages = set(re.findall(r"^FROM .* AS (\S+)", read(p), re.M))
        for image in re.findall(r"^FROM (?:--\S+ )*(\S+)", read(p), re.M):
            check("@sha256:" in image or image in stages or image == "scratch", f"{p}: {image} has no digest")
    if p.startswith("docker/") and p.endswith(".yaml"):
        for image in re.findall(r"^\s+image: (\S+)", read(p), re.M):
            check("@sha256:" in image or image.startswith("ghcr.io/vinitkumargoel/"), f"{p}: {image} has no digest")
    if p.startswith(".github/workflows/"):
        for step in re.findall(r"uses: (\S+)", read(p)):
            check(re.search(r"@[0-9a-f]{40}$", step), f"{p}: {step} is not fixed by commit")
        check(re.search(r"^permissions:\n  contents: read$", read(p), re.M), f"{p}: does not say that it may only read")
for p in ("packages/node/build.js", "packages/python/setup.py"):
    check("--locked" in read(p), f"{p}: may build with other crates than Cargo.lock names")

# no key was committed; the ones in tests/ are made for them
for p in files:
    if not p.startswith("tests/") and p != "Cargo.lock" and os.path.isfile(os.path.join(ROOT, p)) and os.path.getsize(os.path.join(ROOT, p)) < 4 << 20:
        s = re.search(r"-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----\s*[A-Za-z0-9+/=\s]{200}|\bgh[pousr]_[A-Za-z0-9]{36}\b|\bgithub_pat_\w{50,}|\bAKIA[0-9A-Z]{16}\b|\bnpm_[A-Za-z0-9]{36}\b", read(p))
        check(not s or "EXAMPLE" in s[0], f"{p}: has a key in it")

# every download can be made with the licenses of what is in it
if shutil.which("cargo"):
    home = os.environ.get("CARGO_HOME") or os.path.expanduser("~/.cargo")
    for target in sorted({t for p in ("installer/Dockerfile", "installer/other.Dockerfile") for t in re.findall(r"--build-arg FOR=(\S+)", read(p))}):
        if subprocess.run(["cargo", "fetch", "--locked", "--target", target], cwd=ROOT, capture_output=True).returncode:
            print(f"(the crates for {target} can't be fetched here, so their licenses were not looked at)")
            continue
        with tempfile.TemporaryDirectory() as d:
            r = subprocess.run(["sh", "installer/licenses.sh", target, d], cwd=ROOT, env={**os.environ, "CARGO_HOME": home}, capture_output=True, text=True)
            check(r.returncode == 0, f"installer/licenses.sh {target}: {r.stderr.strip()[-200:]}")

# how open the Linux service is, from 0 to 10
if shutil.which("systemd-analyze"):
    r = subprocess.run(["systemd-analyze", "security", "--offline=true", "--threshold=25", os.path.join(ROOT, "installer/kalkidb.service")], capture_output=True, text=True)
    check(r.returncode == 0, "installer/kalkidb.service: may do more than it needs: " + (r.stdout.strip().splitlines() or [r.stderr.strip()])[-1])
else:
    print("not looked at, because there is no systemd-analyze: installer/kalkidb.service")

print("\n".join(wrong) or "all fine")
sys.exit(bool(wrong))
