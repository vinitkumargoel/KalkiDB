# The checks with MongoDB's Ruby driver. usage: ruby ruby.rb <uri>
require "mongo"
Mongo::Logger.logger.level = Logger::FATAL
client = Mongo::Client.new(ARGV[0], database: "drv_ruby")
def check(name)
  r = begin
    yield
  rescue Mongo::Error => e
    "error #{e.respond_to?(:code) ? e.code : nil} #{e.class}"
  end
  puts "#{name}: #{r.inspect}"
  $stdout.flush
end
client.database.drop
c = client[:c]
check("insert") { c.insert_many((0...500).map { |i| { _id: i, a: i % 10 } }).inserted_count }
check("cursor") { c.find({ a: { "$gt" => 5 } }, batch_size: 11).sort(_id: 1).map { |d| d["_id"] }.sum }
check("update") { r = c.update_many({ a: 1 }, { "$inc" => { n: 1 } }); [r.matched_count, r.modified_count] }
check("duplicate") { c.insert_one(_id: 1) }
check("bulk") { r = c.bulk_write([{ insert_one: { _id: 900 } }, { update_one: { filter: { _id: 900 }, update: { "$set" => { a: 1 } } } }, { delete_one: { filter: { _id: 900 } } }]); [r.inserted_count, r.modified_count, r.deleted_count] }
check("find and modify") { c.find_one_and_update({ _id: 3 }, { "$set" => { z: 1 } }, return_document: :after).to_h }
check("aggregate") { c.aggregate([{ "$group" => { _id: "$a", n: { "$sum" => 1 } } }, { "$sort" => { _id: 1 } }]).map(&:to_h) }
check("indexes") { c.indexes.create_one({ a: 1 }, name: "a1"); c.indexes.map { |i| i["name"] }.sort }
check("types") { c.insert_one(_id: "t", d: BSON::Decimal128.new("1.10"), t: Time.at(0).utc, b: BSON::Binary.new("hi"), r: /a/i); c.find(_id: "t").first.to_h.transform_values { |v| v.to_s.sub(/:0x\h+/, "") } }
bank = client[:bank]
check("transaction") do
  bank.insert_many([{ _id: "a", n: 100 }, { _id: "b", n: 0 }])
  client.start_session { |s| s.with_transaction { bank.update_one({ _id: "a" }, { "$inc" => { n: -10 } }, session: s); bank.update_one({ _id: "b" }, { "$inc" => { n: 10 } }, session: s) } }
  bank.find.sort(_id: 1).map(&:to_h)
end
check("aborted transaction") { s = client.start_session; s.start_transaction; bank.insert_one({ _id: "c" }, session: s); s.abort_transaction; bank.count_documents }
check("transactions that conflict") do
  (1..8).map { Thread.new { client.start_session { |s| s.with_transaction { n = bank.find({ _id: "a" }, session: s).first["n"]; bank.update_one({ _id: "a" }, { "$set" => { n: n + 1 } }, session: s) } } } }.each(&:join)
  bank.find(_id: "a").first["n"]
end
check("change stream") do
  w = client[:w]
  w.insert_one(_id: 0)
  s = w.watch([], max_await_time_ms: 500)
  e = s.to_enum
  e.try_next
  w.insert_many([{ _id: 1 }, { _id: 2 }, { _id: 3 }])
  first = nil
  first = e.try_next until first
  token = first["_id"]
  s.close
  out = [first["documentKey"]["_id"]]
  t = w.watch([], resume_after: token, max_await_time_ms: 500)
  e = t.to_enum
  while out.size < 3
    x = e.try_next
    out << x["documentKey"]["_id"] if x
  end
  t.close
  out
end
check("GridFS") { fs = client.database.fs; id = fs.upload_from_stream("f", StringIO.new("q" * 600_000)); io = StringIO.new; fs.download_to_stream(id, io); io.string.size }
client.close
