# Reports and dashboards: KalkiDB and MongoDB 9.0.9

> **Fixed after these measurements:** delivery time by country, key figures and the sorted export with report indexes. [Before and after](after-the-fixes.md)

24 aggregation reports over a made-up web shop: 1 million orders, 100,000 customers, 5,000 products. Milliseconds, median (min to max) of 3 rounds in turns, 29 December 2026. The last column of each group is how many times as fast KalkiDB is; below 1 it is slower.

- **Same answers:** 240 of 240 compared results are identical, down to the last digit and the order of the fields, also after 190,000 writes.
- **With an ordinary application's indexes**, KalkiDB is faster in 24 of 24 reports on the first run, 19 on the second and 23 from the third on. 3 are slower on the second run; the others are within 5% of each other.
- **All 24 in a row** after a restart: 5.0 s against MongoDB's 10.0 s, and 3.3 against 9.7 s the fourth time. The slow reports set that time, so it is about 3x and not the 26x to 275x of the best ones.
- **The lead depends on the report.** After two runs, 10 of the 24 are 26x to 275x as fast: totals, filters and top lists over plain fields. Exact decimals and percentiles are 6.3x. Joins and lines inside arrays are 1.6x to 5.4x, groups by customer 1.0x to 2.3x, and the other five 1.1x to 2.1x (price bands, delivery time, one customer's orders, the `$facet` dashboard and the export).

## Where KalkiDB loses

- **The second run.** KalkiDB copies searched fields into memory then. Slower than MongoDB there, with everyday indexes: Delivery time by country; Revenue by day, last 30 days; Top 10 customers, with names. Revenue by day takes 14 ms, then 115, then 1.1.
- **With indexes made for the reports**, "Key figures" takes 69.9 ms against MongoDB's 25.3. Without that index KalkiDB takes 1.9 ms: it picks the slower way ([#163](https://github.com/vinitkumargoel/KalkiDB/issues/163)).
- **The sorted export** gets slower in both when there is an index on the total: KalkiDB from 93 to 435 ms ([#164](https://github.com/vinitkumargoel/KalkiDB/issues/164)), MongoDB from 125 to 1,865. With a hint for the right index MongoDB takes 124, so don't quote the 4.3x of that row as a strength.
- **Delivery time by country** is slower on repeats than on its first run, 278 and then 366 ms ([#162](https://github.com/vinitkumargoel/KalkiDB/issues/162)).
- **Top 10 customers** is a tie without a report index. With the index and a hint, MongoDB needs 295 ms instead of 684, and "How many customers order how often" 160 instead of 341, about the same as KalkiDB's 149. One extra run, in the JSON.

## Everyday indexes

On orders: `{customer: 1, created: -1}` and `{created: -1}`.

| Report | MongoDB first | KalkiDB first | | MongoDB second | KalkiDB second | | MongoDB after that | KalkiDB after that | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Orders and revenue by status | 519 (518 to 544) | 164 (162 to 165) | 3.1x | 214 (213 to 217) | 101 (98.5 to 102) | 2.1x | 214 (213 to 216) | 8.19 (7.92 to 8.53) | 26x |
| Revenue by month, two years | 685 (680 to 692) | 199 (199 to 202) | 3.5x | 382 (380 to 388) | 88.4 (85.9 to 92.7) | 4.3x | 382 (378 to 383) | 11.2 (11.0 to 11.3) | 34x |
| Revenue by country and channel | 539 (531 to 565) | 413 (407 to 436) | 1.3x | 239 (238 to 247) | 140 (140 to 146) | 1.7x | 240 (238 to 248) | 7.61 (7.49 to 7.70) | 31x |
| Tax by country, exact decimals | 569 (541 to 637) | 170 (169 to 177) | 3.4x | 243 (242 to 247) | 254 (240 to 278) | 0.9x | 242 (240 to 244) | 38.5 (32.4 to 40.5) | 6.3x |
| Delivery time by country | 701 (694 to 701) | 278 (277 to 287) | 2.5x | 412 (405 to 417) | 499 (491 to 512) | 0.8x | 411 (409 to 419) | 366 (365 to 380) | 1.1x |
| Order values in price bands | 724 (712 to 732) | 212 (210 to 213) | 3.4x | 422 (422 to 424) | 293 (286 to 297) | 1.4x | 419 (417 to 422) | 209 (209 to 216) | 2.0x |
| Median and 95th percentile by channel | 743 (743 to 747) | 210 (202 to 210) | 3.5x | 428 (428 to 432) | 158 (157 to 162) | 2.7x | 428 (426 to 430) | 67.6 (66.3 to 69.0) | 6.3x |
| Revenue by day, last 30 days | 70.7 (69.5 to 71.4) | 14.2 (13.8 to 19.8) | 5.0x | 48.6 (48.4 to 52.9) | 115 (111 to 121) | 0.4x | 48.3 (48.0 to 48.8) | 1.13 (0.98 to 1.15) | 43x |
| Average order by payment, delivered only | 568 (567 to 575) | 218 (216 to 224) | 2.6x | 278 (267 to 287) | 147 (144 to 147) | 1.9x | 275 (266 to 283) | 8.16 (7.85 to 8.25) | 34x |
| Key figures, four conditions | 458 (456 to 477) | 42.8 (41.6 to 43.4) | 11x | 305 (294 to 305) | 290 (270 to 293) | 1.1x | 298 (296 to 303) | 1.86 (1.72 to 1.90) | 160x |
| Last 20 orders of one customer | 4.94 (4.23 to 5.07) | 0.96 (0.73 to 1.22) | 5.2x | 0.73 (0.56 to 0.79) | 0.38 (0.38 to 0.39) | 1.9x | 0.30 (0.29 to 0.31) | 0.17 (0.14 to 0.18) | 1.7x |
| 20 largest orders | 539 (539 to 546) | 128 (127 to 133) | 4.2x | 251 (249 to 251) | 62.0 (58.1 to 62.4) | 4.0x | 246 (246 to 249) | 0.90 (0.74 to 0.91) | 275x |
| 20 largest orders of one country | 467 (463 to 535) | 52.2 (52.1 to 56.8) | 8.9x | 178 (177 to 180) | 94.6 (93.4 to 95.7) | 1.9x | 179 (178 to 180) | 0.97 (0.92 to 1.00) | 184x |
| Top 10 customers, with names | 928 (832 to 1,041) | 618 (522 to 673) | 1.5x | 627 (607 to 655) | 695 (569 to 735) | 0.9x | 613 (580 to 644) | 633 (543 to 655) | 1.0x |
| Top 10 products, with names | 1,542 (1,524 to 1,635) | 777 (753 to 904) | 2.0x | 1,194 (1,190 to 1,273) | 787 (771 to 809) | 1.5x | 1,202 (1,197 to 1,262) | 769 (750 to 802) | 1.6x |
| Revenue by category, last 30 days | 1,014 (1,013 to 1,031) | 205 (202 to 209) | 4.9x | 995 (989 to 996) | 202 (201 to 207) | 4.9x | 990 (989 to 991) | 204 (203 to 208) | 4.8x |
| Revenue by customer segment, last 30 days | 539 (533 to 540) | 93.7 (92.6 to 108) | 5.8x | 504 (503 to 508) | 92.7 (92.6 to 97.5) | 5.4x | 502 (499 to 508) | 92.2 (91.2 to 96.7) | 5.4x |
| Active customers by month | 1,185 (1,107 to 1,189) | 629 (593 to 666) | 1.9x | 761 (716 to 803) | 652 (639 to 701) | 1.2x | 747 (737 to 780) | 580 (580 to 645) | 1.3x |
| How many customers order how often | 633 (630 to 701) | 151 (149 to 160) | 4.2x | 329 (323 to 336) | 193 (192 to 198) | 1.7x | 332 (331 to 342) | 147 (147 to 157) | 2.3x |
| 7-day moving average of revenue | 917 (898 to 922) | 154 (149 to 169) | 6.0x | 601 (597 to 607) | 87.6 (84.5 to 89.5) | 6.9x | 601 (599 to 614) | 10.8 (10.0 to 10.8) | 56x |
| Top 3 products of each category | 340 (336 to 340) | 130 (129 to 149) | 2.6x | 286 (286 to 297) | 138 (134 to 141) | 2.1x | 288 (280 to 292) | 136 (129 to 142) | 2.1x |
| Whole dashboard in one $facet | 131 (131 to 137) | 48.7 (42.2 to 50.0) | 2.7x | 95.4 (95.4 to 96.5) | 45.0 (44.9 to 47.8) | 2.1x | 91.8 (90.9 to 95.3) | 44.6 (42.5 to 46.7) | 2.1x |
| Export a month of orders, sorted | 157 (153 to 162) | 93.9 (89.1 to 94.1) | 1.7x | 132 (126 to 132) | 92.7 (92.2 to 96.8) | 1.4x | 125 (122 to 126) | 93.0 (92.3 to 94.5) | 1.4x |
| Write daily totals to a collection ($merge) | 917 (915 to 925) | 211 (206 to 231) | 4.3x | 621 (620 to 623) | 89.3 (88.7 to 89.4) | 7.0x | 624 (622 to 628) | 11.4 (11.2 to 11.8) | 55x |

## With 9 more indexes made for the reports

| Report | MongoDB first | KalkiDB first | | MongoDB second | KalkiDB second | | MongoDB after that | KalkiDB after that | |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Orders and revenue by status | 606 (540 to 646) | 197 (191 to 199) | 3.1x | 214 (212 to 219) | 99.5 (97.8 to 99.5) | 2.1x | 212 (211 to 217) | 7.83 (7.80 to 8.14) | 27x |
| Revenue by month, two years | 675 (670 to 686) | 230 (226 to 233) | 2.9x | 382 (380 to 385) | 87.6 (85.8 to 88.1) | 4.4x | 382 (379 to 384) | 10.8 (10.4 to 11.0) | 35x |
| Revenue by country and channel | 535 (526 to 547) | 417 (394 to 440) | 1.3x | 237 (236 to 245) | 140 (140 to 146) | 1.7x | 239 (237 to 245) | 7.22 (7.22 to 7.61) | 33x |
| Tax by country, exact decimals | 544 (543 to 548) | 171 (170 to 173) | 3.2x | 242 (241 to 247) | 250 (203 to 266) | 1.0x | 242 (240 to 246) | 41.1 (29.5 to 41.3) | 5.9x |
| Delivery time by country | 688 (688 to 707) | 275 (275 to 278) | 2.5x | 415 (412 to 421) | 500 (495 to 503) | 0.8x | 410 (403 to 423) | 365 (365 to 367) | 1.1x |
| Order values in price bands | 717 (717 to 730) | 178 (176 to 188) | 4.0x | 423 (420 to 432) | 258 (258 to 270) | 1.6x | 422 (416 to 435) | 177 (176 to 179) | 2.4x |
| Median and 95th percentile by channel | 779 (751 to 990) | 207 (207 to 208) | 3.8x | 435 (433 to 462) | 155 (154 to 155) | 2.8x | 438 (426 to 458) | 66.9 (66.9 to 67.2) | 6.5x |
| Revenue by day, last 30 days | 76.3 (75.1 to 80.3) | 11.6 (11.1 to 12.3) | 6.6x | 49.4 (47.9 to 50.5) | 111 (110 to 119) | 0.5x | 48.4 (47.2 to 49.7) | 1.10 (1.08 to 1.19) | 44x |
| Average order by payment, delivered only | 261 (258 to 269) | 188 (186 to 191) | 1.4x | 235 (233 to 237) | 142 (142 to 148) | 1.6x | 234 (232 to 237) | 8.03 (7.96 to 8.50) | 29x |
| Key figures, four conditions | 54.8 (52.8 to 55.2) | 68.1 (62.2 to 84.5) | 0.8x | 26.9 (26.9 to 27.5) | 67.7 (64.3 to 80.0) | 0.4x | 25.3 (25.0 to 25.6) | 69.9 (64.0 to 79.8) | 0.4x |
| Last 20 orders of one customer | 6.03 (5.00 to 6.41) | 1.28 (1.06 to 1.50) | 4.7x | 1.00 (1.00 to 1.07) | 0.47 (0.29 to 0.49) | 2.1x | 0.49 (0.31 to 0.49) | 0.18 (0.15 to 0.19) | 2.6x |
| 20 largest orders | 3.32 (3.24 to 3.42) | 0.74 (0.73 to 0.90) | 4.5x | 0.61 (0.46 to 0.62) | 0.34 (0.26 to 0.46) | 1.8x | 0.19 (0.18 to 0.20) | 0.16 (0.16 to 0.16) | 1.2x |
| 20 largest orders of one country | 6.97 (6.91 to 18.7) | 0.85 (0.82 to 1.03) | 8.2x | 0.88 (0.73 to 1.64) | 0.36 (0.34 to 0.44) | 2.5x | 0.20 (0.20 to 0.23) | 0.17 (0.14 to 0.17) | 1.2x |
| Top 10 customers, with names | 994 (847 to 1,074) | 205 (199 to 213) | 4.8x | 653 (609 to 683) | 273 (269 to 280) | 2.4x | 650 (606 to 683) | 196 (195 to 203) | 3.3x |
| Top 10 products, with names | 1,551 (1,518 to 1,705) | 779 (755 to 818) | 2.0x | 1,213 (1,204 to 1,333) | 783 (780 to 816) | 1.6x | 1,225 (1,216 to 1,332) | 777 (765 to 777) | 1.6x |
| Revenue by category, last 30 days | 1,032 (1,012 to 1,081) | 208 (204 to 227) | 5.0x | 1,001 (992 to 1,025) | 203 (195 to 222) | 4.9x | 985 (981 to 1,020) | 206 (198 to 218) | 4.8x |
| Revenue by customer segment, last 30 days | 586 (535 to 607) | 95.9 (91.6 to 97.5) | 6.1x | 515 (498 to 540) | 93.2 (89.6 to 94.7) | 5.5x | 506 (496 to 526) | 91.4 (89.2 to 96.6) | 5.5x |
| Active customers by month | 1,131 (1,093 to 1,322) | 600 (570 to 703) | 1.9x | 733 (718 to 803) | 647 (624 to 784) | 1.1x | 709 (707 to 792) | 595 (559 to 760) | 1.2x |
| How many customers order how often | 729 (632 to 732) | 153 (152 to 177) | 4.8x | 332 (327 to 341) | 194 (191 to 232) | 1.7x | 324 (313 to 346) | 149 (144 to 169) | 2.2x |
| 7-day moving average of revenue | 889 (885 to 925) | 191 (189 to 207) | 4.7x | 598 (593 to 611) | 85.8 (83.8 to 93.6) | 7.0x | 597 (597 to 608) | 9.71 (9.53 to 11.4) | 62x |
| Top 3 products of each category | 341 (339 to 362) | 135 (132 to 153) | 2.5x | 295 (285 to 309) | 135 (133 to 157) | 2.2x | 282 (278 to 316) | 139 (133 to 156) | 2.0x |
| Whole dashboard in one $facet | 134 (133 to 135) | 48.3 (47.7 to 73.6) | 2.8x | 94.1 (94.0 to 109) | 47.5 (46.7 to 61.0) | 2.0x | 90.8 (90.2 to 98.9) | 46.6 (45.5 to 53.6) | 1.9x |
| Export a month of orders, sorted | 2,397 (2,366 to 2,543) | 290 (279 to 437) | 8.3x | 2,129 (1,769 to 2,195) | 415 (412 to 453) | 5.1x | 1,865 (1,730 to 2,139) | 435 (406 to 463) | 4.3x |
| Write daily totals to a collection ($merge) | 910 (908 to 919) | 236 (230 to 265) | 3.9x | 628 (622 to 649) | 88.3 (86.0 to 105) | 7.1x | 625 (620 to 653) | 11.5 (10.9 to 12.7) | 54x |

## Several people look at reports at once

10 of the reports by turns for 20 seconds, everyday indexes, both servers warm.

| Viewers | MongoDB, reports/s | KalkiDB, reports/s | | MongoDB, slowest 5% from, ms | KalkiDB, ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 2.53 (2.50 to 2.55) | 9.43 (9.06 to 9.69) | 3.7x | 1,197 (1,187 to 1,231) | 735 (721 to 767) |
| 8 | 4.49 (4.44 to 4.60) | 13.3 (12.0 to 16.2) | 3.0x | 5,660 (5,462 to 5,982) | 3,767 (3,250 to 4,163) |
| 32 | 3.85 (3.74 to 3.93) | 9.58 (9.21 to 13.9) | 2.5x | 27,976 (27,920 to 29,102) | 15,811 (13,305 to 16,579) |

One report of the ten, the top 10 products, takes about 750 ms on KalkiDB and so sets most of its pace.

## Reports while writes go on

Half new orders and half changed ones, on a timetable, while one client asks for one report after the other. Milliseconds, median of the rounds' medians.

| Report | MongoDB, no writes | KalkiDB, no writes | MongoDB, 1,000/s | KalkiDB, 1,000/s | MongoDB, 5,000/s | KalkiDB, 5,000/s | at 5,000/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Orders and revenue by status | 216 | 8.49 | 241 | 8.87 | 253 | 10.4 | 24x |
| Revenue by month, two years | 385 | 11.2 | 407 | 11.9 | 454 | 14.0 | 32x |
| Revenue by country and channel | 247 | 8.25 | 271 | 9.02 | 291 | 10.9 | 27x |
| Revenue by day, last 30 days | 50.9 | 1.42 | 51.1 | 1.38 | 50.4 | 1.59 | 32x |
| Average order by payment, delivered only | 272 | 8.27 | 289 | 8.87 | 307 | 9.82 | 31x |
| Key figures, four conditions | 311 | 2.46 | 356 | 2.69 | 391 | 4.01 | 98x |
| 20 largest orders of one country | 178 | 1.58 | 193 | 1.69 | 222 | 2.26 | 98x |
| Top 10 products, with names | 1,265 | 753 | 1,413 | 765 | 1,511 | 839 | 1.8x |
| Revenue by category, last 30 days | 1,011 | 201 | 1,057 | 217 | 1,076 | 213 | 5.0x |
| Whole dashboard in one $facet | 94.1 | 43.0 | 98.7 | 48.8 | 102 | 45.5 | 2.2x |
| Top 10 customers, with names | 676 | 550 | 728 | 577 | 811 | 681 | 1.2x |
| 20 largest orders | 247 | 1.81 | 267 | 3.76 | 290 | 11.9 | 24x |

| Writes | | MongoDB, slowest 1% from, ms | KalkiDB, ms |
| ---: | --- | ---: | ---: |
| 1,000/s | no reports | 1.42 (0.91 to 2.08) | 0.68 (0.63 to 1.18) |
| 1,000/s | beside reports | 6.50 (5.37 to 6.63) | 1.46 (1.38 to 1.62) |
| 5,000/s | no reports | 1.18 (1.04 to 1.70) | 0.75 (0.65 to 0.86) |
| 5,000/s | beside reports | 4.74 (4.25 to 5.19) | 1.19 (1.18 to 1.33) |

These count from the moment a write was sent. Both kept up with the timetable at both speeds. Counted from when a write was due, the slowest 1% beside reports at 5,000/s took 19.3 ms or more on KalkiDB and 162 on MongoDB, which includes waiting in the client. How fast either can write beside reports was not measured.

## How it was measured

- KalkiDB 0.1.1, main at 21a66c9, tuned build. MongoDB 9.0.9. Both in the same container image with 2 cores and 8 GB, default settings and default durability (a power cut may lose about 100 ms). pymongo 4.20.3 on the other 2 cores.
- Intel Xeon at 2.30 GHz, 4 cores, 15 GiB, a cloud VM. Don't set these numbers beside those of other machines.
- Every round loads fresh data. Before each report the server restarts, with its files in the system's cache. So the first run is without the server's own cache, but not from a cold disk.
- The first set of report indexes suited MongoDB badly, so it was replaced and the rounds already done were run again at the end. The old numbers are not in the tables, and in that part the servers did not strictly take turns.
- MongoDB reads a covering index for an unfiltered group only when given a hint, and of the 8 reports tried that way, 2 got about twice as fast.
- Not covered: data larger than memory, replica sets, sharding, unlimited writers.

[All scenarios](../scenarios.md) · [the numbers for programs](data/aggregation-reports.json) · [the scripts](../../tests/bench/scenarios/aggregation-reports/)
