// Menus through the driver's LINQ and builders, and through Entity Framework Core.
using MongoDB.Bson;
using MongoDB.Bson.Serialization.Attributes;
using MongoDB.Driver;
using MongoDB.Driver.GeoJsonObjectModel;
using MongoDB.Driver.GridFS;
using MongoDB.Driver.Linq;
using static Program;

public enum Diet { Any, Veg, Vegan }
public class Dish { public string Name { get; set; } [BsonRepresentation(BsonType.Decimal128)] public decimal Price { get; set; } [BsonRepresentation(BsonType.String)] public Diet Diet { get; set; } public List<string> Tags { get; set; } = []; public double? Stars { get; set; } }
[BsonIgnoreExtraElements]
public class Restaurant
{
    public int Id { get; set; }
    public string Name { get; set; }
    public string City { get; set; }
    public DateTime Opened { get; set; }
    public TimeSpan Opens { get; set; }
    [BsonGuidRepresentation(GuidRepresentation.Standard)] public Guid Key { get; set; }
    public List<Dish> Menu { get; set; } = [];
    public Dictionary<string, int> Seats { get; set; } = [];
    public int[] Scores { get; set; } = [];
    public string Phone { get; set; }
}
public static class Features
{
    public static BsonArray Arr<T>(IEnumerable<T> x) => new(x.Select(v => new { v }.ToBsonDocument()["v"]));

    public static async Task Run(MongoClient client, string uri)
    {
        await client.DropDatabaseAsync("food_cs");
        var db = client.GetDatabase("food_cs");
        var c = db.GetCollection<Restaurant>("restaurants");
        var q = c.AsQueryable();
        string[] cities = ["Pune", "Delhi", "Goa"];
        await Show("insert", async () =>
        {
            await c.InsertManyAsync(Enumerable.Range(0, 120).Select(i => new Restaurant { Id = i, Name = $"Résto {i % 31:00}", City = cities[i % 3], Opened = new DateTime(2020, 1, 31, 0, 0, 0, DateTimeKind.Utc).AddMonths(i % 40), Opens = TimeSpan.FromMinutes(420 + i), Key = new Guid(i, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10),
                Menu = Enumerable.Range(0, i % 5).Select(j => new Dish { Name = $"dish {(i + j) % 9}", Price = 1.25m * (i % 7 + j + 1), Diet = (Diet)((i + j) % 3), Tags = Enumerable.Range(0, j).Select(t => $"t{t}").ToList(), Stars = j == 1 ? null : (i + j) % 11 / 2.0 }).ToList(), Seats = new() { ["in"] = i, ["out"] = i % 4 }, Scores = Enumerable.Range(0, i % 6).Select(s => (s * 7 + i) % 10).ToArray(), Phone = i % 4 == 0 ? null : $"+91 {i}" }));
            return await c.EstimatedDocumentCountAsync();
        });
        await Show("LINQ select many, group", async () => Arr(await q.SelectMany(r => r.Menu, (r, d) => new { r.City, d.Price, d.Diet, N = d.Tags.Count }).GroupBy(x => new { x.City, x.Diet }).Select(g => new { g.Key, Sum = g.Sum(x => x.Price), Max = g.Max(x => x.Price), N = g.Count(), Tags = g.Average(x => x.N) }).OrderBy(x => x.Key.City).ThenBy(x => x.Key.Diet).ToListAsync()));
        await Show("LINQ dates", async () => Arr(await q.Where(r => r.Opened.Month == 3 || r.Opened.DayOfWeek == DayOfWeek.Friday).OrderBy(r => r.Id).Select(r => new { r.Id, Next = r.Opened.AddMonths(1), Y = r.Opened.AddDays(r.Id).Year, S = r.Opened.ToString("%d/%m/%Y"), T = r.Opened.Truncate(DateTimeUnit.Quarter) }).Take(8).ToListAsync()));
        await Show("LINQ strings", async () => Arr(await q.Where(r => r.Name.ToLower().Contains("résto 1") && (r.Phone ?? "").Length > 5).OrderByDescending(r => r.Id).Select(r => new { A = r.Name.Substring(0, 3), B = r.Name.Replace("é", "e").ToUpper(), C = r.Name.Split(' ', StringSplitOptions.None)[1], D = r.Name.IndexOf("s"), E = string.Concat(r.City, "-", r.Name), F = r.City.CompareTo("Goa") }).Take(6).ToListAsync()));
        await Show("LINQ arrays", async () => Arr(await q.Where(r => r.Scores.Any(s => s > 7) && r.Menu.All(d => d.Price < 9)).OrderBy(r => r.Id).Select(r => new { r.Id, Top = r.Scores.OrderByDescending(s => s).Take(2).ToArray(), Rev = r.Scores.Reverse().ToArray(), Sum = r.Scores.Sum(), Idx = r.Scores.Select((s, i) => s * i).ToArray(), Has = r.Scores.Contains(3), Best = r.Menu.Where(d => d.Diet != Diet.Any).Select(d => d.Name).FirstOrDefault(), Cheap = r.Menu.Min(d => (decimal?)d.Price) }).Take(6).ToListAsync()));
        await Show("LINQ sets and nested groups", async () => Arr(await q.Where(r => r.Id < 30).Select(r => new { r.Id, U = r.Scores.Union(new[] { 1, 2 }).Count(), I = r.Scores.Intersect(new[] { 1, 2, 3 }).Any(), E = r.Scores.Except(new[] { 4 }).Count(), Z = r.Scores.Zip(r.Menu, (s, d) => new { s, d.Name }).ToList() }).OrderBy(x => x.Id).Skip(20).ToListAsync()));
        await Show("LINQ math", async () => Arr(await q.OrderBy(r => r.Id).Select(r => new { P = Math.Round(Math.Pow(r.Id, 1.5), 3), M = r.Id % 7 - 3, D = (double)r.Id / 7, F = Math.Floor(r.Id / 3.0), C = r.Id > 2 ? "big" : null }).Take(7).ToListAsync()));
        await Show("LINQ join", async () => Arr(await q.Where(r => r.Id < 6).GroupJoin(q, r => r.City, s => s.City, (r, ss) => new { r.Id, N = ss.Count(), S = ss.Sum(x => x.Id) }).OrderBy(x => x.Id).ToListAsync()));
        await Show("LINQ dictionary and nulls", async () => Arr(await q.Where(r => r.Seats["in"] > 100 && r.Phone == null).Select(r => new { r.Id, O = r.Seats["out"], r.Opens }).OrderBy(x => x.Id).ToListAsync()));
        await Show("LINQ distinct, union, window", async () => new BsonArray { Arr(await q.Select(r => r.City).Distinct().OrderBy(x => x).ToListAsync()), await q.Where(r => r.Id < 5).Union(q.Where(r => r.Id < 9)).CountAsync(), Arr(await c.Aggregate().SetWindowFields(r => r.City, Builders<Restaurant>.Sort.Ascending(r => r.Id), o => new { Run = o.Sum(r => r.Id, DocumentsWindow.Create(DocumentsWindow.Unbounded, DocumentsWindow.Current)), Rank = o.DenseRank(), Prev = o.Shift(r => r.Name, -1, "none") }).Sort("{_id: -1}").Limit(4).Project("{Run: 1, Rank: 1, Prev: 1}").ToListAsync()) });
        await Show("standard deviation, percentile", async () => new BsonArray { q.StandardDeviationPopulation(r => r.Id), Arr(await q.GroupBy(r => r.City).Select(g => new { g.Key, P = g.Percentile(r => r.Id, new[] { 0.5, 0.9 }), M = g.Median(r => r.Id) }).OrderBy(x => x.Key).ToListAsync()) });
        await Show("typed updates", async () =>
        {
            var u = Builders<Restaurant>.Update;
            var a = await c.UpdateManyAsync(r => r.Menu.Any(d => d.Name == "dish 3"), u.Mul(r => r.Menu.FirstMatchingElement().Price, 1.1m).AddToSetEach(r => r.Scores, new[] { 1, 11 }).Unset(r => r.Phone));
            var b = await c.UpdateManyAsync(r => r.Id < 50, u.Set(r => r.Menu.AllElements().Stars, 5).CurrentDate("At", UpdateDefinitionCurrentDateType.Timestamp).PopFirst(r => r.Scores));
            var d = await c.UpdateManyAsync(r => r.Id >= 50, u.Pipeline(new EmptyPipelineDefinition<Restaurant>().Set(r => new { Phone = r.Phone + "!", Scores = r.Scores.Where(s => s > 2).ToArray() })));
            var e = await c.FindOneAndUpdateAsync(r => r.Id == 8, u.PullFilter(r => r.Menu, x => x.Price > 4).BitwiseOr("Seats.in", 64));
            return new BsonArray { a.ModifiedCount, b.ModifiedCount, d.ModifiedCount, Arr(await db.GetCollection<BsonDocument>("restaurants").Find(D("_id", D("$in", new BsonArray { 3, 8, 77 }))).Sort(D("_id", 1)).Project(D("At", 0)).ToListAsync()) };
        });
        await Show("client bulk", async () =>
        {
            var r = await client.BulkWriteAsync([new BulkWriteInsertOneModel<BsonDocument>("food_cs.x", D("_id", 1)), new BulkWriteUpdateManyModel<BsonDocument>("food_cs.x", "{}", "{$inc: {n: 1}}"), new BulkWriteReplaceOneModel<BsonDocument>("food_cs.y", D("_id", 5), D("z", 1), isUpsert: true), new BulkWriteDeleteOneModel<Restaurant>("food_cs.restaurants", Builders<Restaurant>.Filter.Eq(x => x.Id, 119))], new ClientBulkWriteOptions { VerboseResult = true });
            return new BsonArray { r.InsertedCount, r.MatchedCount, r.UpsertedCount, r.DeletedCount };
        });
        await Show("geo", async () =>
        {
            var g = db.GetCollection<BsonDocument>("zones");
            await g.InsertManyAsync(Enumerable.Range(0, 30).Select(i => new BsonDocument { { "_id", i }, { "area", GeoJson.Polygon(GeoJson.Geographic(77 + i / 10.0, 12), GeoJson.Geographic(77.15 + i / 10.0, 12), GeoJson.Geographic(77.15 + i / 10.0, 12.1), GeoJson.Geographic(77 + i / 10.0, 12.1), GeoJson.Geographic(77 + i / 10.0, 12)).ToBsonDocument() } }));
            await g.Indexes.CreateOneAsync(new CreateIndexModel<BsonDocument>(Builders<BsonDocument>.IndexKeys.Geo2DSphere("area")));
            return Arr(await g.Find(Builders<BsonDocument>.Filter.GeoIntersects("area", GeoJson.Point(GeoJson.Geographic(78.12, 12.05)))).Sort(D("_id", 1)).Project(D("_id", 1)).ToListAsync());
        });
        await Show("change stream of a type", async () =>
        {
            using var s = await c.WatchAsync(new EmptyPipelineDefinition<ChangeStreamDocument<Restaurant>>().Match(e => e.OperationType == ChangeStreamOperationType.Update && e.FullDocument.City == "Goa"), new ChangeStreamOptions { FullDocument = ChangeStreamFullDocumentOption.UpdateLookup });
            await c.UpdateManyAsync(r => r.Id < 9, Builders<Restaurant>.Update.Inc("Seats.out", 1));
            var ids = new BsonArray();
            while (ids.Count < 3 && await s.MoveNextAsync()) foreach (var e in s.Current) ids.Add(new BsonArray { e.DocumentKey["_id"], e.UpdateDescription.UpdatedFields });
            return ids;
        });
        await Show("time series of a class", async () =>
        {
            await db.CreateCollectionAsync("visits", new CreateCollectionOptions { TimeSeriesOptions = new TimeSeriesOptions("t", "r", TimeSeriesGranularity.Minutes) });
            var v = db.GetCollection<BsonDocument>("visits");
            await v.InsertManyAsync(Enumerable.Range(0, 500).Select(i => new BsonDocument { { "t", new DateTime(2026, 1, 1, 0, 0, 0, DateTimeKind.Utc).AddMinutes(i * 13) }, { "r", i % 3 }, { "n", new BsonDecimal128(i % 10 / 4m) } }));
            return Arr(await v.Aggregate().Match("{r: {$ne: 1}}").Group("{_id: {r: '$r', d: {$dateTrunc: {date: '$t', unit: 'day', timezone: '+05:30'}}}, n: {$sum: '$n'}, last: {$last: '$n'}}").Sort("{_id: 1}").ToListAsync());
        });
        await Show("GridFS", async () => { var b = new GridFSBucket(db, new GridFSBucketOptions { BucketName = "photos", ChunkSizeBytes = 1024 }); var id = await b.UploadFromBytesAsync("a.png", new byte[10_000]); await b.UploadFromBytesAsync("a.png", new byte[20]); return new BsonArray { (await b.DownloadAsBytesAsync(id)).Length, (await b.DownloadAsBytesByNameAsync("a.png")).Length, (await (await b.FindAsync("{}")).ToListAsync()).Count }; });
        foreach (var z in new[] { "snappy", "zlib", "zstd" })
            await Show("compression " + z, async () => { var k = new MongoClient($"{uri}&compressors={z}&maxPoolSize=4&waitQueueMultiple=50"); return (await Task.WhenAll(Enumerable.Range(0, 40).Select(i => k.GetDatabase("food_cs").GetCollection<Restaurant>("restaurants").CountDocumentsAsync(r => r.Id % 6 == i % 6)))).Sum(); });
        await Ef.Run(client, db);
    }
}
