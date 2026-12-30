"""Prices and analytics through MongoEngine and Beanie, and PyMongo's extras."""
import asyncio, datetime as dt, uuid
from decimal import Decimal
import mongoengine as me
from beanie import BackLink, DecimalAnnotation, Document, Indexed, Link, PydanticObjectId, UnionDoc, before_event, init_beanie, Insert, Replace, Save, Update
from beanie.odm.operators.find.comparison import In
from beanie.odm.operators.update.general import Inc, Set
from beanie.odm.operators.update.array import Push, AddToSet
from bson import Decimal128, ObjectId
from pydantic import BaseModel, Field
from pymongo import AsyncMongoClient, IndexModel, MongoClient, UpdateOne, InsertOne, DeleteOne
from pymongo.errors import BulkWriteError, ClientBulkWriteException

UTC = dt.timezone.utc
T0 = dt.datetime(2026, 1, 1, tzinfo=UTC)


class Tax(me.EmbeddedDocument):
    name, rate = me.StringField(), me.Decimal128Field()


class Zone(me.Document):
    name = me.StringField(primary_key=True)
    area = me.PolygonField()


class Price(me.Document):
    meta = {"allow_inheritance": True, "indexes": [("item", "-since"), {"fields": ["code"], "unique": True, "sparse": True}, {"fields": ["$label"], "cls": False}, "taxes.name"], "ordering": ["_id"]}
    id = me.IntField(primary_key=True)
    item, code, label = me.IntField(), me.StringField(), me.StringField()
    amount = me.DecimalField(precision=2, force_string=False)
    exact = me.Decimal128Field()
    since, day, ref = me.DateTimeField(), me.DateField(), me.UUIDField(binary=True)
    taxes, zones = me.EmbeddedDocumentListField(Tax), me.ListField(me.ReferenceField(Zone))
    by_day, at, any = me.MapField(me.FloatField()), me.PointField(), me.DynamicField()
    seq = me.SequenceField()


class Promo(Price):
    ends = me.ComplexDateTimeField()


def engine(uri, show):
    me.connect(host=uri.replace("/?", "/food_py?"), uuidRepresentation="standard")
    raw = me.get_db()
    raw.client.drop_database("food_py")

    def fill():
        for z in range(3):
            Zone(name=f"z{z}", area=[[[77 + z, 12], [78 + z, 12], [78 + z, 13], [77 + z, 13], [77 + z, 12]]]).save()
        for i in range(80):
            k = Promo if i % 10 == 0 else Price
            p = k(id=i, item=i % 9, code=None if i % 4 == 0 else f"c{i}", label=["summer thali offer", "dosa", "biryani thali"][i % 3], amount=Decimal(i) / 7, exact=Decimal("1.10") * i, since=T0 + dt.timedelta(hours=i * 5), day=dt.date(2026, 1, 1 + i % 28), ref=uuid.UUID(int=i),
                  taxes=[Tax(name=f"t{j}", rate=Decimal("0.05") * (j + 1)) for j in range(i % 3)], zones=[f"z{i % 3}"], by_day={"mon": i / 2}, at=[77 + i / 40, 12.5], any=[None, i, "x", {"a": i}][i % 4])
            if k is Promo:
                p.ends = dt.datetime(2026, 2, 1, 1, 2, 3, 456)
            p.save()
        return [Price.objects.count(), Promo.objects.count(), raw.price.find_one({"_id": 20}), raw.price.find_one({"_id": 41})]
    show("engine: save", fill)
    show("engine: queries", lambda: [
        [p.id for p in Price.objects((me.Q(item__in=[1, 2]) | me.Q(taxes__name="t1")) & me.Q(amount__gte=5)).order_by("-amount")[:6]], [p.id for p in Price.objects(label__istartswith="DOSA", by_day__mon__lt=9)],
        [p.id for p in Price.objects(at__geo_within_box=[(77, 12), (77.3, 13)])], [z.name for z in Zone.objects(area__geo_intersects=[78.5, 12.5])], [p.id for p in Price.objects(at__geo_within_sphere=[(78, 12.5), 0.004])[:5]],
        [p.id for p in Price.objects.search_text("thali -dosa").order_by("id")[:5]], [p.id for p in Price.objects(taxes__size=2, any__type="int")[:5]], [p.id for p in Price.objects(taxes__match={"name": "t1", "rate__gt": Decimal("0.07")})[:5]]])
    show("engine: numbers", lambda: [Price.objects.sum("amount"), Price.objects.average("by_day.mon"), sorted(Price.objects.item_frequencies("item").items()), sorted(Price.objects.distinct("taxes.name")), Price.objects(item=3).explain()["ok"]])

    def updates():
        a = Price.objects(taxes__name="t0").update(set__taxes__S__name="gst", inc__item=10, push__any="q") if False else Price.objects(taxes__name="t0").update(set__taxes__S__name="gst", inc__item=10)
        b = Price.objects(id=5).update_one(add_to_set__zones=[Zone.objects.get(name="z0")], unset__label=1, max__seq=500, upsert=True)
        c = Price.objects(id=7).modify(new=True, set__by_day__tue=1.5, pull__taxes__name="gst")
        d = Promo.objects(id=10).first()
        d.taxes.append(Tax(name="late"))
        d.by_day["mon"] = 3.0
        del d.label
        d.save()
        return [a, b, c.to_mongo(), raw.price.find_one({"_id": 5}), raw.price.find_one({"_id": 10})]
    show("engine: updates", updates)
    show("engine: a unique code twice", lambda: Price(id=1000, code="c1").save())
    show("engine: pipeline", lambda: list(Price.objects(item__gt=2).order_by("item").aggregate([{"$unwind": "$zones"}, {"$lookup": {"from": "zone", "localField": "zones", "foreignField": "_id", "as": "z"}}, {"$group": {"_id": {"$first": "$z._id"}, "n": {"$sum": 1}, "sum": {"$sum": "$exact"}, "sd": {"$stdDevPop": "$amount"}}}, {"$sort": {"_id": 1}}])))


class Coupon(BaseModel):
    code: str
    off: DecimalAnnotation


class Area(Document):
    id: int
    name: Indexed(str, unique=True)
    quotes: list[BackLink["Quote"]] = Field(default_factory=list, json_schema_extra={"original_field": "area"})


class Quote(Document):
    id: int
    item: str
    total: DecimalAnnotation
    coupons: list[Coupon] = []
    area: Link[Area] | None = None
    at: dt.datetime
    ttl: dt.timedelta = dt.timedelta(minutes=5)
    n: int = 0

    @before_event([Insert, Replace, Save])
    def shout(self):
        self.item = self.item.upper()

    class Settings:
        name, use_revision, use_state_management, is_root = "quotes", True, True, True
        indexes = [IndexModel([("item", 1), ("total", -1)], name="it"), [("coupons.code", 1)]]


class Big(Quote):
    guests: int = 0


async def beanie(uri, raw, say):
    client = AsyncMongoClient(uri, tz_aware=True)
    await client.drop_database("food_beanie")
    db = client.food_beanie
    await init_beanie(db, document_models=[Area, Quote, Big])

    async def fill():
        for i in range(3):
            await Area(id=i, name=f"a{i}").insert()
        areas = await Area.find_all().sort("_id").to_list()
        await Quote.insert_many([Quote(id=i, item=["dosa", "vada", "idli"][i % 3].upper(), total=Decimal(i) / 4, coupons=[Coupon(code=f"k{j}", off=Decimal("0.5")) for j in range(i % 3)], area=areas[i % 3], at=T0 + dt.timedelta(minutes=i)) for i in range(40)])
        await Big(id=100, item="feast", total=Decimal("100.10"), at=T0, guests=9).insert()
        ix = await db.quotes.index_information()
        return [await Quote.find(with_children=True).count(), sorted(ix), {k: v for k, v in (await db.quotes.find_one({"_id": 100})).items() if k != "revision_id"}]
    await say("beanie: insert", fill)

    async def find():
        a = await Quote.find(In(Quote.item, ["DOSA", "IDLI"]), Quote.total > 3).sort(-Quote.total).skip(2).limit(4).to_list()
        b = await Quote.find(Quote.area.name == "a1", fetch_links=True).sort("+_id").limit(3).to_list()
        c = await Area.find(Area.name == "a2", fetch_links=True).to_list()
        d = await Quote.find(Quote.total > 5).avg(Quote.total)
        e = await Quote.find(with_children=True).aggregate([{"$group": {"_id": "$_class_id", "n": {"$sum": 1}, "ttl": {"$sum": "$ttl"}}}, {"$sort": {"_id": 1}}]).to_list()
        return [[x.id for x in a], [[x.id, x.area.name] for x in b], [len(x.quotes) for x in c], str(d), e]
    await say("beanie: find and links", find)

    async def change():
        r = await Quote.find(Quote.item == "VADA").update(Inc({Quote.n: 2}), Set({Quote.total: Decimal("1.5")}), Push({"coupons": {"code": "z", "off": Decimal128("1")}}))
        q = await Quote.get(4)
        q.n = 50
        q.coupons.append(Coupon(code="new", off=Decimal(2)))
        await q.save_changes()
        old = await Quote.get(5)
        other = await Quote.get(5)
        other.n = 1
        await other.save_changes()
        old.n = 2
        try:
            await old.save_changes()
            clash = "saved"
        except Exception as e:
            clash = type(e).__name__
        u = await Quote.find_one(Quote.id == 777).upsert(Set({Quote.n: 1}), on_insert=Quote(id=777, item="x", total=Decimal(1), at=T0))
        d = await db.quotes.find_one({"_id": 4})
        d.pop("revision_id", None)
        return [r.modified_count, d, clash, (await Quote.get(777)).item, (await Quote.find(Quote.id < 10).delete()).deleted_count]
    await say("beanie: change", change)

    async def crowd():
        # many at once on one document
        await db.hot.insert_one({"_id": 1, "n": 0})

        async def one(i):
            async with client.start_session() as s:
                async def f(s):
                    d = await db.hot.find_one({"_id": 1}, session=s)
                    await db.hot.update_one({"_id": 1}, {"$set": {"n": d["n"] + 1}}, session=s)
                await s.with_transaction(f)
        await asyncio.gather(*(one(i) for i in range(25)))
        return await db.hot.find_one()
    await say("async: 25 transactions on one document", crowd)

    async def cut():
        t = asyncio.create_task(db.quotes.find({"$where": "sleep(200) || true"}).to_list())
        await asyncio.sleep(0.3)
        t.cancel()
        try:
            await t
        except asyncio.CancelledError:
            pass
        return await db.quotes.count_documents({"item": "DOSA"})
    await say("async: a cancelled query", cut)
    await client.close()


def run(uri, show):
    engine(uri, show)

    async def say(name, f):
        try:
            r = await f()
            show(name, lambda: r)
        except Exception as e:
            show(name, lambda: {"failed": type(e).__name__, "code": getattr(e, "code", None), "text": str(e)[:200]})
    asyncio.run(beanie(uri, None, say))
    client = MongoClient(uri)
    db = client.food_py
    show("raw documents", lambda: [len(b) for b in db.price.find_raw_batches({}, {"seq": 0, "ref": 0}, sort=[("_id", 1)], batch_size=30)])

    def bulk():
        try:
            client.bulk_write([InsertOne({"_id": 1}, namespace="food_py.k"), InsertOne({"_id": 1}, namespace="food_py.k"), UpdateOne({"_id": 1}, {"$set": {"_id": 2}}, namespace="food_py.k"), DeleteOne({"_id": 1}, namespace="food_py.k")], ordered=False, verbose_results=True)
        except ClientBulkWriteException as e:
            return [[[w["idx"], w["code"], w["errmsg"]] for w in e.write_errors], e.partial_result.inserted_count, e.partial_result.deleted_count, str(e.partial_result.insert_results)]
    show("client bulk", bulk)
    for z in ("snappy", "zlib", "zstd"):
        show(f"compression {z}", lambda: MongoClient(uri, compressors=z, zlibCompressionLevel=9).food_py.price.count_documents({"item": {"$gt": 2}}))
