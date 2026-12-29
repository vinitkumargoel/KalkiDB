# KalkiDB and MongoDB on every kind of index

> **Fixed after these measurements:** paging with `skip`, counts of any of several array values, and mass deletes. [Before and after](after-the-fixes.md)

Median (lowest to highest) of 3 rounds in turns, 29 December 2026. KalkiDB 21a66c9 (tuned build), MongoDB 9.0.9, 1 million documents, 2 cores and 8 GB for each server,
the client on 2 other cores of the same Xeon at 2.3 GHz. Both with their default durability. **Bold**: KalkiDB is slower or larger. `~`: the rounds of the two overlap, so the difference isn't certain.

## In short

- **Same answers.** 28,023 checks (9,341 requests in each of 3 rounds), before and after writes, gave 1,551,705 rows and none differed. 27,392 had the same content in the same order,
  211 had the same documents in another order where none was asked or where values tie, and 420 (text search, best 20) had the same scores but other documents tied on them. No request failed.
- **Queries:** KalkiDB is faster in 46 of 49 kinds with 1 connection (median 2.5 times) and in 45 of 48 with 64 (median 3.6 times).
- **KalkiDB loses** at counting any of several array values (0.27 and 0.19 times MongoDB's speed), and at paging with `skip` (0.64 to 0.91 times, less certain with 64 connections).
- **Building an index is about even:** clearly faster for 4 kinds, clearly slower for 3 (compound inside an array, unique, 2d), and within the spread for 9.
- **Memory of an index:** 1.1 to 2.2 times smaller than in MongoDB's cache. On disk about the same: 0.7 to 1.3 times.
- **Writes:** with 8 indexes KalkiDB inserts 26,000 documents a second and MongoDB 7,800, 3.3 times as many. Without any it is 6.1 times: each index costs KalkiDB a larger share of its speed.
- **Deletes with a text index** are the one kind of write where KalkiDB is behind (0.80 times, rounds overlap).

## Notes

- 17 kinds of index (counting _id), each alone beside _id: single, compound (2 and 3 fields), array, compound inside an array, unique, sparse, partial, hashed, wildcard, text, 2dsphere, 2d, expiring and with a collation. Not measured: compound text, geo, hashed and wildcard indexes, geoHaystack (gone from MongoDB), hidden, clustered collections, how fast expired documents are deleted.
- The row 'Match only the second field' is KalkiDB's best and says little about ordinary queries: MongoDB has no plan for it and reads the whole collection, KalkiDB looks under each of the 5 values of the first field. It ran with 1 connection only.
- Counts are fast because KalkiDB counts whole leaves of an index. MongoDB looks at each key.
- Memory is what an index takes when all of it is in memory. KalkiDB: growth of its own memory (RssAnon) after a restart with the index. MongoDB: the index's bytes in the WiredTiger cache after all of it was read. KalkiDB's indexes always have to be in memory; MongoDB can leave part of an index on disk, so it can work with indexes larger than memory.
- Disk: MongoDB's indexSizes after a checkpoint; growth of KalkiDB's .idx file after a clean stop. KalkiDB doesn't save geo indexes, it builds them at each start.
- The data itself takes more disk in KalkiDB, which doesn't compress it: 683 MB, MongoDB 520 MB (520 to 625).
- Each index costs KalkiDB a larger share of its write speed than MongoDB: an array index takes 70% of its inserts and 27% of MongoDB's. It stays faster in numbers, except for deletes with a text index.
- Deletes with a text index: medians 14,071 and 17,584 a second, but the rounds overlap. Deletes concentrated in one part of the collection make KalkiDB slower the more there are: issue 159. The deletes here are 80,000 among the first 100,000 of 180,000 documents, which is that case.
- Paging with skip: issue 161. The result varies: in a separate script with a simpler document KalkiDB was ahead (1.0 to 1.4 ms, MongoDB 1.7 to 1.9 ms). One round of 'skip 500' was 3 times as fast as the other two for KalkiDB; the reason is not known.
- Counting any of several array values: issue 160.
- Order of the servers alternated between rounds. Round 1 was the first complete run of the finished script, for all parts but MongoDB's sizes, which were run again after a mistake in the script. No round was left out.
- With 64 connections the load generator's 2 cores may limit KalkiDB in the fastest rows (above 150,000 a second), so its lead there may be larger. The host took CPU time away for 31 s of MongoDB's rounds and 17 s of KalkiDB's, over all rounds.
- Everything fits in memory. This says nothing about data larger than memory.
- kalkidb_better in the JSON is always 'times as good': speed divided by speed, or MongoDB's time or size divided by KalkiDB's. Below 1, KalkiDB loses. rounds_overlap: the ranges of the two overlap, so the difference isn't certain.

## Queries, 1 connection, answers per second

| Index | Query | MongoDB | KalkiDB | KalkiDB is |
| --- | --- | --- | --- | --- |
| _id (always there) | Find one by _id | 18,720 (18,339 to 18,732) | 43,202 (41,460 to 43,262) | 2.3x |
| _id (always there) | Find 100 by _id with $in | 1,522 (1,501 to 1,549) | 4,081 (4,077 to 4,208) | 2.7x |
| _id (always there) | Range of 100 by _id, in order | 6,791 (6,580 to 7,097) | 16,950 (16,758 to 17,023) | 2.5x |
| _id (always there) | Latest 20 by _id | 13,345 (13,063 to 13,517) | 30,072 (29,624 to 30,140) | 2.3x |
| Single field | Exact match (about 1 document) | 15,441 (13,743 to 15,588) | 30,603 (30,557 to 32,546) | 2.0x |
| Single field | Range, about 100 documents | 2,290 (2,094 to 2,553) | 8,170 (7,994 to 8,582) | 3.6x |
| Single field | Count a range of about 10,000 | 1,022 (1,003 to 1,038) | 25,711 (25,587 to 26,213) | 25x |
| Single field | Sort: highest 20 of all | 11,637 (11,583 to 12,300) | 28,742 (23,559 to 28,759) | 2.5x |
| Single field | Paging: skip 10,000, take 20 | 622 (595 to 628) | 396 (366 to 405) | **0.64x** |
| Single field | Paging: next 20 after a value | 7,478 (7,264 to 7,490) | 21,904 (20,844 to 22,046) | 2.9x |
| Single field | Range of about 1,000, 20 newest by a field not in the index | 413 (369 to 413) | 1,465 (1,369 to 1,643) | 3.5x |
| Compound, two fields | Match first field, sort by second, take 20 | 10,099 (9,594 to 10,175) | 24,098 (23,959 to 24,988) | 2.4x |
| Compound, two fields | The same, sorted the other way | 9,192 (8,397 to 9,653) | 23,753 (19,761 to 24,872) | 2.6x |
| Compound, two fields | Match first field, range on second (about 100) | 2,684 (2,525 to 2,685) | 8,342 (7,984 to 10,781) | 3.1x |
| Compound, two fields | Paging: match, sort, skip 500, take 20 | 5,336 (4,534 to 5,406) | 4,375 (4,299 to 12,528) | **0.82x** ~ |
| Compound, two fields | Count one value of the first field (about 1,000) | 3,915 (3,894 to 3,951) | 27,689 (27,574 to 28,454) | 7.1x |
| Compound, two fields | Answer from the index alone, about 1,000 rows | 3,069 (3,068 to 3,168) | 7,365 (7,045 to 7,561) | 2.4x |
| Compound, three fields | Match two fields, sort by third, take 20 | 6,940 (6,470 to 7,104) | 21,227 (20,811 to 22,588) | 3.1x |
| Compound, three fields | Match one, any of 3 values of the second, sort by third, take 20 | 5,766 (5,509 to 5,833) | 12,290 (12,051 to 12,997) | 2.1x |
| Compound, three fields | Match two fields, range on third (about 40) | 4,516 (4,375 to 4,627) | 13,776 (13,368 to 14,319) | 3.1x |
| Compound, three fields | Match only the second field (about 2,000, counted) | 5.80 (5.50 to 6.30) | 839 (762 to 843) | 145x |
| Single field, few values (city) | Count one of 500 values (about 2,000) | 3,062 (2,516 to 3,066) | 29,684 (25,770 to 29,735) | 9.7x |
| Single field, few values (city) | List the 500 distinct values | 1,227 (938 to 1,234) | 3,431 (3,409 to 3,453) | 2.8x |
| Array of strings | Documents with a tag, 20 by _id (of about 2,000) | 205 (183 to 277) | 663 (632 to 671) | 3.2x |
| Array of strings | Documents with both of two tags | 208 (153 to 236) | 938 (797 to 939) | 4.5x |
| Array of strings | Count documents with any of 3 tags (about 6,000) | 796 (766 to 869) | 211 (206 to 220) | **0.27x** |
| Compound, inside an array of objects | Orders with an item (about 150) | 1,739 (1,656 to 1,845) | 5,334 (4,712 to 5,452) | 3.1x |
| Compound, inside an array of objects | Orders with 90 or more of an item ($elemMatch) | 6,746 (5,924 to 6,976) | 19,107 (18,807 to 19,854) | 2.8x |
| Unique | Exact match (1 document) | 14,845 (14,606 to 14,976) | 30,977 (30,338 to 31,373) | 2.1x |
| Unique | 20 values with $in | 4,878 (4,415 to 4,954) | 10,290 (10,235 to 11,688) | 2.1x |
| Unique | Starts with (regular expression, about 100) | 2,482 (2,144 to 2,601) | 9,448 (9,444 to 11,951) | 3.8x |
| Sparse | Exact match | 16,214 (16,148 to 16,884) | 32,764 (30,210 to 33,320) | 2.0x |
| Sparse | Has the field, first 20 in order | 6,958 (6,329 to 7,054) | 18,262 (17,040 to 19,523) | 2.6x |
| Partial | Range within the indexed part (about 100) | 2,452 (2,253 to 2,491) | 11,010 (7,983 to 11,297) | 4.5x |
| Partial | Highest 20 within the indexed part | 11,474 (11,077 to 11,675) | 28,803 (27,638 to 29,422) | 2.5x |
| Hashed | Exact match | 14,580 (14,167 to 15,101) | 31,227 (31,103 to 33,899) | 2.1x |
| Wildcard | Exact match on one of the fields (about 500, first 20 by _id) | 772 (624 to 841) | 1,648 (1,537 to 1,859) | 2.1x |
| Wildcard | Range on another field (about 100) | 2,323 (2,254 to 2,441) | 6,529 (6,419 to 6,660) | 2.8x |
| Text | Count documents with a word (about 1,600) | 212 (163 to 224) | 728 (631 to 867) | 3.4x |
| Text | Any of two words, best 20 by score | 71.3 (61.5 to 71.8) | 203 (203 to 206) | 2.9x |
| Text | A phrase of two words | 66.2 (60.5 to 72.4) | 105 (100 to 109) | 1.6x |
| 2dsphere | Nearest 20 | 1,253 (1,037 to 1,259) | 2,042 (1,865 to 2,082) | 1.6x |
| 2dsphere | Within 100 km | 1,875 (1,514 to 1,909) | 3,266 (3,089 to 3,301) | 1.7x |
| 2dsphere | Inside a rectangle of 2 by 2 degrees | 1,216 (1,132 to 1,219) | 3,066 (2,702 to 3,252) | 2.5x |
| 2d | Nearest 20 | 1,416 (1,144 to 1,483) | 2,739 (2,671 to 2,825) | 1.9x |
| 2d | Inside a box of 2 by 2 | 1,795 (1,623 to 1,796) | 4,407 (4,316 to 4,481) | 2.5x |
| Expiring (TTL) | Range of dates (about 100) | 2,375 (2,269 to 2,570) | 6,256 (6,170 to 6,360) | 2.6x |
| With a collation (any case) | Exact match, any case (about 1) | 12,677 (12,376 to 13,242) | 24,376 (23,971 to 24,810) | 1.9x |
| With a collation (any case) | Sorted, any case: next 20 after a value | 6,881 (6,861 to 7,526) | 16,357 (15,893 to 16,641) | 2.4x |

## Queries, 64 connections, answers per second

| Index | Query | MongoDB | KalkiDB | KalkiDB is |
| --- | --- | --- | --- | --- |
| _id (always there) | Find one by _id | 44,050 (43,710 to 46,259) | 309,776 (291,566 to 323,010) | 7.0x |
| _id (always there) | Find 100 by _id with $in | 2,740 (2,348 to 2,805) | 7,675 (7,247 to 7,905) | 2.8x |
| _id (always there) | Range of 100 by _id, in order | 11,912 (11,590 to 12,218) | 37,748 (33,225 to 39,683) | 3.2x |
| _id (always there) | Latest 20 by _id | 27,485 (21,897 to 28,437) | 125,731 (96,038 to 137,490) | 4.6x |
| Single field | Exact match (about 1 document) | 31,630 (28,676 to 35,095) | 169,454 (165,039 to 171,524) | 5.4x |
| Single field | Range, about 100 documents | 4,592 (3,757 to 4,965) | 16,230 (12,567 to 16,393) | 3.5x |
| Single field | Count a range of about 10,000 | 1,204 (1,171 to 1,218) | 114,827 (104,728 to 124,219) | 95x |
| Single field | Sort: highest 20 of all | 23,863 (22,209 to 25,831) | 117,872 (107,327 to 119,666) | 4.9x |
| Single field | Paging: skip 10,000, take 20 | 718 (671 to 732) | 655 (566 to 672) | **0.91x** ~ |
| Single field | Paging: next 20 after a value | 14,143 (13,077 to 14,824) | 80,077 (74,829 to 83,025) | 5.7x |
| Single field | Range of about 1,000, 20 newest by a field not in the index | 760 (686 to 808) | 1,866 (1,846 to 1,874) | 2.5x |
| Compound, two fields | Match first field, sort by second, take 20 | 20,568 (19,305 to 20,984) | 88,144 (85,301 to 94,586) | 4.3x |
| Compound, two fields | The same, sorted the other way | 19,468 (19,226 to 19,727) | 96,481 (88,516 to 99,890) | 5.0x |
| Compound, two fields | Match first field, range on second (about 100) | 5,004 (4,416 to 5,280) | 18,061 (14,729 to 25,477) | 3.6x |
| Compound, two fields | Paging: match, sort, skip 500, take 20 | 8,018 (7,951 to 8,064) | 5,815 (4,873 to 30,769) | **0.72x** ~ |
| Compound, two fields | Count one value of the first field (about 1,000) | 6,062 (5,940 to 6,808) | 133,398 (112,720 to 138,704) | 22x |
| Compound, two fields | Answer from the index alone, about 1,000 rows | 4,045 (3,923 to 4,131) | 18,208 (17,783 to 18,335) | 4.5x |
| Compound, three fields | Match two fields, sort by third, take 20 | 13,556 (11,731 to 14,544) | 70,797 (68,498 to 87,243) | 5.2x |
| Compound, three fields | Match one, any of 3 values of the second, sort by third, take 20 | 10,419 (9,782 to 10,698) | 35,237 (34,568 to 38,888) | 3.4x |
| Compound, three fields | Match two fields, range on third (about 40) | 8,982 (7,539 to 9,150) | 34,804 (31,478 to 42,469) | 3.9x |
| Single field, few values (city) | Count one of 500 values (about 2,000) | 3,917 (3,831 to 4,241) | 148,560 (132,447 to 158,436) | 38x |
| Single field, few values (city) | List the 500 distinct values | 1,921 (1,832 to 1,975) | 6,819 (6,559 to 7,435) | 3.5x |
| Array of strings | Documents with a tag, 20 by _id (of about 2,000) | 373 (353 to 504) | 960 (818 to 966) | 2.6x |
| Array of strings | Documents with both of two tags | 364 (321 to 423) | 1,401 (1,190 to 1,472) | 3.8x |
| Array of strings | Count documents with any of 3 tags (about 6,000) | 1,541 (1,277 to 1,606) | 296 (294 to 343) | **0.19x** |
| Compound, inside an array of objects | Orders with an item (about 150) | 3,282 (2,371 to 3,513) | 8,947 (8,810 to 9,784) | 2.7x |
| Compound, inside an array of objects | Orders with 90 or more of an item ($elemMatch) | 13,887 (11,990 to 14,158) | 72,582 (60,738 to 73,575) | 5.2x |
| Unique | Exact match (1 document) | 32,246 (28,553 to 33,796) | 173,071 (160,186 to 181,052) | 5.4x |
| Unique | 20 values with $in | 8,001 (7,587 to 9,610) | 25,308 (19,720 to 26,478) | 3.2x |
| Unique | Starts with (regular expression, about 100) | 4,705 (3,971 to 5,118) | 23,994 (19,422 to 31,082) | 5.1x |
| Sparse | Exact match | 34,912 (33,758 to 34,939) | 180,970 (157,139 to 201,602) | 5.2x |
| Sparse | Has the field, first 20 in order | 13,634 (13,405 to 14,204) | 64,023 (46,675 to 65,221) | 4.7x |
| Partial | Range within the indexed part (about 100) | 4,577 (4,421 to 4,723) | 27,418 (15,358 to 29,432) | 6.0x |
| Partial | Highest 20 within the indexed part | 23,291 (22,908 to 23,315) | 126,566 (100,825 to 149,033) | 5.4x |
| Hashed | Exact match | 31,154 (26,250 to 31,461) | 166,092 (156,345 to 167,998) | 5.3x |
| Wildcard | Exact match on one of the fields (about 500, first 20 by _id) | 1,157 (1,094 to 1,480) | 3,307 (2,534 to 3,667) | 2.9x |
| Wildcard | Range on another field (about 100) | 4,325 (4,235 to 4,602) | 12,880 (10,719 to 13,275) | 3.0x |
| Text | Count documents with a word (about 1,600) | 371 (295 to 419) | 1,276 (1,116 to 1,523) | 3.4x |
| Text | Any of two words, best 20 by score | 104 (96.1 to 120) | 300 (293 to 415) | 2.9x |
| Text | A phrase of two words | 115 (103 to 125) | 205 (176 to 214) | 1.8x |
| 2dsphere | Nearest 20 | 2,254 (1,890 to 2,284) | 3,641 (3,521 to 3,696) | 1.6x |
| 2dsphere | Within 100 km | 3,162 (3,141 to 3,481) | 6,098 (5,681 to 6,208) | 1.9x |
| 2dsphere | Inside a rectangle of 2 by 2 degrees | 2,054 (1,768 to 2,453) | 5,448 (5,422 to 5,572) | 2.7x |
| 2d | Nearest 20 | 2,586 (2,182 to 2,600) | 4,981 (4,437 to 5,065) | 1.9x |
| 2d | Inside a box of 2 by 2 | 3,138 (2,852 to 3,345) | 7,757 (6,831 to 7,990) | 2.5x |
| Expiring (TTL) | Range of dates (about 100) | 4,450 (3,870 to 5,069) | 11,172 (10,688 to 11,221) | 2.5x |
| With a collation (any case) | Exact match, any case (about 1) | 25,946 (25,795 to 31,647) | 105,260 (98,244 to 108,142) | 4.1x |
| With a collation (any case) | Sorted, any case: next 20 after a value | 14,172 (13,122 to 14,274) | 51,000 (47,420 to 58,449) | 3.6x |

## Building the index on 1 million documents, seconds

| Index | MongoDB | KalkiDB | KalkiDB is |
| --- | --- | --- | --- |
| Single field | 0.92 (0.89 to 0.98) | 1.17 (0.93 to 1.18) | **0.78x** ~ |
| Compound, two fields | 1.00 (1.00 to 1.00) | 0.94 (0.84 to 1.16) | 1.1x ~ |
| Compound, three fields | 1.38 (1.24 to 1.40) | 1.19 (1.09 to 1.53) | 1.2x ~ |
| Single field, few values (city) | 0.92 (0.84 to 1.06) | 0.68 (0.66 to 0.85) | 1.4x ~ |
| Array of strings | 4.09 (3.82 to 4.58) | 2.93 (2.93 to 4.00) | 1.4x ~ |
| Compound, inside an array of objects | 3.27 (3.25 to 4.03) | 4.65 (4.07 to 5.85) | **0.70x** |
| Unique | 0.78 (0.74 to 0.83) | 1.19 (1.13 to 1.41) | **0.66x** |
| Sparse | 0.37 (0.37 to 0.39) | 0.27 (0.25 to 0.29) | 1.4x |
| Partial | 0.37 (0.34 to 0.38) | 0.27 (0.27 to 0.31) | 1.4x |
| Hashed | 1.01 (0.96 to 1.30) | 1.17 (1.08 to 1.46) | **0.86x** ~ |
| Wildcard | 3.36 (3.35 to 3.86) | 3.62 (3.09 to 3.80) | **0.93x** ~ |
| Text | 10.1 (10.0 to 11.0) | 10.4 (9.60 to 11.8) | **0.97x** ~ |
| 2dsphere | 2.21 (2.18 to 2.37) | 1.74 (1.63 to 1.76) | 1.3x |
| 2d | 0.95 (0.95 to 1.10) | 1.27 (1.23 to 1.69) | **0.75x** |
| Expiring (TTL) | 1.04 (0.97 to 1.11) | 1.18 (0.95 to 1.26) | **0.88x** ~ |
| With a collation (any case) | 1.47 (1.41 to 1.69) | 1.24 (1.20 to 1.35) | 1.2x |

## Size of the index, MB

| Index | Memory, MongoDB | Memory, KalkiDB | KalkiDB is | Disk, MongoDB | Disk, KalkiDB | KalkiDB is |
| --- | --- | --- | --- | --- | --- | --- |
| Single field | 24.8 | 14.2 | 1.7x | 16.4 | 13.1 | 1.3x |
| Compound, two fields | 21.4 | 14.5 | 1.5x | 13.0 | 12.0 | 1.1x |
| Compound, three fields | 29.3 | 17.1 | 1.7x | 21.0 | 15.6 | 1.3x |
| Single field, few values (city) | 16.7 | 7.53 | 2.2x | 8.21 | 6.51 | 1.3x |
| Array of strings | 66.8 | 30.2 | 2.2x | 32.8 | 26.1 | 1.3x |
| Compound, inside an array of objects | 62.1 | 59.1 | 1.1x | 36.8 | 53.7 | **0.69x** |
| Unique | 36.0 | 27.5 | 1.3x | 27.9 | 25.1 | 1.1x |
| Sparse | 2.20 | 1.36 | 1.6x | 1.38 | 1.22 | 1.1x |
| Partial | 5.13 | 2.90 | 1.8x | 3.47 | 2.63 | 1.3x |
| Hashed | 26.9 | 23.1 | 1.2x | 18.6 | 21.6 | **0.86x** |
| Wildcard | 59.9 | 37.3 | 1.6x | 34.5 | 34.0 | 1.01x |
| Text | 136 | 80.0 | 1.7x | 67.4 | 58.7 | 1.1x |
| 2dsphere | 26.9 | 13.5 | 2.0x | 18.6 | not saved | - |
| 2d | 23.7 | 11.7 | 2.0x | 15.3 | not saved | - |
| Expiring (TTL) | 20.4 | 10.9 | 1.9x | 11.9 | 10.1 | 1.2x |
| With a collation (any case) | 23.4 | 17.5 | 1.3x | 15.1 | 16.1 | **0.94x** |

## Inserts with one index, per second, 64 connections

| Index | MongoDB | slower than without | KalkiDB | slower than without | KalkiDB is |
| --- | --- | --- | --- | --- | --- |
| None but _id | 33,744 (31,521 to 38,666) | 0% | 211,942 (211,505 to 231,025) | 0% | 6.3x |
| Single field | 32,114 (29,913 to 34,165) | 5% | 152,065 (133,731 to 156,155) | 28% | 4.7x |
| Compound, two fields | 29,499 (28,306 to 34,272) | 13% | 123,823 (120,982 to 135,172) | 42% | 4.2x |
| Compound, three fields | 30,252 (28,816 to 33,146) | 10% | 108,952 (98,806 to 131,362) | 49% | 3.6x |
| Single field, few values (city) | 30,654 (28,546 to 37,305) | 9% | 151,778 (150,461 to 166,518) | 28% | 5.0x |
| Array of strings | 24,711 (24,238 to 26,291) | 27% | 63,053 (58,957 to 72,516) | 70% | 2.6x |
| Compound, inside an array of objects | 26,186 (24,986 to 30,611) | 22% | 60,746 (55,357 to 65,192) | 71% | 2.3x |
| Unique | 32,409 (27,804 to 32,977) | 4% | 111,599 (94,482 to 140,657) | 47% | 3.4x |
| Sparse | 36,244 (34,460 to 37,801) | -7% | 199,458 (194,475 to 219,864) | 6% | 5.5x |
| Partial | 38,386 (31,947 to 38,516) | -14% | 200,702 (200,152 to 201,374) | 5% | 5.2x |
| Hashed | 32,909 (28,418 to 34,036) | 2% | 110,767 (109,833 to 131,324) | 48% | 3.4x |
| Wildcard | 27,759 (26,617 to 29,827) | 18% | 66,311 (62,999 to 71,350) | 69% | 2.4x |
| Text | 18,341 (18,160 to 19,397) | 46% | 35,327 (34,019 to 35,450) | 83% | 1.9x |
| 2dsphere | 31,472 (31,287 to 33,351) | 7% | 80,232 (74,111 to 85,014) | 62% | 2.5x |
| 2d | 34,331 (29,779 to 34,375) | -2% | 107,657 (93,758 to 113,330) | 49% | 3.1x |
| Expiring (TTL) | 33,594 (31,122 to 34,078) | 0% | 126,873 (124,050 to 152,924) | 40% | 3.8x |
| With a collation (any case) | 34,180 (31,983 to 35,392) | -1% | 96,466 (87,249 to 97,801) | 54% | 2.8x |

## Updates of every indexed field with one index, per second, 64 connections

| Index | MongoDB | slower than without | KalkiDB | slower than without | KalkiDB is |
| --- | --- | --- | --- | --- | --- |
| None but _id | 23,724 (22,664 to 26,149) | 0% | 106,902 (102,267 to 107,894) | 0% | 4.5x |
| Single field | 19,408 (18,891 to 20,460) | 18% | 74,835 (73,586 to 88,227) | 30% | 3.9x |
| Compound, two fields | 20,022 (17,551 to 20,186) | 16% | 62,331 (55,549 to 62,331) | 42% | 3.1x |
| Compound, three fields | 19,663 (19,555 to 20,127) | 17% | 64,853 (54,671 to 78,805) | 39% | 3.3x |
| Single field, few values (city) | 20,004 (17,178 to 21,461) | 16% | 79,494 (69,721 to 87,127) | 26% | 4.0x |
| Array of strings | 13,583 (12,771 to 14,561) | 43% | 33,773 (30,689 to 36,698) | 68% | 2.5x |
| Compound, inside an array of objects | 15,946 (12,980 to 16,230) | 33% | 33,641 (31,728 to 34,147) | 69% | 2.1x |
| Unique | 19,071 (18,347 to 19,519) | 20% | 63,998 (57,225 to 66,476) | 40% | 3.4x |
| Sparse | 21,896 (21,648 to 22,095) | 8% | 102,948 (88,619 to 102,959) | 4% | 4.7x |
| Partial | 21,250 (18,724 to 22,377) | 10% | 100,127 (89,408 to 104,378) | 6% | 4.7x |
| Hashed | 20,451 (18,851 to 21,187) | 14% | 71,067 (68,008 to 76,639) | 34% | 3.5x |
| Wildcard | 15,685 (14,829 to 15,966) | 34% | 36,946 (34,339 to 38,771) | 65% | 2.4x |
| Text | 9,267 (8,950 to 10,075) | 61% | 18,702 (18,170 to 18,905) | 83% | 2.0x |
| 2dsphere | 18,408 (18,350 to 22,876) | 22% | 43,307 (42,792 to 47,039) | 59% | 2.4x |
| 2d | 19,489 (17,238 to 21,196) | 18% | 56,257 (56,188 to 57,210) | 47% | 2.9x |
| Expiring (TTL) | 19,898 (17,392 to 21,529) | 16% | 71,786 (60,400 to 71,985) | 33% | 3.6x |
| With a collation (any case) | 19,727 (19,114 to 20,404) | 17% | 59,347 (52,601 to 62,040) | 44% | 3.0x |

## Deletes with one index, per second, 64 connections

| Index | MongoDB | slower than without | KalkiDB | slower than without | KalkiDB is |
| --- | --- | --- | --- | --- | --- |
| None but _id | 33,553 (33,488 to 40,283) | 0% | 207,393 (183,077 to 219,336) | 0% | 6.2x |
| Single field | 28,202 (25,807 to 29,641) | 16% | 140,527 (116,751 to 191,735) | 32% | 5.0x |
| Compound, two fields | 28,852 (27,914 to 29,721) | 14% | 67,642 (60,778 to 69,365) | 67% | 2.3x |
| Compound, three fields | 29,371 (24,262 to 32,482) | 12% | 94,473 (89,248 to 114,694) | 54% | 3.2x |
| Single field, few values (city) | 29,011 (24,477 to 31,972) | 14% | 72,606 (71,615 to 81,388) | 65% | 2.5x |
| Array of strings | 23,392 (19,314 to 25,281) | 30% | 32,232 (30,990 to 34,608) | 84% | 1.4x |
| Compound, inside an array of objects | 25,827 (25,243 to 27,529) | 23% | 56,720 (55,769 to 56,850) | 73% | 2.2x |
| Unique | 30,396 (29,543 to 31,950) | 9% | 97,321 (92,705 to 140,762) | 53% | 3.2x |
| Sparse | 33,240 (25,517 to 34,772) | 1% | 134,340 (102,494 to 147,047) | 35% | 4.0x |
| Partial | 31,421 (27,462 to 32,070) | 6% | 190,092 (185,838 to 205,510) | 8% | 6.0x |
| Hashed | 28,914 (28,407 to 32,266) | 14% | 89,043 (86,996 to 125,675) | 57% | 3.1x |
| Wildcard | 24,691 (23,941 to 27,898) | 26% | 59,502 (58,668 to 64,500) | 71% | 2.4x |
| Text | 17,584 (15,361 to 21,772) | 48% | 14,071 (13,099 to 15,527) | 93% | **0.80x** ~ |
| 2dsphere | 28,253 (27,385 to 29,347) | 16% | 68,079 (65,811 to 70,048) | 67% | 2.4x |
| 2d | 29,789 (29,014 to 30,984) | 11% | 73,968 (70,525 to 75,105) | 64% | 2.5x |
| Expiring (TTL) | 30,787 (27,532 to 34,169) | 8% | 91,960 (81,721 to 94,134) | 56% | 3.0x |
| With a collation (any case) | 29,227 (28,684 to 32,141) | 13% | 69,330 (68,910 to 72,448) | 67% | 2.4x |

## Writes as indexes are added, 1 million documents, per second, 64 connections

| Indexes | Insert, MongoDB | Insert, KalkiDB |  | Update indexed fields, MongoDB | KalkiDB |  | Update another field, MongoDB | KalkiDB |  |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 0 | 34,357 (32,042 to 42,653) | 208,446 (184,853 to 225,833) | 6.1x | 12,440 (12,317 to 14,078) | 45,031 (37,979 to 86,124) | 3.6x | 16,097 (15,099 to 19,561) | 74,054 (59,469 to 94,099) | 4.6x |
| 1 | 34,505 (32,898 to 35,677) | 87,583 (80,514 to 89,744) | 2.5x | 11,194 (8,729 to 11,227) | 47,032 (46,575 to 52,685) | 4.2x | 15,193 (13,177 to 15,437) | 92,454 (91,747 to 94,962) | 6.1x |
| 2 | 27,905 (24,589 to 29,224) | 63,319 (58,133 to 64,377) | 2.3x | 9,379 (8,724 to 9,801) | 34,947 (31,263 to 36,292) | 3.7x | 13,545 (12,341 to 15,828) | 77,480 (72,699 to 79,617) | 5.7x |
| 4 | 10,518 (9,866 to 11,709) | 36,633 (29,536 to 38,317) | 3.5x | 5,128 (4,884 to 5,213) | 19,638 (16,394 to 21,397) | 3.8x | 13,219 (12,017 to 15,356) | 74,852 (69,476 to 77,218) | 5.7x |
| 6 | 9,781 (7,635 to 9,919) | 30,263 (27,463 to 34,119) | 3.1x | 4,267 (4,088 to 4,545) | 15,680 (15,464 to 17,903) | 3.7x | 13,196 (12,982 to 13,896) | 63,127 (61,724 to 79,185) | 4.8x |
| 8 | 7,773 (7,389 to 8,622) | 25,992 (25,545 to 28,931) | 3.3x | 2,840 (2,780 to 3,092) | 11,016 (9,472 to 12,559) | 3.9x | 12,525 (11,808 to 14,077) | 58,352 (57,033 to 61,007) | 4.7x |

[All scenarios](../scenarios.md) · [the numbers for programs](data/indexes-sorts.json) · [the scripts](../../tests/bench/scenarios/indexes-sorts/)
