"""What all parts of the ERP share: connections, money, transactions that retry, numbers without gaps, postings that must balance."""
import datetime as dt, random, time
from collections import Counter
from decimal import Decimal as D, ROUND_HALF_EVEN
from bson import Decimal128, Int64
from bson.codec_options import CodecOptions, TypeCodec, TypeRegistry
from pymongo import MongoClient, ReadPreference, monitoring
from pymongo.errors import ConnectionFailure, OperationFailure, PyMongoError
from pymongo.read_concern import ReadConcern
from pymongo.write_concern import WriteConcern

LANES = 4                                    # number ranges, so that not every posting meets at one document
T0 = dt.datetime(2026, 1, 1)
PERIODS = [f"2026-{m:02}" for m in range(1, 13)]

def dec(x): return Decimal128(x if isinstance(x, D) else D(str(x)))
def num(x): return x.to_decimal() if isinstance(x, Decimal128) else D(str(x))
def money(x): return D(x).quantize(D("0.01"), ROUND_HALF_EVEN)
def qty3(x): return D(x).quantize(D("0.001"), ROUND_HALF_EVEN)

class Refused(Exception):
    """The business says no: nothing in stock, a closed period, an order in another state. The transaction is undone."""

class Erp:
    """One user of the ERP on one database. `rng` decides everything that is random, so two of them with the same seed do the same."""
    def __init__(self, uri, name="erp", seed=1, listeners=(), who="u"):
        self.client = MongoClient(uri, **({} if "replicaSet=" in uri else {"directConnection": True}), event_listeners=list(listeners), serverSelectionTimeoutMS=15000)
        self.db = self.client[name]
        self.rng, self.who, self.stats, self.s = random.Random(seed), who, Counter(), None
        self.today, self.lane = T0, 0

    def txn(self, body, *args, tries=60):
        """Runs `body` in a transaction, again when the server says that this may help."""
        with self.client.start_session() as s:
            state = self.rng.getstate()
            for n in range(tries):
                self.rng.setstate(state)             # another try makes the same choices
                s.start_transaction(ReadConcern("snapshot"), WriteConcern("majority"), max_commit_time_ms=20000)
                self.s = s
                try:
                    out = body(*args)
                except Refused as e:
                    s.abort_transaction(); self.stats[f"refused: {e}"] += 1
                    return None
                except PyMongoError as e:
                    if s.in_transaction: s.abort_transaction()
                    if not e.has_error_label("TransientTransactionError"): raise
                    self.stats[f"retry {getattr(e, 'code', None)}"] += 1
                    time.sleep(min(0.001 * 2 ** min(n, 6), 0.05) * (0.5 + time.time() % 0.5)); continue
                finally: self.s = None
                while True:
                    try: s.commit_transaction(); self.stats["committed"] += 1; return out
                    except PyMongoError as e:
                        if e.has_error_label("UnknownTransactionCommitResult"): self.stats["commit again"] += 1; continue
                        if e.has_error_label("TransientTransactionError"): self.stats[f"retry {getattr(e, 'code', None)}"] += 1; break
                        raise
            self.stats["gave up"] += 1
            return None

    # -- reading inside the transaction
    def one(self, c, f, *a, **k): return self.db[c].find_one(f, *a, session=self.s, **k)
    def all(self, c, f, *a, **k): return list(self.db[c].find(f, *a, session=self.s, **k))
    def agg(self, c, p, **k): return list(self.db[c].aggregate(p, session=self.s, **k))
    def pick(self, c, f, sort=(("_id", 1),), among=12):
        """One of the first few that fit, so that several users often want the same one."""
        r = list(self.db[c].find(f, session=self.s).sort(list(sort)).skip(self.rng.randrange(among)).limit(1))
        return r[0] if r else self.one(c, f, sort=list(sort))

    def number(self, kind):
        """The next number of a kind. Taken in the transaction, so that one that is undone leaves no gap."""
        d = self.db.counters.find_one_and_update({"_id": f"{kind}/{self.lane}"}, {"$inc": {"n": Int64(1)}}, upsert=True, return_document=True, session=self.s)
        return f"{kind}{self.lane}-{d['n']:06}"

    def post(self, src, ref, lines, when=None):
        """A journal entry: (account, cost centre, debit - credit). It must balance, and its period must be open."""
        when = when or self.today; per = f"{when:%Y-%m}"
        lines = [(a, c, money(v)) for a, c, v in lines if money(v) != 0]
        if sum(v for *_, v in lines) != 0: raise AssertionError(f"not balanced: {src} {ref} {lines}")
        if not lines: return None
        lock = self.db.periodLocks.update_one({"_id": f"{per}/{self.lane}", "open": True}, {"$inc": {"n": 1}}, session=self.s)
        if lock.matched_count != 1: raise Refused("period closed")
        no = self.number("JE")
        self.db.journal.insert_one({"_id": no, "period": per, "date": when, "src": src, "ref": ref, "lane": self.lane, "by": self.who, "lines": [
            {"ln": i + 1, "acct": a, "cc": c, "dr": dec(max(v, D(0))), "cr": dec(max(-v, D(0)))} for i, (a, c, v) in enumerate(lines)]}, session=self.s)
        from pymongo import UpdateOne
        self.db.balances.bulk_write([UpdateOne({"_id": {"period": per, "acct": a, "cc": c, "lane": self.lane}},
            {"$inc": {"dr": dec(max(v, D(0))), "cr": dec(max(-v, D(0))), "n": 1}, "$max": {"last": when}}, upsert=True) for a, c, v in lines], ordered=True, session=self.s)
        return no

    def move(self, kind, lot, qty, value, ref):
        """A line of the stock ledger. The lot itself is changed by the caller."""
        self.db.moves.insert_one({"_id": self.number("MV"), "kind": kind, "lot": lot["_id"], "item": lot["item"], "wh": lot["wh"], "qty": dec(qty), "value": dec(value),
            "ref": ref, "at": self.today, "period": f"{self.today:%Y-%m}", "kg": float(qty) * lot.get("kg", 0.1)}, session=self.s)
