"""The CRM: companies (tenants) in three regions, one of them huge, on three shards.

accounts    {region: 1, tenant: 1, _id: 1}   ranged, zones keep each region on its shard; an account that moves to another region changes its shard
contacts    {tenant: 1, email: 1}            ranged and unique; the huge tenant is split by e-mail address
deals       {tenant: 1, _id: "hashed"}       one part ranged, one hashed
activities  {deal: "hashed"}
tasks       {tenant: 1, owner: 1, due: 1}    a task that is given to somebody else changes its shard key
emails      time series, by {m.tenant: 1}
rollup      {_id: "hashed"}                  filled by $merge
tenants, products, counters                  not sharded
"""
import datetime, random
from bson import Decimal128, Int64, MaxKey, MinKey
from bson.son import SON
from pymongo.errors import OperationFailure

ZONES = {"AP": "ap", "EU": "eu", "US": "us"}
STAGES = ["lead", "qualified", "proposal", "won", "lost"]
WORDS = "renewal call demo pricing angry happy contract legal security budget Q3 intro lost champion upgrade école Straße naïve".split()
T0 = datetime.datetime(2026, 1, 1)

class Data:
    def __init__(self, seed=1, small=12, scale=1):
        self.R = random.Random(seed); R = self.R
        self.tenants = [dict(_id="big", region="US", plan="enterprise", seats=5000)] + [dict(_id=f"t{i:02}", region=R.choice("AP EU US".split()), plan=R.choice(["free", "team", "pro"]), seats=R.randrange(3, 60)) for i in range(small)]
        self.home = {t["_id"]: t["region"] for t in self.tenants}
        self.ids = [t["_id"] for t in self.tenants]
        self.scale = scale; self.next = 0
        self.accounts, self.contacts, self.deals, self.activities, self.tasks = [], [], [], [], []
    def id(self, p): self.next += 1; return f"{p}{self.next:06}"
    def tenant(self): return "big" if self.R.random() < .6 else self.R.choice(self.ids[1:])
    def day(self, n=365): return T0 + datetime.timedelta(seconds=self.R.randrange(n * 86400))
    def money(self): return Decimal128(f"{self.R.randrange(100, 9_000_000) / 100:.2f}")
    def account(self, t=None):
        R, t = self.R, t or self.tenant()
        a = SON(_id=self.id("a"), region=self.home[t] if R.random() < .8 else R.choice(list(ZONES)), tenant=t, name=f"{R.choice(WORDS).title()} {R.choice(['Ltd', 'GmbH', 'KK', 'Inc'])} {R.randrange(99)}",
                size=R.choice([5, 50, 500, 5000, None]), tags=R.sample(WORDS, R.randrange(4)), at={"type": "Point", "coordinates": [round(R.uniform(-170, 170), 3), round(R.uniform(-70, 70), 3)]},
                balance=self.money(), health={"score": R.choice([R.randrange(100), R.random() * 100]), "why": R.choice(WORDS)}, open=0)
        if R.random() < .15: del a["size"]
        if R.random() < .3 and self.accounts:
            up = [x for x in self.accounts[-40:] if x["tenant"] == t]
            if up: a["parent"] = R.choice(up)["_id"]
        self.accounts.append(a); return a
    def contact(self, a=None):
        R = self.R; a = a or R.choice(self.accounts); n = self.id("c")
        c = SON(_id=n, tenant=a["tenant"], email=f"{R.choice('abcdefghijklmnopqrstuvwxyz')}{n}@{a['_id']}.example", account=a["_id"], name=R.choice(["Ana", "ana", "Åsa", "Bo", "Zoë", "zoe", "Émile", "Li"]) + " " + R.choice(WORDS),
                phones=[{"kind": R.choice(["work", "home"]), "no": R.randrange(10**6)} for _ in range(R.randrange(3))], opt_in=R.choice([True, False, None]), seen=self.day())
        if self.contacts and R.random() < .5: c["boss"] = R.choice(self.contacts[-60:])["_id"]
        self.contacts.append(c); return c
    def deal(self, a=None):
        R = self.R; a = a or R.choice(self.accounts)
        d = SON(_id=self.id("d"), tenant=a["tenant"], account=a["_id"], stage=R.choice(STAGES), owner=f"u{R.randrange(12)}", amount=R.choice([self.money(), R.randrange(100000), round(R.random() * 1e5, 2)]),
                lines=[{"sku": f"p{R.randrange(20)}", "qty": R.randrange(1, 9), "price": R.randrange(10, 900)} for _ in range(R.randrange(1, 5))], history=[], created=self.day(), v=0)
        if R.random() < .7: d["close"] = self.day()
        self.deals.append(d); return d
    def activity(self, d=None):
        R = self.R; d = d or R.choice(self.deals)
        x = SON(_id=self.id("v"), deal=d["_id"], tenant=d["tenant"], kind=R.choice(["call", "mail", "meeting", "note"]), at=self.day(), text=" ".join(R.choices(WORDS, k=R.randrange(2, 9))), mins=R.choice([R.randrange(90), Int64(R.randrange(90)), R.random() * 90]))
        self.activities.append(x); return x
    def task(self):
        R = self.R; d = R.choice(self.deals)
        x = SON(_id=self.id("k"), tenant=d["tenant"], owner=f"u{R.randrange(12)}", due=self.day(), deal=d["_id"], done=False, prio=R.randrange(4), notes=[])
        self.tasks.append(x); return x
    def email(self):
        R = self.R; return {"at": self.day(30), "m": {"tenant": self.tenant(), "box": f"b{R.randrange(4)}"}, "bytes": R.randrange(100000), "spam": R.random()}

def create(c, name):
    """Collections, indexes, zones and chunks. The same steps on both, so the chunks must be the same too."""
    a, db = c.admin, c[name]
    c.drop_database(name)
    for ns in (f"{name}.accounts", f"{name}.deals"): 
        for t in c.config.tags.find({"ns": ns}): a.command("updateZoneKeyRange", ns, min=t["min"], max=t["max"], zone=None)
    a.command("enableSharding", name, primaryShard="us")
    ns = f"{name}.accounts"
    regions = sorted(ZONES)
    for i, z in enumerate(regions):
        hi = {"region": regions[i] + "~", "tenant": MinKey(), "_id": MinKey()}
        a.command("updateZoneKeyRange", ns, min={"region": z, "tenant": MinKey(), "_id": MinKey()}, max=hi, zone=z)
    db.accounts.create_index([("region", 1), ("tenant", 1), ("_id", 1)])
    a.command("shardCollection", ns, key={"region": 1, "tenant": 1, "_id": 1})
    a.command("shardCollection", f"{name}.contacts", key={"tenant": 1, "email": 1}, unique=True)
    a.command("shardCollection", f"{name}.deals", key=SON([("tenant", 1), ("_id", "hashed")]))
    a.command("shardCollection", f"{name}.activities", key={"deal": "hashed"})
    a.command("shardCollection", f"{name}.tasks", key={"tenant": 1, "owner": 1, "due": 1})
    a.command("shardCollection", f"{name}.rollup", key={"_id": "hashed"})
    try: a.command("shardCollection", f"{name}.emails", key={"m.tenant": 1}, timeseries={"timeField": "at", "metaField": "m"})
    except OperationFailure as e:
        if e.code != 238: raise                                         # KalkiDB: not implemented
        db.create_collection("emails", timeseries={"timeField": "at", "metaField": "m"})
    for coll, cuts in (("contacts", [("big", MinKey()), ("big", "h"), ("big", "q"), ("t00", MinKey()), ("t06", MinKey())]), ("tasks", [("big", MinKey()), ("big", "u4"), ("big", "u7"), ("t00", MinKey()), ("t07", "u3")])):
        for n, (t, x) in enumerate(cuts):
            mid = {"tenant": t, "email": x} if coll == "contacts" else {"tenant": t, "owner": x, "due": MinKey()}
            a.command("split", f"{name}.{coll}", middle=mid)
            a.command("moveChunk", f"{name}.{coll}", find=mid, to=["eu", "ap", "us"][n % 3], _waitForDelete=True)
    place(c, ns); place(c, f"{name}.activities"); place(c, f"{name}.rollup")
    for n, t in enumerate(["big", "t03", "t08"]):
        mid = {"tenant": t, "_id": MinKey()}
        a.command("split", f"{name}.deals", middle=mid); a.command("moveChunk", f"{name}.deals", bounds=[mid, {"tenant": MaxKey(), "_id": MaxKey()}], to=["eu", "ap", "us"][n % 3], _waitForDelete=True)
    a.command("split", f"{name}.deals", middle={"tenant": "big", "_id": Int64(0)})
    a.command("moveChunk", f"{name}.deals", bounds=[{"tenant": "big", "_id": Int64(0)}, {"tenant": "t03", "_id": MinKey()}], to="us", _waitForDelete=True)
    a.command("split", f"{name}.deals", middle={"tenant": "bih", "_id": MinKey()})
    indexes(db)

def place(c, ns):
    """Gives the first chunks of a collection the same places on both databases, which may choose any. MongoDB makes chunks for zones at once, KalkiDB does not."""
    key = c.config.collections.find_one({"_id": ns}); z = {t["min"]["region"]: ZONES[t["tag"]] for t in c.config.tags.find({"ns": ns})}
    for r in z:
        for at in (r, r + "~"):
            mid = {"region": at, "tenant": MinKey(), "_id": MinKey()}
            if not c.config.chunks.find_one({"uuid": key["uuid"], "min": mid}): c.admin.command("split", ns, middle=mid)
    for n, x in enumerate(c.config.chunks.find({"uuid": key["uuid"]}).sort("min", 1)):
        c.admin.command("moveChunk", ns, bounds=[x["min"], x["max"]], to=z.get(x["min"].get("region")) or ["eu", "us", "ap"][n % 3], _waitForDelete=True)

def indexes(db):
    db.accounts.create_index([("tenant", 1), ("name", 1)], collation={"locale": "en", "strength": 2}); db.accounts.create_index([("at", "2dsphere")]); db.accounts.create_index("parent"); db.accounts.create_index("tags")
    db.contacts.create_index([("tenant", 1), ("name", 1)]); db.contacts.create_index("account"); db.contacts.create_index("boss")
    db.deals.create_index([("tenant", 1), ("stage", 1), ("close", -1)]); db.deals.create_index("account"); db.deals.create_index([("lines.sku", 1), ("amount", 1)])
    db.activities.create_index([("text", "text")]); db.activities.create_index([("tenant", 1), ("at", -1)]); db.activities.create_index("deal")
    db.tasks.create_index([("tenant", 1), ("done", 1), ("prio", -1)]); db.tasks.create_index("deal")

def fill(data, accounts=150):
    R = data.R; n = int(accounts * data.scale)
    for _ in range(n): data.account()
    for _ in range(3 * n): data.contact()
    for _ in range(4 * n): data.deal()
    for _ in range(8 * n): data.activity()
    for _ in range(3 * n): data.task()
    return dict(tenants=data.tenants, products=[{"_id": f"p{i}", "name": f"{R.choice(WORDS)} {i}", "price": R.randrange(10, 900), "kind": R.choice(["soft", "hard", "service"])} for i in range(20)],
                accounts=data.accounts, contacts=data.contacts, deals=data.deals, activities=data.activities, tasks=data.tasks, emails=[data.email() for _ in range(5 * n)])
