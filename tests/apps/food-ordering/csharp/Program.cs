// The restaurant and menu service, with the C# driver. usage: food feature|types-write|types-read|storm|bench <uri> ...
using System.Diagnostics;
using MongoDB.Bson;
using MongoDB.Bson.IO;
using MongoDB.Bson.Serialization.Attributes;
using MongoDB.Driver;

public static class Program
{
    public const string LANG = "csharp";
    static readonly JsonWriterSettings Ext = new() { OutputMode = JsonOutputMode.CanonicalExtendedJson };
    public static readonly BsonDocument None = new();
    public static Decimal128 Money(long c) => new(c / 100m + 0.00m);
    public static BsonDocument D(string k, BsonValue v) => new(k, v);

    static object Code(Exception e) => e switch
    {
        MongoWriteException w => w.WriteError?.Code ?? w.WriteConcernError?.Code ?? 0,
        MongoBulkWriteException b when b.WriteErrors.Count > 0 => b.WriteErrors[0].Code,
        MongoCommandException c => c.Code,
        _ when e.InnerException is MongoException i => Code(i),
        _ => e.GetType().Name,
    };

    public static async Task Show(string name, Func<Task<object>> f)
    {
        BsonDocument d;
        try { var r = await f(); d = D("r", r as BsonValue ?? BsonDocument.Parse(new { r }.ToJson())["r"]); }
        catch (Exception e)
        {
            d = new BsonDocument { { "error", BsonValue.Create(Code(e)) }, { "labels", new BsonArray(new[] { "TransientTransactionError", "UnknownTransactionCommitResult", "RetryableWriteError" }.Where(l => (e as MongoException)?.HasErrorLabel(l) == true)) } };
            if (Environment.GetEnvironmentVariable("TRACE") != null) Console.Error.WriteLine(e);
        }
        Console.WriteLine($"{name}: {d.ToJson(Ext)}");
    }

    static BsonDocument Values() => new()
    {
        { "i32", 42 }, { "i64", 9007199254740993L }, { "dbl", 0.1 }, { "whole", 42.0 }, { "negzero", -0.0 }, { "nan", double.NaN }, { "inf", double.PositiveInfinity },
        { "dec", Decimal128.Parse("12.50") }, { "decbig", Decimal128.Parse("9.999999999999999999999999999999999E+6144") }, { "decnan", Decimal128.QNaN },
        { "date", new BsonDateTime(1709210096789) }, { "olddate", new BsonDateTime(DateTime.SpecifyKind(DateTime.MinValue, DateTimeKind.Utc)) }, { "oid", new ObjectId("65a1b2c3d4e5f60718293a4b") },
        { "uuid", new BsonBinaryData(Guid.Parse("00112233-4455-6677-8899-aabbccddeeff"), GuidRepresentation.Standard) }, { "olduuid", new BsonBinaryData(Convert.FromHexString("7766554433221100ffeeddccbbaa9988"), BsonBinarySubType.UuidLegacy) }, { "bin", new BsonBinaryData(new byte[] { 0, 1, 2, 255 }) },
        { "str", "Crème brûlée 🍮\0x" }, { "re", new BsonRegularExpression("^spicy", "i") }, { "ts", new BsonTimestamp(1700000000, 7) }, { "nil", BsonNull.Value }, { "yes", true },
        { "arr", new BsonArray { 1, new BsonArray { 2, "x" }, D("a", BsonNull.Value) } }, { "obj", new BsonDocument { { "b", 1 }, { "a", D("z", 2) } } }, { "min", BsonMinKey.Value }, { "max", BsonMaxKey.Value }, { "js", new BsonJavaScript("function() {}") },
    };

    static async Task Storm(IMongoClient client, int seconds, int workers, string log)
    {
        var db = client.GetDatabase("food");
        var end = DateTime.UtcNow.AddSeconds(seconds);
        using var file = new StreamWriter(new FileStream(log, FileMode.Append, FileAccess.Write, FileShare.ReadWrite)) { AutoFlush = true };
        void Note(string s) { lock (file) file.WriteLine(s); }
        var after = new FindOneAndUpdateOptions<BsonDocument> { ReturnDocument = ReturnDocument.After };
        await Task.WhenAll(Enumerable.Range(0, workers).Select(w => Task.Run(async () =>
        {
            IMongoCollection<BsonDocument> orders = db.GetCollection<BsonDocument>("orders"), accounts = db.GetCollection<BsonDocument>("accounts");
            for (var n = 1; DateTime.UtcNow < end; n++)
            {
                string k = $"{LANG}-{w}-{n}";
                int cust = (w * 31 + n) % 200, rest = (w * 7 + n) % 20, other = rest * 10 + (n * 3 + 1) % 10;
                var items = new List<(int i, int q)> { (rest * 10 + n % 10, 1 + n % 3) };
                if (other != items[0].i) items.Add((other, 1));
                long Price(int i) => (i % 17 + 1) * 125;
                var total = items.Sum(x => Price(x.i) * x.q);
                try
                {
                    string r;
                    using (var s = await client.StartSessionAsync())
                        r = await s.WithTransactionAsync(async (t, _) =>
                        {
                            var no = (await db.GetCollection<BsonDocument>("restaurants").FindOneAndUpdateAsync(t, D("_id", rest), D("$inc", D("seq", 1)), after))["seq"];
                            foreach (var (i, q) in items)
                                if ((await db.GetCollection<BsonDocument>("stock").UpdateOneAsync(t, new BsonDocument { { "_id", i }, { "qty", D("$gte", q) } }, D("$inc", D("qty", -q)))).MatchedCount == 0) { await t.AbortTransactionAsync(); return "sold"; }
                            await orders.InsertOneAsync(t, new BsonDocument { { "_id", k }, { "restaurant", rest }, { "number", no }, { "customer", cust }, { "status", "placed" }, { "lang", LANG }, { "placedAt", DateTime.UtcNow }, { "lines", new BsonArray(items.Select(x => new BsonDocument { { "item", x.i }, { "qty", x.q }, { "price", Money(Price(x.i)) } })) }, { "total", Money(total) }, { "history", new BsonArray() } });
                            await accounts.UpdateOneAsync(t, D("_id", $"c{cust}"), D("$inc", D("balance", Money(-total))));
                            await accounts.UpdateOneAsync(t, D("_id", $"r{rest}"), D("$inc", D("balance", Money(total))));
                            return "ok";
                        });
                    Note($"{r} {k}");
                    if (r == "ok") { await orders.UpdateOneAsync(D("_id", k), new BsonDocument { { "$set", D("status", "cooking") }, { "$push", D("history", new BsonDocument { { "s", "cooking" }, { "by", LANG } }) } }); Note($"cook {k}"); }
                    var d = await orders.FindOneAndUpdateAsync(D("status", "cooking"), D("$set", new BsonDocument { { "status", "delivered" }, { "courier", k } }), new FindOneAndUpdateOptions<BsonDocument> { Sort = D("placedAt", 1), Projection = D("_id", 1) });
                    if (d != null) Note($"dlv {d["_id"]} {k}");
                    if (n % 5 == 0) { await db.GetCollection<BsonDocument>("pings").BulkWriteAsync(Enumerable.Range(0, 5).Select(i => new InsertOneModel<BsonDocument>(new BsonDocument { { "_id", $"{k}-{i}" }, { "of", k } })), new BulkWriteOptions { IsOrdered = false }); Note($"ping {k}"); }
                }
                catch (Exception e) { var m = e.Message.Replace('\n', ' '); Note($"err {k} {Code(e)} {m[..Math.Min(150, m.Length)]}"); await Task.Delay(100); }
            }
        })));
    }

    static readonly DateTime Base = new(2026, 1, 1, 0, 0, 0, DateTimeKind.Utc);
    static Order Mk(string k, int i) => new() { Id = k, Restaurant = i % 200, Customer = i % 5000, Status = "placed", PlacedAt = Base.AddSeconds(i), Total = 10 + i % 5000 / 100m, Lines = [new() { Item = i % 977, Qty = 1 + i % 3, Price = 9.95m }, new() { Item = i % 499, Qty = 1, Price = 4.50m }], Note = new string('n', 100), History = [] };

    static async Task Bench(IMongoClient client, int workers, double scale)
    {
        var db = client.GetDatabase("bench");
        var run = Environment.GetEnvironmentVariable("RUN") ?? "0";
        IMongoCollection<Order> orders = db.GetCollection<Order>("orders"), imports = db.GetCollection<Order>("imports");
        IMongoCollection<BsonDocument> counters = db.GetCollection<BsonDocument>("counters"), accounts = db.GetCollection<BsonDocument>("accounts");
        var after = new FindOneAndUpdateOptions<BsonDocument> { ReturnDocument = ReturnDocument.After };
        string[] states = ["placed", "cooking", "sent", "done"];
        var one = new BsonDecimal128(Money(100));
        (string, int, Func<int, string, Task>)[] ops =
        [
            ("insert", 4000, (i, t) => orders.InsertOneAsync(Mk($"b-{LANG}-{run}-{t}-{i}", i))),
            ("find by id", 8000, (i, _) => orders.Find(D("_id", $"o{i * 7919L % 200000}")).FirstAsync()),
            ("recent orders", 4000, (i, _) => orders.Find(D("customer", i * 31 % 5000)).Sort(D("placedAt", -1)).Limit(20).ToListAsync()),
            ("update", 4000, (i, _) => orders.UpdateOneAsync(D("_id", $"o{i * 104729L % 200000}"), new BsonDocument { { "$set", D("status", states[i % 4]) }, { "$push", D("history", new BsonDocument { { "s", i % 4 }, { "at", Base } }) } })),
            ("find and modify", 4000, (i, _) => counters.FindOneAndUpdateAsync(D("_id", i % 1000), D("$inc", D("n", 1)), after)),
            ("transaction", 1500, async (i, t) =>
            {
                using var s = await client.StartSessionAsync();
                await s.WithTransactionAsync(async (x, _) =>
                {
                    await counters.UpdateOneAsync(x, D("_id", i * 3 % 1000), D("$inc", D("n", 1)));
                    await orders.InsertOneAsync(x, Mk($"t-{LANG}-{run}-{t}-{i}", i));
                    await accounts.UpdateOneAsync(x, D("_id", $"c{i % 5000}"), D("$inc", D("balance", one)));
                    return await accounts.UpdateOneAsync(x, D("_id", $"r{i % 1000}"), D("$inc", D("balance", one)));
                });
            }),
            ("bulk insert 500", 40, (i, t) => imports.InsertManyAsync(Enumerable.Range(0, 500).Select(j => Mk($"i-{LANG}-{run}-{t}-{i}-{j}", j)), new InsertManyOptions { IsOrdered = false })),
            ("report", 160, (i, _) => orders.Aggregate<BsonDocument>(new[] { D("$match", D("restaurant", i % 200)), D("$group", new BsonDocument { { "_id", "$status" }, { "n", D("$sum", 1) }, { "total", D("$sum", "$total") } }), D("$sort", D("_id", 1)) }).ToListAsync()),
        ];
        async Task<(double, double[])> Par(int total, Func<int, string, Task> f, string tag)
        {
            var lat = new double[total];
            var next = -1;
            var t0 = Stopwatch.GetTimestamp();
            await Task.WhenAll(Enumerable.Range(0, workers).Select(_ => Task.Run(async () => { for (int i; (i = Interlocked.Increment(ref next)) < total;) { var t = Stopwatch.GetTimestamp(); await f(i, tag); lat[i] = Stopwatch.GetElapsedTime(t).TotalMilliseconds; } })));
            var secs = Stopwatch.GetElapsedTime(t0).TotalSeconds;
            Array.Sort(lat);
            return (secs, lat);
        }
        foreach (var (op, m, f) in ops)
        {
            var n = Math.Max(workers, (int)(m * scale));
            await Par(3 * n, f, "w");
            var (secs, lat) = await Par(n, f, "m");
            Console.WriteLine(new BsonDocument { { "op", op }, { "n", n }, { "secs", secs }, { "p50", lat[n / 2] }, { "p99", lat[Math.Min(n - 1, n * 99 / 100)] } }.ToJson());
        }
    }

    public static async Task Main(string[] a)
    {
        var client = new MongoClient(a[1]);
        var types = client.GetDatabase("food").GetCollection<BsonDocument>("types");
        switch (a[0])
        {
            case "feature": await Features.Run(client, a[1]); break;
            case "types-write": await types.DeleteOneAsync(D("_id", LANG)); await types.InsertOneAsync(new BsonDocument("_id", LANG).AddRange(Values())); break;
            case "types-read":
                foreach (var e in Values()) await Show("find " + e.Name, async () => new BsonArray(await types.Find(D(e.Name, D("$eq", e.Value))).Sort(D("_id", 1)).Project(D("_id", 1)).ToListAsync()));
                await Show("sum", async () => new BsonArray(await types.Aggregate<BsonDocument>(new[] { D("$sort", D("_id", 1)), BsonDocument.Parse("{$project: {n: {$add: ['$i32', '$i64']}, d: {$add: ['$dec', '$dbl']}, t: {$map: {input: {$objectToArray: '$$ROOT'}, in: {$type: '$$this.v'}}}}}") }).ToListAsync()));
                break;
            case "storm": await Storm(client, int.Parse(a[2]), int.Parse(a[3]), a[4]); break;
            case "bench": await Bench(client, int.Parse(a[2]), double.Parse(a[3])); break;
        }
    }
}

public class Line { [BsonElement("item")] public int Item { get; set; } [BsonElement("qty")] public int Qty { get; set; } [BsonElement("price"), BsonRepresentation(BsonType.Decimal128)] public decimal Price { get; set; } }
[BsonIgnoreExtraElements]
public class Order
{
    public string Id { get; set; }
    [BsonElement("restaurant")] public int Restaurant { get; set; }
    [BsonElement("customer")] public int Customer { get; set; }
    [BsonElement("status")] public string Status { get; set; }
    [BsonElement("placedAt")] public DateTime PlacedAt { get; set; }
    [BsonElement("total"), BsonRepresentation(BsonType.Decimal128)] public decimal Total { get; set; }
    [BsonElement("lines")] public List<Line> Lines { get; set; }
    [BsonElement("note")] public string Note { get; set; }
    [BsonElement("history")] public List<BsonDocument> History { get; set; }
}
