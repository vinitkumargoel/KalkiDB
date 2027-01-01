"""The functions of kalkidb.h. ctypes lets other threads run while one of them is at work, except for short commands: giving Python's lock
away and getting it back takes longer than they do, and much longer when other threads want it."""
from __future__ import annotations

import ctypes
import os
import pathlib
import sys
import threading
from ctypes import POINTER, byref, c_char_p, c_int, c_size_t, c_void_p, string_at
from time import perf_counter_ns as _clock

TRANSACTIONS = 1
LATER, UNFLUSHED = 2, 3
# {ping: 1, $db: "admin"}
PING = b"\x1e\0\0\0\x10ping\0\1\0\0\0\x02$db\0\6\0\0\0admin\0\0"
BRIEF = 2
# more bytes than this are not worth trying with the lock held
LARGE = 64 << 10
# Bits of the clock in nanoseconds that are all zero for 0.26 of every 2.1 milliseconds. All commands give the lock away then, so that other
# threads get it: a thread that gives it away only now and then takes it back before they have woken up, and they could wait for seconds.
TURNS = 7 << 18


class Reply(ctypes.Structure):
    _fields_ = [("data", c_void_p), ("length", c_size_t), ("capacity", c_size_t)]

    def __del__(self):
        if self.data:
            _free_reply(byref(self))


def _find() -> str:
    given = os.environ.get("KALKIDB_LIBRARY")
    if given:
        return given
    here = pathlib.Path(__file__).resolve().parent
    # the second one: the repository itself, after `cargo build --release -p kalkidb-library`
    for path in (here / "libkalkidb.so", here.parent.parent.parent / "target/release/libkalkidb.so"):
        if path.exists():
            return str(path)
    raise ImportError("libkalkidb.so is not in the package; KALKIDB_LIBRARY can say where it is")


_lib = ctypes.CDLL(_find())


def _function(name: str, result, *args, lib=_lib):
    f = getattr(lib, name)
    f.restype, f.argtypes = result, args
    return f


_open = _function("kalkidb_open", c_int, c_char_p, c_int, POINTER(c_void_p), c_char_p, c_size_t)
_call = _function("kalkidb_call", c_int, c_void_p, c_char_p, c_size_t, c_char_p, c_char_p, c_size_t, c_int, POINTER(Reply))
# the same with the lock held, for the flag BRIEF; where Python has no such lock there is nothing to win
_brief = _function("kalkidb_call", _call.restype, *_call.argtypes, lib=ctypes.PyDLL(_lib._name)) if getattr(sys, "_is_gil_enabled", lambda: True)() else None
_flush = _function("kalkidb_flush", c_int, c_void_p)
_close = _function("kalkidb_close", None, c_void_p)
_free = _function("kalkidb_free", None, c_void_p)
_free_reply = _function("kalkidb_reply_free", None, POINTER(Reply))
_version = _function("kalkidb_version", c_char_p)
_HEAR = ctypes.CFUNCTYPE(None, c_void_p, c_char_p)
_log = _function("kalkidb_log", None, _HEAR, c_void_p)


class Spare(threading.local):
    """Replies that no command of this thread uses just now, whose memory the next ones use again."""

    def __init__(self):
        self.replies = []


class Handle:
    """An open database. Commands and replies are BSON."""

    def __init__(self, path: str | os.PathLike, flags: int):
        self._db = None
        db, why = c_void_p(), ctypes.create_string_buffer(1024)
        place = os.fsencode(path)
        if b"\0" in place:
            raise ValueError("embedded null byte")  # the library would take it for the end
        if _open(place, flags, byref(db), why, len(why)):
            raise OSError(why.value.decode(errors="replace"))
        self._db = db.value
        self._spare = Spare()

    def call(self, command: bytes, name: bytes | None = None, items: bytes | None = None) -> bytes:
        # taken for as long as the command runs: a signal handler may interrupt it and give commands of its own on this thread
        spare = self._spare.replies
        if spare:
            both = reply, ref = spare.pop()
        else:
            reply = Reply()
            both = reply, ref = reply, byref(reply)
        length = len(command)
        # a find, or a write with a single statement
        if items:
            size = len(items)
            brief = size + length < LARGE and items.startswith(size.to_bytes(4, "little"))
        else:
            size, brief = 0, length < LARGE and command.startswith(b"\x02find\0", 4)
        did = _brief(self._db, command, length, name, items, size, BRIEF, ref) if brief and _brief and _clock() & TURNS else LATER
        if did == LATER:
            did = _call(self._db, command, length, name, items, size, 0, ref)
        if not did:
            pass
        elif did == UNFLUSHED:
            if _flush(self._db):
                # what the reply promises is not true; the next one says why
                _call(self._db, PING, len(PING), None, None, 0, 0, ref)
        else:
            raise RuntimeError("the library failed; this is a bug in KalkiDB")
        answer = string_at(reply.data, reply.length)
        if not spare:
            spare.append(both)
        return answer

    def flush(self) -> None:
        if _flush(self._db):
            raise OSError("the database is closed, or has failed")

    def close(self) -> None:
        _close(self._db)

    def __del__(self):
        # not before the last reference is gone, so that no call can be under way
        if self._db:
            _free(self._db)
            self._db = None


def version() -> str:
    return _version().decode()


_heard = None
_hearing = threading.Lock()


def log_to(f) -> None:
    global _heard
    new = _HEAR(lambda _, line: f(line.decode(errors="replace"))) if f else _HEAR()
    with _hearing:
        _log(new, None)
        _heard = new  # the library calls it: it must live, and the one before it until now
