// The commands that Appsmith sends for its main operations, sent straight to a database, by many connections at once.
// usage: dbload -port 27018 [-people 64] [-seconds 5] [-warm 2] [-only a,b]   on a database made by ../seed.py. One line of JSON for each operation.
package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"math/rand"
	"os"
	"sort"
	"strings"
	"sync"
	"time"

	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"
	"go.mongodb.org/mongo-driver/v2/mongo/options"
)

type tenant struct {
	app, ws, page, user, email string
	appID, pageID              bson.ObjectID
	groups                     bson.A
	pageDoc, actionDoc         bson.D
	actions                    []bson.D
	pages                      []bson.D
	appDoc                     bson.D
}

var ctx = context.Background()
var db *mongo.Database
var client *mongo.Client

func check(e error) {
	if e != nil {
		fmt.Fprintln(os.Stderr, e)
		os.Exit(1)
	}
}
func and(v ...any) bson.D { return bson.D{{Key: "$and", Value: bson.A(v)}} }
func is(k string, v any) bson.D { return bson.D{{Key: k, Value: v}} }
func in(v bson.A) bson.D { return is("$in", v) }

// what Appsmith adds to almost every filter: not deleted, and with a role that may
func live() bson.D {
	return and(and(and(is("$or", bson.A{and(is("deleted", is("$exists", false))), and(is("deleted", false))})), and(is("deletedAt", nil))))
}
func may(t *tenant, what string) bson.D { return is("policyMap."+what+".permissionGroups", in(t.groups)) }

func find(c string, f any, o ...options.Lister[options.FindOptions]) int {
	cur, e := db.Collection(c).Find(ctx, f, append(o, options.Find().SetBatchSize(10000))...)
	if e != nil {
		panic(e)
	}
	n := 0
	for cur.Next(ctx) {
		n++
	}
	if e := cur.Err(); e != nil {
		panic(e)
	}
	return n
}
func want(n int, what string) {
	if n == 0 {
		panic("found nothing: " + what)
	}
}
func set(d bson.D, k string, v any) bson.D {
	out := append(bson.D{}, d...)
	for i := range out {
		if out[i].Key == k {
			out[i].Value = v
			return out
		}
	}
	return append(out, bson.E{Key: k, Value: v})
}
func must(e error) {
	if e != nil {
		panic(e)
	}
}

var two = options.Find().SetLimit(2)

func session(t *tenant) {
	want(find("user", and(and(is("email", t.email)), live()), two), "user")
	find("userData", and(is("userId", t.user), live()), two)
	want(find("permissionGroup", and(and(is("assignedToUserIds", t.user)), live())), "roles")
}
func home(t *tenant) {
	want(find("workspace", and(live(), may(t, "read:workspaces"))), "workspaces")
	want(find("application", and(and(is("workspaceId", t.ws)), live(), may(t, "read:applications"))), "applications")
}
func editor(t *tenant) {
	want(find("application", and(is("_id", t.appID), live(), may(t, "read:applications")), two), "application")
	want(find("newPage", and(and(is("applicationId", t.app)), live(), may(t, "read:pages"))), "pages")
	want(find("newAction", and(and(is("applicationId", t.app), is("pluginType", is("$ne", "JS")), is("unpublishedAction.deletedAt", nil)), live(), may(t, "read:actions"))), "queries")
	find("actionCollection", and(and(is("applicationId", t.app), is("unpublishedCollection.deletedAt", nil)), live(), may(t, "read:actions")))
	want(find("datasource", and(and(is("workspaceId", t.ws)), live(), may(t, "read:datasources"))), "data sources")
	find("theme", and(and(is("$or", bson.A{and(is("applicationId", t.app)), and(is("isSystemTheme", true))})), live()))
}
func page(t *tenant) { want(find("newPage", and(is("_id", t.pageID), live(), may(t, "read:pages")), two), "page") }
func saveLayout(t *tenant) {
	page(t)
	_, e := db.Collection("newPage").ReplaceOne(ctx, is("_id", t.pageID), set(t.pageDoc, "updatedAt", time.Now()))
	must(e)
	r, e := db.Collection("application").UpdateOne(ctx, and(is("_id", t.appID), live(), may(t, "manage:applications")), is("$set", bson.D{{Key: "lastEditedAt", Value: time.Now()}, {Key: "isManualUpdate", Value: true}, {Key: "modifiedBy", Value: t.email}, {Key: "updatedAt", Value: time.Now()}}))
	must(e)
	want(int(r.MatchedCount), "application to change")
}
func saveQuery(t *tenant) {
	id := t.actionDoc[0].Value
	want(find("newAction", and(is("_id", id), live(), may(t, "manage:actions")), two), "query")
	_, e := db.Collection("newAction").ReplaceOne(ctx, is("_id", id), set(t.actionDoc, "updatedAt", time.Now()))
	must(e)
}
func publish(t *tenant) {
	cur, e := db.Collection("newAction").Aggregate(ctx, bson.A{is("$match", is("applicationId", t.app)), is("$match", and(live(), may(t, "manage:actions"))),
		is("$project", bson.D{{Key: "applicationId", Value: 1}, {Key: "workspaceId", Value: 1}, {Key: "pluginType", Value: 1}, {Key: "unpublishedAction", Value: 1}, {Key: "baseId", Value: 1}})})
	must(e)
	var all []bson.D
	must(cur.All(ctx, &all))
	want(len(all), "queries to publish")
	var w []mongo.WriteModel
	for _, a := range all {
		for _, f := range a {
			if f.Key == "unpublishedAction" {
				w = append(w, mongo.NewUpdateOneModel().SetFilter(is("_id", a[0].Value)).SetUpdate(is("$set", bson.D{{Key: "publishedAction", Value: f.Value}, {Key: "updatedAt", Value: time.Now()}})))
			}
		}
	}
	_, e = db.Collection("newAction").BulkWrite(ctx, w)
	must(e)
	_, e = db.Collection("application").UpdateOne(ctx, is("_id", t.appID), is("$set", is("lastDeployedAt", time.Now())))
	must(e)
}
func importApp(t *tenant) {
	id := bson.NewObjectID()
	again := func(ds []bson.D) []any {
		var o []any
		for _, d := range ds {
			n := bson.NewObjectID()
			o = append(o, set(set(set(d, "_id", n), "applicationId", id.Hex()), "baseId", n.Hex()))
		}
		return o
	}
	s, e := client.StartSession()
	must(e)
	defer s.EndSession(ctx)
	_, e = s.WithTransaction(ctx, func(c context.Context) (any, error) {
		if _, e := db.Collection("application").CountDocuments(c, and(and(is("workspaceId", t.ws), is("name", id.Hex())), live(), may(t, "manage:applications"))); e != nil {
			return nil, e
		}
		if _, e := db.Collection("application").InsertOne(c, set(set(t.appDoc, "_id", id), "name", id.Hex())); e != nil {
			return nil, e
		}
		if _, e := db.Collection("newPage").InsertMany(c, again(t.pages)); e != nil {
			return nil, e
		}
		return db.Collection("newAction").InsertMany(c, again(t.actions))
	})
	must(e)
	// Appsmith only marks them as deleted. Here they go, so that the data stays as large as it was
	for _, c := range []string{"newAction", "newPage"} {
		r, e := db.Collection(c).DeleteMany(ctx, is("applicationId", id.Hex()))
		must(e)
		want(int(r.DeletedCount), c+" to delete")
	}
	_, e = db.Collection("application").DeleteOne(ctx, is("_id", id))
	must(e)
}
func search(t *tenant) {
	word := []string{"Sample", "test", "zebra", "App"}[rand.Intn(4)]
	find("application", and(and(is("$or", bson.A{and(is("name", bson.Regex{Pattern: ".*\\Q" + word + "\\E.*", Options: "i"}))})), live(), may(t, "read:applications")), options.Find().SetSort(is("updatedAt", -1)))
	find("workspace", and(and(is("name", bson.Regex{Pattern: ".*\\Q" + word + "\\E.*", Options: "i"})), live(), may(t, "read:workspaces")), options.Find().SetSort(is("updatedAt", -1)))
}

// what a customer's own page asks of a database: Appsmith passes it on
func report(t *tenant) {
	cur, e := db.Collection("newAction").Aggregate(ctx, bson.A{is("$group", bson.D{{Key: "_id", Value: "$pluginType"}, {Key: "n", Value: is("$sum", 1)}, {Key: "last", Value: is("$max", "$updatedAt")}}), is("$sort", is("n", -1))})
	must(e)
	var all []bson.D
	must(cur.All(ctx, &all))
	want(len(all), "groups")
}

func main() {
	port, people, secs, warm := flag.Int("port", 27018, ""), flag.Int("people", 64, "connections that are busy at once"), flag.Float64("seconds", 5, ""), flag.Float64("warm", 2, "")
	only := flag.String("only", "", "")
	flag.Parse()
	var e error
	client, e = mongo.Connect(options.Client().ApplyURI(fmt.Sprintf("mongodb://127.0.0.1:%d/?replicaSet=rs0&maxPoolSize=%d", *port, *people+4)))
	check(e)
	db = client.Database("appsmith")
	r := rand.New(rand.NewSource(1))
	var ts []*tenant
	for len(ts) < 400 {
		t := &tenant{}
		check(db.Collection("user").FindOne(ctx, is("email", fmt.Sprintf("u%012d@example.com", 1000+r.Intn(5000)))).Decode(&t.appDoc))
		for _, f := range t.appDoc {
			switch f.Key {
			case "_id":
				t.user = f.Value.(bson.ObjectID).Hex()
			case "email":
				t.email = f.Value.(string)
			}
		}
		cur, e := db.Collection("permissionGroup").Find(ctx, is("assignedToUserIds", t.user))
		check(e)
		var gs []bson.M
		check(cur.All(ctx, &gs))
		for _, g := range gs {
			t.groups = append(t.groups, g["_id"].(bson.ObjectID).Hex())
		}
		cur, e = db.Collection("application").Find(ctx, may(t, "read:applications"))
		check(e)
		var as []bson.D
		check(cur.All(ctx, &as))
		for _, a := range as {
			id := a[0].Value.(bson.ObjectID)
			cur, e = db.Collection("newAction").Find(ctx, is("applicationId", id.Hex()))
			check(e)
			var ns []bson.D
			check(cur.All(ctx, &ns))
			if len(ns) > len(t.actions) {
				t.actions, t.actionDoc, t.appDoc, t.appID, t.app = ns, ns[0], a, id, id.Hex()
			}
		}
		for _, f := range t.appDoc {
			if f.Key == "workspaceId" {
				t.ws = f.Value.(string)
			}
		}
		cur, e = db.Collection("newPage").Find(ctx, is("applicationId", t.app))
		check(e)
		check(cur.All(ctx, &t.pages))
		t.pageDoc = t.pages[0]
		t.pageID = t.pageDoc[0].Value.(bson.ObjectID)
		t.page = t.pageID.Hex()
		ts = append(ts, t)
	}
	ops := []struct {
		name string
		f    func(*tenant)
	}{{"sign-in check", session}, {"home page", home}, {"open the editor", editor}, {"load one page", page}, {"save a page", saveLayout}, {"save a query", saveQuery}, {"publish", publish}, {"import and delete an app", importApp}, {"search by name", search}, {"report over all queries", report}}
	for _, o := range ops {
		if *only != "" && !strings.Contains(","+*only+",", ","+o.name+",") {
			continue
		}
		var wg sync.WaitGroup
		times := make([][]float64, *people)
		errs := make([]string, *people)
		began := time.Now()
		from, to := began.Add(time.Duration(*warm*1e9)), began.Add(time.Duration((*warm+*secs)*1e9))
		for p := range *people {
			wg.Add(1)
			go func() {
				defer wg.Done()
				defer func() {
					if x := recover(); x != nil {
						errs[p] = fmt.Sprint(x)
					}
				}()
				// each has tenants of its own, so that nobody waits for another's document
				own := ts[p*len(ts) / *people : (p+1)*len(ts) / *people]
				for {
					a := time.Now()
					if a.After(to) {
						return
					}
					o.f(own[rand.Intn(len(own))])
					if b := time.Now(); a.After(from) && b.Before(to) {
						times[p] = append(times[p], b.Sub(a).Seconds()*1000)
					}
				}
			}()
		}
		wg.Wait()
		var all []float64
		for _, t := range times {
			all = append(all, t...)
		}
		sort.Float64s(all)
		bad := ""
		for _, e := range errs {
			if e != "" {
				bad = e
			}
		}
		if len(all) == 0 {
			all = []float64{0}
		}
		at := func(q float64) float64 { return all[min(len(all)-1, int(q*float64(len(all))))] }
		j, _ := json.Marshal(map[string]any{"op": o.name, "people": *people, "per_second": float64(len(all)) / *secs, "p50": at(0.5), "p99": at(0.99), "error": bad})
		fmt.Println(string(j))
	}
}
