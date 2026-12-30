// The courier service, with the Go driver. usage: food feature|types-write|types-read|storm|bench <uri> ...
package main

import (
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"math"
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
)

const lang = "go"

var ctx = context.Background()

func must[T any](v T, err error) T {
	if err != nil {
		panic(err)
	}
	return v
}

func dec(s string) bson.Decimal128 { return must(bson.ParseDecimal128(s)) }
func money(c int) bson.Decimal128 {
	sign := ""
	if c < 0 {
		sign, c = "-", -c
	}
	return dec(fmt.Sprintf("%s%d.%02d", sign, c/100, c%100))
}

func code(err error) (any, []string) {
	var labels []string
	var le mongo.LabeledError
	if errors.As(err, &le) {
		for _, l := range []string{"TransientTransactionError", "UnknownTransactionCommitResult", "RetryableWriteError", "NonResumableChangeStreamError"} {
			if le.HasErrorLabel(l) {
				labels = append(labels, l)
			}
		}
	}
	var se mongo.ServerError
	if errors.As(err, &se) {
		if c := se.ErrorCodes(); len(c) > 0 {
			return c[0], labels
		}
	}
	return "other", labels
}

func show(name string, f func() (any, error)) {
	r, err := f()
	if err != nil {
		c, l := code(err)
		r = bson.D{{"error", c}, {"labels", l}}
	}
	b, err := bson.MarshalExtJSON(bson.D{{"r", r}}, true, false)
	if err != nil {
		b = []byte(err.Error())
	}
	fmt.Printf("%s: %s\n", name, b)
}

func values() bson.D {
	return bson.D{
		{"i32", int32(42)}, {"i64", int64(9007199254740993)}, {"dbl", 0.1}, {"whole", 42.0}, {"negzero", math.Copysign(0, -1)}, {"nan", math.NaN()}, {"inf", math.Inf(1)},
		{"dec", dec("12.50")}, {"decbig", dec("9.999999999999999999999999999999999E+6144")}, {"decnan", dec("NaN")},
		{"date", time.UnixMilli(1709210096789)}, {"olddate", bson.DateTime(-62135596800000)}, {"oid", must(bson.ObjectIDFromHex("65a1b2c3d4e5f60718293a4b"))},
		{"uuid", bson.Binary{Subtype: 4, Data: must(hex.DecodeString("00112233445566778899aabbccddeeff"))}}, {"olduuid", bson.Binary{Subtype: 3, Data: must(hex.DecodeString("7766554433221100ffeeddccbbaa9988"))}}, {"bin", []byte{0, 1, 2, 255}},
		{"str", "Crème brûlée 🍮\x00x"}, {"re", bson.Regex{Pattern: "^spicy", Options: "i"}}, {"ts", bson.Timestamp{T: 1700000000, I: 7}}, {"nil", nil}, {"yes", true},
		{"arr", bson.A{int32(1), bson.A{int32(2), "x"}, bson.D{{"a", nil}}}}, {"obj", bson.D{{"b", int32(1)}, {"a", bson.D{{"z", int32(2)}}}}}, {"min", bson.MinKey{}}, {"max", bson.MaxKey{}}, {"js", bson.JavaScript("function() {}")},
	}
}

func all(cur *mongo.Cursor, err error) (any, error) {
	if err != nil {
		return nil, err
	}
	out := []bson.D{}
	err = cur.All(ctx, &out)
	return out, err
}

type line struct {
	Item  int             `bson:"item"`
	Qty   int             `bson:"qty"`
	Price bson.Decimal128 `bson:"price"`
}
type order struct {
	ID         string          `bson:"_id"`
	Restaurant int             `bson:"restaurant"`
	Number     int             `bson:"number,omitempty"`
	Customer   int             `bson:"customer"`
	Status     string          `bson:"status"`
	Lang       string          `bson:"lang,omitempty"`
	PlacedAt   time.Time       `bson:"placedAt"`
	Lines      []line          `bson:"lines"`
	Total      bson.Decimal128 `bson:"total"`
	Note       string          `bson:"note,omitempty"`
	History    []bson.D        `bson:"history"`
}

func storm(client *mongo.Client, seconds, workers int, log string) {
	db, end := client.Database("food"), time.Now().Add(time.Duration(seconds)*time.Second)
	out := must(os.OpenFile(log, os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644))
	var mu sync.Mutex
	note := func(a ...any) { mu.Lock(); fmt.Fprintln(out, a...); mu.Unlock() }
	var wg sync.WaitGroup
	for w := 0; w < workers; w++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for n := 1; time.Now().Before(end); n++ {
				k, cust, rest := fmt.Sprintf("%s-%d-%d", lang, w, n), (w*31+n)%200, (w*7+n)%20
				items := [][2]int{{rest*10 + n%10, 1 + n%3}}
				if o := rest*10 + (n*3+1)%10; o != items[0][0] {
					items = append(items, [2]int{o, 1})
				}
				price, total := func(i int) int { return (i%17 + 1) * 125 }, 0
				lines := []line{}
				for _, it := range items {
					total += price(it[0]) * it[1]
					lines = append(lines, line{it[0], it[1], money(price(it[0]))})
				}
				err := func() error {
					s, err := client.StartSession()
					if err != nil {
						return err
					}
					defer s.EndSession(ctx)
					r, err := s.WithTransaction(ctx, func(c context.Context) (any, error) {
						var x struct{ Seq int }
						if err := db.Collection("restaurants").FindOneAndUpdate(c, bson.D{{"_id", rest}}, bson.D{{"$inc", bson.D{{"seq", 1}}}}, options.FindOneAndUpdate().SetReturnDocument(options.After)).Decode(&x); err != nil {
							return nil, err
						}
						for _, it := range items {
							u, err := db.Collection("stock").UpdateOne(c, bson.D{{"_id", it[0]}, {"qty", bson.D{{"$gte", it[1]}}}}, bson.D{{"$inc", bson.D{{"qty", -it[1]}}}})
							if err != nil {
								return nil, err
							}
							if u.MatchedCount == 0 {
								return "sold", s.AbortTransaction(c)
							}
						}
						if _, err := db.Collection("orders").InsertOne(c, order{ID: k, Restaurant: rest, Number: x.Seq, Customer: cust, Status: "placed", Lang: lang, PlacedAt: time.Now(), Lines: lines, Total: money(total), History: []bson.D{}}); err != nil {
							return nil, err
						}
						if _, err := db.Collection("accounts").UpdateOne(c, bson.D{{"_id", fmt.Sprint("c", cust)}}, bson.D{{"$inc", bson.D{{"balance", money(-total)}}}}); err != nil {
							return nil, err
						}
						_, err := db.Collection("accounts").UpdateOne(c, bson.D{{"_id", fmt.Sprint("r", rest)}}, bson.D{{"$inc", bson.D{{"balance", money(total)}}}})
						return "ok", err
					})
					if err != nil {
						return err
					}
					note(r, k)
					if r == "ok" {
						if _, err := db.Collection("orders").UpdateOne(ctx, bson.D{{"_id", k}}, bson.D{{"$set", bson.D{{"status", "cooking"}}}, {"$push", bson.D{{"history", bson.D{{"s", "cooking"}, {"by", lang}}}}}}); err != nil {
							return err
						}
						note("cook", k)
					}
					var d struct {
						ID string `bson:"_id"`
					}
					err = db.Collection("orders").FindOneAndUpdate(ctx, bson.D{{"status", "cooking"}}, bson.D{{"$set", bson.D{{"status", "delivered"}, {"courier", k}}}}, options.FindOneAndUpdate().SetSort(bson.D{{"placedAt", 1}}).SetProjection(bson.D{{"_id", 1}})).Decode(&d)
					if err == nil {
						note("dlv", d.ID, k)
					} else if !errors.Is(err, mongo.ErrNoDocuments) {
						return err
					}
					if n%5 == 0 {
						var ms []mongo.WriteModel
						for i := 0; i < 5; i++ {
							ms = append(ms, mongo.NewInsertOneModel().SetDocument(bson.D{{"_id", fmt.Sprintf("%s-%d", k, i)}, {"of", k}}))
						}
						if _, err := db.Collection("pings").BulkWrite(ctx, ms, options.BulkWrite().SetOrdered(false)); err != nil {
							return err
						}
						note("ping", k)
					}
					return nil
				}()
				if err != nil {
					c, _ := code(err)
					m := strings.ReplaceAll(err.Error(), "\n", " ")
					note("err", k, c, m[:min(len(m), 150)])
					time.Sleep(100 * time.Millisecond)
				}
			}
		}()
	}
	wg.Wait()
}

func bench(client *mongo.Client, workers int, scale float64) {
	db, run, base := client.Database("bench"), os.Getenv("RUN"), time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
	orders, counters, accounts, imports := db.Collection("orders"), db.Collection("counters"), db.Collection("accounts"), db.Collection("imports")
	mk := func(k string, i int) order {
		return order{ID: k, Restaurant: i % 200, Customer: i % 5000, Status: "placed", PlacedAt: base.Add(time.Duration(i) * time.Second), Total: money(1000 + i%5000), Lines: []line{{i % 977, 1 + i%3, money(995)}, {i % 499, 1, money(450)}}, Note: strings.Repeat("n", 100), History: []bson.D{}}
	}
	one := func(c context.Context, coll *mongo.Collection, id any, u bson.D) error { _, err := coll.UpdateOne(c, bson.D{{"_id", id}}, u); return err }
	inc := func(f string, v any) bson.D { return bson.D{{"$inc", bson.D{{f, v}}}} }
	ops := []struct {
		name string
		n    int
		f    func(i int, t string) error
	}{
		{"insert", 4000, func(i int, t string) error { _, err := orders.InsertOne(ctx, mk(fmt.Sprintf("b-%s-%s-%s-%d", lang, run, t, i), i)); return err }},
		{"find by id", 8000, func(i int, t string) error { var o order; return orders.FindOne(ctx, bson.D{{"_id", fmt.Sprint("o", i*7919%200000)}}).Decode(&o) }},
		{"recent orders", 4000, func(i int, t string) error {
			c, err := orders.Find(ctx, bson.D{{"customer", i * 31 % 5000}}, options.Find().SetSort(bson.D{{"placedAt", -1}}).SetLimit(20))
			if err != nil {
				return err
			}
			var o []order
			return c.All(ctx, &o)
		}},
		{"update", 4000, func(i int, t string) error {
			return one(ctx, orders, fmt.Sprint("o", i*104729%200000), bson.D{{"$set", bson.D{{"status", []string{"placed", "cooking", "sent", "done"}[i%4]}}}, {"$push", bson.D{{"history", bson.D{{"s", i % 4}, {"at", base}}}}}})
		}},
		{"find and modify", 4000, func(i int, t string) error { return counters.FindOneAndUpdate(ctx, bson.D{{"_id", i % 1000}}, inc("n", 1), options.FindOneAndUpdate().SetReturnDocument(options.After)).Err() }},
		{"transaction", 1500, func(i int, t string) error {
			s, err := client.StartSession()
			if err != nil {
				return err
			}
			defer s.EndSession(ctx)
			_, err = s.WithTransaction(ctx, func(c context.Context) (any, error) {
				if err := one(c, counters, i*3%1000, inc("n", 1)); err != nil {
					return nil, err
				}
				if _, err := orders.InsertOne(c, mk(fmt.Sprintf("t-%s-%s-%s-%d", lang, run, t, i), i)); err != nil {
					return nil, err
				}
				if err := one(c, accounts, fmt.Sprint("c", i%5000), inc("balance", money(100))); err != nil {
					return nil, err
				}
				return nil, one(c, accounts, fmt.Sprint("r", i%1000), inc("balance", money(100)))
			})
			return err
		}},
		{"bulk insert 500", 40, func(i int, t string) error {
			ds := make([]order, 500)
			for j := range ds {
				ds[j] = mk(fmt.Sprintf("i-%s-%s-%s-%d-%d", lang, run, t, i, j), j)
			}
			_, err := imports.InsertMany(ctx, ds, options.InsertMany().SetOrdered(false))
			return err
		}},
		{"report", 160, func(i int, t string) error {
			_, err := all(orders.Aggregate(ctx, bson.A{bson.D{{"$match", bson.D{{"restaurant", i % 200}}}}, bson.D{{"$group", bson.D{{"_id", "$status"}, {"n", bson.D{{"$sum", 1}}}, {"total", bson.D{{"$sum", "$total"}}}}}}, bson.D{{"$sort", bson.D{{"_id", 1}}}}}))
			return err
		}},
	}
	par := func(total int, f func(int, string) error, tag string) (float64, []float64) {
		lat, next := make([]float64, total), int64(-1)
		var wg sync.WaitGroup
		t0 := time.Now()
		for w := 0; w < workers; w++ {
			wg.Add(1)
			go func() {
				defer wg.Done()
				for {
					i := int(atomic.AddInt64(&next, 1))
					if i >= total {
						return
					}
					t := time.Now()
					if err := f(i, tag); err != nil {
						panic(err)
					}
					lat[i] = time.Since(t).Seconds() * 1000
				}
			}()
		}
		wg.Wait()
		s := time.Since(t0).Seconds()
		sort.Float64s(lat)
		return s, lat
	}
	for _, o := range ops {
		n := max(workers, int(float64(o.n)*scale))
		par(max(workers, n/10), o.f, "w")
		secs, lat := par(n, o.f, "m")
		b, _ := json.Marshal(map[string]any{"op": o.name, "n": n, "secs": secs, "p50": lat[n/2], "p99": lat[min(n-1, n*99/100)]})
		fmt.Println(string(b))
	}
}

func main() {
	what, uri, rest := os.Args[1], os.Args[2], os.Args[3:]
	client := must(mongo.Connect(options.Client().ApplyURI(uri)))
	defer client.Disconnect(ctx)
	types := client.Database("food").Collection("types")
	switch what {
	case "feature":
		feature(client, uri)
	case "types-write":
		types.DeleteOne(ctx, bson.D{{"_id", lang}})
		must(types.InsertOne(ctx, append(bson.D{{"_id", lang}}, values()...)))
	case "types-read":
		for _, v := range values() {
			show("find "+v.Key, func() (any, error) {
				return all(types.Find(ctx, bson.D{{v.Key, bson.D{{"$eq", v.Value}}}}, options.Find().SetSort(bson.D{{"_id", 1}}).SetProjection(bson.D{{"_id", 1}})))
			})
		}
		show("sum", func() (any, error) {
			return all(types.Aggregate(ctx, bson.A{bson.D{{"$sort", bson.D{{"_id", 1}}}}, bson.D{{"$project", bson.D{{"n", bson.D{{"$add", bson.A{"$i32", "$i64"}}}}, {"d", bson.D{{"$add", bson.A{"$dec", "$dbl"}}}}, {"t", bson.D{{"$map", bson.D{{"input", bson.D{{"$objectToArray", "$$ROOT"}}}, {"in", bson.D{{"$type", "$$this.v"}}}}}}}}}}}))
		})
	case "watch":
		out := must(os.OpenFile(rest[0], os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644))
		var at bson.Raw
	again:
		o := options.ChangeStream().SetMaxAwaitTime(500 * time.Millisecond)
		if at != nil {
			o.SetResumeAfter(at)
		}
		s, err := client.Database("food").Collection("orders").Watch(ctx, bson.A{}, o)
		if err != nil {
			fmt.Println("again after", err)
			time.Sleep(300 * time.Millisecond)
			goto again
		}
		if at == nil {
			fmt.Fprintln(out, "open")
		}
		for s.Next(ctx) {
			var e struct {
				Op  string                              `bson:"operationType"`
				Key struct{ ID string `bson:"_id"` }    `bson:"documentKey"`
				U   struct{ F bson.M `bson:"updatedFields"` } `bson:"updateDescription"`
			}
			at = append(bson.Raw{}, s.ResumeToken()...)
			if err := s.Decode(&e); err != nil {
				panic(err)
			}
			g := func(k string) any {
				if v, ok := e.U.F[k]; ok {
					return v
				}
				return "-"
			}
			fmt.Fprintln(out, e.Op, e.Key.ID, g("status"), g("courier"))
			if e.Key.ID == "stop" {
				return
			}
		}
		fmt.Println("again after", s.Err())
		time.Sleep(300 * time.Millisecond)
		goto again
	case "storm":
		storm(client, must(strconv.Atoi(rest[0])), must(strconv.Atoi(rest[1])), rest[2])
	case "bench":
		bench(client, must(strconv.Atoi(rest[0])), must(strconv.ParseFloat(rest[1], 64)))
	}
}
