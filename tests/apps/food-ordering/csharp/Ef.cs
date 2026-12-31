// Guests through Entity Framework Core.
using Microsoft.EntityFrameworkCore;
using MongoDB.Bson;
using MongoDB.Driver;
using MongoDB.EntityFrameworkCore.Extensions;
using static Program;
using static Features;

public class Guest { public ObjectId Id { get; set; } public string Name { get; set; } public int Visits { get; set; } public decimal Spent { get; set; } public DateTime Since { get; set; } public Home Home { get; set; } public List<Card> Cards { get; set; } = []; [System.ComponentModel.DataAnnotations.Timestamp] public long Row { get; set; } }
public class Home { public string Street { get; set; } public int? Floor { get; set; } }
public class Card { public string No { get; set; } public bool Main { get; set; } }
public class Shop(DbContextOptions o) : DbContext(o)
{
    public DbSet<Guest> Guests { get; set; }
    protected override void OnModelCreating(ModelBuilder b) { b.Entity<Guest>().ToCollection("guests"); b.Entity<Guest>().OwnsOne(g => g.Home); b.Entity<Guest>().OwnsMany(g => g.Cards); b.Entity<Guest>().Property(g => g.Row).IsRowVersion(); }
}

public static class Ef
{
    public static async Task Run(MongoClient client, IMongoDatabase db)
    {
        Shop Open() => new(new DbContextOptionsBuilder<Shop>().UseMongoDB(client, "food_cs").Options);
        await Show("EF insert", async () =>
        {
            using var s = Open();
            await s.Database.EnsureCreatedAsync();
            for (var i = 0; i < 60; i++) s.Guests.Add(new Guest { Id = new ObjectId($"{i:x24}"), Name = $"Guest {i % 13}", Visits = i % 8, Spent = i * 1.15m, Since = new DateTime(2025, 1, 1, 0, 0, 0, DateTimeKind.Utc).AddDays(i), Home = i % 4 == 0 ? null : new Home { Street = $"s{i % 5}", Floor = i % 3 == 0 ? null : i }, Cards = Enumerable.Range(0, i % 3).Select(j => new Card { No = $"{i}{j}", Main = j == 0 }).ToList() });
            return await s.SaveChangesAsync();
        });
        await Show("EF query", async () => { using var s = Open(); return Arr(await s.Guests.AsNoTracking().Where(g => g.Visits > 3 && g.Name.StartsWith("Guest 1") && g.Spent < 60).OrderByDescending(g => g.Spent).Skip(1).Take(5).Select(g => new { g.Name, g.Spent }).ToListAsync()); });
        await Show("EF nested, count, any", async () => { using var s = Open(); return new BsonArray { await s.Guests.CountAsync(g => g.Home.Floor == null), await s.Guests.AnyAsync(g => g.Home.Street == "s9"), (await s.Guests.Where(g => g.Home.Street == "s2").OrderBy(g => g.Id).FirstAsync()).Cards.Count, await s.Guests.LongCountAsync() }; });
        await Show("EF tracked change and a clash", async () =>
        {
            using Shop a = Open(), b = Open();
            var id = new ObjectId($"{5:x24}");
            var x = await a.Guests.FindAsync(id);
            var y = await b.Guests.FindAsync(id);
            x.Visits = 100; x.Cards.Add(new Card { No = "new" }); x.Home.Floor = null;
            await a.SaveChangesAsync();
            y.Visits = 1;
            var clash = false;
            try { await b.SaveChangesAsync(); } catch (DbUpdateConcurrencyException) { clash = true; }
            return new BsonArray { clash, db.GetCollection<BsonDocument>("guests").Find(D("_id", id)).First() };
        });
        await Show("EF transaction", async () =>
        {
            using var s = Open();
            using (var t = await s.Database.BeginTransactionAsync()) { s.Guests.RemoveRange(await s.Guests.Where(g => g.Visits == 2).ToListAsync()); await s.SaveChangesAsync(); await t.RollbackAsync(); }
            using var u = Open();
            return await u.Guests.CountAsync(g => g.Visits == 2);
        });
    }
}
