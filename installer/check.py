#!/usr/bin/env python3
"""Tries a download on other Linux systems, in Docker: does it start, do the basics work, and does the installer?
usage: installer/check.py <tar.gz> [<image>...]     needs Docker and `pip install pymongo`. Exit 0 only if every check passes.

An image with systemd also has the service tried: installed, killed, updated and removed. In others the server is started by hand.
The client runs outside, so that nothing has to be installed in the images."""
import datetime
import gzip
import subprocess
import sys
import tarfile
import time
import urllib.request

from pymongo import MongoClient
from pymongo.errors import DuplicateKeyError, OperationFailure

IMAGES = ["ubuntu:18.04", "ubuntu:22.04", "ubuntu:24.04", "ubuntu:26.04", "debian:12", "debian:13", "rockylinux/rockylinux:8", "rockylinux/rockylinux:9",
          "rockylinux/rockylinux:10", "fedora:45", "amazonlinux:2023", "opensuse/leap:16.0", "archlinux:latest", "redhat/ubi8-init", "redhat/ubi9-init", "redhat/ubi10-init"]
ALPINE = ["alpine:3.25"]
PORT = 29300
AT = "/usr/local/bin/kalkidb"


def run(*a, ok=True, data=None):
    r = subprocess.run(a, capture_output=True, input=data)
    said = (r.stdout + r.stderr).decode(errors="replace").strip()
    if ok and r.returncode:
        raise Exception(f"{' '.join(a[3:] or a)[:200]}: {said[-1500:]}")
    return said


class Check:
    def __init__(self, image, tar):
        self.image, self.name, self.failed = image, f"kalkidb-check-{PORT}", 0
        self.tar = tar
        self.systemd = image.endswith("-init")

    def sh(self, cmd, ok=True):
        return run("docker", "exec", self.name, "sh", "-c", cmd, ok=ok)

    def step(self, what, f):
        try:
            said = f()
            print(f"  ok    {what}{': ' + str(said) if said else ''}", flush=True)
        except Exception as e:
            self.failed += 1
            print(f"  FAIL  {what}: {type(e).__name__}: {e}", flush=True)

    def client(self, **more):
        return MongoClient("127.0.0.1", PORT, directConnection=True, serverSelectionTimeoutMS=20000, **more)

    def all(self):
        run("docker", "rm", "-f", self.name, ok=False)
        how = ["--privileged", "--cgroupns=private", "--tmpfs", "/run"] if self.systemd else ["--init"]
        run("docker", "run", "-d", "--network", "host", "--name", self.name, *how, self.image, *([] if self.systemd else ["sleep", "infinity"]))
        try:
            print(f"{self.image}: {self.sh('. /etc/os-release; echo $PRETTY_NAME; ldd --version 2>&1 | head -n 1', ok=False)!r}", flush=True)
            self.steps()
        finally:
            run("docker", "rm", "-f", self.name, ok=False)
        return self.failed

    def steps(self):
        def unpack():
            # (docker unpacks it, as some images have no tar)
            with tarfile.open(self.tar) as f:
                self.top = f.getnames()[0]
            plain = gzip.open(self.tar).read()
            run("docker", "cp", "-", f"{self.name}:/opt", data=plain)
            return self.sh(f"/opt/{self.top}/kalkidb --version")
        self.step("starts at all", unpack)
        if self.failed:
            return
        self.step("installs", self.install)
        if self.failed:
            return
        self.step("inserts, reads, updates, deletes", self.basics)
        self.step("indexes", self.indexes)
        self.step("groups, and dates in a named time zone", self.reports)
        self.step("dashboard", lambda: self.page())
        self.step("no confirmed write is lost by a kill", self.kill)
        self.step("stops cleanly, with the data there afterwards", self.restart)
        self.step("updates, with the settings kept", self.update)
        self.step("uninstalls and keeps the data", lambda: self.remove(""))
        self.step("installs again and finds the data", self.again)
        self.step("uninstalls with the data", lambda: self.remove("--delete-data"))

    def start(self):
        if self.systemd:
            self.sh("systemctl start kalkidb")
        else:
            # what the service does, without one
            conf = self.sh("cat /etc/kalkidb/kalkidb.conf")
            run("docker", "exec", "-d", "-u", "kalkidb", self.name, "sh", "-c", f"{conf}\nexec {AT} --dbpath $KALKIDB_DATA $KALKIDB_OPTIONS >>/tmp/log 2>&1")
        self.client().admin.command("ping")

    def log(self):
        return self.sh("journalctl -u kalkidb -o cat --no-pager" if self.systemd else "cat /tmp/log", ok=False)

    def pid(self):
        # (not every image has pidof or pgrep)
        return self.sh("for p in /proc/[0-9]*; do [ \"$(cat $p/comm 2>/dev/null)\" != kalkidb ] || echo ${p#/proc/}; done").split()

    def gone(self):
        end = time.time() + 30
        while self.pid():
            if time.time() > end:
                raise Exception("the server still runs")
            time.sleep(.1)

    def install(self, first=True):
        self.sh(": >>/tmp/log; chmod 666 /tmp/log")
        if first:
            # (nothing can be installed here, so the user is made by hand where the image has no program for it)
            self.sh("command -v useradd >/dev/null || command -v adduser >/dev/null || "
                    "{ echo kalkidb:x:990: >>/etc/group; echo kalkidb:x:990:990::/var/lib/kalkidb:/sbin/nologin >>/etc/passwd; }")
            # settings from before are to be kept
            self.sh(f"mkdir -p /etc/kalkidb; printf 'KALKIDB_OPTIONS=\"--port {PORT}\"\\nKALKIDB_DATA=/var/lib/kalkidb\\n' >/etc/kalkidb/kalkidb.conf")
        said = self.sh(f"cd /opt/{self.top} && ./install.sh")
        if self.systemd and "It runs" not in said:
            raise Exception(said)
        if not self.systemd:
            self.start()
        [pid] = self.pid()
        user = self.sh(f"ls -ld /proc/{pid} | awk '{{print $3}}'")
        rights = self.sh("ls -ld /var/lib/kalkidb | cut -c1-10")
        if user != "kalkidb" or rights != "drwx------":
            raise Exception(f"runs as {user}, data {rights}")
        return "as a systemd service" if self.systemd else "started by hand"

    def basics(self):
        c = self.client().shop.orders
        day = datetime.datetime(2026, 1, 15, 12)
        c.insert_many([{"_id": i, "city": ["Pune", "Delhi", "Goa"][i % 3], "n": i, "at": day} for i in range(30000)])
        assert c.update_many({"city": "Goa"}, {"$inc": {"n": 100000}}).modified_count == 10000
        assert c.delete_many({"_id": {"$gte": 29000}}).deleted_count == 1000
        assert c.find_one({"_id": 5})["n"] == 100005 and c.count_documents({}) == 29000

    def indexes(self):
        db = self.client().shop
        db.orders.create_index([("city", 1), ("n", -1)])
        assert "IXSCAN" in str(db.orders.find({"city": "Pune"}).explain())
        db.users.create_index("mail", unique=True)
        db.users.insert_one({"mail": "a"})
        try:
            db.users.insert_one({"mail": "a"})
        except DuplicateKeyError:
            return
        raise Exception("a duplicate was taken")

    def reports(self):
        c = self.client().shop.orders
        assert [x["n"] for x in c.aggregate([{"$group": {"_id": "$city", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}])] == [9667, 9666, 9667]
        hour = lambda zone: next(c.aggregate([{"$limit": 1}, {"$project": {"h": {"$hour": {"date": "$at", "timezone": zone}}}}]))["h"]
        assert (hour("Asia/Kolkata"), hour("US/Eastern")) == (17, 7)
        try:
            hour("Asia/Kolkat")
        except OperationFailure as e:
            assert e.code == 40485
        has = self.sh("ls /usr/share/zoneinfo/Asia/Kolkata", ok=False).startswith("/usr")
        return "the system's zones" if has else "the program's own zones"

    def page(self):
        with urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{PORT + 1000}/"), timeout=10) as r:
            assert r.read().startswith(b"<!DOCTYPE html>")

    def kill(self):
        c = self.client().shop.kills
        for i in range(2000):
            c.insert_one({"_id": i})
        [pid] = self.pid()
        self.sh(f"kill -KILL {pid}")
        if self.systemd:
            # it has to come back by itself
            end = time.time() + 20
            while self.pid() in ([], [pid]) and time.time() < end:
                time.sleep(.2)
        else:
            self.gone()
            self.start()
        db = self.client().shop
        assert db.kills.count_documents({}) == 2000 and db.orders.count_documents({}) == 29000
        assert db.command("validate", "orders", full=True)["valid"]

    def stop(self):
        before = self.log().count("stopped cleanly")
        if self.systemd:
            self.sh("systemctl stop kalkidb")
        else:
            self.sh(f"kill {self.pid()[0]}")
        self.gone()
        time.sleep(.3)
        assert self.log().count("stopped cleanly") == before + 1, self.log()[-500:]

    def restart(self):
        self.stop()
        self.start()
        db = self.client().shop
        assert db.orders.count_documents({}) == 29000 and len(db.orders.index_information()) == 2

    def update(self):
        if not self.systemd:
            self.stop()
        self.install(first=False)
        assert self.client().shop.orders.count_documents({}) == 29000

    def remove(self, how):
        if not self.systemd:
            self.stop()
        said = self.sh(f"sh /usr/local/share/kalkidb/uninstall.sh {how}")
        self.gone()
        there = self.sh(f"ls -d {AT} /usr/local/share/kalkidb /etc/systemd/system/kalkidb.service /var/lib/kalkidb /etc/kalkidb 2>/dev/null; id kalkidb >/dev/null 2>&1 && command -v userdel deluser >/dev/null && echo user", ok=False).split()
        assert sorted(there) == ([] if how else ["/etc/kalkidb", "/var/lib/kalkidb"] + ["user"] * ("user" in there)), (there, said)

    def again(self):
        self.install(first=False)
        assert self.client().shop.orders.count_documents({}) == 29000


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    tar = sys.argv[1]
    bad = {}
    for image in sys.argv[2:] or (ALPINE if tar.endswith("-alpine.tar.gz") else IMAGES):
        failed = Check(image, tar).all()
        if failed:
            bad[image] = failed
    print("every check passed" if not bad else f"FAILED: {bad}")
    sys.exit(bool(bad))


main()
