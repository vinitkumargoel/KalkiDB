// Orders through Spring Data MongoDB: templates, optimistic locks, lifecycle, aggregations, repositories, transactions, GridFS; and the driver's own extras.
import com.mongodb.*;
import com.mongodb.client.*;
import com.mongodb.client.model.changestream.*;
import java.math.*;
import java.time.*;
import java.util.*;
import java.util.concurrent.*;
import org.bson.Document;
import org.springframework.data.annotation.*;
import org.springframework.data.domain.*;
import org.springframework.data.geo.*;
import org.springframework.data.mongodb.core.*;
import org.springframework.data.mongodb.core.BulkOperations.BulkMode;
import org.springframework.data.mongodb.*;
import org.springframework.data.mongodb.core.aggregation.*;
import org.springframework.data.mongodb.core.convert.*;
import org.springframework.data.mongodb.core.geo.*;
import org.springframework.data.mongodb.core.index.*;
import org.springframework.data.mongodb.core.mapping.*;
import org.springframework.data.mongodb.core.query.*;
import org.springframework.data.mongodb.repository.*;
import org.springframework.data.mongodb.core.mapping.Field;
import org.springframework.data.mongodb.core.query.Update;
import org.springframework.data.mongodb.repository.support.*;
import org.springframework.transaction.support.*;
import static org.springframework.data.mongodb.core.aggregation.Aggregation.*;
import static org.springframework.data.mongodb.core.query.Criteria.where;
import static org.springframework.data.mongodb.core.query.Query.query;

@org.springframework.data.mongodb.core.mapping.Document("orders")
@CompoundIndex(name = "rest_status", def = "{'restaurant': 1, 'status': 1, 'placed': -1}")
class Order {
    @Id String id;
    @Version Long version;
    @Indexed int restaurant;
    String status;
    Instant placed;
    LocalDate day;
    @Field(targetType = FieldType.DECIMAL128) BigDecimal total;
    BigInteger points;
    List<Line> lines = new ArrayList<>();
    @GeoSpatialIndexed(type = GeoSpatialIndexType.GEO_2DSPHERE) GeoJsonPoint to;
    @DocumentReference(lazy = true) Customer customer;
    @TextIndexed(weight = 2) String note;
    Map<String, Object> extra = new TreeMap<>();
    UUID trace;
}
class Line { String item; int qty; @Field(targetType = FieldType.DECIMAL128) BigDecimal price; Line() {} Line(String i, int q, String p) { item = i; qty = q; price = new BigDecimal(p); } }
@org.springframework.data.mongodb.core.mapping.Document("customers")
class Customer { @Id String id; @Indexed(unique = true) String email; int visits; Customer() {} Customer(String i, String e) { id = i; email = e; } }

interface OrderRepository extends MongoRepository<Order, String> {
    List<Order> findTop3ByStatusAndTotalGreaterThanOrderByTotalDescIdAsc(String status, BigDecimal t);
    long countByLinesItemIn(Collection<String> items);
    boolean existsByNoteLikeIgnoreCase(String s);
    Slice<Order> findByRestaurantBetween(int a, int b, Pageable p);
    long deleteByStatusAndPlacedBefore(String s, Instant t);
    @org.springframework.data.mongodb.repository.Query("{'lines': {$elemMatch: {'qty': {$gte: ?0}, 'item': ?1}}}") @org.springframework.data.mongodb.repository.Update("{'$inc': {'lines.$.qty': ?2}, '$set': {'extra.touched': true}}") long bump(int q, String item, int by);
    @org.springframework.data.mongodb.repository.Aggregation({"{$unwind: '$lines'}", "{$group: {_id: '$lines.item', n: {$sum: '$lines.qty'}}}", "{$sort: {n: -1, _id: 1}}", "{$limit: ?0}"}) AggregationResults<Document> best(int n);
}

public class Features {
    static Object ids(List<Order> l) { return l.stream().map(o -> o.id).toList(); }

    static void run(MongoClient client, String uri) {
        client.getDatabase("food_java").drop();
        var factory = new SimpleMongoClientDatabaseFactory(client, "food_java");
        var conv = MongoCustomConversions.create(c -> c.bigDecimal(MongoCustomConversions.BigDecimalRepresentation.DECIMAL128));
        var mc = new MongoMappingContext();
        mc.setAutoIndexCreation(true);
        mc.setSimpleTypeHolder(conv.getSimpleTypeHolder());
        var mapper = new MappingMongoConverter(new DefaultDbRefResolver(factory), mc);
        mapper.setCustomConversions(conv);
        mapper.setCodecRegistryProvider(factory);
        mapper.afterPropertiesSet();
        var t = new MongoTemplate(factory, mapper);
        Service.show("save with references", () -> {
            for (int i = 0; i < 20; i++) t.insert(new Customer("c" + i, "c" + i + "@x.in"));
            List<Order> os = new ArrayList<>();
            for (int i = 0; i < 150; i++) {
                Order o = new Order();
                o.id = String.format("o%03d", i); o.restaurant = i % 6; o.status = List.of("placed", "cooking", "sent", "done").get(i % 4); o.placed = Instant.parse("2026-02-01T00:00:00Z").plusSeconds(i * 3700L); o.day = LocalDate.of(2026, 2, 1).plusDays(i / 20);
                o.total = new BigDecimal(i * 37 % 1000).movePointLeft(1).setScale(2); o.points = BigInteger.valueOf(i).pow(5); o.lines.add(new Line("i" + i % 11, 1 + i % 4, "3.50")); if (i % 2 == 0) o.lines.add(new Line("i" + i % 7, 2, "1.25"));
                o.to = new GeoJsonPoint(77.5 + i % 15 / 100.0, 12.9 + i / 15 / 100.0); o.customer = t.findById("c" + i % 20, Customer.class); o.note = i % 5 == 0 ? "extra spicy, no onions" : i % 3 == 0 ? "ring the bell twice" : "leave at the door"; o.extra.put("tip", i % 3 == 0 ? null : i); o.trace = new UUID(i, i);
                os.add(o);
            }
            return t.insertAll(os).size();
        });
        Service.show("indexes made", () -> { List<Document> l = client.getDatabase("food_java").getCollection("orders").listIndexes().into(new ArrayList<>()); l.sort(Comparator.comparing(d -> d.getString("name"))); return l; });
        Service.show("optimistic lock", () -> { Order a = t.findById("o001", Order.class), b = t.findById("o001", Order.class); a.status = "sent"; t.save(a); b.status = "lost"; try { t.save(b); return "saved"; } catch (org.springframework.dao.OptimisticLockingFailureException e) { return a.version; } });
        Service.show("stored form", () -> client.getDatabase("food_java").getCollection("orders").find(new Document("_id", "o004")).first());
        Service.show("lazy reference", () -> t.findById("o007", Order.class).customer.email);
        Service.show("text", () -> t.find(TextQuery.queryText(TextCriteria.forDefaultLanguage().matching("spicy").notMatching("bell")).sortByScore().with(Sort.by("id")).limit(4), Order.class).stream().map(o -> o.id).toList());
        Service.show("near", () -> { var r = t.geoNear(NearQuery.near(new GeoJsonPoint(77.55, 12.93)).maxDistance(new Distance(2, Metrics.KILOMETERS)).query(query(where("status").is("sent"))).limit(5), Order.class); return r.getContent().stream().map(g -> g.getContent().id + String.format(" %.4f", g.getDistance().getValue())).toList(); });
        Service.show("upsert and find and replace", () -> List.of(t.upsert(query(where("email").is("new@x.in")), new Update().setOnInsert("_id", "cx").inc("visits", 2).currentTimestamp("seen"), Customer.class).getUpsertedId().toString(), t.findAndReplace(query(where("id").is("cx")), new Customer("cx", "newer@x.in"), FindAndReplaceOptions.options().returnNew()).email));
        Service.show("update operators", () -> { t.updateMulti(query(where("lines.qty").gt(3)), new Update().set("lines.$[l].qty", 9).filterArray(where("l.qty").gt(3)).inc("total", new BigDecimal("1.1")).bitwise("restaurant").or(8).push("extra.tags").atPosition(0).slice(3).sort(Sort.Direction.DESC).each("a", "c", "b"), Order.class); return client.getDatabase("food_java").getCollection("orders").find(new Document("_id", "o003")).first(); });
        Service.show("pipeline update", () -> t.update(Order.class).matching(where("status").is("placed")).apply(AggregationUpdate.update().set("extra.big").toValue(ComparisonOperators.valueOf("total").greaterThanValue(50)).unset("note")).all().getModifiedCount());
        Service.show("aggregation", () -> t.aggregate(newAggregation(Order.class, match(where("restaurant").lt(5)), unwind("lines", "pos"), project("day", "restaurant").and("lines.price").multiply("lines.qty").as("sum").and(DateOperators.dateOf("placed").withTimezone(DateOperators.Timezone.valueOf("Asia/Kolkata")).toString("%G-W%V %H")).as("hour"),
            group("restaurant").sum("sum").as("sum").addToSet("day").as("days").first("hour").as("hour").count().as("n"), project("sum", "n", "hour").and("days").size().as("days"), sort(Sort.by("_id"))), Document.class).getMappedResults());
        Service.show("facet, bucket, lookup", () -> t.aggregate(newAggregation(Order.class, facet(bucketAuto("total", 4).andOutputCount().as("n").andOutput("total").avg().as("mean")).as("auto").and(bucket("total").withBoundaries(0, 20, 50).withDefaultBucket("more").andOutputCount().as("n")).as("fixed").and(lookup("customers", "customer", "_id", "c"), unwind("c"), group("c.email").count().as("n"), sort(Sort.by("_id")), limit(3)).as("who")), Document.class).getMappedResults());
        Service.show("window", () -> t.aggregate(newAggregation(Order.class, SetWindowFieldsOperation.builder().partitionByField("restaurant").sortBy(Sort.by("placed")).output(AccumulatorOperators.Sum.sumOf("total")).within(SetWindowFieldsOperation.Windows.documents(-2, 0)).as("last3").build(), project("last3", "restaurant"), sort(Sort.by("_id")), limit(9)), Document.class).getMappedResults());
        var rep = new MongoRepositoryFactory(t).getRepository(OrderRepository.class);
        Service.show("repository", () -> List.of(ids(rep.findTop3ByStatusAndTotalGreaterThanOrderByTotalDescIdAsc("sent", new BigDecimal("10"))), rep.countByLinesItemIn(List.of("i1", "i2")), rep.existsByNoteLikeIgnoreCase("RING*"), rep.bump(2, "i5", 10), rep.best(4).getMappedResults()));
        Service.show("pages", () -> { var p = rep.findByRestaurantBetween(0, 4, PageRequest.of(2, 7, Sort.by("placed").descending())); var q = rep.findAll(PageRequest.of(1, 40, Sort.by("id"))); return List.of(ids(p.getContent()), p.hasNext(), q.getTotalElements(), q.getTotalPages()); });
        Service.show("query by example", () -> { Order e = new Order(); e.status = "done"; e.lines = null; e.extra = null; e.restaurant = 3; return ids(rep.findAll(Example.of(e, ExampleMatcher.matching().withIgnoreNullValues()), Sort.by("id"))); });
        Service.show("scroll by keyset", () -> { var w = t.scroll(new org.springframework.data.mongodb.core.query.Query().with(Sort.by("total", "id")).limit(5).with(ScrollPosition.keyset()), Order.class); var x = t.scroll(new org.springframework.data.mongodb.core.query.Query().with(Sort.by("total", "id")).limit(5).with(w.positionAt(4)), Order.class); return List.of(ids(w.getContent()), ids(x.getContent())); });
        Service.show("bulk", () -> { var b = t.bulkOps(BulkMode.UNORDERED, Order.class); b.updateMulti(query(where("status").is("done")), new Update().inc("restaurant", 1)); b.remove(query(where("restaurant").is(4))); b.upsert(query(where("id").is("up")), Update.update("status", "x")); var r = b.execute(); return List.of(r.getMatchedCount(), r.getModifiedCount(), r.getDeletedCount(), r.getUpserts().size()); });
        Service.show("transaction rolled back", () -> { t.setSessionSynchronization(SessionSynchronization.ALWAYS); var tt = new TransactionTemplate(new MongoTransactionManager(factory)); try { tt.execute(s -> { t.insert(new Customer("tx", "tx@x.in")); t.insert(new Customer("ty", "c1@x.in")); return 0; }); return "committed"; } catch (org.springframework.dao.DuplicateKeyException e) { return t.count(query(where("id").in("tx", "ty")), Customer.class); } });
        Service.show("transactions that clash", () -> { var tt = new TransactionTemplate(new MongoTransactionManager(factory)); var pool = Executors.newFixedThreadPool(8, r -> { Thread x = new Thread(r); x.setDaemon(true); return x; }); List<Future<Integer>> fs = new ArrayList<>(); for (int i = 0; i < 16; i++) fs.add(pool.submit(() -> { for (;;) try { return tt.execute(s -> { Customer c = t.findById("c3", Customer.class); c.visits++; t.save(c); return 1; }); } catch (org.springframework.dao.DataAccessException e) { if (!String.valueOf(e.getMessage()).contains("WriteConflict")) throw e; Thread.sleep(3); } })); for (var f : fs) f.get(); pool.shutdown(); return t.findById("c3", Customer.class).visits; });
        Service.show("deleted by", () -> rep.deleteByStatusAndPlacedBefore("cooking", Instant.parse("2026-02-04T00:00:00Z")));
        Service.show("streams", () -> { try (var s = t.stream(new org.springframework.data.mongodb.core.query.Query().with(Sort.by("id")).cursorBatchSize(9), Order.class)) { return s.mapToInt(o -> o.lines.size()).sum(); } });
        Service.show("change stream", () -> { var c = client.getDatabase("food_java").getCollection("customers"); try (var s = c.watch().fullDocument(FullDocument.UPDATE_LOOKUP).cursor()) { t.updateFirst(query(where("id").is("c5")), new Update().inc("visits", 1).set("email", "five@x.in"), Customer.class); t.remove(query(where("id").is("c6")), Customer.class); var a = s.next(); var b = s.next(); return List.of(a.getUpdateDescription().getUpdatedFields(), a.getFullDocument(), b.getOperationType().getValue(), b.getDocumentKey()); } });
        Service.show("validator from a class", () -> { t.createCollection(Line.class, CollectionOptions.empty().schema(MongoJsonSchemaCreator.create().createSchemaFor(Line.class)).strictValidation()); try { client.getDatabase("food_java").getCollection("line").insertOne(new Document("_id", 1).append("qty", "two")); return 0; } catch (MongoWriteException e) { return e.getError().getDetails(); } });
        for (String z : List.of("snappy", "zlib", "zstd")) Service.show("compression " + z, () -> { try (MongoClient k = MongoClients.create(uri + "&compressors=" + z + "&maxPoolSize=3&waitQueueTimeoutMS=20000")) { return java.util.stream.IntStream.range(0, 40).parallel().mapToObj(i -> k.getDatabase("food_java").getCollection("orders").countDocuments(new Document("restaurant", i % 6))).mapToLong(x -> x).sum(); } });
        Service.show("time out for the whole operation", () -> { try (MongoClient k = MongoClients.create(uri + "&timeoutMS=400")) { return k.getDatabase("food_java").getCollection("orders").find(Document.parse("{$where: 'var e = Date.now() + 50; while (Date.now() < e); return true'}")).into(new ArrayList<>()).size(); } });
    }
}
