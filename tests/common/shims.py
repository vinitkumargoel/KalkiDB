"""The libraries that make the disk fail or stand still: fail.c, powercut.c, stall.c and sweep.c, to be put before the system's own with LD_PRELOAD. Linux only."""
import os, subprocess, tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
BUILT = os.path.join(os.path.dirname(os.path.dirname(HERE)), "target", "shims")


def shim(name):
    """The path of the library made from <name>.c, which is built if that has changed."""
    source, library = f"{HERE}/{name}.c", f"{BUILT}/{name}.so"
    if not os.path.exists(library) or os.path.getmtime(library) < os.path.getmtime(source):
        os.makedirs(BUILT, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=BUILT) as d:   # several tests may do this at once: each puts a whole file there
            subprocess.run(["cc", "-shared", "-fPIC", "-O2", "-w", "-o", f"{d}/{name}.so", source, "-ldl"], check=True)
            os.replace(f"{d}/{name}.so", library)
    return library
