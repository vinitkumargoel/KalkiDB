"""Makes errors in a test's threads count. A thread that dies only prints; the program would still say fine."""
import sys, threading

FAILED = []                    # texts
_watching = False


def watch():
    """Sets threading.excepthook: prints as before and adds to FAILED."""
    global _watching
    if _watching:
        return
    _watching = True
    before = threading.excepthook

    def hook(a):
        before(a)
        if a.exc_type is not SystemExit or a.exc_value.code not in (None, 0):
            FAILED.append(f"{a.thread.name if a.thread else 'a thread'}: {a.exc_type.__name__}: {a.exc_value}")
    threading.excepthook = hook


def failed():
    """For a program that has its own end."""
    return list(FAILED)


def finish(bad=0):
    """Exits with 1 if `bad` or a thread has failed, after naming them; else returns."""
    if bad or FAILED:
        for text in FAILED:
            print("FAILED in", text)
        sys.exit(1)
