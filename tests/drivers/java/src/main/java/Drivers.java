import com.mongodb.*;
import com.mongodb.client.*;
import com.mongodb.client.gridfs.GridFSBuckets;
import com.mongodb.client.model.*;
import java.io.*;
import java.util.*;
import java.util.concurrent.*;
import org.bson.*;

/** The checks with MongoDB's Java driver. usage: java Drivers uri */
public class Drivers {
    static void check(String name, Callable<Object> f) {
        Object r;
        try {
            r = f.call();
        } catch (MongoException e) {
            r = "error " + e.getCode() + " " + new TreeSet<>(e.getErrorLabels());
        } catch (Exception e) {
            r = "error " + e;
        }
        System.out.println(name + ": " + r);
    }

    static Document id(Object v) { return new Document("_id", v); }

    public static void main(String[] args) {
        try (MongoClient client = MongoClients.create(args[0])) {
            MongoDatabase db = client.getDatabase("drv_java");
            db.drop();
            MongoCollection<Document> c = db.getCollection("c"), bank = db.getCollection("bank"), w = db.getCollection("w");
            check("insert", () -> {
                List<Document> docs = new ArrayList<>();
                for (int i = 0; i < 500; i++) docs.add(id(i).append("a", i % 10));
                return c.insertMany(docs).getInsertedIds().size();
            });
            check("cursor", () -> {
                int n = 0;
                for (Document d : c.find(Filters.gt("a", 5)).batchSize(11).sort(Sorts.descending("_id"))) n += d.getInteger("_id");
                return n;
            });
            check("update", () -> c.updateMany(Filters.eq("a", 1), Updates.inc("n", 1)).getModifiedCount());
            check("duplicate", () -> c.insertOne(id(1)));
            check("bulk", () -> {
                var r = c.bulkWrite(List.of(new InsertOneModel<>(id(900)), new UpdateOneModel<>(id(900), Updates.set("a", 1)), new DeleteOneModel<>(id(900))));
                return List.of(r.getInsertedCount(), r.getModifiedCount(), r.getDeletedCount());
            });
            check("find and modify", () -> c.findOneAndUpdate(id(3), Updates.set("z", 1), new FindOneAndUpdateOptions().returnDocument(ReturnDocument.AFTER)));
            check("aggregate", () -> c.aggregate(List.of(Aggregates.group("$a", Accumulators.sum("n", 1)), Aggregates.sort(Sorts.ascending("_id")))).into(new ArrayList<>()));
            check("indexes", () -> c.createIndex(Indexes.compoundIndex(Indexes.ascending("a"), Indexes.descending("n"))));
            check("transaction", () -> {
                bank.insertMany(List.of(id("a").append("n", 100), id("b").append("n", 0)));
                try (ClientSession s = client.startSession()) {
                    s.withTransaction(() -> {
                        bank.updateOne(s, id("a"), Updates.inc("n", -10));
                        return bank.updateOne(s, id("b"), Updates.inc("n", 10));
                    });
                    s.startTransaction();
                    bank.insertOne(s, id("c"));
                    s.abortTransaction();
                }
                return bank.find().sort(id(1)).into(new ArrayList<>());
            });
            check("transactions that conflict", () -> {
                ExecutorService pool = Executors.newFixedThreadPool(12);
                List<Future<Object>> all = new ArrayList<>();
                for (int i = 0; i < 24; i++)
                    all.add(pool.submit(() -> {
                        try (ClientSession s = client.startSession()) {
                            return s.withTransaction(() -> {
                                int n = bank.find(s, id("a")).first().getInteger("n");
                                return bank.updateOne(s, id("a"), Updates.set("n", n + 1));
                            });
                        }
                    }));
                for (var f : all) f.get();
                pool.shutdown();
                return bank.find(id("a")).first();
            });
            check("change stream", () -> {
                w.insertOne(id(0));
                List<String> out = new ArrayList<>();
                BsonDocument token;
                try (var s = w.watch().maxAwaitTime(500, TimeUnit.MILLISECONDS).cursor()) {
                    s.tryNext();
                    w.insertMany(List.of(id(1), id(2), id(3)));
                    var e = s.next();
                    out.add(e.getDocumentKey().toString());
                    token = e.getResumeToken();
                }
                try (var s = w.watch().resumeAfter(token).cursor()) {
                    for (int i = 0; i < 2; i++) out.add(s.next().getDocumentKey().toString());
                }
                return out;
            });
            check("GridFS", () -> {
                var b = GridFSBuckets.create(db);
                var i = b.uploadFromStream("f", new ByteArrayInputStream(new byte[600000]));
                var out = new ByteArrayOutputStream();
                b.downloadToStream(i, out);
                return out.size();
            });
            check("compression", () -> {
                try (MongoClient k = MongoClients.create(args[0] + "&compressors=zlib")) {
                    return k.getDatabase("drv_java").getCollection("c").countDocuments(Filters.eq("a", 5));
                }
            });
        }
        System.exit(0); // a failed check can leave a pool's threads waiting
    }
}
