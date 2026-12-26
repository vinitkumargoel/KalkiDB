// The checks with MongoDB's C# driver, half of them through LINQ. usage: drivers <uri>
using MongoDB.Bson;
using MongoDB.Bson.Serialization.Attributes;
using MongoDB.Driver;
using MongoDB.Driver.GridFS;
using MongoDB.Driver.Linq;

var client = new MongoClient(args[0]);
client.DropDatabase("drv_cs");
var db = client.GetDatabase("drv_cs");
var people = db.GetCollection<Person>("people");
var bank = db.GetCollection<BsonDocument>("bank");
var c = db.GetCollection<BsonDocument>("c");
var all = Builders<BsonDocument>.Filter.Empty;

async Task Check(string name, Func<Task<object?>> f)
{
    object? r;
    try { r = await f(); }
    catch (MongoBulkWriteException<BsonDocument> e) { r = $"error {string.Join(",", e.WriteErrors.Select(x => $"{x.Index}:{x.Code}"))} {e.Result.InsertedCount} {e.Result.DeletedCount}"; }
    catch (MongoWriteException e) { r = $"error {e.WriteError.Code} {e.WriteError.Category}"; }
    catch (MongoCommandException e) { r = $"error {e.Code} {e.CodeName}"; }
    Console.WriteLine($"{name}: {r?.ToJson(r.GetType())}");
}

await Check("insert", async () => { await people.InsertManyAsync(Enumerable.Range(0, 300).Select(i => new Person(i, $"name {i % 7}", i % 50, i % 3 == 0 ? null : new Address($"city {i % 5}", i), Enumerable.Range(0, i % 4).Select(x => $"tag{x}").ToList(), DateTime.UnixEpoch.AddDays(i), i * 1.5m))); return await people.CountDocumentsAsync(p => p.Age > 10); });
await Check("cursor", async () => (await people.Find(p => p.Age > 20, new FindOptions { BatchSize = 11 }).SortByDescending(p => p.Id).ToListAsync()).Sum(p => p.Id));
await Check("LINQ where and select", async () => await people.AsQueryable().Where(p => p.Home!.City == "city 2" && p.Tags.Contains("tag1")).OrderBy(p => p.Age).ThenBy(p => p.Id).Select(p => new { p.Id, Upper = p.Name.ToUpper(), p.Tags.Count, Y = p.Born.Year }).Take(5).ToListAsync());
await Check("LINQ group", async () => await people.AsQueryable().GroupBy(p => p.Name).Select(g => new { g.Key, N = g.Count(), Oldest = g.Max(p => p.Age), Sum = g.Sum(p => p.Money), Mean = g.Average(p => p.Age) }).OrderBy(x => x.Key).ToListAsync());
await Check("LINQ select many", async () => await people.AsQueryable().SelectMany(p => p.Tags, (p, t) => new { p.Age, t }).Where(x => x.t != "tag0").GroupBy(x => x.t).Select(g => new { g.Key, N = g.Count() }).OrderBy(x => x.Key).ToListAsync());
await Check("LINQ join", async () => await people.AsQueryable().Where(p => p.Id < 4).GroupJoin(people.AsQueryable(), p => p.Id, q => q.Age, (p, qs) => new { p.Id, N = qs.Count() }).OrderBy(x => x.Id).ToListAsync());
await Check("LINQ strings", async () => await people.AsQueryable().Where(p => p.Name.StartsWith("name") && p.Name.EndsWith("3") && p.Name.IndexOf("me") == 2 && p.Home == null).OrderBy(p => p.Id).Select(p => p.Id).ToListAsync());
await Check("update", async () => { var r = await people.UpdateManyAsync(p => p.Tags.Count == 3, Builders<Person>.Update.Push(p => p.Tags, "more").Inc(p => p.Age, 1)); return new BsonArray { r.MatchedCount, r.ModifiedCount }; });
await Check("array filters", async () => { await people.UpdateManyAsync(p => p.Id < 20, Builders<Person>.Update.Set("tags.$[t]", "new"), new UpdateOptions { ArrayFilters = [new BsonDocumentArrayFilterDefinition<BsonDocument>(new BsonDocument("t", "tag1"))] }); return await people.CountDocumentsAsync(p => p.Tags.Any(t => t == "new")); });
await Check("find and modify", async () => await people.FindOneAndUpdateAsync(p => p.Id == 7, Builders<Person>.Update.Set(p => p.Home!.City, "moved"), new FindOneAndUpdateOptions<Person> { ReturnDocument = ReturnDocument.After }));
await Check("duplicate", async () => { await people.InsertOneAsync(new Person(1, "x", 1, null, [], DateTime.UnixEpoch, 1)); return 0; });
await Check("bulk", async () => { await c.InsertOneAsync(new BsonDocument("_id", 1)); return (await c.BulkWriteAsync([new InsertOneModel<BsonDocument>(new BsonDocument("_id", 1)), new InsertOneModel<BsonDocument>(new BsonDocument("_id", 2)), new DeleteOneModel<BsonDocument>(new BsonDocument("_id", 2))], new BulkWriteOptions { IsOrdered = false })).InsertedCount; });
await Check("indexes", async () => { await people.Indexes.CreateOneAsync(new CreateIndexModel<Person>(Builders<Person>.IndexKeys.Ascending(p => p.Name).Descending(p => p.Age), new CreateIndexOptions { Collation = new Collation("en", strength: CollationStrength.Primary) })); return (await (await people.Indexes.ListAsync()).ToListAsync()).Select(i => i["name"].AsString).ToList(); });
await Check("transaction", async () =>
{
    await bank.InsertManyAsync([new BsonDocument { { "_id", "a" }, { "n", 100 } }, new BsonDocument { { "_id", "b" }, { "n", 0 } }]);
    using var s = await client.StartSessionAsync();
    await s.WithTransactionAsync(async (t, _) => { await bank.UpdateOneAsync(t, new BsonDocument("_id", "a"), "{$inc: {n: -10}}"); await bank.UpdateOneAsync(t, new BsonDocument("_id", "b"), "{$inc: {n: 10}}"); return 0; });
    return await bank.Find(all).SortBy(d => d["_id"]).ToListAsync();
});
await Check("transactions that conflict", async () =>
{
    await Task.WhenAll(Enumerable.Range(0, 8).Select(async _ => { using var s = await client.StartSessionAsync(); await s.WithTransactionAsync(async (t, _) => { var n = (await bank.Find(t, new BsonDocument("_id", "a")).FirstAsync())["n"].AsInt32; await bank.UpdateOneAsync(t, new BsonDocument("_id", "a"), new BsonDocument("$set", new BsonDocument("n", n + 1))); return 0; }); }));
    return (await bank.Find(new BsonDocument("_id", "a")).FirstAsync())["n"].AsInt32;
});
await Check("change stream", async () =>
{
    using var s = await c.WatchAsync();
    await c.InsertManyAsync([new BsonDocument("_id", 11), new BsonDocument("_id", 12)]);
    var ids = new List<int>();
    while (ids.Count < 2 && await s.MoveNextAsync()) ids.AddRange(s.Current.Select(e => e.DocumentKey["_id"].AsInt32));
    return ids;
});
await Check("GridFS", async () => { var b = new GridFSBucket(db); var id = await b.UploadFromBytesAsync("f", new byte[600_000]); return (await b.DownloadAsBytesAsync(id)).Length; });

record Address([property: BsonElement("city")] string City, int No);
record Person(int Id, string Name, int Age, Address? Home, [property: BsonElement("tags")] List<string> Tags, DateTime Born, decimal Money);
