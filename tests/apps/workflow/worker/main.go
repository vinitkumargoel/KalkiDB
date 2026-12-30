// A worker in Go: worker <uri> <name> <log file>. The same rules as core.py; it saves with aggregation pipelines and client bulk writes.
package main

import (
	"context"
	"crypto/md5"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"math/rand"
	"os"
	"reflect"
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

const lease = 1500 * time.Millisecond

var bg = context.Background()
var errLost = errors.New("somebody else has the step now")

type When struct {
	N  string `bson:"n"`
	Is string `bson:"is"`
}
type DefNode struct {
	ID    string   `bson:"id"`
	T     string   `bson:"t"`
	Deps  []string `bson:"deps"`
	Amt   int64    `bson:"amt"`
	From  int32    `bson:"from"`
	To    int32    `bson:"to"`
	When  *When    `bson:"when"`
	Ways  []string `bson:"ways"`
	Child string   `bson:"child"`
}
type Def struct {
	Wf    string    `bson:"wf"`
	Ver   int       `bson:"ver"`
	Nodes []DefNode `bson:"nodes"`
}
type State struct {
	S     string             `bson:"s"`
	Out   *string            `bson:"out,omitempty"`
	Left  *int               `bson:"left,omitempty"`
	Items *map[string]string `bson:"items,omitempty"`
}
type Parent struct {
	R string `bson:"r"`
	N string `bson:"n"`
}
type Out struct {
	K string   `bson:"k"`
	C string   `bson:"c"`
	D bson.Raw `bson:"d"`
}
type Run struct {
	ID       string           `bson:"_id"`
	Wf       string           `bson:"wf"`
	Ver      int              `bson:"ver"`
	Status   string           `bson:"status"`
	Mode     string           `bson:"mode"`
	Rev      int64            `bson:"rev"`
	Seq      int              `bson:"seq"`
	Inflight int              `bson:"inflight"`
	Order    []string         `bson:"order"`
	Waiting  []string         `bson:"waiting"`
	Outbox   []Out            `bson:"outbox"`
	Parent   *Parent          `bson:"parent"`
	Depth    int              `bson:"depth"`
	Nodes    map[string]State `bson:"nodes"`
}
type Task struct {
	ID     string    `bson:"_id"`
	R      string    `bson:"r"`
	N      string    `bson:"n"`
	I      int       `bson:"i"`
	Kind   string    `bson:"kind"`
	Out    string    `bson:"out,omitempty"`
	Wf     string    `bson:"wf"`
	Mode   string    `bson:"mode"`
	Status string    `bson:"status"`
	At     time.Time `bson:"at"`
	Prio   int       `bson:"prio"`
	Fails  int       `bson:"fails"`
	Claims int       `bson:"claims"`
	Token  string    `bson:"token,omitempty"`
	wait   int
}
type EventID struct {
	R string `bson:"r"`
	S int    `bson:"s"`
}
type Event struct {
	ID   EventID `bson:"_id"`
	What string  `bson:"what"`
	N    *string `bson:"n"`
}
type Ev struct {
	What, R, N string
	I          int
	Out        string
}

func h(p ...any) int {
	s := make([]string, len(p))
	for i, x := range p {
		s[i] = fmt.Sprint(x)
	}
	m := md5.Sum([]byte(strings.Join(s, "/")))
	n, _ := strconv.ParseInt(hex.EncodeToString(m[:])[:7], 16, 64)
	return int(n)
}
func hiccups(r, n string, i int, what string) int {
	if x := h(r, n, i, what, "hiccup") % 100; x < 25 {
		return x%3 + 1
	}
	return 0
}

func (r *Run) task(node string, i int, kind string, wait int) *Task {
	return &Task{ID: fmt.Sprintf("%s/%s/%d/%s", r.ID, node, i, kind), R: r.ID, N: node, I: i, Kind: kind, wait: wait}
}

type step struct {
	run *Run
	d   *Def
	ts  []*Task
	es  []Event
}

func (s *step) say(what, node string) {
	s.run.Seq++
	e := Event{ID: EventID{s.run.ID, s.run.Seq}, What: what}
	if node != "" {
		e.N = &node
	}
	s.es = append(s.es, e)
}
func (s *step) add(node string, i int, kind string, wait int) { s.ts = append(s.ts, s.run.task(node, i, kind, wait)) }

func (s *step) schedule() {
	r := s.run
	for again := true; again; {
		again = false
	next:
		for _, n := range s.d.Nodes {
			st := r.Nodes[n.ID]
			if st.S != "pending" {
				continue
			}
			skipped := len(n.Deps) > 0
			for _, x := range n.Deps {
				if q := r.Nodes[x].S; q != "done" && q != "skipped" {
					continue next
				} else if q == "done" {
					skipped = false
				}
			}
			again = true
			if n.When != nil {
				if o := r.Nodes[n.When.N].Out; o == nil || *o != n.When.Is {
					skipped = true
				}
			}
			if skipped {
				st.S = "skipped"
				r.Nodes[n.ID] = st
				s.say("skipped", n.ID)
				continue
			}
			st.S = "active"
			r.Inflight++
			s.say("started", n.ID)
			switch n.T {
			case "task":
				s.add(n.ID, 0, "do", 0)
			case "choice":
				s.add(n.ID, 0, "choice", 0)
			case "wait":
				s.add(n.ID, 0, "wait", 50+h(r.ID, n.ID, "wait")%250)
			case "sub":
				s.add(n.ID, 0, "start", 0)
			case "approval":
				r.Waiting = append(r.Waiting, n.ID)
				w := 200
				if h(r.ID, n.ID, "signal")%100 < 60 {
					w = 3600000
				}
				s.add(n.ID, 0, "late", w)
			case "map":
				c := 2 + h(r.ID, n.ID, "items")%4
				st.Left, st.Items = &c, &map[string]string{}
				for i := range c {
					s.add(n.ID, i, "do", 0)
				}
			}
			r.Nodes[n.ID] = st
		}
	}
	if r.Inflight == 0 {
		s.finish("completed")
	}
}

func (s *step) finish(status string) {
	s.run.Status = status
	s.say(status, "")
	if p := s.run.Parent; p != nil {
		s.ts = append(s.ts, &Task{ID: s.run.ID + "/fin/" + status, R: p.R, N: p.N, Kind: "child", Out: status})
	}
}

func (s *step) undo() {
	r := s.run
	kinds := map[string]string{}
	for _, n := range s.d.Nodes {
		kinds[n.ID] = n.T
	}
	for x := len(r.Order) - 1; x >= 0; x-- {
		node := r.Order[x]
		st, k := r.Nodes[node], kinds[node]
		if st.S == "undone" || st.S == "undoing" || (k != "task" && k != "map" && k != "sub") {
			continue
		}
		good := []int{0}
		if k == "map" {
			good = nil
			for i, v := range *st.Items {
				if v == "ok" {
					j, _ := strconv.Atoi(i)
					good = append(good, j)
				}
			}
			sort.Ints(good)
			if len(good) == 0 {
				continue
			}
			c := len(good)
			st.Left = &c
		}
		st.S = "undoing"
		r.Nodes[node] = st
		r.Inflight++
		s.say("undoing", node)
		for _, i := range good {
			if k == "sub" {
				s.add(node, i, "undosub", 0)
			} else {
				s.add(node, i, "undo", 0)
			}
		}
		return
	}
	s.finish("undone")
}

func (s *step) advance(ev Ev) bool {
	r := s.run
	if ev.What == "rollback" {
		if r.Status != "completed" {
			return false
		}
		r.Status = "undoing"
		s.say("rollback", "")
		s.undo()
		return true
	}
	var n DefNode
	for _, x := range s.d.Nodes {
		if x.ID == ev.N {
			n = x
		}
	}
	st, key := r.Nodes[ev.N], strconv.Itoa(ev.I)
	if ev.Out == "undone" && !(n.T == "sub" && st.S == "active") {
		if st.S != "undoing" {
			return false
		}
		if n.T == "map" {
			if (*st.Items)[key] != "ok" {
				return false
			}
			(*st.Items)[key] = "undone"
			*st.Left--
			if *st.Left > 0 {
				return true
			}
		}
		st.S = "undone"
		r.Inflight--
		r.Nodes[n.ID] = st
		s.say("undone", n.ID)
	} else {
		if st.S != "active" {
			return false
		}
		bad := ev.Out == "broken" || ev.Out == "undone"
		if n.T == "map" {
			if _, ok := (*st.Items)[key]; ok {
				return false
			}
			(*st.Items)[key] = ev.Out
			*st.Left--
			if *st.Left > 0 {
				return true
			}
			bad = false
			for _, v := range *st.Items {
				bad = bad || v == "broken"
			}
		} else {
			st.Out = &ev.Out
		}
		if n.T == "approval" {
			w := []string{}
			for _, x := range r.Waiting {
				if x != n.ID {
					w = append(w, x)
				}
			}
			r.Waiting = w
		}
		st.S = "done"
		if bad {
			st.S = "broken"
		}
		r.Inflight--
		r.Nodes[n.ID] = st
		s.say(st.S, n.ID)
		if !bad || n.T == "map" {
			r.Order = append(r.Order, n.ID)
		}
		if bad && r.Status == "running" {
			r.Status = "failing"
		}
	}
	if r.Status == "running" {
		s.schedule()
	} else if r.Inflight == 0 {
		r.Status = "undoing"
		s.undo()
	}
	return true
}

// ---- the database

type worker struct {
	name   string
	client *mongo.Client
	db     *mongo.Database
	log    *os.File
	count  atomic.Int64
	defs   sync.Map
}

func (w *worker) write(m map[string]any) {
	m["w"], m["at"] = w.name, float64(time.Now().UnixMilli())/1000
	b, _ := json.Marshal(m)
	w.log.Write(append(b, '\n'))
}
func (w *worker) c(n string) *mongo.Collection { return w.db.Collection(n) }

func (w *worker) definition(ctx context.Context, wf string, ver int) (*Def, error) {
	k := fmt.Sprintf("%s:%d", wf, ver)
	if d, ok := w.defs.Load(k); ok {
		return d.(*Def), nil
	}
	d := &Def{}
	if err := w.c("defs").FindOne(ctx, bson.D{{"_id", k}}).Decode(d); err != nil {
		return nil, err
	}
	w.defs.Store(k, d)
	return d, nil
}
func (w *worker) get(ctx context.Context, id string) (*Run, error) {
	r := &Run{}
	return r, w.c("runs").FindOne(ctx, bson.D{{"_id", id}}).Decode(r)
}

func mine(t *Task) bson.D { return bson.D{{"_id", t.ID}, {"token", t.Token}, {"status", "leased"}} }

func (w *worker) claim() (*Task, error) {
	t := &Task{}
	err := w.c("tasks").FindOneAndUpdate(bg, bson.D{{"status", "ready"}, {"at", bson.D{{"$lte", time.Now()}}}},
		bson.D{{"$set", bson.D{{"status", "leased"}, {"token", fmt.Sprintf("%s-%d-%d", w.name, os.Getpid(), w.count.Add(1))}, {"owner", w.name}, {"until", time.Now().Add(lease)}}}, {"$inc", bson.D{{"claims", 1}}}},
		options.FindOneAndUpdate().SetSort(bson.D{{"prio", -1}, {"at", 1}}).SetReturnDocument(options.After)).Decode(t)
	if errors.Is(err, mongo.ErrNoDocuments) {
		return nil, nil
	}
	return t, err
}
func (w *worker) putBack(t *Task, wait, fails int) error {
	_, err := w.c("tasks").UpdateOne(bg, mine(t), bson.D{{"$set", bson.D{{"status", "ready"}, {"at", time.Now().Add(time.Duration(wait) * time.Millisecond)}}}, {"$inc", bson.D{{"fails", fails}}}, {"$unset", bson.D{{"token", ""}, {"owner", ""}, {"until", ""}}}})
	return err
}
func (w *worker) done(ctx context.Context, t *Task) error {
	r, err := w.c("tasks").UpdateOne(ctx, mine(t), bson.A{bson.D{{"$set", bson.D{{"status", "done"}, {"by", w.name}, {"doneAt", "$$NOW"}}}}})
	if err == nil && r.MatchedCount != 1 {
		return errLost
	}
	return err
}

func (s *step) dress() {
	for _, t := range s.ts {
		t.Wf, t.Mode, t.Status, t.Prio, t.At = s.run.Wf, s.run.Mode, "ready", s.run.Depth, time.Now().Add(time.Duration(t.wait)*time.Millisecond)
	}
}
func (s *step) outbox() (o []Out) {
	s.dress()
	for _, t := range s.ts {
		b, _ := bson.Marshal(t)
		o = append(o, Out{t.ID, "tasks", b})
	}
	for _, e := range s.es {
		b, _ := bson.Marshal(e)
		o = append(o, Out{fmt.Sprintf("e%d", e.ID.S), "events", b})
	}
	return
}

func (w *worker) pay(ctx context.Context, t *Task, d *Def, txn bool) error {
	var n DefNode
	for _, x := range d.Nodes {
		if x.ID == t.N {
			n = x
		}
	}
	a, b := n.From, n.To
	if t.Kind == "undo" {
		a, b = b, a
	}
	id := fmt.Sprintf("%s/%s/%d/%s", t.R, t.N, t.I, t.Kind)
	_, err := w.c("effects").InsertOne(ctx, bson.D{{"_id", id}, {"r", t.R}, {"n", t.N}, {"i", t.I}, {"dir", t.Kind}, {"from", a}, {"to", b}, {"amt", n.Amt}})
	if err != nil && (txn || !mongo.IsDuplicateKeyError(err)) {
		return err
	}
	for side, m := range []struct {
		acc int32
		x   int64
	}{{a, -n.Amt}, {b, n.Amt}} {
		dec, _ := bson.ParseDecimal128(fmt.Sprintf("%dE-2", m.x))
		inc := bson.D{{"$inc", bson.D{{"bal", m.x}, {"exact", dec}, {"moves", 1}}}}
		f := bson.D{{"_id", m.acc}}
		if !txn {
			key := fmt.Sprintf("%s#%d", id, side)
			f = append(f, bson.E{"applied", bson.D{{"$ne", key}}})
			inc = append(inc, bson.E{"$push", bson.D{{"applied", key}}})
		}
		if _, err := w.c("accounts").UpdateOne(ctx, f, inc); err != nil {
			return err
		}
	}
	return nil
}

// saves with an aggregation pipeline
func (w *worker) save(ctx context.Context, s *step, before *Run) (bool, error) {
	r := s.run
	set := bson.D{{"status", r.Status}, {"seq", r.Seq}, {"inflight", r.Inflight}, {"rev", bson.D{{"$add", bson.A{"$rev", 1}}}}}
	lit := func(k string, v any) { set = append(set, bson.E{k, bson.D{{"$literal", v}}}) }
	lit("waiting", r.Waiting)
	lit("outbox", r.Outbox)
	if len(r.Order) > len(before.Order) {
		set = append(set, bson.E{"order", bson.D{{"$concatArrays", bson.A{"$order", r.Order[len(before.Order):]}}}})
	}
	for k, v := range r.Nodes {
		if !reflect.DeepEqual(v, before.Nodes[k]) {
			lit("nodes."+k, v)
		}
	}
	x, err := w.c("runs").UpdateOne(ctx, bson.D{{"_id", r.ID}, {"rev", before.Rev}}, bson.A{bson.D{{"$set", set}}})
	if err != nil {
		return false, err
	}
	return x.ModifiedCount == 1, nil
}

func (w *worker) flush(r *Run) error {
	if len(r.Outbox) == 0 {
		return nil
	}
	keys := bson.A{}
	for _, c := range []string{"tasks", "events"} {
		docs := []any{}
		for _, x := range r.Outbox {
			if x.C == c {
				docs = append(docs, x.D)
				keys = append(keys, x.K)
			}
		}
		if len(docs) == 0 {
			continue
		}
		if _, err := w.c(c).InsertMany(bg, docs, options.InsertMany().SetOrdered(false)); err != nil {
			var be mongo.BulkWriteException
			if !errors.As(err, &be) || be.WriteConcernError != nil {
				return err
			}
			for _, x := range be.WriteErrors {
				if x.Code != 11000 {
					return err
				}
			}
		}
	}
	_, err := w.c("runs").UpdateOne(bg, bson.D{{"_id", r.ID}, {"outbox.k", bson.D{{"$in", keys}}}}, bson.D{{"$pull", bson.D{{"outbox", bson.D{{"k", bson.D{{"$in", keys}}}}}}}, {"$inc", bson.D{{"rev", 1}}}})
	return err
}

func (w *worker) transaction(body func(ctx context.Context) (any, error)) (any, error) {
	s, err := w.client.StartSession()
	if err != nil {
		return nil, err
	}
	defer s.EndSession(bg)
	return s.WithTransaction(bg, body, options.Transaction().SetReadConcern(readconcern.Snapshot()).SetWriteConcern(writeconcern.Majority()))
}

func (w *worker) load(ctx context.Context, id string) (*step, *Run, error) {
	r, err := w.get(ctx, id)
	if err != nil {
		return nil, nil, err
	}
	d, err := w.definition(bg, r.Wf, r.Ver)
	raw, _ := bson.Marshal(r)
	before := &Run{}
	bson.Unmarshal(raw, before)
	return &step{run: r, d: d}, before, err
}

func (w *worker) insert(ctx context.Context, s *step) error {
	s.dress()
	if len(s.ts) > 0 {
		if _, err := w.c("tasks").InsertMany(ctx, s.ts); err != nil {
			return err
		}
	}
	if len(s.es) > 0 {
		if _, err := w.c("events").InsertMany(ctx, s.es); err != nil {
			return err
		}
	}
	return nil
}

func (w *worker) step(t *Task, ev Ev, pays bool, cancel string) (int64, error) {
	drop := func(ctx context.Context) error {
		if cancel == "" {
			return nil
		}
		_, err := w.c("tasks").UpdateOne(ctx, bson.D{{"_id", cancel}, {"status", "ready"}}, bson.D{{"$set", bson.D{{"status", "cancelled"}}}})
		return err
	}
	if t.Mode == "txn" {
		v, err := w.transaction(func(ctx context.Context) (any, error) {
			if err := w.done(ctx, t); err != nil {
				return nil, err
			}
			s, before, err := w.load(ctx, ev.R)
			if err != nil {
				return nil, err
			}
			if !s.advance(ev) {
				return before.Rev, nil
			}
			if ok, err := w.save(ctx, s, before); err != nil {
				return nil, err
			} else if !ok {
				return nil, errors.New("a run changed inside a transaction")
			}
			if pays {
				if err := w.pay(ctx, t, s.d, true); err != nil {
					return nil, err
				}
			}
			if err := w.insert(ctx, s); err != nil {
				return nil, err
			}
			return before.Rev + 1, drop(ctx)
		})
		if err != nil {
			return 0, err
		}
		return v.(int64), nil
	}
	for {
		s, before, err := w.load(bg, ev.R)
		if err != nil {
			return 0, err
		}
		if pays {
			if err := w.pay(bg, t, s.d, false); err != nil {
				return 0, err
			}
			pays = false
		}
		if s.advance(ev) {
			s.run.Outbox = append(s.run.Outbox, s.outbox()...)
			if ok, err := w.save(bg, s, before); err != nil {
				return 0, err
			} else if !ok {
				continue
			}
			s.run.Rev++
		}
		if err := w.flush(s.run); err != nil {
			return 0, err
		}
		if err := drop(bg); err != nil {
			return 0, err
		}
		return s.run.Rev, w.done(bg, t)
	}
}

func (w *worker) begin(id string, d *Def, mode string, parent *Parent, depth int, t *Task) error {
	r := &Run{ID: id, Wf: d.Wf, Ver: d.Ver, Status: "running", Mode: mode, Rev: 1, Order: []string{}, Waiting: []string{}, Outbox: []Out{}, Parent: parent, Depth: depth, Nodes: map[string]State{}}
	for _, n := range d.Nodes {
		r.Nodes[n.ID] = State{S: "pending"}
	}
	s := &step{run: r, d: d}
	s.say("begin", "")
	s.schedule()
	if mode == "txn" {
		_, err := w.transaction(func(ctx context.Context) (any, error) {
			if err := w.done(ctx, t); err != nil {
				return nil, err
			}
			if _, err := w.get(ctx, id); err == nil {
				return nil, nil
			} else if !errors.Is(err, mongo.ErrNoDocuments) {
				return nil, err
			}
			if _, err := w.c("runs").InsertOne(ctx, r); err != nil {
				return nil, err
			}
			return nil, w.insert(ctx, s)
		})
		return err
	}
	r.Outbox = s.outbox()
	if _, err := w.c("runs").InsertOne(bg, r); mongo.IsDuplicateKeyError(err) {
		if r, err = w.get(bg, id); err != nil {
			return err
		}
	} else if err != nil {
		return err
	}
	if err := w.flush(r); err != nil {
		return err
	}
	return w.done(bg, t)
}

func (w *worker) perform(t *Task) (int64, error) {
	ev := Ev{What: "step", R: t.R, N: t.N, I: t.I}
	switch t.Kind {
	case "do", "undo":
		if t.Fails < hiccups(t.R, t.N, t.I, t.Kind) {
			return 0, w.putBack(t, 20<<t.Fails, 1)
		}
		x, err := w.c("limits").UpdateOne(bg, bson.D{{"_id", t.Wf}, {"holders.t", bson.D{{"$ne", t.Token}}}, {"$expr", bson.D{{"$lt", bson.A{bson.D{{"$size", "$holders"}}, "$max"}}}}},
			bson.D{{"$push", bson.D{{"holders", bson.D{{"t", t.Token}, {"until", time.Now().Add(4 * lease)}}}}}})
		if err != nil {
			return 0, err
		}
		if x.ModifiedCount != 1 {
			return 0, w.putBack(t, 15, 0)
		}
		defer w.c("limits").UpdateOne(bg, bson.D{{"_id", t.Wf}}, bson.D{{"$pull", bson.D{{"holders", bson.D{{"t", t.Token}}}}}})
		if h(t.R, t.N, t.I, "slow")%100 == 0 {
			for end := time.Now().Add(lease * 14 / 10); time.Now().Before(end); {
				time.Sleep(lease / 4)
				x, err := w.c("tasks").UpdateOne(bg, bson.D{{"_id", t.ID}, {"token", t.Token}}, bson.D{{"$max", bson.D{{"until", time.Now().Add(lease)}}}})
				if err != nil {
					return 0, err
				}
				if x.MatchedCount != 1 {
					return 0, errLost
				}
			}
		}
		if t.Kind == "do" && h(t.R, t.N, t.I, "breaks")%1000 < 12 {
			ev.Out = "broken"
			return w.step(t, ev, false, "")
		}
		ev.Out = map[string]string{"do": "ok", "undo": "undone"}[t.Kind]
		return w.step(t, ev, true, "")
	case "choice":
		r, err := w.get(bg, t.R)
		if err != nil {
			return 0, err
		}
		d, err := w.definition(bg, r.Wf, r.Ver)
		if err != nil {
			return 0, err
		}
		for _, n := range d.Nodes {
			if n.ID == t.N {
				ev.Out = n.Ways[h(t.R, t.N, "way")%len(n.Ways)]
			}
		}
		return w.step(t, ev, false, "")
	case "wait":
		ev.Out = "ok"
		return w.step(t, ev, false, "")
	case "late":
		ev.Out = "late"
		return w.step(t, ev, false, "")
	case "signal":
		ev.Out = "yes"
		return w.step(t, ev, false, t.R+"/"+t.N+"/0/late")
	case "child":
		ev.Out = "undone"
		if t.Out == "completed" {
			ev.Out = "ok"
		}
		return w.step(t, ev, false, "")
	case "undosub":
		return w.step(t, Ev{What: "rollback", R: t.R + "." + t.N}, false, "")
	case "start":
		r, err := w.get(bg, t.R)
		if err != nil {
			return 0, err
		}
		d, err := w.definition(bg, r.Wf, r.Ver)
		if err != nil {
			return 0, err
		}
		for _, n := range d.Nodes {
			if n.ID == t.N {
				c, err := w.definition(bg, n.Child, 1)
				if err != nil {
					return 0, err
				}
				return 0, w.begin(t.R+"."+t.N, c, r.Mode, &Parent{t.R, t.N}, r.Depth+1, t)
			}
		}
	}
	return 0, errors.New("unknown step " + t.Kind)
}

func (w *worker) loop() {
	for {
		t, err := w.claim()
		if err == nil && t == nil {
			time.Sleep(time.Duration(10+rand.Intn(20)) * time.Millisecond)
			continue
		}
		var rev int64
		if err == nil {
			rev, err = w.perform(t)
		}
		if err == nil {
			if rev > 0 {
				run := t.R
				if t.Kind == "undosub" {
					run += "." + t.N
				}
				w.write(map[string]any{"ack": t.ID, "run": run, "rev": rev})
			}
			continue
		}
		if errors.Is(err, errLost) {
			w.write(map[string]any{"lost": t.ID})
			continue
		}
		m := map[string]any{"err": fmt.Sprintf("%T", err), "msg": fmt.Sprintf("%.300s", err.Error())}
		var se mongo.ServerError
		if errors.As(err, &se) {
			if c := se.ErrorCodes(); len(c) > 0 {
				m["code"] = c[0]
			}
		}
		if t != nil {
			m["kind"], m["mode"] = t.Kind, t.Mode
		}
		w.write(m)
		time.Sleep(20 * time.Millisecond)
	}
}

func main() {
	f, err := os.OpenFile(os.Args[3], os.O_APPEND|os.O_CREATE|os.O_WRONLY, 0o644)
	if err != nil {
		panic(err)
	}
	c, err := mongo.Connect(options.Client().ApplyURI(os.Args[1]).SetServerSelectionTimeout(20 * time.Second).SetTimeout(20 * time.Second))
	if err != nil {
		panic(err)
	}
	w := &worker{name: os.Args[2], client: c, log: f}
	w.db = c.Database("wf", options.Database().SetReadConcern(readconcern.Majority()).SetWriteConcern(writeconcern.Majority()))
	for range 3 {
		go w.loop()
	}
	w.loop()
}
