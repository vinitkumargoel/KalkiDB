"""PyMongo's classes, on a database inside this program."""
from __future__ import annotations

import os
import time
import uuid
from collections.abc import Callable, Iterable, Iterator, Mapping, MutableMapping, Sequence
from typing import Any, TypeVar

import bson
from bson import Binary, Int64, ObjectId
from bson.codec_options import DEFAULT_CODEC_OPTIONS, CodecOptions
from pymongo import ASCENDING, DeleteMany, DeleteOne, IndexModel, InsertOne, ReplaceOne, UpdateMany, UpdateOne, WriteConcern
from pymongo.errors import (
    BulkWriteError, CollectionInvalid, CursorNotFound, DuplicateKeyError, ExecutionTimeout, InvalidName, InvalidOperation, OperationFailure, PyMongoError, WriteConcernError, WriteError,
)
from pymongo.results import BulkWriteResult, DeleteResult, InsertManyResult, InsertOneResult, UpdateResult

from . import _library

Document = Mapping[str, Any]
Keys = str | Sequence[Any] | Mapping[str, Any]
T = TypeVar("T")

# what one command takes: documents or statements, and bytes
MOST = 100_000
MUCH = 47_000_000
# How MongoDB calls these options. The others have the same name, or come as MongoDB calls them already.
NAMES = {
    "array_filters": "arrayFilters", "allow_disk_use": "allowDiskUse", "batch_size": "batchSize", "max_time_ms": "maxTimeMS", "return_key": "returnKey",
    "show_record_id": "showRecordId", "no_cursor_timeout": "noCursorTimeout", "max_await_time_ms": "maxAwaitTimeMS", "bypass_document_validation": "bypassDocumentValidation",
}


def _put(to: dict, options: Mapping[str, Any]) -> dict:
    """Adds the options that were given."""
    for k, v in options.items():
        if v is not None:
            if k == "hint" and not isinstance(v, str):
                v = _keys(v)
            to[NAMES.get(k, k)] = getattr(v, "document", v)
    return to


def _keys(k: Keys) -> dict:
    """The fields of an index or an order, in any of the forms PyMongo takes."""
    if isinstance(k, str):
        return {k: ASCENDING}
    if isinstance(k, Mapping):
        return dict(k)
    if len(k) == 2 and isinstance(k[0], str) and not isinstance(k[1], (str, tuple, list)):
        return {k[0]: k[1]}
    return dict((x, ASCENDING) if isinstance(x, str) else x for x in k)


def _raise(reply: Document) -> None:
    """Raises what a command answered that failed."""
    code, why = reply.get("code"), reply.get("errmsg", "")
    if code == 91:
        raise InvalidOperation(why)
    kind = {11000: DuplicateKeyError, 11001: DuplicateKeyError, 12582: DuplicateKeyError, 50: ExecutionTimeout, 43: CursorNotFound}.get(code, OperationFailure)
    raise kind(why, code, reply)


def _check_write(reply: Document) -> None:
    """Raises the error of a single statement."""
    if e := reply.get("writeErrors"):
        e = e[0]
        raise (DuplicateKeyError if e.get("code") in (11000, 11001, 12582) else WriteError)(e.get("errmsg", ""), e.get("code"), e)
    if e := reply.get("writeConcernError"):
        raise WriteConcernError(e.get("errmsg", ""), e.get("code"), e)


class Client:
    """A database in a directory, which is made if it is not there. Any number of threads can share it.

    `transactions`: also have transactions and change streams, which keep a log of all changes; the directory remembers this.
    `write_concern`: `WriteConcern(j=True)` makes each write wait for the disk, so that it survives a power cut. Without, that
    is so 0.1 seconds later; the end of the program alone loses nothing either way.
    """

    def __init__(self, path: str | os.PathLike, transactions: bool = False, *, write_concern: WriteConcern | None = None, codec_options: CodecOptions | None = None,
                 document_class: type | None = None, tz_aware: bool = False, tzinfo=None):
        self._handle = None
        self.path = os.fspath(path)
        self.codec_options = codec_options or CodecOptions(document_class=document_class or dict, tz_aware=tz_aware or tzinfo is not None, tzinfo=tzinfo)
        self.write_concern = write_concern or WriteConcern()
        self._idle: list[tuple[dict, int]] = []  # names of ended sessions for the next ones: the database remembers each for a while
        self._handle = _library.Handle(path, _library.TRANSACTIONS if transactions else 0)

    def _run(self, db: str, command: dict, session: Session | None = None, items: tuple[bytes, bytes] | None = None, codec: CodecOptions | None = None, check: bool = True, told: bool = False) -> Any:
        command["$db"] = db
        if session is not None:
            session._apply(self, command)
        name, docs = items or (None, None)
        reply = bson.decode(self._handle.call(bson.encode(command, codec_options=codec or DEFAULT_CODEC_OPTIONS), name, docs), codec or self.codec_options)
        if check and not reply["ok"]:
            _raise(reply)
        # those with a list say which of their statements failed, and commit and abort have rules of their own
        if check and not told and "writeConcernError" in reply and items is None and next(iter(command)) not in ("commitTransaction", "abortTransaction"):
            _check_write(reply)
        return reply

    def __getitem__(self, name: str) -> Database:
        return Database(self, name)

    def __getattr__(self, name: str) -> Database:
        if name.startswith("_"):
            raise AttributeError(name)
        return Database(self, name)

    def get_database(self, name: str, **options) -> Database:
        return Database(self, name, **options)

    def list_databases(self, session: Session | None = None, **options) -> list[dict]:
        return self._run("admin", _put({"listDatabases": 1}, options), session)["databases"]

    def list_database_names(self, session: Session | None = None) -> list[str]:
        return [d["name"] for d in self.list_databases(session, nameOnly=True)]

    def drop_database(self, name: str | Database, session: Session | None = None) -> None:
        self._run(name if isinstance(name, str) else name.name, {"dropDatabase": 1}, session)

    def start_session(self) -> Session:
        """For transactions."""
        return Session(self)

    def watch(self, pipeline: Sequence[Document] | None = None, **options) -> ChangeStream:
        """The changes in all databases. Needs `transactions`."""
        return ChangeStream(self, "admin", 1, {"allChangesForCluster": True}, pipeline, options, self.codec_options)

    def flush(self) -> None:
        """Waits until everything written so far is on disk."""
        try:
            self._handle.flush()
        except OSError:
            self.admin.command("ping")  # its error says why
            raise

    def close(self) -> None:
        """Ends the use of the database. Without it, nothing is lost either."""
        if self._handle:
            self._handle.close()

    def __enter__(self) -> Client:
        return self

    def __exit__(self, *_) -> None:
        self.close()

    def __repr__(self) -> str:
        return f"Client({self.path!r})"

    def __eq__(self, other) -> bool:
        return self is other

    __hash__ = object.__hash__


class _Named:
    """What databases and collections have in common: options that they pass on."""

    def __init__(self, codec_options: CodecOptions, write_concern: WriteConcern):
        self.codec_options, self.write_concern = codec_options, write_concern
        self._concern = write_concern.document or None

    def _concerned(self, command: dict, session: Session | None) -> dict:
        if self._concern and not (session and session.in_transaction):
            command["writeConcern"] = self._concern
        return command


class Database(_Named):
    def __init__(self, client: Client, name: str, codec_options: CodecOptions | None = None, write_concern: WriteConcern | None = None):
        if not name or any(c in name for c in '/\\. "$\0'):
            raise InvalidName(f"{name!r} cannot be the name of a database")
        super().__init__(codec_options or client.codec_options, write_concern or client.write_concern)
        self.client, self.name = client, name

    def __getitem__(self, name: str) -> Collection:
        return Collection(self, name)

    def __getattr__(self, name: str) -> Collection:
        if name.startswith("_"):
            raise AttributeError(name)
        return Collection(self, name)

    def get_collection(self, name: str, codec_options: CodecOptions | None = None, write_concern: WriteConcern | None = None) -> Collection:
        return Collection(self, name, codec_options, write_concern)

    def command(self, command: str | MutableMapping[str, Any], value: Any = 1, check: bool = True, session: Session | None = None, codec_options: CodecOptions | None = None, **options) -> dict:
        """Runs any command of MongoDB."""
        c = {command: value} if isinstance(command, str) else dict(command)
        c.update(options)
        return self.client._run(self.name, c, session, codec=codec_options or DEFAULT_CODEC_OPTIONS, check=check, told=True)  # (the answer says all)

    def create_collection(self, name: str, session: Session | None = None, check_exists: bool = True, **options) -> Collection:
        if check_exists and name in self.list_collection_names(filter={"name": name}):
            raise CollectionInvalid(f"collection {name} already exists")
        self.client._run(self.name, self._concerned(_put({"create": name}, options), session), session)
        return self[name]

    def list_collections(self, session: Session | None = None, filter: Document | None = None, **options) -> Cursor:
        return Cursor(self.client, self.name, _put({"listCollections": 1, "filter": filter or {}, "cursor": {}}, options), session, self.codec_options)

    def list_collection_names(self, session: Session | None = None, filter: Document | None = None) -> list[str]:
        return [c["name"] for c in self.list_collections(session, filter, nameOnly=not filter or set(filter) == {"name"})]

    def drop_collection(self, name: str | Collection, session: Session | None = None) -> dict:
        return self.client._run(self.name, self._concerned({"drop": name if isinstance(name, str) else name.name}, session), session)

    def aggregate(self, pipeline: Sequence[Document], session: Session | None = None, **options) -> Cursor:
        return _aggregate(self, self.client, self.name, 1, pipeline, session, options)

    def watch(self, pipeline: Sequence[Document] | None = None, **options) -> ChangeStream:
        """The changes in this database. Needs `transactions`."""
        return ChangeStream(self.client, self.name, 1, {}, pipeline, options, self.codec_options)

    def __eq__(self, other) -> bool:
        return isinstance(other, Database) and (self.client, self.name) == (other.client, other.name)

    def __hash__(self) -> int:
        return hash((id(self.client), self.name))

    def __repr__(self) -> str:
        return f"Database({self.client!r}, {self.name!r})"


def _aggregate(of: _Named, client: Client, db: str, coll: str | int, pipeline: Sequence[Document], session: Session | None, options: dict) -> Cursor:
    size = options.pop("batchSize", options.pop("batch_size", None))
    c = _put({"aggregate": coll, "pipeline": pipeline, "cursor": {} if size is None else {"batchSize": size}}, options)
    if pipeline and next(iter(pipeline[-1]), "") in ("$out", "$merge"):
        of._concerned(c, session)
    cursor = Cursor(client, db, c, session, of.codec_options, size or 0)
    cursor._begin()
    return cursor


class Collection(_Named):
    def __init__(self, database: Database, name: str, codec_options: CodecOptions | None = None, write_concern: WriteConcern | None = None):
        if not name or ".." in name or name[0] == "." or name[-1] == "." or "\0" in name:
            raise InvalidName(f"{name!r} cannot be the name of a collection")
        super().__init__(codec_options or database.codec_options, write_concern or database.write_concern)
        self.database, self.name = database, name
        self._client, self._db = database.client, database.name

    @property
    def full_name(self) -> str:
        return f"{self._db}.{self.name}"

    def with_options(self, codec_options: CodecOptions | None = None, write_concern: WriteConcern | None = None) -> Collection:
        return Collection(self.database, self.name, codec_options or self.codec_options, write_concern or self.write_concern)

    def __getitem__(self, name: str) -> Collection:
        return Collection(self.database, f"{self.name}.{name}", self.codec_options, self.write_concern)

    def __getattr__(self, name: str) -> Collection:
        if name.startswith("_"):
            raise AttributeError(name)
        return self[name]

    def _run(self, command: dict, session: Session | None, items: tuple[bytes, bytes] | None = None, writes: bool = False) -> dict:
        if writes and self._concern:
            self._concerned(command, session)
        return self._client._run(self._db, command, session, items, self.codec_options)

    # ---- writing ----

    def insert_one(self, document: MutableMapping[str, Any], bypass_document_validation: bool | None = None, session: Session | None = None, comment: Any = None) -> InsertOneResult:
        if not isinstance(document, bson.raw_bson.RawBSONDocument) and "_id" not in document:
            document["_id"] = ObjectId()
        c = {"insert": self.name}
        if bypass_document_validation or comment is not None:
            _put(c, {"bypassDocumentValidation": bypass_document_validation, "comment": comment})
        _check_write(self._run(c, session, (b"documents", bson.encode(document, codec_options=self.codec_options)), True))
        return InsertOneResult(document.get("_id"), True)  # (the server gives one to a raw document without)

    def insert_many(self, documents: Iterable[MutableMapping[str, Any]], ordered: bool = True, bypass_document_validation: bool | None = None, session: Session | None = None,
                    comment: Any = None) -> InsertManyResult:
        ids: list[Any] = []

        def ready() -> Iterator[bytes]:
            for d in documents:
                if not isinstance(d, bson.raw_bson.RawBSONDocument) and "_id" not in d:
                    d["_id"] = ObjectId()
                ids.append(d.get("_id"))
                yield bson.encode(d, codec_options=self.codec_options)

        result = _Totals()
        for group in _groups(ready()):
            if not self._batch(result, "insert", "documents", group, None, ordered, session, {"bypassDocumentValidation": bypass_document_validation, "comment": comment}):
                break
        if not ids:
            raise TypeError("documents must be a non-empty list")
        result.finish()
        return InsertManyResult(ids, True)

    def _batch(self, result: _Totals, command: str, name: str, group: list[bytes], places: list[int] | None, ordered: bool, session: Session | None, options: dict) -> bool:
        """Runs one kind of write for several statements. False: it ended with an error, and the rest is not to be done."""
        c = _put({command: self.name, "ordered": ordered}, options)
        r = self._run(c, session, (name.encode(), b"".join(group)), True)
        return result.add(command, r, len(group), places) or not ordered

    def bulk_write(self, requests: Sequence[Any], ordered: bool = True, bypass_document_validation: bool | None = None, session: Session | None = None, comment: Any = None,
                   let: Document | None = None) -> BulkWriteResult:
        if not requests:
            raise InvalidOperation("No operations to execute")
        steps = [self._statement(r) for r in requests]
        if ordered:
            runs: list[tuple[str, list[int]]] = []
            for i, (kind, _) in enumerate(steps):
                if not runs or runs[-1][0] != kind:
                    runs.append((kind, []))
                runs[-1][1].append(i)
        else:
            runs = [(k, [i for i, s in enumerate(steps) if s[0] == k]) for k in ("insert", "update", "delete")]
        result = _Totals()
        for kind, places in runs:
            at = 0
            options = {"comment": comment, "let": let if kind != "insert" else None, "bypassDocumentValidation": bypass_document_validation if kind != "delete" else None}
            name = {"insert": "documents", "update": "updates", "delete": "deletes"}[kind]
            for group in _groups(steps[i][1] for i in places):
                if not self._batch(result, kind, name, group, places[at:], ordered, session, options):
                    result.finish()
                at += len(group)
        return result.finish()

    def _statement(self, r: Any) -> tuple[str, bytes]:
        encode = lambda d: bson.encode(d, codec_options=self.codec_options)
        if isinstance(r, InsertOne):
            if not isinstance(r._doc, bson.raw_bson.RawBSONDocument) and "_id" not in r._doc:
                r._doc["_id"] = ObjectId()
            return "insert", encode(r._doc)
        if isinstance(r, (DeleteOne, DeleteMany)):
            return "delete", encode(_put({"q": r._filter, "limit": int(isinstance(r, DeleteOne))}, {"collation": r._collation, "hint": r._hint}))
        if isinstance(r, (UpdateOne, UpdateMany, ReplaceOne)):
            (_check_replacement if isinstance(r, ReplaceOne) else _check_update)(r._doc)
            more = {"collation": r._collation, "hint": r._hint, "sort": getattr(r, "_sort", None) and _keys(r._sort), "arrayFilters": getattr(r, "_array_filters", None)}
            return "update", encode(_put({"q": r._filter, "u": r._doc, "multi": isinstance(r, UpdateMany), "upsert": bool(r._upsert)}, more))
        raise TypeError(f"{r!r} is not a valid request")

    def _update(self, filter: Document, change: Any, upsert: bool, multi: bool, session: Session | None, let: Any, comment: Any, bypass: Any, options: dict) -> UpdateResult:
        if options.get("sort") is not None:
            options["sort"] = _keys(options["sort"])
        u = _put({"q": filter, "u": change, "multi": multi, "upsert": upsert}, options)
        c = _put({"update": self.name}, {"let": let, "comment": comment, "bypassDocumentValidation": bypass})
        r = self._run(c, session, (b"updates", bson.encode(u, codec_options=self.codec_options)), True)
        _check_write(r)
        if new := r.get("upserted"):
            r["upserted"], r["n"], r["updatedExisting"] = new[0]["_id"], r["n"], False
        return UpdateResult(r, True)

    def update_one(self, filter: Document, update: Any, upsert: bool = False, bypass_document_validation: bool | None = None, collation: Any = None,
                   array_filters: Sequence[Document] | None = None, hint: Keys | None = None, session: Session | None = None, let: Document | None = None, sort: Any = None,
                   comment: Any = None) -> UpdateResult:
        _check_update(update)
        return self._update(filter, update, upsert, False, session, let, comment, bypass_document_validation, {"collation": collation, "array_filters": array_filters, "hint": hint, "sort": sort})

    def update_many(self, filter: Document, update: Any, upsert: bool = False, array_filters: Sequence[Document] | None = None, bypass_document_validation: bool | None = None,
                    collation: Any = None, hint: Keys | None = None, session: Session | None = None, let: Document | None = None, comment: Any = None) -> UpdateResult:
        _check_update(update)
        return self._update(filter, update, upsert, True, session, let, comment, bypass_document_validation, {"collation": collation, "array_filters": array_filters, "hint": hint})

    def replace_one(self, filter: Document, replacement: Document, upsert: bool = False, bypass_document_validation: bool | None = None, collation: Any = None, hint: Keys | None = None,
                    session: Session | None = None, let: Document | None = None, sort: Any = None, comment: Any = None) -> UpdateResult:
        _check_replacement(replacement)
        return self._update(filter, replacement, upsert, False, session, let, comment, bypass_document_validation, {"collation": collation, "hint": hint, "sort": sort})

    def _delete(self, filter: Document, limit: int, session: Session | None, let: Any, comment: Any, options: dict) -> DeleteResult:
        d = _put({"q": filter, "limit": limit}, options)
        r = self._run(_put({"delete": self.name}, {"let": let, "comment": comment}), session, (b"deletes", bson.encode(d, codec_options=self.codec_options)), True)
        _check_write(r)
        return DeleteResult(r, True)

    def delete_one(self, filter: Document, collation: Any = None, hint: Keys | None = None, session: Session | None = None, let: Document | None = None, comment: Any = None) -> DeleteResult:
        return self._delete(filter, 1, session, let, comment, {"collation": collation, "hint": hint})

    def delete_many(self, filter: Document, collation: Any = None, hint: Keys | None = None, session: Session | None = None, let: Document | None = None, comment: Any = None) -> DeleteResult:
        return self._delete(filter, 0, session, let, comment, {"collation": collation, "hint": hint})

    def _find_and(self, filter: Document, what: dict, projection: Any, sort: Any, session: Session | None, options: dict) -> Any:
        c = _put({"findAndModify": self.name, "query": filter, **what}, {"fields": _fields(projection), "sort": sort and _keys(sort), **options})
        return self._run(c, session, writes=True).get("value")

    def find_one_and_update(self, filter: Document, update: Any, projection: Any = None, sort: Any = None, upsert: bool = False, return_document: bool = False,
                            array_filters: Sequence[Document] | None = None, hint: Keys | None = None, session: Session | None = None, **options) -> Any:
        _check_update(update)
        return self._find_and(filter, {"update": update, "upsert": upsert, "new": return_document}, projection, sort, session, {"array_filters": array_filters, "hint": hint, **options})

    def find_one_and_replace(self, filter: Document, replacement: Document, projection: Any = None, sort: Any = None, upsert: bool = False, return_document: bool = False,
                             hint: Keys | None = None, session: Session | None = None, **options) -> Any:
        _check_replacement(replacement)
        return self._find_and(filter, {"update": replacement, "upsert": upsert, "new": return_document}, projection, sort, session, {"hint": hint, **options})

    def find_one_and_delete(self, filter: Document, projection: Any = None, sort: Any = None, hint: Keys | None = None, session: Session | None = None, **options) -> Any:
        return self._find_and(filter, {"remove": True}, projection, sort, session, {"hint": hint, **options})

    # ---- reading ----

    def find(self, filter: Document | None = None, projection: Any = None, skip: int = 0, limit: int = 0, sort: Any = None, session: Session | None = None, batch_size: int = 0, **options) -> Cursor:
        c = Cursor(self._client, self._db, _put({"find": self.name, "filter": filter or {}}, {"projection": _fields(projection), **options}), session, self.codec_options, batch_size)
        if sort:
            c.sort(sort)
        return c.skip(skip).limit(limit)

    def find_one(self, filter: Any = None, projection: Any = None, sort: Any = None, skip: int = 0, session: Session | None = None, **options) -> Any:
        if filter is None:
            filter = {}
        elif not isinstance(filter, Mapping):
            filter = {"_id": filter}
        c = {"find": self.name, "filter": filter, "limit": 1, "singleBatch": True}
        if projection is not None or sort or skip or options:
            _put(c, {"projection": _fields(projection), "sort": sort and _keys(sort) or None, "skip": skip or None, **options})
        found = self._run(c, session)["cursor"]["firstBatch"]
        return found[0] if found else None

    def count_documents(self, filter: Document, session: Session | None = None, skip: int = 0, limit: int = 0, **options) -> int:
        stages: list[dict] = [{"$match": filter}]
        if skip:
            stages.append({"$skip": skip})
        if limit:
            stages.append({"$limit": limit})
        found = self._run(_put({"aggregate": self.name, "pipeline": [*stages, {"$group": {"_id": 1, "n": {"$sum": 1}}}], "cursor": {}}, options), session)["cursor"]["firstBatch"]
        return found[0]["n"] if found else 0

    def estimated_document_count(self, **options) -> int:
        return int(self._run(_put({"count": self.name}, options), None)["n"])

    def distinct(self, key: str, filter: Document | None = None, session: Session | None = None, **options) -> list:
        return self._run(_put({"distinct": self.name, "key": key, "query": filter or {}}, options), session)["values"]

    def aggregate(self, pipeline: Sequence[Document], session: Session | None = None, **options) -> Cursor:
        return _aggregate(self, self._client, self._db, self.name, pipeline, session, options)

    def watch(self, pipeline: Sequence[Document] | None = None, **options) -> ChangeStream:
        """The changes in this collection, as they happen. Needs `transactions`."""
        return ChangeStream(self._client, self._db, self.name, {}, pipeline, options, self.codec_options)

    # ---- the collection itself ----

    def create_index(self, keys: Keys, session: Session | None = None, comment: Any = None, **options) -> str:
        return self.create_indexes([IndexModel(list(_keys(keys).items()), **options)], session, comment=comment)[0]

    def create_indexes(self, indexes: Sequence[IndexModel], session: Session | None = None, comment: Any = None, **options) -> list[str]:
        self._run(_put({"createIndexes": self.name, "indexes": [i.document for i in indexes]}, {"comment": comment, **options}), session, writes=True)
        return [i.document["name"] for i in indexes]

    def drop_index(self, index: Keys, session: Session | None = None, comment: Any = None) -> None:
        name = index if isinstance(index, str) else "_".join(f"{k}_{v}" for k, v in _keys(index).items())
        self._run(_put({"dropIndexes": self.name, "index": name}, {"comment": comment}), session, writes=True)

    def drop_indexes(self, session: Session | None = None, comment: Any = None) -> None:
        try:
            self.drop_index("*", session, comment)
        except OperationFailure as e:
            if e.code != 26:
                raise

    def list_indexes(self, session: Session | None = None, comment: Any = None) -> Cursor:
        return Cursor(self._client, self._db, _put({"listIndexes": self.name, "cursor": {}}, {"comment": comment}), session, self.codec_options, missing=(26,))

    def index_information(self, session: Session | None = None) -> dict[str, dict]:
        out = {}
        for i in self.list_indexes(session):
            i["key"] = list(i["key"].items())
            name = i.pop("name")
            out[name] = dict(i)
        return out

    def rename(self, new_name: str, session: Session | None = None, **options) -> dict:
        c = _put({"renameCollection": self.full_name, "to": f"{self._db}.{new_name}"}, options)
        return self._client._run("admin", self._concerned(c, session), session)

    def drop(self, session: Session | None = None) -> None:
        self.database.drop_collection(self.name, session)

    def options(self, session: Session | None = None) -> dict:
        return next((c.get("options", {}) for c in self.database.list_collections(session, {"name": self.name})), {})

    def __eq__(self, other) -> bool:
        return isinstance(other, Collection) and (self.database, self.name) == (other.database, other.name)

    def __hash__(self) -> int:
        return hash((self.database, self.name))

    def __bool__(self) -> bool:
        raise NotImplementedError("Collection objects do not implement truth value testing: compare with None instead")

    def __repr__(self) -> str:
        return f"Collection({self.database!r}, {self.name!r})"


def _fields(p: Any) -> Any:
    """A projection. PyMongo also takes a list of names."""
    return p if p is None or isinstance(p, Mapping) else dict.fromkeys(p, 1) or {"_id": 1}


def _check_update(u: Any) -> None:
    if isinstance(u, Mapping):
        if not u:
            raise ValueError("update cannot be empty")
        if not next(iter(u)).startswith("$"):
            raise ValueError("update only works with $ operators")


def _check_replacement(r: Any) -> None:
    if not isinstance(r, Mapping):
        raise TypeError("replacement must be a mapping")
    if r and not isinstance(r, bson.raw_bson.RawBSONDocument) and next(iter(r)).startswith("$"):
        raise ValueError("replacement can not include $ operators")


def _groups(docs: Iterable[bytes]) -> Iterator[list[bytes]]:
    """As many documents at a time as fit into one command."""
    group, size = [], 0
    for d in docs:
        if group and (len(group) == MOST or size + len(d) > MUCH):
            yield group
            group, size = [], 0
        group.append(d)
        size += len(d)
    if group:
        yield group


class _Totals:
    """What several commands of one bulk write have done."""

    def __init__(self):
        self.r = {"writeErrors": [], "writeConcernErrors": [], "nInserted": 0, "nUpserted": 0, "nMatched": 0, "nModified": 0, "nRemoved": 0, "upserted": []}
        self.done = 0

    def add(self, command: str, reply: dict, n: int, places: list[int] | None) -> bool:
        r, place = self.r, (lambda i: places[i]) if places is not None else (lambda i, by=self.done: by + i)
        self.done += n
        if command == "insert":
            r["nInserted"] += reply["n"]
        elif command == "delete":
            r["nRemoved"] += reply["n"]
        else:
            new = [{"index": place(u["index"]), "_id": u["_id"]} for u in reply.get("upserted", ())]
            r["upserted"] += new
            r["nUpserted"] += len(new)
            r["nMatched"] += reply["n"] - len(new)
            r["nModified"] += reply.get("nModified", 0)
        errors = [{**e, "index": place(e["index"])} for e in reply.get("writeErrors", ())]
        r["writeErrors"] += errors
        if e := reply.get("writeConcernError"):
            r["writeConcernErrors"].append(e)
        return not errors

    def finish(self) -> BulkWriteResult:
        if self.r["writeErrors"] or self.r["writeConcernErrors"]:
            self.r["writeErrors"].sort(key=lambda e: e["index"])
            raise BulkWriteError(self.r)
        return BulkWriteResult(self.r, True)


class Cursor:
    """What a query finds, fetched as it is asked for."""

    def __init__(self, client: Client, db: str, command: dict, session: Session | None, codec: CodecOptions, batch: int = 0, missing: tuple = ()):
        self._client, self._db, self._command, self.session, self._codec, self._batch = client, db, command, session, codec, batch
        self._missing = missing  # errors that mean: nothing is there
        self._docs: list | None = None
        self._at, self._id, self._ns, self._got, self._more = 0, 0, "", 0, {}

    def _change(self, name: str, value: Any) -> Cursor:
        if self._docs is not None:
            raise InvalidOperation("cannot set options after executing query")
        self._command[name] = value
        return self

    def _without(self, **names: bool) -> Cursor:
        for name in [n for n, gone in names.items() if gone]:
            self._command.pop(name, None)
        return self

    def sort(self, key: Any, direction: Any = None) -> Cursor:
        return self._change("sort", {key: direction} if direction is not None else _keys(key))

    def limit(self, n: int) -> Cursor:
        self._change("limit", abs(n))
        self._change("singleBatch", n < 0)
        return self._without(**{"limit": not n, "singleBatch": n >= 0})

    def skip(self, n: int) -> Cursor:
        return self._change("skip", n)._without(skip=not n)

    def batch_size(self, n: int) -> Cursor:
        if self._docs is not None:
            raise InvalidOperation("cannot set options after executing query")
        self._batch = n
        return self

    def hint(self, index: Keys | None) -> Cursor:
        if index is None:
            self._command.pop("hint", None)
            return self
        return self._change("hint", index if isinstance(index, str) else _keys(index))

    def max_time_ms(self, ms: int | None) -> Cursor:
        return self if ms is None else self._change("maxTimeMS", ms)

    def collation(self, collation: Any) -> Cursor:
        return self if collation is None else self._change("collation", getattr(collation, "document", collation))

    def allow_disk_use(self, allow: bool) -> Cursor:
        return self._change("allowDiskUse", allow)

    def comment(self, comment: Any) -> Cursor:
        return self._change("comment", comment)

    def min(self, spec: Any) -> Cursor:
        return self._change("min", _keys(spec))

    def max(self, spec: Any) -> Cursor:
        return self._change("max", _keys(spec))

    def _begin(self) -> None:
        c = dict(self._command)
        if self._batch and "find" in c:
            c["batchSize"] = self._batch
        try:
            self._take(self._client._run(self._db, c, self.session, codec=self._codec), "firstBatch")
        except OperationFailure as e:
            if e.code not in self._missing:
                raise
            self._docs = []

    def _take(self, reply: dict, key: str) -> None:
        c = reply["cursor"]
        self._docs, self._at, self._id, self._ns, self._last = c[key], 0, c["id"], c.get("ns", ""), c

    def _next_batch(self) -> bool:
        """Fetches more. False: there is no more."""
        if self._docs is None:
            self._begin()
        elif self._id:
            c = {"getMore": Int64(self._id), "collection": self._ns.partition(".")[2]}
            if self._batch:
                c["batchSize"] = self._batch
            c.update(self._more)
            try:
                self._take(self._client._run(self._ns.partition(".")[0], c, self.session, codec=self._codec), "nextBatch")
            except PyMongoError:
                self._id = 0
                raise
        else:
            return False
        return True

    def next(self) -> Any:
        while self._docs is None or self._at == len(self._docs):
            if not self._next_batch():
                raise StopIteration
        d = self._docs[self._at]
        self._at += 1
        return d

    __next__ = next

    def __iter__(self) -> Cursor:
        return self

    def to_list(self, length: int | None = None) -> list:
        out: list = []
        while length is None or len(out) < length:
            if self._docs is None or self._at == len(self._docs):
                if not self._next_batch():
                    break
                continue
            end = len(self._docs) if length is None else min(len(self._docs), self._at + length - len(out))
            out += self._docs[self._at:end]
            self._at = end
        return out

    def clone(self) -> Cursor:
        return Cursor(self._client, self._db, dict(self._command), self.session, self._codec, self._batch, self._missing)

    def rewind(self) -> Cursor:
        self.close()
        self._docs, self._at = None, 0
        return self

    def distinct(self, key: str) -> list:
        return self._client[self._db][self._command["find"]].distinct(key, self._command.get("filter"), self.session)

    def explain(self, verbosity: str = "allPlansExecution") -> dict:
        return self._client._run(self._db, {"explain": self._command, "verbosity": verbosity}, None, codec=self._codec)

    @property
    def alive(self) -> bool:
        return self._docs is None or self._at < len(self._docs) or self._id != 0

    @property
    def cursor_id(self) -> int | None:
        return None if self._docs is None else self._id

    def close(self) -> None:
        if self._id:
            i, self._id = self._id, 0
            db, _, coll = self._ns.partition(".")
            self._client._run(db, {"killCursors": coll, "cursors": [Int64(i)]}, self.session, check=False)
        if self._docs is not None:
            self._at = len(self._docs)

    def __enter__(self) -> Cursor:
        return self

    def __exit__(self, *_) -> None:
        self.close()

    def __del__(self):
        try:
            if self.__dict__.get("_id") and self._client._handle:
                self.session = None  # it may have ended
                self.close()
        except Exception:
            pass


class Session:
    """For transactions: what is done with it either all happens, or none of it.

        with client.start_session() as s, s.start_transaction():
            accounts.update_one({"_id": 1}, {"$inc": {"money": -5}}, session=s)
            accounts.update_one({"_id": 2}, {"$inc": {"money": 5}}, session=s)
    """

    def __init__(self, client: Client):
        self.client = client
        try:
            self.session_id, self._number = client._idle.pop()  # a later transaction needs a higher number
        except IndexError:
            self.session_id, self._number = {"id": Binary(uuid.uuid4().bytes, 4)}, 0
        self._sure = True  # is it known how its last transaction ended?
        self._state = ""  # "starting", "open", "committed" or "aborted"
        self._sent = False  # has the database heard of this transaction?
        self._options: dict = {}
        self.has_ended = False

    @property
    def in_transaction(self) -> bool:
        return self._state in ("starting", "open")

    def _apply(self, client: Client, command: dict) -> None:
        if self.has_ended:
            raise InvalidOperation("Cannot use ended session")
        if client is not self.client:
            raise InvalidOperation("Can only use session with the Client that started it")
        command["lsid"] = self.session_id
        if self.in_transaction:
            command["txnNumber"], command["autocommit"] = Int64(self._number), False
            if self._state == "starting":
                command["startTransaction"] = True
                if rc := self._options.get("read_concern"):
                    command["readConcern"] = getattr(rc, "document", rc)
                self._state = "open"
                self._sent = True

    def start_transaction(self, read_concern: Any = None, write_concern: WriteConcern | None = None, read_preference: Any = None, max_commit_time_ms: int | None = None) -> _Transaction:
        if self.in_transaction:
            raise InvalidOperation("Transaction already in progress")
        self._number += 1
        self._state = "starting"
        self._sent = False
        self._options = {"read_concern": read_concern, "write_concern": write_concern or self.client.write_concern, "most": max_commit_time_ms}
        return _Transaction(self)

    def _end(self, command: str) -> None:
        c = {command: 1, "lsid": self.session_id, "txnNumber": Int64(self._number), "autocommit": False}
        if w := self._options["write_concern"].document:
            c["writeConcern"] = w
        if command == "commitTransaction" and self._options["most"]:
            c["maxTimeMS"] = self._options["most"]
        self._sure = False
        r = self.client._run("admin", c)
        self._sure = True
        if command == "commitTransaction" and (e := r.get("writeConcernError")):
            labels = [*r.get("errorLabels", []), *([] if e.get("code") in (79, 100) else ["UnknownTransactionCommitResult"])]
            raise WriteConcernError(e.get("errmsg", ""), e.get("code"), {**e, "errorLabels": labels})

    def commit_transaction(self) -> None:
        if self._state in ("", "aborted"):
            raise InvalidOperation("No transaction started" if not self._state else "Cannot call commitTransaction after calling abortTransaction")
        self._state = "committed"
        if self._sent:
            self._end("commitTransaction")

    def abort_transaction(self) -> None:
        if not self.in_transaction:
            raise InvalidOperation("No transaction started" if not self._state else f"Cannot call abortTransaction after it was {self._state}")
        was, self._state = self._state, "aborted"
        if was == "open":
            try:
                self._end("abortTransaction")
            except OperationFailure:
                self._sure = True  # it is over already
            except InvalidOperation:
                pass

    def with_transaction(self, callback: Callable[[Session], T], **options) -> T:
        """Runs the callback in a transaction, again if it came into conflict with another one. It must not commit itself."""
        end = time.monotonic() + 120
        while True:
            self.start_transaction(**options)
            try:
                r = callback(self)
            except BaseException as e:
                if self.in_transaction:
                    self.abort_transaction()
                if isinstance(e, PyMongoError) and e.has_error_label("TransientTransactionError") and time.monotonic() < end:
                    continue
                raise
            if not self.in_transaction:
                return r
            while True:
                try:
                    self.commit_transaction()
                    return r
                except PyMongoError as e:
                    if time.monotonic() >= end:
                        raise
                    if e.has_error_label("TransientTransactionError"):
                        break
                    # it may have been done: to ask again is the only way to know
                    if not e.has_error_label("UnknownTransactionCommitResult") or getattr(e, "code", None) == 50:
                        raise
                    time.sleep(0.02)

    def end_session(self) -> None:
        if not self.has_ended:
            if self.in_transaction:
                self.abort_transaction()
            self.has_ended = True
            self.client._run("admin", {"endSessions": [self.session_id]}, check=False)
            if self._sure and len(self.client._idle) < 1000:
                self.client._idle.append((self.session_id, self._number))

    def __enter__(self) -> Session:
        return self

    def __exit__(self, *_) -> None:
        self.end_session()


class _Transaction:
    def __init__(self, session: Session):
        self._session = session

    def __enter__(self) -> _Transaction:
        return self

    def __exit__(self, kind, *_) -> None:
        if self._session.in_transaction:
            if kind is None:
                self._session.commit_transaction()
            else:
                self._session.abort_transaction()


class ChangeStream:
    """Changes, as they happen. Iterating waits for the next one; closing the client ends that with an error."""

    def __init__(self, client: Client, db: str, coll: str | int, stage: dict, pipeline: Sequence[Document] | None, options: dict, codec: CodecOptions):
        self._wait = options.pop("max_await_time_ms", None)
        size, session = options.pop("batch_size", None), options.pop("session", None)
        names = {"full_document": "fullDocument", "full_document_before_change": "fullDocumentBeforeChange", "resume_after": "resumeAfter", "start_after": "startAfter",
                 "start_at_operation_time": "startAtOperationTime", "show_expanded_events": "showExpandedEvents"}
        rest = {k: v for k, v in options.items() if k not in names}
        stage = {**stage, **{names[k]: v for k, v in options.items() if k in names and v is not None}}
        c = _put({"aggregate": coll, "pipeline": [{"$changeStream": stage}, *(pipeline or [])], "cursor": {} if size is None else {"batchSize": size}}, rest)
        self._cursor = Cursor(client, db, c, session, codec, size or 0)
        self._cursor._begin()
        self._token = None

    @property
    def resume_token(self) -> Any:
        """Where a later stream can go on, given as `resume_after`."""
        c = self._cursor
        return c._last.get("postBatchResumeToken", self._token) if c._at == len(c._docs) else self._token

    @property
    def alive(self) -> bool:
        return self._cursor.alive

    def _get(self) -> Any:
        c = self._cursor
        if c._at < len(c._docs):
            d = c.next()
            self._token = d["_id"]
            return d
        return None

    def try_next(self) -> Any:
        """The next change, or None if there is none within `max_await_time_ms`, which is a second if it is not given."""
        if (d := self._get()) is None and self._cursor._id:
            self._cursor._more = {} if self._wait is None else {"maxTimeMS": self._wait}
            self._cursor._next_batch()
            d = self._get()
        return d

    def next(self) -> Any:
        while self.alive:
            if (d := self.try_next()) is not None:
                return d
        raise StopIteration

    __next__ = next

    def __iter__(self) -> ChangeStream:
        return self

    def close(self) -> None:
        self._cursor.close()

    def __enter__(self) -> ChangeStream:
        return self

    def __exit__(self, *_) -> None:
        self.close()
