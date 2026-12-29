import json, statistics as S
j = json.load(open("part.json")); body = open("part.md").read(); I = "https://github.com/vinitkumargoel/KalkiDB/issues/"
def q(c): return [(r[f"connections_{c}"]["per_second"], r) for r in j["queries"] if f"connections_{c}" in r]
sm = {}
for c in (1, 64):
    l = [x["kalkidb_better"] for x, _ in q(c)]; sm[f"queries_{c}"] = {"kinds": len(l), "median_times": round(S.median(l), 1), "faster": sum(x > 1 for x in l), "slower": [f"{r['index']}.{r['query']} {x['kalkidb_better']}" for x, r in q(c) if x["kalkidb_better"] < 1]}
b = [x["seconds"] for x in j["build"]]; sm["build"] = {"kinds": len(b), "clearly_faster": sum(x["kalkidb_better"] > 1 and not x["rounds_overlap"] for x in b), "clearly_slower": sum(x["kalkidb_better"] < 1 and not x["rounds_overlap"] for x in b), "within_the_spread": sum(x["rounds_overlap"] for x in b)}
print(json.dumps(sm, indent=1)); a = j["answers"]
notes = [
 "17 kinds of index (counting _id), each alone beside _id: single, compound (2 and 3 fields), array, compound inside an array, unique, sparse, partial, hashed, wildcard, text, 2dsphere, 2d, expiring and with a collation. Not measured: compound text, geo, hashed and wildcard indexes, geoHaystack (gone from MongoDB), hidden, clustered collections, how fast expired documents are deleted.",
 "The row 'Match only the second field' is KalkiDB's best and says little about ordinary queries: MongoDB has no plan for it and reads the whole collection, KalkiDB looks under each of the 5 values of the first field. It ran with 1 connection only.",
 "Counts are fast because KalkiDB counts whole leaves of an index. MongoDB looks at each key.",
 "Memory is what an index takes when all of it is in memory. KalkiDB: growth of its own memory (RssAnon) after a restart with the index. MongoDB: the index's bytes in the WiredTiger cache after all of it was read. KalkiDB's indexes always have to be in memory; MongoDB can leave part of an index on disk, so it can work with indexes larger than memory.",
 "Disk: MongoDB's indexSizes after a checkpoint; growth of KalkiDB's .idx file after a clean stop. KalkiDB doesn't save geo indexes, it builds them at each start.",
 "The data itself takes more disk in KalkiDB, which doesn't compress it: 683 MB, MongoDB 520 MB (520 to 625).",
 "Each index costs KalkiDB a larger share of its write speed than MongoDB: an array index takes 70% of its inserts and 27% of MongoDB's. It stays faster in numbers, except for deletes with a text index.",
 "Deletes with a text index: medians 14,071 and 17,584 a second, but the rounds overlap. Deletes concentrated in one part of the collection make KalkiDB slower the more there are: issue 159. The deletes here are 80,000 among the first 100,000 of 180,000 documents, which is that case.",
 "Paging with skip: issue 161. The result varies: in a separate script with a simpler document KalkiDB was ahead (1.0 to 1.4 ms, MongoDB 1.7 to 1.9 ms). One round of 'skip 500' was 3 times as fast as the other two for KalkiDB; the reason is not known.",
 "Counting any of several array values: issue 160.",
 "Order of the servers alternated between rounds. Round 1 was the first complete run of the finished script, for all parts but MongoDB's sizes, which were run again after a mistake in the script. No round was left out.",
 "With 64 connections the load generator's 2 cores may limit KalkiDB in the fastest rows (above 150,000 a second), so its lead there may be larger. The host took CPU time away for 31 s of MongoDB's rounds and 17 s of KalkiDB's, over all rounds.",
 "Everything fits in memory. This says nothing about data larger than memory.",
 "kalkidb_better in the JSON is always 'times as good': speed divided by speed, or MongoDB's time or size divided by KalkiDB's. Below 1, KalkiDB loses. rounds_overlap: the ranges of the two overlap, so the difference isn't certain.",
]
meta = {"scenario": "indexes-sorts", "date": "2026-12-29", "versions": {"kalkidb": "21a66c9, tools/tuned.sh, sha256 5e8f279c589591c004c2fb882bdaa5ef3d1d10bb20bb3803ffcef1cdd266312b", "mongodb": "9.0.9, official Docker image"}, "cpu": "Intel Xeon at 2.30 GHz (family 6, model 167), 4 cores, 15 GB, cloud VM, ext4 on a virtual SSD", "settings": {"documents": 1000000, "document": "about 650 bytes, 17 fields or 18", "server": "2 cores, 8 GB, in the same Docker image, one server at a time", "client": "2 other cores, same machine, own C program that replays the same ready messages, closed loop", "durability": "defaults of both: a power cut may lose the last 100 ms", "options": "KalkiDB: --threads 2 --dashboard off, as in tests/bench/run.py; MongoDB: defaults", "rounds": 3, "seconds_per_query": "0.8 with 1 connection, 1.5 with 64, after a warm-up", "writes_one_index": "collection of 100,000 documents, then 80,000 inserts, updates and deletes, one document for each command", "writes_adding_indexes": "collection of 1 million documents, 80,000 of each"}, "issues": [I + n for n in ("159", "160", "161")]}
json.dump({**meta, "summary": sm, "notes": notes, **j}, open("indexes-sorts.json", "w"), indent=1)
head = f"""# KalkiDB and MongoDB on every kind of index

Median (lowest to highest) of 3 rounds in turns, 29 December 2026. KalkiDB 21a66c9 (tuned build), MongoDB 9.0.9, 1 million documents, 2 cores and 8 GB for each server,
the client on 2 other cores of the same Xeon at 2.3 GHz. Both with their default durability. **Bold**: KalkiDB is slower or larger. `~`: the rounds of the two overlap, so the difference isn't certain.

## In short

- **Same answers.** {a['requests']:,} checks (9,341 requests in each of 3 rounds), before and after writes, gave {a['rows']:,} rows and none differed. {a['identical']:,} had the same content in the same order,
  {a['same_set']} had the same documents in another order where none was asked or where values tie, and {a['same_keys']} (text search, best 20) had the same scores but other documents tied on them. No request failed.
- **Queries:** KalkiDB is faster in {sm['queries_1']['faster']} of {sm['queries_1']['kinds']} kinds with 1 connection (median {sm['queries_1']['median_times']} times) and in {sm['queries_64']['faster']} of {sm['queries_64']['kinds']} with 64 (median {sm['queries_64']['median_times']} times).
- **KalkiDB loses** at counting any of several array values (0.27 and 0.19 times MongoDB's speed), and at paging with `skip` (0.64 to 0.91 times, less certain with 64 connections).
- **Building an index is about even:** clearly faster for {sm['build']['clearly_faster']} kinds, clearly slower for {sm['build']['clearly_slower']} (compound inside an array, unique, 2d), and within the spread for {sm['build']['within_the_spread']}.
- **Memory of an index:** 1.1 to 2.2 times smaller than in MongoDB's cache. On disk about the same: 0.7 to 1.3 times.
- **Writes:** with 8 indexes KalkiDB inserts 26,000 documents a second and MongoDB 7,800, 3.3 times as many. Without any it is 6.1 times: each index costs KalkiDB a larger share of its speed.
- **Deletes with a text index** are the one kind of write where KalkiDB is behind (0.80 times, rounds overlap).

## Notes

""" + "\n".join("- " + n for n in notes) + "\n\n"
open("indexes-sorts.md", "w").write(head + body)
