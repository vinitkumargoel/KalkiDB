"""The checks with PyMongo's asyncio client. usage: python_async.py <uri>"""
import asyncio, sys
import gridfs
from pymongo import AsyncMongoClient, InsertOne, UpdateOne
from pymongo.errors import PyMongoError


async def check(name, f):
    try:
        r = await f()
    except PyMongoError as e:
        r = f"error {getattr(e, 'code', None) or type(e).__name__} {sorted(getattr(e, '_error_labels', []))}"
    print(f"{name}: {r}", flush=True)


async def main():
    async with AsyncMongoClient(sys.argv[1]) as client:
        db = client.drv_async
        await client.drop_database(db)
        c = db.c

        async def many():
            await asyncio.gather(*[c.insert_one({"_id": i, "a": i % 10}) for i in range(500)])
            return await c.count_documents({}), sum([d["_id"] async for d in c.find({"a": 3}, batch_size=7)])

        async def bulk():
            r = await client.bulk_write([InsertOne({"_id": 1}, namespace="drv_async.b"), UpdateOne({"_id": 1}, {"$set": {"a": 1}}, namespace="drv_async.b")])
            return r.inserted_count, r.modified_count

        async def fight():
            await db.bank.insert_one({"_id": "a", "n": 0})

            async def one():
                async with client.start_session() as s:
                    async def body(s):
                        n = (await db.bank.find_one({"_id": "a"}, session=s))["n"]
                        await db.bank.update_one({"_id": "a"}, {"$set": {"n": n + 1}}, session=s)
                    await s.with_transaction(body)
            await asyncio.gather(*[one() for _ in range(15)])
            return await db.bank.find_one({"_id": "a"})

        async def changes():
            await db.w.insert_one({"_id": 0})
            out = []
            async with await db.w.watch(max_await_time_ms=500) as s:
                await s.try_next()
                await db.w.insert_many([{"_id": i} for i in range(1, 5)])
                out.append((await s.next())["documentKey"])
                token = s.resume_token
            async with await db.w.watch(resume_after=token) as s:
                for _ in range(3):
                    out.append((await s.next())["documentKey"])
            return out

        async def files():
            b = gridfs.AsyncGridFSBucket(db)
            i = await b.upload_from_stream("f", b"z" * 600000)
            return len(await (await b.open_download_stream(i)).read())

        async def causal():
            async with client.start_session(causal_consistency=True) as s:
                await db.k.insert_one({"_id": 1}, session=s)
                return await db.k.with_options(read_preference=__import__("pymongo").ReadPreference.SECONDARY_PREFERRED).find_one({"_id": 1}, session=s)
        for name, f in {"many at once": many, "client bulk write": bulk, "transactions that conflict": fight, "change stream": changes, "GridFS": files, "causal read": causal, "duplicate": lambda: c.insert_one({"_id": 1})}.items():
            await check(name, f)
asyncio.run(main())
