"""As crash.py, but most of the kills take the power away too: what the server had not flushed is gone, or there in part and in any order. Every
third start has a disk that is as slow to flush as a hard disk. Linux only. Run: python3 tests/files/powercut.py [seconds] [seed]"""
import os, sys
from lab import skip

if not sys.platform.startswith("linux"):
    skip("it puts a library between the server and the system, which works on Linux alone")
os.environ["POWER"] = "1"
import crash  # noqa: E402,F401  (it runs when it is imported)
