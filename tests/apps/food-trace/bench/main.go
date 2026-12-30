// bench <uri> <name> <out.jsonl> [seconds for each operation] [repeats] [only this operation]: the application's main operations, one kind after another.
// It fills an empty server first, the same data for each. ops/s, median and 99th percentile are over all clients of one repeat.
package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"math/rand"
	"os"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"
	"go.mongodb.org/mongo-driver/v2/mongo/options"
	"go.mongodb.org/mongo-driver/v2/mongo/readconcern"
	"go.mongodb.org/mongo-driver/v2/mongo/writeconcern"
)

const (
	LOTS, FAMILY, SITES, CERTS = 100000, 500, 200, 5000
	SCANS, READINGS            = 400000, 600000
)

type D = bson.D
type A = bson.A
type M = map[string]any

var (
	ctx = context.Background()
	db  *mongo.Database
	t0  = time.Date(2026, 3, 1, 5, 0, 0, 0, time.UTC)
	seq atomic.Int64
)

func must[T any](x T, err error) T {
	if err != nil {
		panic(err)
	}
	return x
}
func ok(err error) {
	if err != nil {
		panic(err)
	}
}
func dec(s string) bson.Decimal128 { return must(bson.ParseDecimal128(s)) }
func lot(i int) string             { return fmt.Sprintf("L%07d", i) }
func site(i int) string            { return fmt.Sprintf("S%03d", i) }

// Where a lot's food came from: lots of the generation before, in the same family. One in a hundred also has rework from a later one: a cycle.
func sources(i int, r *rand.Rand) []int {
	base, k := i/FAMILY*FAMILY, i%FAMILY
	gen := k * 8 / FAMILY
	var s []int
	if gen > 0 {
		lo, w := base+(gen-1)*FAMILY/8, FAMILY/8
		for range 1 + r.Intn(3) {
			s = append(s, lo+r.Intn(w))
		}
	}
	if r.Intn(100) == 0 {
		s = append(s, base+k+r.Intn(FAMILY-k))
	}
	return s
}
func doc(i int, id string, src []int, r *rand.Rand) D {
	from := A{}
	for _, s := range src {
		from = append(from, D{{"lot", lot(s)}, {"qty", dec("2.5")}})
	}
	at := t0.Add(time.Duration(i) * time.Minute)
	return D{{"_id", id}, {"product", []string{"flour", "milk", "cheese", "pizza", "soup"}[i%5]}, {"site", site(i % SITES)}, {"qty", dec("1000000.00")}, {"status", []string{"open", "open", "open", "shipped", "used"}[r.Intn(5)]}, {"made", at}, {"best", at.Add(time.Duration(r.Intn(90000)) * time.Minute)},
		{"tags", A{"gluten", []string{"milk", "nuts", "soy"}[r.Intn(3)]}}, {"v", 0}, {"attrs", D{{"grade", r.Intn(5)}, {"origin", "farm " + strconv.Itoa(r.Intn(100))}}}, {"from", from}, {"note", "Lot packed by hand and checked at the gate before it left the hall."}}
}
func fill() {
	r := rand.New(rand.NewSource(1))
	ok(db.Drop(ctx))
	ok(db.CreateCollection(ctx, "readings", options.CreateCollection().SetTimeSeriesOptions(options.TimeSeries().SetTimeField("at").SetMetaField("m").SetGranularity("minutes"))))
	ix := func(c string, keys ...D) {
		for _, k := range keys {
			must(db.Collection(c).Indexes().CreateOne(ctx, mongo.IndexModel{Keys: k}))
		}
	}
	uniq := func(c string, k D) {
		must(db.Collection(c).Indexes().CreateOne(ctx, mongo.IndexModel{Keys: k, Options: options.Index().SetUnique(true)}))
	}
	ix("lots", D{{"from.lot", 1}}, D{{"site", 1}, {"status", 1}, {"best", 1}}, D{{"tags", 1}})
	ix("links", D{{"f", 1}, {"t", 1}}, D{{"t", 1}, {"f", 1}})
	uniq("ledger", D{{"site", 1}, {"seq", 1}})
	ix("ledger", D{{"body.lots", 1}})
	uniq("scans", D{{"dev", 1}, {"n", 1}})
	ix("scans", D{{"lot", 1}, {"at", -1}})
	ix("certs", D{{"site", 1}, {"until", -1}})
	must(db.Collection("certs").Indexes().CreateOne(ctx, mongo.IndexModel{Keys: D{{"gone", 1}}, Options: options.Index().SetExpireAfterSeconds(0)}))
	batch := map[string][]any{}
	put := func(c string, d any, force bool) {
		if d != nil {
			batch[c] = append(batch[c], d)
		}
		if len(batch[c]) >= 2000 || force && len(batch[c]) > 0 {
			must(db.Collection(c).InsertMany(ctx, batch[c], options.InsertMany().SetOrdered(false)))
			batch[c] = nil
		}
	}
	heads := make([]string, SITES)
	for i := range heads {
		heads[i] = zero
		put("sites", D{{"_id", site(i)}, {"kind", []string{"farm", "mill", "plant", "shop"}[i%4]}, {"zone", "Europe/Berlin"}}, false)
	}
	for i := range LOTS {
		src := sources(i, r)
		put("lots", doc(i, lot(i), src, r), false)
		for n, s := range src {
			put("links", D{{"_id", D{{"f", lot(s)}, {"t", lot(i)}, {"n", n}}}, {"f", lot(s)}, {"t", lot(i)}, {"qty", dec("2.5")}, {"at", t0.Add(time.Duration(i) * time.Minute)}}, false)
		}
		k := i % SITES
		e, h := event(k, i/SITES, heads[k], lot(i), r)
		heads[k] = h
		put("ledger", e, false)
	}
	for k := range heads {
		put("heads", D{{"_id", site(k)}, {"seq", LOTS / SITES}, {"hash", heads[k]}}, false)
	}
	for i := range SCANS {
		put("scans", scan(i%500, i/500, r), false)
	}
	for i := range READINGS {
		put("readings", reading(i, r), false)
	}
	for i := range CERTS {
		u := t0.Add(time.Duration(r.Intn(200000)-50000) * time.Minute)
		put("certs", D{{"_id", i}, {"site", site(r.Intn(SITES))}, {"kind", "organic"}, {"from", u.Add(-90000 * time.Minute)}, {"until", u}, {"gone", time.Date(2090, 1, 1, 0, 0, 0, 0, time.UTC)}}, false)
	}
	for c := range batch {
		put(c, nil, true)
	}
}

const zero = "0000000000000000000000000000000000000000000000000000000000000000"

func event(k, n int, prev, l string, r *rand.Rand) (D, string) {
	body := D{{"kind", "receive"}, {"lots", A{l, lot(r.Intn(LOTS))}}, {"at", t0.Add(time.Duration(n) * time.Hour)}, {"by", "gate " + strconv.Itoa(r.Intn(9))}, {"weight", dec("12.50")}, {"temp", r.Float64() * 8}}
	h := sha256.Sum256(append([]byte(prev), must(bson.Marshal(body))...))
	x := hex.EncodeToString(h[:])
	return D{{"_id", D{{"site", site(k)}, {"seq", n}}}, {"site", site(k)}, {"seq", n}, {"prev", prev}, {"hash", x}, {"body", body}}, x
}
func scan(dev, n int, r *rand.Rand) D {
	return D{{"dev", fmt.Sprintf("D%04d", dev)}, {"n", n}, {"lot", lot(r.Intn(LOTS))}, {"at", t0.Add(time.Duration(r.Intn(100000)) * time.Minute)}, {"what", "in"}, {"t", float64(r.Intn(120)) / 10}}
}
func reading(i int, r *rand.Rand) D {
	return D{{"at", t0.Add(time.Duration(i/2000*7) * time.Minute)}, {"m", D{{"lot", lot(i % 2000)}, {"dev", fmt.Sprintf("D%04d", i%500)}}}, {"t", float64(20+r.Intn(50)) / 10}}
}
func all(c string, p A) {
	cu := must(db.Collection(c).Aggregate(ctx, p))
	var x []bson.Raw
	ok(cu.All(ctx, &x))
}
func recall(end, out, to string, r *rand.Rand) {
	i := r.Intn(LOTS)
	all("lots", A{D{{"$match", D{{"_id", lot(i)}}}}, D{{"$graphLookup", D{{"from", "links"}, {"startWith", "$_id"}, {"connectFromField", out}, {"connectToField", to}, {"as", "reach"}, {"depthField", "d"}}}}, D{{"$unwind", "$reach"}},
		D{{"$group", D{{"_id", "$reach." + end}, {"d", D{{"$min", "$reach.d"}}}, {"qty", D{{"$sum", "$reach.qty"}}}}}}, D{{"$lookup", D{{"from", "lots"}, {"localField", "_id"}, {"foreignField", "_id"}, {"as", "lot"}}}}, D{{"$unwind", "$lot"}}, D{{"$project", D{{"d", 1}, {"qty", 1}, {"site", "$lot.site"}, {"status", "$lot.status"}}}}, D{{"$sort", D{{"d", 1}, {"_id", 1}}}}})
}
func txn(f func(c context.Context) (any, error)) {
	s := must(db.Client().StartSession())
	defer s.EndSession(ctx)
	must(s.WithTransaction(ctx, f, options.Transaction().SetReadConcern(readconcern.Snapshot())))
}
func appendEvent(c context.Context, r *rand.Rand, l string) error {
	k := r.Intn(SITES)
	var h struct {
		Seq  int
		Hash string
	}
	heads := db.Collection("heads")
	if err := heads.FindOne(c, D{{"_id", site(k)}}).Decode(&h); err != nil {
		return err
	}
	e, x := event(k, h.Seq, h.Hash, l, r)
	if _, err := heads.UpdateOne(c, D{{"_id", site(k)}, {"seq", h.Seq}}, D{{"$set", D{{"seq", h.Seq + 1}, {"hash", x}}}}); err != nil {
		return err
	}
	_, err := db.Collection("ledger").InsertOne(c, e)
	return err
}
func take(c context.Context, l string) error {
	return db.Collection("lots").FindOneAndUpdate(c, D{{"_id", l}, {"qty", D{{"$gte", dec("0.01")}}}}, A{D{{"$set", D{{"qty", D{{"$subtract", A{"$qty", dec("0.01")}}}}, {"v", D{{"$add", A{"$v", 1}}}}}}}, D{{"$set", D{{"status", D{{"$cond", A{D{{"$eq", A{"$qty", 0}}}, "used", "$status"}}}}}}}}, options.FindOneAndUpdate().SetProjection(D{{"qty", 1}})).Err()
}

type op struct {
	name    string
	clients int
	f       func(r *rand.Rand)
	beside  func(r *rand.Rand) // runs 20 times a second meanwhile, and is not measured
}

func warm(r *rand.Rand) {
	var d []any
	n := int(seq.Add(1))
	for i := range 200 {
		d = append(d, reading(READINGS+n%1e5*200+i, r))
	}
	must(db.Collection("readings").InsertMany(ctx, d, options.InsertMany().SetOrdered(false)))
}
func oneLot(r *rand.Rand) {
	all("readings", A{D{{"$match", D{{"m.lot", lot(r.Intn(2000))}, {"at", D{{"$lt", t0.Add(2100 * time.Minute)}}}}}}, D{{"$setWindowFields", D{{"sortBy", D{{"at", 1}}}, {"output", D{{"prev", D{{"$shift", D{{"output", "$at"}, {"by", -1}}}}}, {"avg", D{{"$avg", "$t"}, {"window", D{{"range", A{-30, 0}}, {"unit", "minute"}}}}}}}}}}, D{{"$match", D{{"avg", D{{"$gt", 4.5}}}}}}, D{{"$group", D{{"_id", nil}, {"min", D{{"$sum", D{{"$dateDiff", D{{"startDate", "$prev"}, {"endDate", "$at"}, {"unit", "minute"}}}}}}}}}}})
}

var ops = []op{
	{"read one lot by id", 16, func(r *rand.Rand) { ok(db.Collection("lots").FindOne(ctx, D{{"_id", lot(r.Intn(LOTS))}}).Err()) }, nil},
	{"next lots to sell (by site, first expired first out, 10)", 16, func(r *rand.Rand) {
		var x []bson.Raw
		ok(must(db.Collection("lots").Find(ctx, D{{"site", site(r.Intn(SITES))}, {"status", "open"}, {"best", D{{"$gt", t0.Add(40000 * time.Minute)}}}}, options.Find().SetSort(D{{"best", 1}}).SetLimit(10))).All(ctx, &x))
	}, nil},
	{"events of one lot, across all chains", 16, func(r *rand.Rand) {
		var x []bson.Raw
		ok(must(db.Collection("ledger").Find(ctx, D{{"body.lots", lot(r.Intn(LOTS))}}, options.Find().SetSort(D{{"site", 1}, {"seq", 1}}))).All(ctx, &x))
	}, nil},
	{"recall forwards, all lots reached ($graphLookup, $lookup)", 8, func(r *rand.Rand) { recall("t", "t", "f", r) }, nil},
	{"recall backwards, all sources ($graphLookup, $lookup)", 8, func(r *rand.Rand) { recall("f", "f", "t", r) }, nil},
	{"insert one lot", 16, func(r *rand.Rand) {
		i := int(seq.Add(1))
		must(db.Collection("lots").InsertOne(ctx, doc(i%1e6, fmt.Sprintf("N%09d", i), []int{r.Intn(LOTS)}, r)))
	}, nil},
	{"take some of a lot (findAndModify, pipeline)", 16, func(r *rand.Rand) { ok(take(ctx, lot(r.Intn(LOTS)))) }, nil},
	{"mix two lots (transaction over 5 collections)", 16, func(r *rand.Rand) {
		id := fmt.Sprintf("X%09d", seq.Add(1))
		txn(func(c context.Context) (any, error) {
			a, b := r.Intn(LOTS), r.Intn(LOTS)
			for _, l := range []int{min(a, b), max(a, b)} {
				if err := take(c, lot(l)); err != nil {
					return nil, err
				}
			}
			if _, err := db.Collection("lots").InsertOne(c, doc(a, id, []int{a, b}, r)); err != nil {
				return nil, err
			}
			if _, err := db.Collection("links").InsertMany(c, A{D{{"f", lot(a)}, {"t", id}, {"qty", dec("0.01")}}, D{{"f", lot(b)}, {"t", id}, {"qty", dec("0.01")}}}); err != nil {
				return nil, err
			}
			return nil, appendEvent(c, r, id)
		})
	}, nil},
	{"upload of 50 scans, half of them sent before", 8, func(r *rand.Rand) {
		n := int(seq.Add(1))
		dev := r.Intn(500)
		var d []any
		for i := range 50 {
			if i%2 == 0 {
				d = append(d, scan(dev, r.Intn(SCANS/500), r))
			} else {
				d = append(d, scan(1000+n%1000, 1000+n*50+i, r))
			}
		}
		r.Shuffle(len(d), func(i, j int) { d[i], d[j] = d[j], d[i] })
		_, err := db.Collection("scans").InsertMany(ctx, d, options.InsertMany().SetOrdered(false))
		if e, is := err.(mongo.BulkWriteException); !is || e.WriteConcernError != nil {
			panic(fmt.Sprint("duplicates were taken: ", err))
		}
	}, nil},
	{"last place of 20 lots (one bulkWrite, pipeline updates)", 8, func(r *rand.Rand) {
		var w []mongo.ClientBulkWrite
		for range 20 {
			at := t0.Add(time.Duration(r.Intn(1e6)) * time.Minute)
			w = append(w, mongo.ClientBulkWrite{Database: db.Name(), Collection: "lots", Model: mongo.NewClientUpdateOneModel().SetFilter(D{{"_id", lot(r.Intn(LOTS))}}).SetUpdate(A{D{{"$set", D{{"seen", D{{"$cond", A{D{{"$gt", A{D{{"$ifNull", A{"$seen.at", t0}}}, at}}}, "$seen", D{{"at", at}, {"dev", "D1"}}}}}}}}}})})
		}
		must(db.Client().BulkWrite(ctx, w, options.ClientBulkWrite().SetOrdered(false)))
	}, nil},
	{"insert 200 temperatures (time series)", 8, warm, nil},
	{"check one site's chain of 500 events ($setWindowFields)", 4, func(r *rand.Rand) {
		all("ledger", A{D{{"$match", D{{"site", site(r.Intn(SITES))}, {"seq", D{{"$lt", 500}}}}}}, D{{"$setWindowFields", D{{"partitionBy", "$site"}, {"sortBy", D{{"seq", 1}}}, {"output", D{{"before", D{{"$shift", D{{"output", "$hash"}, {"by", -1}, {"default", zero}}}}}}}}}}, D{{"$match", D{{"$expr", D{{"$ne", A{"$before", "$prev"}}}}}}}})
	}, nil},
	{"fetch and hash one site's chain of 500 events", 4, func(r *rand.Rand) {
		var x []bson.Raw
		ok(must(db.Collection("ledger").Find(ctx, D{{"site", site(r.Intn(SITES))}, {"seq", D{{"$lt", 500}}}}, options.Find().SetSort(D{{"seq", 1}}))).All(ctx, &x))
		prev := zero
		for _, d := range x {
			h := sha256.Sum256(append([]byte(prev), d.Lookup("body").Value...))
			if prev = hex.EncodeToString(h[:]); prev != d.Lookup("hash").StringValue() {
				panic("a chain is broken")
			}
		}
	}, nil},
	{"temperatures of one lot, minutes too warm", 4, oneLot, nil},
	{"the same while 4,000 new temperatures arrive each second", 4, oneLot, warm},
	{"report: temperatures of all lots, minutes too warm", 1, func(r *rand.Rand) {
		all("readings", A{D{{"$match", D{{"at", D{{"$lt", t0.Add(2100 * time.Minute)}}}}}}, D{{"$setWindowFields", D{{"partitionBy", "$m.lot"}, {"sortBy", D{{"at", 1}}}, {"output", D{{"avg", D{{"$avg", "$t"}, {"window", D{{"range", A{-30, 0}}, {"unit", "minute"}}}}}}}}}}, D{{"$match", D{{"avg", D{{"$gt", 4.5}}}}}}, D{{"$group", D{{"_id", "$m.lot"}, {"n", D{{"$sum", 1}}}, {"max", D{{"$max", "$t"}}}}}}, D{{"$sort", D{{"n", -1}, {"_id", 1}}}}, D{{"$limit", 50}}})
	}, nil},
	{"report: mass balance of all lots ($group, $lookup)", 1, func(r *rand.Rand) {
		all("links", A{D{{"$match", D{{"at", D{{"$exists", true}}}}}}, D{{"$group", D{{"_id", "$f"}, {"out", D{{"$sum", "$qty"}}}, {"n", D{{"$sum", 1}}}}}}, D{{"$lookup", D{{"from", "lots"}, {"localField", "_id"}, {"foreignField", "_id"}, {"as", "l"}}}}, D{{"$set", D{{"made", D{{"$sum", A{"$out", D{{"$first", "$l.qty"}}}}}}, {"l", "$$REMOVE"}}}}, D{{"$group", D{{"_id", nil}, {"n", D{{"$sum", 1}}}, {"max", D{{"$max", "$made"}}}}}}})
	}, nil},
	{"report: sites without valid papers, and their stock", 1, func(r *rand.Rand) {
		at := t0.Add(60000 * time.Minute)
		all("sites", A{D{{"$lookup", D{{"from", "certs"}, {"let", D{{"s", "$_id"}}}, {"pipeline", A{D{{"$match", D{{"$expr", D{{"$and", A{D{{"$eq", A{"$site", "$$s"}}}, D{{"$gte", A{"$until", at}}}, D{{"$lte", A{"$from", at}}}}}}}}}}, D{{"$limit", 2}}}}, {"as", "c"}}}}, D{{"$lookup", D{{"from", "lots"}, {"localField", "_id"}, {"foreignField", "site"}, {"pipeline", A{D{{"$match", D{{"status", "open"}}}}, D{{"$count", "n"}}}}, {"as", "stock"}}}}, D{{"$project", D{{"valid", D{{"$size", "$c"}}}, {"stock", 1}}}}})
	}, nil},
	{"report: movements by day and kind of site, saved ($lookup, $merge)", 1, func(r *rand.Rand) {
		all("links", A{D{{"$match", D{{"at", D{{"$gte", t0}, {"$lt", t0.Add(20000 * time.Minute)}}}}}}, D{{"$lookup", D{{"from", "lots"}, {"localField", "t"}, {"foreignField", "_id"}, {"as", "l"}}}}, D{{"$unwind", "$l"}}, D{{"$lookup", D{{"from", "sites"}, {"localField", "l.site"}, {"foreignField", "_id"}, {"as", "s"}}}}, D{{"$unwind", "$s"}},
			D{{"$group", D{{"_id", D{{"day", D{{"$dateToString", D{{"date", "$at"}, {"format", "%G-W%V-%u"}, {"timezone", "$s.zone"}}}}}, {"kind", "$s.kind"}}}, {"qty", D{{"$sum", "$qty"}}}, {"n", D{{"$sum", 1}}}}}}, D{{"$merge", D{{"into", "days"}, {"whenMatched", "replace"}}}}})
	}, nil},
	{"report: overview of stock and tags ($facet)", 1, func(r *rand.Rand) {
		all("lots", A{D{{"$facet", D{{"status", A{D{{"$sortByCount", "$status"}}}}, {"tags", A{D{{"$unwind", "$tags"}}, D{{"$group", D{{"_id", "$tags"}, {"n", D{{"$sum", 1}}}, {"q", D{{"$avg", "$qty"}}}}}}}}}}}})
	}, nil},
}

func writes(name string) bool {
	for _, w := range []string{"insert", "take", "mix", "upload", "last place", "the same while"} {
		if strings.HasPrefix(name, w) {
			return true
		}
	}
	return false
}

func measure(o op, secs float64, n int64) M {
	times := make([][]float64, o.clients)
	var wg sync.WaitGroup
	begin := time.Now()
	end := begin.Add(time.Duration(secs * 1e9))
	if o.beside != nil {
		wg.Add(1)
		go func() {
			defer wg.Done()
			r := rand.New(rand.NewSource(n))
			for t := time.NewTicker(50 * time.Millisecond); time.Now().Before(end); <-t.C {
				o.beside(r)
			}
		}()
	}
	for k := range o.clients {
		wg.Add(1)
		go func() {
			defer wg.Done()
			r := rand.New(rand.NewSource(n*1000 + int64(k)))
			for i := 0; time.Now().Before(end) || i < 3; i++ {
				t := time.Now()
				o.f(r)
				times[k] = append(times[k], float64(time.Since(t).Microseconds())/1000)
			}
		}()
	}
	wg.Wait()
	took := time.Since(begin).Seconds()
	var x []float64
	for _, t := range times {
		x = append(x, t...)
	}
	sort.Float64s(x)
	return M{"op": o.name, "clients": o.clients, "n": len(x), "ops": float64(len(x)) / took, "p50": x[len(x)/2], "p99": x[min(len(x)-1, len(x)*99/100)]}
}
func main() {
	c := must(mongo.Connect(options.Client().ApplyURI(os.Args[1]).SetDirect(true).SetMaxPoolSize(64).SetWriteConcern(&writeconcern.WriteConcern{W: "majority", Journal: &[]bool{true}[0]})))
	db = c.Database("foodbench")
	out := must(os.OpenFile(os.Args[3], os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644))
	arg := func(i int, d float64) float64 {
		if len(os.Args) > i {
			return must(strconv.ParseFloat(os.Args[i], 64))
		}
		return d
	}
	note := func(m M) {
		m["db"] = os.Args[2]
		fmt.Fprintln(out, string(must(json.Marshal(m))))
		fmt.Printf("%-70v %10.1f/s %9.2f ms %9.2f ms\n", m["op"], m["ops"], m["p50"], m["p99"])
	}
	if os.Getenv("KEEP") == "" {
		b := time.Now()
		fill()
		s := time.Since(b).Seconds()
		note(M{"op": "fill: documents loaded, in batches of 2,000 by one client", "clients": 1, "n": 1, "ops": float64(LOTS*2+SCANS+READINGS+CERTS+SITES*2) / s, "p50": 0.0, "p99": 0.0, "repeat": 0})
		time.Sleep(3 * time.Second)
	}
	seq.Store(time.Now().Unix() % 1e7 * 1e5) // new keys in each run
	// All repeats of the reads come first: the faster server has more documents after the writes.
	reps := int(arg(5, 3))
	for turn := range 2 * reps {
		rep := turn % reps
		for i, o := range ops {
			if writes(o.name) != (turn >= reps) || len(os.Args) > 6 && os.Args[6] != o.name {
				continue
			}
			measure(op{o.name, o.clients, o.f, nil}, 0.3, int64(500+i)) // warm up
			m := measure(o, arg(4, 3), int64(rep*100+i))
			m["repeat"] = rep
			note(m)
		}
	}
}
