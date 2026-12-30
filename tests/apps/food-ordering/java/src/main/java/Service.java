// The order service, with the Java driver. usage: java -cp ... Service feature|types-write|types-read|storm|bench <uri> ...
import com.mongodb.*;
import com.mongodb.client.*;
import com.mongodb.client.model.*;
import java.io.*;
import java.math.BigDecimal;
import java.nio.file.*;
import java.util.*;
import java.util.concurrent.*;
import java.util.concurrent.atomic.*;
import org.bson.*;
import org.bson.json.*;
import org.bson.types.*;

public class Service {
    static final String LANG = "java";
    static final JsonWriterSettings EXT = JsonWriterSettings.builder().outputMode(JsonMode.EXTENDED).build();

    static Decimal128 money(long c) { return new Decimal128(BigDecimal.valueOf(c, 2)); }

    static Object code(Throwable e) {
        if (e instanceof MongoBulkWriteException b && !b.getWriteErrors().isEmpty()) return b.getWriteErrors().get(0).getCode();
        if (e instanceof MongoException m && m.getCode() != -1) return m.getCode();
        return e.getCause() != null && e.getCause() != e && e.getCause() instanceof MongoException ? code(e.getCause()) : e.getClass().getSimpleName();
    }

    static void show(String name, Callable<Object> f) {
        Document d;
        try { d = new Document("r", f.call()); }
        catch (Throwable e) { d = new Document("error", code(e)).append("labels", e instanceof MongoException m ? new ArrayList<>(new TreeSet<>(m.getErrorLabels())) : List.of()); if (System.getenv("TRACE") != null) e.printStackTrace(); }
        String s;
        try { s = d.toJson(EXT); } catch (Exception e) { s = "" + d; }
        System.out.println(name + ": " + s);
    }

    static byte[] hex(String h) { return HexFormat.of().parseHex(h); }

    static Document values() {
        return new Document("i32", 42).append("i64", 9007199254740993L).append("dbl", 0.1).append("whole", 42.0).append("negzero", -0.0).append("nan", Double.NaN).append("inf", Double.POSITIVE_INFINITY)
            .append("dec", Decimal128.parse("12.50")).append("decbig", Decimal128.parse("9.999999999999999999999999999999999E+6144")).append("decnan", Decimal128.NaN)
            .append("date", new Date(1709210096789L)).append("olddate", new Date(-62135596800000L)).append("oid", new ObjectId("65a1b2c3d4e5f60718293a4b"))
            .append("uuid", new Binary((byte) 4, hex("00112233445566778899aabbccddeeff"))).append("olduuid", new Binary((byte) 3, hex("7766554433221100ffeeddccbbaa9988"))).append("bin", new Binary(hex("000102ff")))
            .append("str", "Crème brûlée 🍮\0x").append("re", new BsonRegularExpression("^spicy", "i")).append("ts", new BsonTimestamp(1700000000, 7)).append("nil", null).append("yes", true)
            .append("arr", Arrays.asList(1, Arrays.asList(2, "x"), new Document("a", null))).append("obj", new Document("b", 1).append("a", new Document("z", 2))).append("min", new MinKey()).append("max", new MaxKey()).append("js", new Code("function() {}"));
    }

    static void storm(MongoClient client, long seconds, int workers, String log) throws Exception {
        MongoDatabase db = client.getDatabase("food");
        long end = System.currentTimeMillis() + seconds * 1000;
        PrintWriter out = new PrintWriter(new FileWriter(log, true), true);
        List<Thread> ts = new ArrayList<>();
        for (int w0 = 0; w0 < workers; w0++) {
            int w = w0;
            Thread t = new Thread(() -> {
                MongoCollection<Document> orders = db.getCollection("orders"), accounts = db.getCollection("accounts");
                for (int n = 1; System.currentTimeMillis() < end; n++) {
                    String k = LANG + "-" + w + "-" + n;
                    int cust = (w * 31 + n) % 200, rest = (w * 7 + n) % 20, other = rest * 10 + (n * 3 + 1) % 10;
                    List<int[]> items = new ArrayList<>(List.of(new int[] {rest * 10 + n % 10, 1 + n % 3}));
                    if (other != items.get(0)[0]) items.add(new int[] {other, 1});
                    long total = 0;
                    List<Document> lines = new ArrayList<>();
                    for (int[] i : items) { long p = (i[0] % 17 + 1) * 125L; total += p * i[1]; lines.add(new Document("item", i[0]).append("qty", i[1]).append("price", money(p))); }
                    long sum = total;
                    try {
                        String r;
                        try (ClientSession s = client.startSession()) {
                            r = s.withTransaction(() -> {
                                int no = db.getCollection("restaurants").findOneAndUpdate(s, Filters.eq(rest), Updates.inc("seq", 1), new FindOneAndUpdateOptions().returnDocument(ReturnDocument.AFTER)).getInteger("seq");
                                for (int[] i : items) if (db.getCollection("stock").updateOne(s, Filters.and(Filters.eq(i[0]), Filters.gte("qty", i[1])), Updates.inc("qty", -i[1])).getMatchedCount() == 0) { s.abortTransaction(); return "sold"; }
                                orders.insertOne(s, new Document("_id", k).append("restaurant", rest).append("number", no).append("customer", cust).append("status", "placed").append("lang", LANG).append("placedAt", new Date()).append("lines", lines).append("total", money(sum)).append("history", List.of()));
                                accounts.updateOne(s, Filters.eq("c" + cust), Updates.inc("balance", money(-sum)));
                                accounts.updateOne(s, Filters.eq("r" + rest), Updates.inc("balance", money(sum)));
                                return "ok";
                            });
                        }
                        out.println(r + " " + k);
                        if (r.equals("ok")) { orders.updateOne(Filters.eq(k), Updates.combine(Updates.set("status", "cooking"), Updates.push("history", new Document("s", "cooking").append("by", LANG)))); out.println("cook " + k); }
                        Document d = orders.findOneAndUpdate(Filters.eq("status", "cooking"), Updates.combine(Updates.set("status", "delivered"), Updates.set("courier", k)), new FindOneAndUpdateOptions().sort(Sorts.ascending("placedAt")).projection(Projections.include("_id")));
                        if (d != null) out.println("dlv " + d.getString("_id") + " " + k);
                        if (n % 5 == 0) {
                            List<InsertOneModel<Document>> ms = new ArrayList<>();
                            for (int i = 0; i < 5; i++) ms.add(new InsertOneModel<>(new Document("_id", k + "-" + i).append("of", k)));
                            db.getCollection("pings").bulkWrite(ms, new BulkWriteOptions().ordered(false));
                            out.println("ping " + k);
                        }
                    } catch (Exception e) {
                        String m = ("" + e.getMessage()).replace('\n', ' ');
                        out.println("err " + k + " " + code(e) + " " + m.substring(0, Math.min(150, m.length())));
                        try { Thread.sleep(100); } catch (InterruptedException x) { }
                    }
                }
            });
            t.start();
            ts.add(t);
        }
        for (Thread t : ts) t.join();
    }

    static Document order(String k, int i) {
        return new Document("_id", k).append("restaurant", i % 200).append("customer", i % 5000).append("status", "placed").append("placedAt", new Date(1767225600000L + i * 1000L)).append("total", money(1000 + i % 5000))
            .append("lines", List.of(new Document("item", i % 977).append("qty", 1 + i % 3).append("price", money(995)), new Document("item", i % 499).append("qty", 1).append("price", money(450)))).append("note", "n".repeat(100)).append("history", List.of());
    }

    interface Op { void run(int i, String tag); }

    static double[] par(int workers, int total, Op f, String tag) throws Exception {
        double[] lat = new double[total + 1];
        AtomicInteger next = new AtomicInteger();
        List<Thread> ts = new ArrayList<>();
        AtomicReference<Throwable> bad = new AtomicReference<>();
        long t0 = System.nanoTime();
        for (int w = 0; w < workers; w++) {
            Thread t = new Thread(() -> { try { for (int i; (i = next.getAndIncrement()) < total;) { long a = System.nanoTime(); f.run(i, tag); lat[i] = (System.nanoTime() - a) / 1e6; } } catch (Throwable e) { bad.set(e); } });
            t.start();
            ts.add(t);
        }
        for (Thread t : ts) t.join();
        if (bad.get() != null) throw new RuntimeException(bad.get());
        lat[total] = Double.MAX_VALUE;
        double secs = (System.nanoTime() - t0) / 1e9;
        Arrays.sort(lat);
        lat[total] = secs;
        return lat;
    }

    static void bench(MongoClient client, int workers, double scale) throws Exception {
        MongoDatabase db = client.getDatabase("bench");
        String run = System.getenv().getOrDefault("RUN", "0");
        MongoCollection<Document> orders = db.getCollection("orders"), counters = db.getCollection("counters"), accounts = db.getCollection("accounts"), imports = db.getCollection("imports");
        FindOneAndUpdateOptions after = new FindOneAndUpdateOptions().returnDocument(ReturnDocument.AFTER);
        String[] states = {"placed", "cooking", "sent", "done"};
        Map<String, Object[]> ops = new LinkedHashMap<>();
        ops.put("insert", new Object[] {4000, (Op) (i, t) -> orders.insertOne(order("b-" + LANG + "-" + run + "-" + t + "-" + i, i))});
        ops.put("find by id", new Object[] {8000, (Op) (i, t) -> orders.find(Filters.eq("o" + i * 7919L % 200000)).first().get("total")});
        ops.put("recent orders", new Object[] {4000, (Op) (i, t) -> orders.find(Filters.eq("customer", i * 31 % 5000)).sort(Sorts.descending("placedAt")).limit(20).into(new ArrayList<>())});
        ops.put("update", new Object[] {4000, (Op) (i, t) -> orders.updateOne(Filters.eq("o" + i * 104729L % 200000), Updates.combine(Updates.set("status", states[i % 4]), Updates.push("history", new Document("s", i % 4).append("at", new Date(1767225600000L)))))});
        ops.put("find and modify", new Object[] {4000, (Op) (i, t) -> counters.findOneAndUpdate(Filters.eq(i % 1000), Updates.inc("n", 1), after)});
        ops.put("transaction", new Object[] {1500, (Op) (i, t) -> { try (ClientSession s = client.startSession()) { s.withTransaction(() -> {
            counters.updateOne(s, Filters.eq(i * 3 % 1000), Updates.inc("n", 1));
            orders.insertOne(s, order("t-" + LANG + "-" + run + "-" + t + "-" + i, i));
            accounts.updateOne(s, Filters.eq("c" + i % 5000), Updates.inc("balance", money(100)));
            return accounts.updateOne(s, Filters.eq("r" + i % 1000), Updates.inc("balance", money(100)));
        }); } }});
        ops.put("bulk insert 500", new Object[] {40, (Op) (i, t) -> { List<Document> ds = new ArrayList<>(); for (int j = 0; j < 500; j++) ds.add(order("i-" + LANG + "-" + run + "-" + t + "-" + i + "-" + j, j)); imports.insertMany(ds, new InsertManyOptions().ordered(false)); }});
        ops.put("report", new Object[] {160, (Op) (i, t) -> orders.aggregate(List.of(Aggregates.match(Filters.eq("restaurant", i % 200)), Aggregates.group("$status", Accumulators.sum("n", 1), Accumulators.sum("total", "$total")), Aggregates.sort(Sorts.ascending("_id")))).into(new ArrayList<>())});
        for (var e : ops.entrySet()) {
            int n = Math.max(workers, (int) ((int) e.getValue()[0] * scale));
            Op f = (Op) e.getValue()[1];
            par(workers, 4 * n, f, "w"); // the JVM compiles for seconds; with a short warm-up the faster server is measured on colder code
            double[] lat = par(workers, n, f, "m");
            System.out.println(new Document("op", e.getKey()).append("n", n).append("secs", lat[n]).append("p50", lat[n / 2]).append("p99", lat[(int) Math.min(n - 1, n * 99L / 100)]).toJson());
        }
    }

    public static void main(String[] a) throws Exception {
        try (MongoClient client = MongoClients.create(MongoClientSettings.builder().applyConnectionString(new ConnectionString(a[1])).uuidRepresentation(UuidRepresentation.STANDARD).build())) {
            MongoCollection<Document> types = client.getDatabase("food").getCollection("types");
            switch (a[0]) {
                case "feature" -> Features.run(client, a[1]);
                case "types-write" -> { types.deleteOne(Filters.eq(LANG)); Document d = new Document("_id", LANG); d.putAll(values()); types.insertOne(d); }
                case "types-read" -> {
                    for (var e : values().entrySet()) show("find " + e.getKey(), () -> types.find(new Document(e.getKey(), new Document("$eq", e.getValue()))).projection(Projections.include("_id")).sort(Sorts.ascending("_id")).into(new ArrayList<>()));
                    show("sum", () -> types.aggregate(List.of(Document.parse("{$sort: {_id: 1}}"), Document.parse("{$project: {n: {$add: ['$i32', '$i64']}, d: {$add: ['$dec', '$dbl']}, t: {$map: {input: {$objectToArray: '$$ROOT'}, in: {$type: '$$this.v'}}}}}"))).into(new ArrayList<>()));
                }
                case "watch" -> {
                    PrintWriter out = new PrintWriter(new FileWriter(a[2], true), true);
                    BsonDocument at = null;
                    for (boolean over = false, first = true; !over;) {
                        var w = client.getDatabase("food").getCollection("orders").watch().maxAwaitTime(500, TimeUnit.MILLISECONDS);
                        if (at != null) w.resumeAfter(at);
                        try (MongoCursor<com.mongodb.client.model.changestream.ChangeStreamDocument<Document>> s = w.iterator()) {
                            if (first) out.println("open");
                            first = false;
                            while (!over) {
                                var e = s.next();
                                at = e.getResumeToken();
                                BsonDocument f = e.getUpdateDescription() == null ? new BsonDocument() : e.getUpdateDescription().getUpdatedFields();
                                String k = e.getDocumentKey().getString("_id").getValue();
                                out.println(e.getOperationType().getValue() + " " + k + " " + f.getString("status", new BsonString("-")).getValue() + " " + f.getString("courier", new BsonString("-")).getValue());
                                over = k.equals("stop");
                            }
                        } catch (MongoException e) { System.out.println("again after " + e.getMessage()); Thread.sleep(300); }
                    }
                }
                case "storm" -> storm(client, Long.parseLong(a[2]), Integer.parseInt(a[3]), a[4]);
                case "bench" -> bench(client, Integer.parseInt(a[2]), Double.parseDouble(a[3]));
            }
        }
    }
}
