package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"strings"
	"time"

	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"
	"go.mongodb.org/mongo-driver/v2/mongo/options"
	"go.mongodb.org/mongo-driver/v2/mongo/readconcern"
	"go.mongodb.org/mongo-driver/v2/mongo/readpref"
	"go.mongodb.org/mongo-driver/v2/mongo/writeconcern"
)

type D = bson.D
type A = bson.A

// Couriers: places, shifts, tracks, assignments, and what the driver offers beside plain writes.
func feature(client *mongo.Client, uri string) {
	db := client.Database("food_go")
	db.Drop(ctx)
	cs := db.Collection("couriers")
	base := time.Date(2026, 3, 1, 8, 0, 0, 0, time.UTC)
	docs := []any{}
	for i := 0; i < 200; i++ {
		docs = append(docs, D{{"_id", i}, {"name", fmt.Sprintf("Courier %02d", i%37)}, {"zone", []string{"north", "south", "east", "west"}[i%4]}, {"rating", float64(i%50) / 10}, {"free", i%3 != 0},
			{"at", D{{"type", "Point"}, {"coordinates", A{77.5 + float64(i%20)/100, 12.9 + float64(i/20)/100}}}}, {"shifts", A{D{{"from", base.Add(time.Duration(i) * time.Hour)}, {"hours", i % 9}}, D{{"from", base.Add(time.Duration(i+24) * time.Hour)}, {"hours", i % 5}}}}, {"skills", []string{"bike", "car", "cold"}[:i%4%3+1]}})
	}
	show("insert", func() (any, error) { r, err := cs.InsertMany(ctx, docs); return len(r.InsertedIDs), err })
	show("indexes", func() (any, error) {
		return cs.Indexes().CreateMany(ctx, []mongo.IndexModel{
			{Keys: D{{"at", "2dsphere"}, {"free", 1}}}, {Keys: D{{"zone", 1}, {"rating", -1}}, Options: options.Index().SetPartialFilterExpression(D{{"free", true}})},
			{Keys: D{{"name", 1}}, Options: options.Index().SetCollation(&options.Collation{Locale: "en", Strength: 2})}, {Keys: D{{"shifts.from", 1}}}, {Keys: D{{"$**", 1}}, Options: options.Index().SetWildcardProjection(D{{"skills", 1}, {"rating", 1}})}})
	})
	show("list indexes", func() (any, error) { return all(cs.Indexes().List(ctx)) })
	show("near", func() (any, error) {
		return all(cs.Aggregate(ctx, A{D{{"$geoNear", D{{"near", D{{"type", "Point"}, {"coordinates", A{77.553, 12.947}}}}, {"distanceField", "m"}, {"maxDistance", 2500}, {"query", D{{"free", true}}}, {"key", "at"}}}}, D{{"$project", D{{"m", D{{"$round", A{"$m", 3}}}}, {"zone", 1}}}}, D{{"$limit", 8}}}))
	})
	show("within", func() (any, error) {
		return cs.CountDocuments(ctx, D{{"at", D{{"$geoWithin", D{{"$centerSphere", A{A{77.55, 12.95}, 0.0004}}}}}}})
	})
	show("collation", func() (any, error) {
		return all(cs.Find(ctx, D{{"name", "COURIER 05"}}, options.Find().SetCollation(&options.Collation{Locale: "en", Strength: 2}).SetSort(D{{"_id", 1}}).SetProjection(D{{"name", 1}})))
	})
	show("assign", func() (any, error) {
		var o D
		err := cs.FindOneAndUpdate(ctx, D{{"free", true}, {"zone", "north"}}, A{D{{"$set", D{{"free", false}, {"load", D{{"$add", A{D{{"$ifNull", A{"$load", 0}}}, 1}}}}}}}}, options.FindOneAndUpdate().SetSort(D{{"rating", -1}, {"_id", 1}}).SetReturnDocument(options.After).SetProjection(D{{"shifts", 0}})).Decode(&o)
		return o, err
	})
	show("array filters", func() (any, error) {
		r, err := cs.UpdateMany(ctx, D{{"zone", "east"}}, D{{"$inc", D{{"shifts.$[s].hours", 2}}}, {"$currentDate", D{{"seen", D{{"$type", "timestamp"}}}}}}, options.UpdateMany().SetArrayFilters([]any{D{{"s.hours", D{{"$lt", 3}}}}}))
		return A{r.MatchedCount, r.ModifiedCount, r.UpsertedCount}, err
	})
	show("client bulk", func() (any, error) {
		w := []mongo.ClientBulkWrite{
			{Database: "food_go", Collection: "couriers", Model: mongo.NewClientUpdateOneModel().SetFilter(D{{"_id", 500}}).SetUpdate(D{{"$setOnInsert", D{{"zone", "new"}}}}).SetUpsert(true)},
			{Database: "food_go", Collection: "couriers", Model: mongo.NewClientInsertOneModel().SetDocument(D{{"_id", 1}})},
			{Database: "food_go", Collection: "log", Model: mongo.NewClientInsertOneModel().SetDocument(D{{"_id", 1}, {"x", 1}})},
			{Database: "food_go", Collection: "log", Model: mongo.NewClientReplaceOneModel().SetFilter(D{{"_id", 1}}).SetReplacement(D{{"y", 1}})},
			{Database: "food_go", Collection: "couriers", Model: mongo.NewClientDeleteManyModel().SetFilter(D{{"_id", D{{"$gte", 190}, {"$lt", 200}}}})},
			{Database: "food_go", Collection: "log", Model: mongo.NewClientUpdateOneModel().SetFilter(D{{"y", 1}}).SetSort(D{{"_id", -1}}).SetUpdate(D{{"$set", D{{"z", int64(1)}}}})}}
		r, err := client.BulkWrite(ctx, w, options.ClientBulkWrite().SetOrdered(false).SetVerboseResults(true))
		var be mongo.ClientBulkWriteException
		if errors.As(err, &be) {
			var es A
			for i, e := range be.WriteErrors {
				es = append(es, A{i, e.Code, e.Message})
			}
			r = be.PartialResult
			return A{es, r.InsertedCount, r.MatchedCount, r.ModifiedCount, r.UpsertedCount, r.DeletedCount, len(r.UpdateResults), len(r.InsertResults)}, nil
		}
		return r, err
	})
	show("client bulk of 25 MB", func() (any, error) {
		var w []mongo.ClientBulkWrite
		for i := 0; i < 25; i++ {
			w = append(w, mongo.ClientBulkWrite{Database: "food_go", Collection: "big", Model: mongo.NewClientInsertOneModel().SetDocument(D{{"_id", i}, {"p", strings.Repeat("x", 1<<20)}})})
		}
		r, err := client.BulkWrite(ctx, w)
		return r.InsertedCount, err
	})
	show("raw batches", func() (any, error) {
		c, err := db.Collection("big").Find(ctx, D{}, options.Find().SetSort(D{{"_id", 1}}).SetBatchSize(7))
		if err != nil {
			return nil, err
		}
		n := A{c.RemainingBatchLength()}
		for c.Next(ctx) {
			if c.RemainingBatchLength() == 0 {
				n = append(n, c.Current.Lookup("_id"))
			}
		}
		return n, c.Err()
	})
	show("time series", func() (any, error) {
		if err := db.CreateCollection(ctx, "tracks", options.CreateCollection().SetTimeSeriesOptions(options.TimeSeries().SetTimeField("t").SetMetaField("c").SetGranularity("seconds")).SetExpireAfterSeconds(1<<30)); err != nil {
			return nil, err
		}
		var ts []any
		for i := 0; i < 2000; i++ {
			ts = append(ts, D{{"t", base.Add(time.Duration(i*7) * time.Second)}, {"c", i % 5}, {"v", float64(i%40) / 2}, {"_id", i}})
		}
		if _, err := db.Collection("tracks").InsertMany(ctx, ts); err != nil {
			return nil, err
		}
		return all(db.Collection("tracks").Aggregate(ctx, A{
			D{{"$setWindowFields", D{{"partitionBy", "$c"}, {"sortBy", D{{"t", 1}}}, {"output", D{{"km", D{{"$integral", D{{"input", "$v"}, {"unit", "hour"}}}, {"window", D{{"documents", A{"unbounded", "current"}}}}}}, {"slow", D{{"$min", "$v"}, {"window", D{{"range", A{-2, 0}}, {"unit", "minute"}}}}}}}}}},
			D{{"$group", D{{"_id", D{{"c", "$c"}, {"h", D{{"$dateTrunc", D{{"date", "$t"}, {"unit", "hour"}}}}}}}, {"km", D{{"$max", D{{"$round", A{"$km", 4}}}}}}, {"slow", D{{"$avg", "$slow"}}}, {"n", D{{"$sum", 1}}}}}}, D{{"$sort", D{{"_id", 1}}}}}))
	})
	show("structs", func() (any, error) {
		type shift struct {
			From  time.Time
			Hours int
		}
		type courier struct {
			ID     int `bson:"_id"`
			Name   string
			Shifts []shift
			Extra  map[string]any `bson:",inline"`
		}
		var c []courier
		cur, err := cs.Find(ctx, D{{"shifts", D{{"$elemMatch", D{{"hours", D{{"$gte", 7}}}, {"from", D{{"$gt", base.Add(100 * time.Hour)}}}}}}}}, options.Find().SetSort(D{{"_id", 1}}).SetLimit(5))
		if err == nil {
			err = cur.All(ctx, &c)
		}
		s := ""
		for _, x := range c {
			s += fmt.Sprint(x.ID, x.Name, x.Shifts[0].Hours, x.Extra["zone"], ";")
		}
		return s, err
	})
	show("comment, let, max time", func() (any, error) {
		return all(cs.Find(ctx, D{{"$expr", D{{"$gt", A{"$rating", "$$r"}}}}}, options.Find().SetLet(D{{"r", 4.8}}).SetComment(D{{"trace", "x"}}).SetSort(D{{"_id", 1}}).SetProjection(D{{"rating", 1}}).SetMax(D{{"_id", 150}}).SetHint(D{{"_id", 1}})))
	})
	show("deadline", func() (any, error) {
		c, stop := context.WithTimeout(ctx, 300*time.Millisecond)
		defer stop()
		_, err := cs.CountDocuments(c, D{{"$where", "sleep(20) || true"}})
		return mongo.IsTimeout(err), nil
	})
	show("change stream", func() (any, error) {
		s, err := client.Watch(ctx, A{D{{"$match", D{{"ns.db", "food_go"}}}}}, options.ChangeStream().SetFullDocument("updateLookup").SetShowExpandedEvents(true).SetMaxAwaitTime(200*time.Millisecond))
		if err != nil {
			return nil, err
		}
		defer s.Close(ctx)
		cs.UpdateOne(ctx, D{{"_id", 2}}, D{{"$push", D{{"skills", D{{"$each", A{"van", "bike"}}, {"$slice", -2}}}}}, {"$unset", D{{"free", 1}}}})
		cs.ReplaceOne(ctx, D{{"_id", 3}}, D{{"zone", "moved"}})
		cs.DeleteOne(ctx, D{{"_id", 4}})
		db.Collection("fresh").InsertOne(ctx, D{{"_id", 1}})
		db.Collection("fresh").Indexes().CreateOne(ctx, mongo.IndexModel{Keys: D{{"q", 1}}, Options: options.Index().SetUnique(true)})
		db.RunCommand(ctx, D{{"collMod", "fresh"}, {"index", D{{"name", "q_1"}, {"hidden", true}}}})
		db.Collection("fresh").Drop(ctx)
		out := A{}
		for len(out) < 8 {
			if !s.Next(ctx) {
				return out, s.Err()
			}
			var e bson.M
			s.Decode(&e)
			delete(e, "_id")
			delete(e, "clusterTime")
			delete(e, "wallTime")
			delete(e, "collectionUUID")
			var d D
			for _, k := range []string{"operationType", "ns", "documentKey", "updateDescription", "operationDescription", "stateBeforeChange", "nsType"} {
				if v, ok := e[k]; ok {
					d = append(d, bson.E{Key: k, Value: v})
				}
			}
			if d[0].Value == "create" || d[0].Value == "modify" {
				d = d[:2]
			}
			out = append(out, d)
		}
		return out, nil
	})
	show("transaction with options", func() (any, error) {
		s, err := client.StartSession(options.Session().SetSnapshot(false).SetDefaultTransactionOptions(options.Transaction().SetReadConcern(readconcern.Snapshot()).SetWriteConcern(writeconcern.Majority())))
		if err != nil {
			return nil, err
		}
		defer s.EndSession(ctx)
		tries := 0
		return s.WithTransaction(ctx, func(c context.Context) (any, error) {
			tries++
			var d D
			if err := cs.FindOne(c, D{{"_id", 6}}, options.FindOne().SetProjection(D{{"rating", 1}})).Decode(&d); err != nil {
				return nil, err
			}
			if tries == 1 {
				cs.UpdateOne(ctx, D{{"_id", 6}}, D{{"$set", D{{"rating", 1.5}}}})
			}
			_, err := cs.UpdateOne(c, D{{"_id", 6}}, D{{"$inc", D{{"rating", 1}}}})
			return A{tries, d}, err
		})
	})
	show("snapshot session", func() (any, error) {
		s, _ := client.StartSession(options.Session().SetSnapshot(true))
		defer s.EndSession(ctx)
		c := mongo.NewSessionContext(ctx, s)
		a, err := cs.CountDocuments(c, D{{"zone", "west"}})
		if err != nil {
			return nil, err
		}
		cs.DeleteOne(ctx, D{{"_id", 7}})
		b, err := cs.CountDocuments(c, D{{"zone", "west"}})
		return A{a, b}, err
	})
	for _, z := range []string{"snappy", "zlib", "zstd"} {
		show("compression "+z, func() (any, error) {
			k, err := mongo.Connect(options.Client().ApplyURI(uri).SetCompressors([]string{z}).SetMinPoolSize(3).SetMaxConnecting(1))
			if err != nil {
				return nil, err
			}
			defer k.Disconnect(ctx)
			if _, err := k.Database("food_go").Collection("z"+z).InsertMany(ctx, []D{{{"_id", 1}, {"s", strings.Repeat("abc", 3000000)}}, {{"_id", 2}, {"s", strings.Repeat("é", 2000000)}}}); err != nil {
				return nil, err
			}
			var d struct{ S string }
			err = k.Database("food_go").Collection("z"+z).FindOne(ctx, D{{"_id", 2}}).Decode(&d)
			return len(d.S), err
		})
	}
	show("GridFS", func() (any, error) {
		b := db.GridFSBucket(options.GridFSBucket().SetName("photos").SetChunkSizeBytes(1000))
		id, err := b.UploadFromStream(ctx, "door.jpg", bytes.NewReader(bytes.Repeat([]byte{1, 2, 3}, 5001)), options.GridFSUpload().SetMetadata(D{{"order", 5}}))
		if err != nil {
			return nil, err
		}
		s, err := b.OpenDownloadStream(ctx, id)
		if err != nil {
			return nil, err
		}
		s.Skip(14000)
		rest, err := io.ReadAll(s)
		if err != nil {
			return nil, err
		}
		return len(rest), b.Rename(ctx, id, "gate.jpg")
	})
	show("secondary preferred, linearizable", func() (any, error) {
		a, err := client.Database("food_go", options.Database().SetReadPreference(readpref.SecondaryPreferred())).Collection("couriers").CountDocuments(ctx, D{})
		if err != nil {
			return nil, err
		}
		var d D
		err = client.Database("food_go", options.Database().SetReadConcern(readconcern.Linearizable())).Collection("couriers").FindOne(ctx, D{{"_id", 9}}, options.FindOne().SetProjection(D{{"zone", 1}})).Decode(&d)
		return A{a, d}, err
	})
	show("unacknowledged", func() (any, error) {
		_, err := client.Database("food_go", options.Database().SetWriteConcern(writeconcern.Unacknowledged())).Collection("w0").InsertOne(ctx, D{{"_id", 1}})
		time.Sleep(200 * time.Millisecond)
		n, _ := db.Collection("w0").CountDocuments(ctx, D{})
		return A{err == nil, n}, nil
	})
	show("validator", func() (any, error) {
		db.CreateCollection(ctx, "strict", options.CreateCollection().SetValidator(D{{"$jsonSchema", D{{"required", A{"zone"}}, {"properties", D{{"zone", D{{"enum", A{"n", "s"}}}}, {"at", D{{"bsonType", "object"}, {"additionalProperties", false}, {"properties", D{{"x", D{{"minimum", 0}}}}}}}}}}}}))
		_, err := db.Collection("strict").InsertOne(ctx, D{{"_id", 1}, {"zone", "q"}, {"at", D{{"x", -1}, {"y", 1}}}})
		var we mongo.WriteException
		if errors.As(err, &we) {
			return A{we.WriteErrors[0].Code, we.WriteErrors[0].Message, we.WriteErrors[0].Details}, nil
		}
		return nil, err
	})
}
