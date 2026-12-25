// The checks with MongoDB's Go driver. usage: drivers <uri>
package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"sync"
	"time"

	"go.mongodb.org/mongo-driver/v2/bson"
	"go.mongodb.org/mongo-driver/v2/mongo"
	"go.mongodb.org/mongo-driver/v2/mongo/options"
)

var ctx = context.Background()

func check(name string, f func() (any, error)) {
	r, err := f()
	if err != nil {
		var we mongo.WriteException
		var ce mongo.CommandError
		switch {
		case errors.As(err, &we) && len(we.WriteErrors) > 0:
			r = fmt.Sprintf("error %d %v", we.WriteErrors[0].Code, we.Labels)
		case errors.As(err, &ce):
			r = fmt.Sprintf("error %d %v", ce.Code, ce.Labels)
		default:
			r = "error " + err.Error()
		}
	}
	fmt.Printf("%s: %v\n", name, r)
}

func all(c *mongo.Cursor, err error) (any, error) {
	if err != nil {
		return nil, err
	}
	var out []bson.D
	err = c.All(ctx, &out)
	return out, err
}

func main() {
	uri := os.Args[1]
	client, err := mongo.Connect(options.Client().ApplyURI(uri))
	if err != nil {
		panic(err)
	}
	defer client.Disconnect(ctx)
	db := client.Database("drv_go")
	if err := db.Drop(ctx); err != nil {
		panic(err)
	}
	c, bank, w := db.Collection("c"), db.Collection("bank"), db.Collection("w")
	inc := func(n int) bson.D { return bson.D{{"$inc", bson.D{{"n", n}}}} }
	id := func(v any) bson.D { return bson.D{{"_id", v}} }
	check("insert", func() (any, error) {
		docs := []any{}
		for i := 0; i < 500; i++ {
			docs = append(docs, bson.D{{"_id", i}, {"a", i % 10}})
		}
		r, err := c.InsertMany(ctx, docs)
		if err != nil {
			return nil, err
		}
		return len(r.InsertedIDs), nil
	})
	check("cursor", func() (any, error) {
		cur, err := c.Find(ctx, bson.D{{"a", bson.D{{"$gt", 5}}}}, options.Find().SetBatchSize(11).SetSort(id(-1)))
		if err != nil {
			return nil, err
		}
		n := 0
		for cur.Next(ctx) {
			var d struct {
				ID int `bson:"_id"`
			}
			if err := cur.Decode(&d); err != nil {
				return nil, err
			}
			n += d.ID
		}
		return n, cur.Err()
	})
	check("update", func() (any, error) {
		r, err := c.UpdateMany(ctx, bson.D{{"a", 1}}, inc(1))
		if err != nil {
			return nil, err
		}
		return []int64{r.MatchedCount, r.ModifiedCount}, nil
	})
	check("duplicate", func() (any, error) { return c.InsertOne(ctx, id(1)) })
	check("nothing found", func() (any, error) {
		err := c.FindOne(ctx, id("no")).Err()
		return errors.Is(err, mongo.ErrNoDocuments), nil
	})
	check("client bulk write", func() (any, error) {
		r, err := client.BulkWrite(ctx, []mongo.ClientBulkWrite{{Database: "drv_go", Collection: "b", Model: mongo.NewClientInsertOneModel().SetDocument(id(1))}, {Database: "drv_go", Collection: "b", Model: mongo.NewClientDeleteOneModel().SetFilter(id(1))}})
		if err != nil {
			return nil, err
		}
		return []int64{r.InsertedCount, r.DeletedCount}, nil
	})
	check("aggregate", func() (any, error) {
		return all(c.Aggregate(ctx, mongo.Pipeline{{{"$group", bson.D{{"_id", "$a"}, {"n", bson.D{{"$sum", 1}}}}}}, {{"$sort", id(1)}}}))
	})
	check("indexes", func() (any, error) {
		if _, err := c.Indexes().CreateOne(ctx, mongo.IndexModel{Keys: bson.D{{"a", 1}}, Options: options.Index().SetName("a1")}); err != nil {
			return nil, err
		}
		l, err := c.Indexes().ListSpecifications(ctx)
		return len(l), err
	})
	check("time limit", func() (any, error) {
		short, stop := context.WithTimeout(ctx, 5*time.Second)
		defer stop()
		n, err := c.CountDocuments(short, bson.D{})
		return n, err
	})
	check("transaction", func() (any, error) {
		if _, err := bank.InsertMany(ctx, []any{bson.D{{"_id", "a"}, {"n", 100}}, bson.D{{"_id", "b"}, {"n", 0}}}); err != nil {
			return nil, err
		}
		s, err := client.StartSession()
		if err != nil {
			return nil, err
		}
		defer s.EndSession(ctx)
		if _, err = s.WithTransaction(ctx, func(t context.Context) (any, error) {
			if _, err := bank.UpdateOne(t, id("a"), inc(-10)); err != nil {
				return nil, err
			}
			return bank.UpdateOne(t, id("b"), inc(10))
		}); err != nil {
			return nil, err
		}
		return all(bank.Find(ctx, bson.D{}, options.Find().SetSort(id(1))))
	})
	check("transactions that conflict", func() (any, error) {
		var wg sync.WaitGroup
		errs := make(chan error, 20)
		for i := 0; i < 20; i++ {
			wg.Add(1)
			go func() {
				defer wg.Done()
				errs <- client.UseSession(ctx, func(t context.Context) error {
					_, err := mongo.SessionFromContext(t).WithTransaction(t, func(t context.Context) (any, error) {
						var d struct{ N int }
						if err := bank.FindOne(t, id("a")).Decode(&d); err != nil {
							return nil, err
						}
						return bank.UpdateOne(t, id("a"), bson.D{{"$set", bson.D{{"n", d.N + 1}}}})
					})
					return err
				})
			}()
		}
		wg.Wait()
		close(errs)
		for err := range errs {
			if err != nil {
				return nil, err
			}
		}
		return all(bank.Find(ctx, id("a")))
	})
	check("change stream", func() (any, error) {
		if _, err := w.InsertOne(ctx, id(0)); err != nil {
			return nil, err
		}
		s, err := w.Watch(ctx, mongo.Pipeline{}, options.ChangeStream().SetMaxAwaitTime(500*time.Millisecond))
		if err != nil {
			return nil, err
		}
		if _, err := w.InsertMany(ctx, []any{id(1), id(2), id(3)}); err != nil {
			return nil, err
		}
		s.Next(ctx)
		out := []any{s.Current.Lookup("documentKey").String()}
		token := s.ResumeToken()
		s.Close(ctx)
		if s, err = w.Watch(ctx, mongo.Pipeline{}, options.ChangeStream().SetResumeAfter(token)); err != nil {
			return nil, err
		}
		defer s.Close(ctx)
		for i := 0; i < 2 && s.Next(ctx); i++ {
			out = append(out, s.Current.Lookup("documentKey").String())
		}
		return out, s.Err()
	})
	check("GridFS", func() (any, error) {
		b := db.GridFSBucket()
		i, err := b.UploadFromStream(ctx, "f", bytes.NewReader(make([]byte, 600000)))
		if err != nil {
			return nil, err
		}
		var out bytes.Buffer
		_, err = b.DownloadToStream(ctx, i, &out)
		return out.Len(), err
	})
	for _, z := range []string{"zlib", "snappy", "zstd"} {
		check("compression "+z, func() (any, error) {
			k, err := mongo.Connect(options.Client().ApplyURI(uri).SetCompressors([]string{z}))
			if err != nil {
				return nil, err
			}
			defer k.Disconnect(ctx)
			return k.Database("drv_go").Collection("c").CountDocuments(ctx, bson.D{{"a", 5}})
		})
	}
}
