"""The functions of sandpiperdb.h. ctypes lets other threads run while one of them is at work."""
from __future__ import annotations

import ctypes
import os
import pathlib
import threading
from ctypes import POINTER, byref, c_char_p, c_int, c_size_t, c_void_p, string_at

TRANSACTIONS = 1


class Reply(ctypes.Structure):
    _fields_ = [("data", c_void_p), ("length", c_size_t), ("capacity", c_size_t)]

    def __del__(self):
        if self.data:
            _free_reply(byref(self))


def _find() -> str:
    given = os.environ.get("SANDPIPERDB_LIBRARY")
    if given:
        return given
    here = pathlib.Path(__file__).resolve().parent
    # the second one: the repository itself, after `cargo build --release -p sandpiperdb-library`
    for path in (here / "libsandpiperdb.so", here.parent.parent.parent / "target/release/libsandpiperdb.so"):
        if path.exists():
            return str(path)
    raise ImportError("libsandpiperdb.so is not in the package; SANDPIPERDB_LIBRARY can say where it is")


_lib = ctypes.CDLL(_find())


def _function(name: str, result, *args):
    f = getattr(_lib, name)
    f.restype, f.argtypes = result, args
    return f


_open = _function("sandpiperdb_open", c_int, c_char_p, c_int, POINTER(c_void_p), c_char_p, c_size_t)
_call = _function("sandpiperdb_call", c_int, c_void_p, c_char_p, c_size_t, c_char_p, c_char_p, c_size_t, c_int, POINTER(Reply))
_flush = _function("sandpiperdb_flush", c_int, c_void_p)
_close = _function("sandpiperdb_close", None, c_void_p)
_free = _function("sandpiperdb_free", None, c_void_p)
_free_reply = _function("sandpiperdb_reply_free", None, POINTER(Reply))
_version = _function("sandpiperdb_version", c_char_p)
_HEAR = ctypes.CFUNCTYPE(None, c_void_p, c_char_p)
_log = _function("sandpiperdb_log", None, _HEAR, c_void_p)


class Handle:
    """An open database. Commands and replies are BSON."""

    def __init__(self, path: str | os.PathLike, flags: int):
        self._db = None
        db, why = c_void_p(), ctypes.create_string_buffer(1024)
        if _open(os.fsencode(path), flags, byref(db), why, len(why)):
            raise OSError(why.value.decode(errors="replace"))
        self._db = db.value
        # each thread has a reply of its own, whose memory it uses again and again
        self._local = threading.local()

    def call(self, command: bytes, name: bytes | None = None, items: bytes | None = None) -> bytes:
        try:
            reply = self._local.reply
        except AttributeError:
            reply = self._local.reply = Reply()
            self._local.ref = byref(reply)
        if _call(self._db, command, len(command), name, items, len(items) if items else 0, 0, self._local.ref):
            raise RuntimeError("the library failed; this is a bug in SandpiperDB")
        return string_at(reply.data, reply.length)

    def flush(self) -> None:
        if _flush(self._db):
            raise OSError("the database is closed")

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


def log_to(f) -> None:
    global _heard
    new = _HEAR(lambda _, line: f(line.decode(errors="replace"))) if f else _HEAR()
    _log(new, None)
    _heard = new  # the library calls it: it must live, and the one before it until now
