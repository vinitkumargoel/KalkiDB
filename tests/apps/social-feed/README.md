# A social network feed on MongoDB and on KalkiDB

One application (`app.mjs`), the same data and the same steps on MongoDB 9.0.9 and on KalkiDB, on 30 December 2026: a follower graph, friend
suggestions, home feeds and ranked feeds, fan-out to timelines, trending topics, comment threads, search in several languages, likes, follows in
transactions, notifications and live updates. The bugs were found on commit `eb23790a` and are fixed since: `node repro.mjs` now shows no difference.

**Result:** 7 bugs in KalkiDB. Six have one theme: the relevance score of a text search (or the distance of `$geoNear`) gets lost, or lands on the
wrong document, between two stages of a pipeline. Everything else gave the same answers.

## The bugs

`node repro.mjs` shows each with both answers.

| | What happens | Effect |
| --- | --- | --- |
| 1 | `$rankFusion` ranks a `$text` input without its text score, although the input sorts by it | **Wrong order without an error**; with a `$limit` in the input the best match is missing |
| 2 | `$scoreFusion` refuses a `$text` input (code 12108712), and fails with `{$score: {score: {$meta: "textScore"}}}` (code 14) | Error |
| 3 | `$redact` doesn't see `{$meta: "textScore"}` or `{$meta: "geoNearDistance"}` | **Documents are missing without an error** |
| 4 | Documents made by `$densify` after a text search get the text score of a neighbour | **Wrong scores and order without an error** |
| 5 | After `$score`, `{$meta: "textScore"}` and `{$meta: "geoNearDistance"}` are no longer available (code 40218) | Error |
| 6 | `$unionWith` of a text search and a `$geoNear`, then `$group` or `$bucket` by the score of one of them: code 40218, where MongoDB takes it as missing | Error |
| 7 | The collation `zh@collation=stroke` is refused (code 2). `src/types/collation/options.rs` takes `zh_Hant` as its only name | Error |

1 to 6 had one cause: each stage kept, dropped or passed on what is known of a document in its own way. `src/pipeline/known.rs` now has the
rule for every stage, and `tests/answers/cases/meta.py` checks each stage behind each source of a score.

## What was run

The numbers are those from before the fixes.

| Part | What it does | Differences |
| --- | --- | --- |
| `run.mjs` | 28 kinds of reads and 12 of writes, 546 steps for each seed, then all data and all indexes compared; 48 clients at once; paging while others write; a change stream | 7 |
| `fuzz.mjs` | about 30,000 random reports, searches and updates, also with a default collation, in snapshots and in transactions | none that is a fault |
| `languages.mjs` | 69,000 text searches and string expressions in 15 languages | none |
| `collations.py` | 316 locales, each with 10 sets of options | 7 |
| `ranked.mjs`, `meta.py` | random ranked searches, and pipelines that use scores and distances | 1 to 6 |
| `hard.mjs` | 8 rules that must hold with many clients, such as "likes moved between posts never appear or vanish" | none |
| `oneself.mjs` | KalkiDB against itself: 91,000 changes by 20 clients, 606 questions each asked in 7 ways, also after stops and kills | none |
| `crash.mjs` | 8 times `kill -9` while a post goes viral, 18,000 likes | none lost, all counters right |
| `scale.mjs` | 43 cases of a grown network: 150,000 followers of one star, a chain of 30,000, lists of 60,000 | none |
| `busy.mjs` | reports while 1,500 updates a second run | (times only) |

KalkiDB was faster in nearly all of the steps, mostly 1.3 to 3 times with one client.

## Where MongoDB is the odd one

Seen on the way, not faults of KalkiDB:

- `$setWindowFields` with `$rank` after `$densify` with partitions fails in MongoDB with code 9973200.
- `$sort` by text score and then `$group` or `$count` fails in MongoDB with code 16410 (`$computed0`).
- A text score that `$redact` is the first to ask for is missing in MongoDB, without an error, so `$redact` drops everything (`meta.py` shows these).
- A `$sort` by a text score that is not there is an error in KalkiDB. MongoDB leaves the sort out when another `$sort` follows, and the error with it.
- MongoDB takes the locale `zh@collation=stroke` only until somebody uses `zh_Hant`, and refuses it from then on. KalkiDB always takes it (bug 7).
- `$bottom` by a field in a list, after some filters, gives another document than a sort does.
- With `numericOrdering`, `$gt` can leave out a text such as `9०ñ` that its own sort and its own index put behind.
- Which spelling names a group of texts that a collation calls equal, and which error comes first when a filter has a mistake in it, are left open by both.

## Run it

```bash
npm install; pip install pymongo
docker run -d --network host mongo:9.0.9 --port 27301 --bind_ip 127.0.0.1 --replSet rs0
kalkidb --port 27302 --dbpath /tmp/feed --replSet rs0 --dashboard off     # then replSetInitiate on each, with 127.0.0.1 and its port as the member
node repro.mjs
node run.mjs 1                                                            # the number is the seed
DBNAME=social_fuzz node seed.mjs; DBNAME=social_fuzz node fuzz.mjs 1 50   # seed, seconds; WRITES=0.5 mixes updates in, MODE=snapshot or txn
node languages.mjs 1 40; node hard.mjs kalkidb; node scale.mjs a          # a, b or c
node crash.mjs <kalkidb>; node oneself.mjs <kalkidb> 1
```

All of them make and drop databases of their own, named `social_...`, `m<seed>`, `coll` and so on: use servers that hold nothing else.
