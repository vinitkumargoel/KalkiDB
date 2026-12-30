// bench <uri> <folder> <seconds> <out.json>: loads the data of make.py and replays its commands with the official Go driver.
// Every write is confirmed with {w: "majority", j: true}, except the playback log with {w: 1}.
package main

import (
	"context"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"math/rand"
	"os"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"
	"go.mongodb.org/mongo-driver/v2/mongo/options"
	"go.mongodb.org/mongo-driver/v2/mongo/writeconcern"
)

var ctx = context.Background()
var disk = bson.D{{Key: "w", Value: "majority"}, {Key: "j", Value: true}}

func read(path string) (out []bson.Raw) {
	b, err := os.ReadFile(path)
	must(err)
	for len(b) > 0 {
		n := binary.LittleEndian.Uint32(b)
		out = append(out, bson.Raw(b[:n:n]))
		b = b[n:]
	}
	return
}
func must(err error) {
	if err != nil {
		fmt.Fprintln(os.Stderr, "FAILED", err)
		os.Exit(1)
	}
}

type Result struct {
	Name    string
	Clients int
	Count   int64
	Errors  int64
	PerSec  float64
	P50     float64
	P99     float64
	Example string
}

func isWrite(c bson.D) bool {
	switch c[0].Key {
	case "insert", "update", "findAndModify", "delete":
		return true
	case "aggregate":
		b, _ := bson.Marshal(c)
		return strings.Contains(bson.Raw(b).String(), "\"$merge\"")
	}
	return false
}

// run sends one command and says what is wrong with the answer.
func run(c context.Context, db *mongo.Database, cmd any) (bson.Raw, error) {
	raw, err := db.RunCommand(c, cmd).Raw()
	if err != nil {
		return nil, err
	}
	if w, err := raw.LookupErr("writeErrors"); err == nil {
		return nil, fmt.Errorf("%s", w.String())
	}
	if id, ok := raw.Lookup("cursor", "id").Int64OK(); ok && id != 0 {
		return nil, fmt.Errorf("a second batch would be needed")
	}
	return raw, nil
}

func main() {
	uri, dir, out := os.Args[1], os.Args[2], os.Args[4]
	secs, _ := time.ParseDuration(os.Args[3] + "s")
	c, err := mongo.Connect(options.Client().ApplyURI(uri).SetMaxPoolSize(64).SetWriteConcern(&writeconcern.WriteConcern{W: "majority", Journal: &[]bool{true}[0]}))
	must(err)
	db := c.Database("video")
	must(db.Drop(ctx))
	var results []Result
	// the data, by 4 clients, then the indexes
	names := []string{"users", "creators", "videos", "views", "progress", "jobs", "media.files", "media.chunks"}
	t0, docs := time.Now(), 0
	for _, n := range names {
		all := read(dir + "/data/" + n)
		docs += len(all)
		size := 1000
		if n == "media.chunks" {
			size = 40
		}
		var wg sync.WaitGroup
		ch := make(chan []bson.Raw)
		for range 4 {
			wg.Add(1)
			go func() {
				defer wg.Done()
				for part := range ch {
					_, err := db.Collection(n).InsertMany(ctx, part)
					must(err)
				}
			}()
		}
		for i := 0; i < len(all); i += size {
			ch <- all[i:min(i+size, len(all))]
		}
		close(ch)
		wg.Wait()
	}
	load := time.Since(t0).Seconds()
	t0 = time.Now()
	for _, x := range read(dir + "/ops/indexes") {
		_, err := run(ctx, db, x)
		must(err)
	}
	index := time.Since(t0).Seconds()
	results = append(results, Result{Name: "load all data, documents", Clients: 4, Count: int64(docs), PerSec: float64(docs) / load}, Result{Name: "build 22 indexes, runs", Clients: 1, Count: 1, PerSec: 1 / index, P50: index * 1000, P99: index * 1000})
	fmt.Printf("loaded in %.1f s, indexes in %.1f s\nLOADED\n", load, index)
	for i := 0; ; i++ { // the script around this looks at memory and disk now
		if _, err := os.Stat(out + ".go"); err == nil {
			break
		}
		time.Sleep(200 * time.Millisecond)
	}
	only := os.Getenv("ONLY") // a part of a name: measures only that
	for i, l := range read(dir + "/ops/list") {
		name, clients, kind := l.Lookup("name").StringValue(), int(l.Lookup("clients").AsInt64()), l.Lookup("kind").StringValue()
		if only != "" && !strings.Contains(name, only) {
			continue
		}
		var ops [][]bson.D
		for _, x := range read(fmt.Sprintf("%s/ops/%02d", dir, i)) {
			var o struct{ Cmds []bson.D }
			must(bson.Unmarshal(x, &o))
			for j, m := range o.Cmds {
				if isWrite(m) && kind != "tx" {
					wc := disk
					if s, _ := m[0].Value.(string); s == "playlog" {
						wc = bson.D{{Key: "w", Value: 1}}
					}
					o.Cmds[j] = append(m, bson.E{Key: "writeConcern", Value: wc})
				}
			}
			ops = append(ops, o.Cmds)
		}
		r := bench(c, db, kind, ops, clients, secs)
		r.Name = name
		results = append(results, r)
		fmt.Printf("%-42s %10.0f /s  median %8.2f ms  99%% %8.2f ms  %d errors %s\n", name, r.PerSec, r.P50, r.P99, r.Errors, r.Example)
	}
	if only == "" {
		r := tails(db, secs)
		results = append(results, r)
		fmt.Printf("%-42s median %8.2f ms  99%% %8.2f ms\n", r.Name, r.P50, r.P99)
	}
	b, _ := json.MarshalIndent(results, "", " ")
	must(os.WriteFile(out, b, 0o644))
}

func bench(c *mongo.Client, db *mongo.Database, kind string, ops [][]bson.D, clients int, secs time.Duration) Result {
	var next, errs atomic.Int64
	var example atomic.Value
	next.Store(rand.Int63n(1000))
	begin := time.Now().Add(max(secs/4, time.Second)) // until then it only warms up
	end := begin.Add(secs)
	times := make([][]float64, clients)
	var wg sync.WaitGroup
	for w := range clients {
		wg.Add(1)
		go func() {
			defer wg.Done()
			ses, err := c.StartSession()
			must(err)
			defer ses.EndSession(ctx)
			in := mongo.NewSessionContext(ctx, ses)
			for {
				op := ops[int(next.Add(1))%len(ops)]
				t := time.Now()
				if t.After(end) {
					return
				}
				var err error
				switch kind {
				case "tx":
					_, err = ses.WithTransaction(ctx, func(s context.Context) (any, error) {
						for _, m := range op {
							if _, err := run(s, db, m); err != nil {
								return nil, err
							}
						}
						return nil, nil
					})
				case "job":
					var raw bson.Raw
					if raw, err = run(in, db, op[0]); err == nil {
						if id, e := raw.LookupErr("value", "_id"); e != nil {
							err = fmt.Errorf("no job") // MongoDB says so now and then when others took the one it found; a worker asks again
						} else {
							_, err = run(in, db, bson.D{{Key: "update", Value: "jobs"}, {Key: "updates", Value: bson.A{bson.D{{Key: "q", Value: bson.D{{Key: "_id", Value: id}}}, {Key: "u", Value: bson.D{{Key: "$set", Value: bson.D{{Key: "state", Value: "done"}, {Key: "out", Value: "ok"}}}, {Key: "$unset", Value: bson.D{{Key: "lease", Value: ""}, {Key: "worker", Value: ""}}}}}}}}, {Key: "writeConcern", Value: disk}})
						}
					}
				case "upload":
					id := bson.NewObjectID()
					var chunks bson.A
					for _, d := range op[0][1].Value.(bson.A) {
						chunks = append(chunks, append(bson.D{{Key: "files_id", Value: id}}, d.(bson.D)[1:]...))
					}
					if _, err = run(in, db, bson.D{op[0][0], {Key: "documents", Value: chunks}, {Key: "writeConcern", Value: disk}}); err == nil {
						f := op[1][1].Value.(bson.A)[0].(bson.D)
						_, err = run(in, db, bson.D{op[1][0], {Key: "documents", Value: bson.A{append(bson.D{{Key: "_id", Value: id}}, f[1:]...)}}, {Key: "writeConcern", Value: disk}})
					}
				default:
					for _, m := range op {
						if _, err = run(in, db, m); err != nil {
							break
						}
					}
				}
				if err != nil {
					if errs.Add(1) == 1 {
						example.Store(err.Error()[:min(200, len(err.Error()))])
					}
				} else if t.After(begin) {
					times[w] = append(times[w], time.Since(t).Seconds()*1000)
				}
			}
		}()
	}
	wg.Wait()
	took := time.Since(begin)
	all := slices.Concat(times...)
	r := Result{Clients: clients, Count: int64(len(all)), Errors: errs.Load()}
	if len(all) > 0 {
		slices.Sort(all)
		r.PerSec, r.P50, r.P99 = float64(len(all))/took.Seconds(), all[len(all)/2], all[len(all)*99/100]
	}
	r.Example, _ = example.Load().(string)
	return r
}

// tails: how long after a write begins a tailing reader has the document, with 4 readers and 1,000 writes a second.
func tails(db *mongo.Database, secs time.Duration) Result {
	var mu sync.Mutex
	var all []float64
	var wg sync.WaitGroup
	stop, cancel := context.WithTimeout(ctx, secs+2*time.Second)
	defer cancel()
	born := time.Now()
	for range 4 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			cur, err := db.Collection("playlog").Find(stop, bson.D{{Key: "born", Value: bson.D{{Key: "$gt", Value: 0}}}}, options.Find().SetCursorType(options.TailableAwait).SetMaxAwaitTime(time.Second))
			must(err)
			for cur.Next(stop) {
				d := (time.Since(born) - time.Duration(cur.Current.Lookup("born").AsInt64())).Seconds() * 1000
				mu.Lock()
				all = append(all, d)
				mu.Unlock()
			}
		}()
	}
	time.Sleep(time.Second)
	tick := time.NewTicker(time.Millisecond)
	for t := time.Now(); time.Since(t) < secs; <-tick.C {
		_, err := run(ctx, db, bson.D{{Key: "insert", Value: "playlog"}, {Key: "documents", Value: bson.A{bson.D{{Key: "born", Value: int64(time.Since(born))}, {Key: "pad", Value: strings.Repeat("x", 100)}}}}, {Key: "writeConcern", Value: bson.D{{Key: "w", Value: 1}}}})
		must(err)
	}
	wg.Wait()
	slices.Sort(all)
	if len(all) == 0 {
		return Result{Name: "log entry reaches a tailing reader"}
	}
	return Result{Name: "log entry reaches a tailing reader", Clients: 4, Count: int64(len(all)), P50: all[len(all)/2], P99: all[len(all)*99/100]}
}

