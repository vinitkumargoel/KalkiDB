# The review service: MongoDB's Ruby driver and Mongoid. usage: bundle exec ruby service.rb feature|types-write|types-read|storm|bench <uri> ...
require "mongo"
require "json"
Mongo::Logger.logger.level = Logger::FATAL
LANG = "ruby"
def money(c) = BSON::Decimal128.new(format("%s%d.%02d", c < 0 ? "-" : "", c.abs / 100, c.abs % 100))
def code(e) = e.respond_to?(:code) && e.code ? e.code : e.is_a?(Mongo::Error::BulkWriteError) ? e.result["writeErrors"]&.first&.[]("code") : e.class.name
def show(name)
  r = begin; yield; rescue StandardError => e; warn(e.full_message) if ENV["TRACE"]; {error: code(e), labels: e.respond_to?(:labels) ? e.labels.sort : []} end
  puts "#{name}: #{JSON.generate({r: r}.as_extended_json)}"
end
def values
  {i32: 42, i64: 9007199254740993, dbl: 0.1, whole: 42.0, negzero: -0.0, nan: Float::NAN, inf: Float::INFINITY, dec: BSON::Decimal128.new("12.50"), decbig: BSON::Decimal128.new("9.999999999999999999999999999999999E+6144"), decnan: BSON::Decimal128.new("NaN"),
   date: Time.at(1709210096, 789, :millisecond).utc, olddate: Time.at(-62135596800).utc, oid: BSON::ObjectId.from_string("65a1b2c3d4e5f60718293a4b"), uuid: BSON::Binary.new(["00112233445566778899aabbccddeeff"].pack("H*"), :uuid), olduuid: BSON::Binary.new(["7766554433221100ffeeddccbbaa9988"].pack("H*"), :uuid_old), bin: BSON::Binary.new("\0\1\2\xff".b),
   str: "Crème brûlée 🍮\0x", re: BSON::Regexp::Raw.new("^spicy", "i"), ts: BSON::Timestamp.new(1700000000, 7), nil: nil, yes: true, arr: [1, [2, "x"], {a: nil}], obj: {b: 1, a: {z: 2}}, min: BSON::MinKey.new, max: BSON::MaxKey.new, js: BSON::Code.new("function() {}")}
end

def storm(uri, secs, workers, log)
  client = Mongo::Client.new(uri, max_pool_size: 20); db = client.use("food"); stop = Time.now + secs.to_f; out = File.open(log, "a"); out.sync = true
  Integer(workers).times.map { |w| Thread.new do
    n = 0
    while Time.now < stop
      n += 1; k = "#{LANG}-#{w}-#{n}"; cust = (w * 31 + n) % 200; rest = (w * 7 + n) % 20
      items = [[rest * 10 + n % 10, 1 + n % 3]]; other = rest * 10 + (n * 3 + 1) % 10
      items << [other, 1] if other != items[0][0]
      price = ->(i) { (i % 17 + 1) * 125 }; total = items.sum { |i, q| price[i] * q }
      begin
        r = nil
        client.start_session do |s|
          s.with_transaction do
            r = "ok"
            no = db[:restaurants].find_one_and_update({_id: rest}, {"$inc" => {seq: 1}}, session: s, return_document: :after)["seq"]
            if items.any? { |i, q| db[:stock].update_one({_id: i, qty: {"$gte" => q}}, {"$inc" => {qty: -q}}, session: s).matched_count == 0 }
              r = "sold"; s.abort_transaction; next
            end
            db[:orders].insert_one({_id: k, restaurant: rest, number: no, customer: cust, status: "placed", lang: LANG, placedAt: Time.now, lines: items.map { |i, q| {item: i, qty: q, price: money(price[i])} }, total: money(total), history: []}, session: s)
            db[:accounts].update_one({_id: "c#{cust}"}, {"$inc" => {balance: money(-total)}}, session: s)
            db[:accounts].update_one({_id: "r#{rest}"}, {"$inc" => {balance: money(total)}}, session: s)
          end
        end
        out.write("#{r} #{k}\n")
        if r == "ok"
          db[:orders].update_one({_id: k}, {"$set" => {status: "cooking"}, "$push" => {history: {s: "cooking", by: LANG}}}); out.write("cook #{k}\n")
        end
        d = db[:orders].find_one_and_update({status: "cooking"}, {"$set" => {status: "delivered", courier: k}}, sort: {placedAt: 1}, projection: {_id: 1})
        out.write("dlv #{d["_id"]} #{k}\n") if d
        if n % 5 == 0
          db[:pings].bulk_write((0..4).map { |i| {insert_one: {_id: "#{k}-#{i}", of: k}} }, ordered: false); out.write("ping #{k}\n")
        end
      rescue StandardError => e
        out.write("err #{k} #{code(e)} #{e.message[0, 150].tr("\n", " ")}\n"); sleep 0.1
      end
    end
  end }.each(&:join)
end

def order(k, i) = {_id: k, restaurant: i % 200, customer: i % 5000, status: "placed", placedAt: Time.at(1767225600 + i).utc, total: money(1000 + i % 5000), lines: [{item: i % 977, qty: 1 + i % 3, price: money(995)}, {item: i % 499, qty: 1, price: money(450)}], note: "n" * 100, history: []}
def bench(uri, workers, scale)
  workers = workers.to_i; run = ENV["RUN"] || "0"; client = Mongo::Client.new(uri, max_pool_size: workers + 2); db = client.use("bench"); base = Time.at(1767225600).utc
  ops = {
    "insert" => [4000, ->(i, t) { db[:orders].insert_one(order("b-#{LANG}-#{run}-#{t}-#{i}", i)) }],
    "find by id" => [8000, ->(i, t) { db[:orders].find(_id: "o#{i * 7919 % 200000}").first["total"] }],
    "recent orders" => [4000, ->(i, t) { db[:orders].find(customer: i * 31 % 5000).sort(placedAt: -1).limit(20).to_a }],
    "update" => [4000, ->(i, t) { db[:orders].update_one({_id: "o#{i * 104729 % 200000}"}, {"$set" => {status: %w[placed cooking sent done][i % 4]}, "$push" => {history: {s: i % 4, at: base}}}) }],
    "find and modify" => [4000, ->(i, t) { db[:counters].find_one_and_update({_id: i % 1000}, {"$inc" => {n: 1}}, return_document: :after) }],
    "transaction" => [1500, ->(i, t) { client.start_session { |s| s.with_transaction {
      db[:counters].update_one({_id: i * 3 % 1000}, {"$inc" => {n: 1}}, session: s)
      db[:orders].insert_one(order("t-#{LANG}-#{run}-#{t}-#{i}", i), session: s)
      db[:accounts].update_one({_id: "c#{i % 5000}"}, {"$inc" => {balance: money(100)}}, session: s)
      db[:accounts].update_one({_id: "r#{i % 1000}"}, {"$inc" => {balance: money(100)}}, session: s) } } }],
    "bulk insert 500" => [40, ->(i, t) { db[:imports].insert_many((0...500).map { |j| order("i-#{LANG}-#{run}-#{t}-#{i}-#{j}", j) }, ordered: false) }],
    "report" => [160, ->(i, t) { db[:orders].aggregate([{"$match" => {restaurant: i % 200}}, {"$group" => {_id: "$status", n: {"$sum" => 1}, total: {"$sum" => "$total"}}}, {"$sort" => {_id: 1}}]).to_a }],
  }
  now = -> { Process.clock_gettime(Process::CLOCK_MONOTONIC) }
  par = lambda do |total, f, tag|
    nxt = -1; lock = Mutex.new; t0 = now[]
    lat = workers.times.map { Thread.new { mine = []; while (i = lock.synchronize { nxt += 1 }) < total do t = now[]; f[i, tag]; mine << (now[] - t) * 1000 end; mine } }.flat_map(&:value)
    [now[] - t0, lat.sort]
  end
  ops.each do |op, (m, f)|
    n = [workers, (m * scale.to_f).to_i].max; par[[workers, n / 10].max, f, "w"]; secs, lat = par[n, f, "m"]
    puts JSON.generate(op: op, n: n, secs: secs, p50: lat[n / 2], p99: lat[[n - 1, n * 99 / 100].min]); $stdout.flush
  end
end

what, uri, *rest = ARGV
case what
when "feature" then require_relative "features"; features(uri)
when "storm" then storm(uri, *rest)
when "bench" then bench(uri, *rest)
else
  c = Mongo::Client.new(uri).use("food")[:types]
  if what == "types-write" then c.delete_one(_id: LANG); c.insert_one({_id: LANG}.merge(values))
  else
    values.each { |f, v| show("find #{f}") { c.find({f => {"$eq" => v}}).projection(_id: 1).sort(_id: 1).to_a } }
    show("sum") { c.aggregate([{"$sort" => {_id: 1}}, {"$project" => {n: {"$add" => %w[$i32 $i64]}, d: {"$add" => %w[$dec $dbl]}, t: {"$map" => {input: {"$objectToArray" => "$$ROOT"}, in: {"$type" => "$$this.v"}}}}}]).to_a }
  end
end
