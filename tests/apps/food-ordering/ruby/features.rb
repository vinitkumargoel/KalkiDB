# Reviews through Mongoid, and the driver's extras.
require "mongoid"
class Diner; include Mongoid::Document; include Mongoid::Timestamps; field :_id, type: String; field :name, type: String, localize: true; field :likes, type: Integer, default: 0; has_many :reviews, dependent: :destroy; has_and_belongs_to_many :cuisines; index({"name.en" => 1}, {collation: {locale: "en", strength: 1}}); end
class Cuisine; include Mongoid::Document; field :_id, type: String; has_and_belongs_to_many :diners; end
class Reply; include Mongoid::Document; field :by; field :text; embedded_in :review; end
class Photo; include Mongoid::Document; field :url; field :w, type: Integer; embedded_in :review; end
class Review
  include Mongoid::Document; include Mongoid::Attributes::Dynamic;
  field :_id, type: Integer; field :stars, type: Integer; field :text; field :at, type: DateTime; field :day, type: Date; field :spent, type: BigDecimal; field :tags, type: Array, default: []; field :mood, type: StringifiedSymbol; field :span, type: Range; field :meta, type: Hash, default: {}
  belongs_to :diner, optional: true, touch: true, counter_cache: true; embeds_many :replies, cascade_callbacks: true; embeds_one :photo; validates :stars, inclusion: 1..5
  scope :good, -> { where(:stars.gte => 4) }; index({stars: 1, at: -1}); index({text: "text"}, {weights: {text: 3}}); index({"replies.by" => 1}, {sparse: true})
end
class Critique < Review; field :paper; end

def features(uri)
  Mongoid.configure { |c| c.clients.default = {uri: uri.sub("/?", "/food_ruby?")}; c.belongs_to_required_by_default = false }
  Mongoid::Clients.default.database.drop
  raw = Mongoid::Clients.default
  Time.zone = "UTC"
  base = Time.utc(2026, 1, 1)
  show("mongoid insert") do
    Mongoid.create_indexes rescue nil
    [Diner, Review].each(&:create_indexes)
    I18n.available_locales = %i[en hi] ; I18n.default_locale = :en
    8.times { |i| d = Diner.new(_id: "d#{i}", name: "Dinér #{i}", created_at: base, updated_at: base); d.name_translations = {"en" => "Diner #{i}", "hi" => "भोजन #{i}"}; d.save! }
    %w[thai desi].each { |x| Cuisine.create!(_id: x) }
    90.times { |i| (i % 9 == 0 ? Critique : Review).create!(_id: i, stars: 1 + i % 5, text: ["great curry", "slow delivery and cold curry", "delivered hot"][i % 3], at: base + i * 7000, day: Date.new(2026, 1, 1) + i, spent: BigDecimal(i) / 8, tags: %w[a b c].first(i % 4), mood: :happy, span: (i..i + 2), meta: {"k" => i % 3}, diner: Diner.new(_id: "d#{i % 8}").tap { |d| d.new_record = false }, replies: (0...i % 3).map { |j| Reply.new(_id: j, by: "r#{j}", text: "t") }, photo: i.even? ? Photo.new(_id: i, url: "u#{i}", w: i) : nil) }
    [Review.count, Critique.count]
  end
  show("stored") { raw[:reviews].find(_id: {"$in" => [8, 9]}).sort(_id: 1).to_a }
  show("criteria") { [Review.good.any_of({tags: "c"}, {:spent.gt => 10}).not(mood: "sad").order_by(at: -1).limit(5).pluck(:_id, :spent, "replies.by"), Review.where(text: /hot$/i).elem_match(replies: {by: "r1"}).distinct(:stars), Review.where(:day.lt => Date.new(2026, 1, 9)).sum(:spent).to_s, Review.avg(:stars), Review.max(:stars), Review.good.aggregates(:spent).transform_values(&:to_s)] }
  show("text and tally") { [Review.text_search("curry -cold").asc(:_id).limit(3).map(&:id), Review.where(:stars.gt => 2).tally(:mood), Review.tally("replies.by").sort_by(&:to_s)] }
  show("eager loading") { Review.includes(:diner).asc(:_id).limit(9).map { |r| r.diner&.name } }
  show("atomic") { r = Review.find(11); r.inc(stars: 1); r.push(tags: %w[x y]); r.add_to_set(tags: "x"); r.pull(tags: "a"); r.bit(stars: {and: 3}); r.rename(text: :words); r.set("meta.deep" => {a: 1}); r.unset(:mood); raw[:reviews].find(_id: 11).first }
  show("nested changes") { r = Review.find(17); r.replies[0].text = "edited"; r.replies.build(_id: 9, by: "z"); r.photo = Photo.new(_id: 5, url: "n"); r.meta["k"] = [1, {b: 2}]; r.save!; r.replies.where(by: "r1").delete_all; r.replies.create!(_id: 10, by: "last"); raw[:reviews].find(_id: 17).projection(diner_id: 0).first }
  show("many to many") { d = Diner.find("d1"); d.cuisines << Cuisine.find("thai"); d.cuisines << Cuisine.find("desi"); d.cuisines.delete(Cuisine.find("thai")); [raw[:cuisines].find.sort(_id: 1).to_a, raw[:diners].find(_id: "d1").projection(updated_at: 0, reviews_count: 0).first] }
  show("bulk criteria") { [Review.where(stars: 5).update_all("$inc" => {likes: 1}) .then { 1 }, Review.where(stars: 5).add_to_set(tags: "five") && 1, Review.where(:_id.gte => 80).delete_all, Review.where(_id: 21).find_one_and_update({"$push" => {tags: {"$each" => %w[q p], "$sort" => 1}}}, return_document: :after)&.tags] }
  show("upsert, find or create") { Diner.new(_id: "new", likes: 3).upsert(replace: false, set_on_insert: {born: 1}) ; [Diner.find_or_create_by(_id: "new").likes, Diner.where(_id: "other").first_or_create!(likes: 2).likes, raw[:diners].find(_id: "new").projection(created_at: 0, updated_at: 0).first] }
  show("transaction") { begin; Review.transaction { Review.find(1).update!(stars: 5, text: "tx"); Diner.create!(_id: "d1") }; rescue StandardError => e; [code(e), Review.find(1).text] end }
  show("destroy with children") { [Diner.find("d2").destroy, Review.where(diner_id: "d2").count, Diner.find("d3").reviews.count, raw[:diners].find(_id: "d3").first["reviews_count"]] }
  show("collation") { Diner.where("name.en" => "DINER 5").collation(locale: "en", strength: 1).map(&:id) }
  show("map reduce") { Review.where(:stars.gt => 1).map_reduce("function() { emit(this.stars, 1); }", "function(k, v) { return Array.sum(v); }").out(inline: 1).map { |d| d.to_h }.sort_by { |d| d["_id"] } }
  show("driver: bulk") { r = raw[:b].bulk_write([{insert_one: {_id: 1}}, {update_one: {filter: {_id: 2}, update: {"$set" => {a: 1}}, upsert: true}}, {replace_one: {filter: {_id: 1}, replacement: {z: 1}}}, {update_many: {filter: {}, update: [{"$set" => {n: {"$add" => [1, {"$ifNull" => ["$a", 5]}]}}}]}}, {delete_one: {filter: {n: 2}}}]); [r.inserted_count, r.upserted_ids, r.modified_count, r.deleted_count, raw[:b].find.to_a] }
  show("driver: change stream") { s = raw[:b].watch([], full_document: "updateLookup", max_await_time_ms: 100).to_enum; s.try_next; raw[:b].update_one({_id: 1}, {"$set" => {"l" => [1, 2]}}); raw[:b].update_one({_id: 1}, [{"$set" => {l: {"$slice" => ["$l", 1]}}}]); 2.times.map { x = nil; x = s.try_next until x; [x["updateDescription"], x["fullDocument"]] } }
  show("driver: tailable") { raw[:cap, capped: true, size: 100_000].create; 5.times { |i| raw[:cap].insert_one(_id: i) }; e = raw[:cap].find({}, cursor_type: :tailable).each.lazy.first(5).map { |d| d["_id"] } }
  show("driver: GridFS") { f = raw.database.fs(fs_name: "pics", chunk_size: 333); id = f.upload_from_stream("p", StringIO.new("z" * 5000)); io = StringIO.new; f.download_to_stream(id, io); io.string.size }
  %w[snappy zlib zstd].each { |z| show("compression #{z}") { k = Mongo::Client.new(uri, compressors: [z], database: "food_ruby"); n = k[:reviews].count_documents(stars: 4); k.close; n } }
  show("driver: snapshot") { raw.start_session(snapshot: true) { |s| a = raw[:reviews].count_documents({}, session: s); raw[:reviews].insert_one(_id: 9999); [a, raw[:reviews].aggregate([{"$count" => "n"}], session: s).first] } }
end
