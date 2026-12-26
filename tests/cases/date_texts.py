"""$dateFromString: usual and odd texts, texts put together at random from the pieces that dates are made of, and formats."""
import random
from bson import SON
R = random.Random(11)
FIXED = """now|tomorrow|noon|12:30|Monday|12|2024|x|0||   |last day of february 2024|2024-02-29 tomorrow|2024-02-29 +1 day|2024-02-29 5pm|2024-02-29 monday|monday 2024-02-29|2024-02-29 +3 weekdays|2024-01-01 -3 weekdays|2024-01-01 3 weekdays ago
first monday of january 2024|last friday of 2024-02|2024-02 last day of|@1700000000|@1700000000.5|@-5|@-5.25|@5 +1 day|@99999999999999999999|@9223372036854775807|@9223372036854775|2024-W09-4|2024-W09|2024W094|2024W53|2020W537|2024-W00|2024-060|2024060|20240229|20240229T134530|20240229T13:45:30|20240229t134530
Feb 29 2024|29 February 2024|February 29, 2024 1:45pm|Thu, 29 Feb 2024 13:45:30 GMT|Thursday, 29-Feb-24 13:45:30 UTC|Thu Feb 29 13:45:30 2024|02/29/2024|2024/02/29|2024/2/9|2/29|2024-02-29T13:45:30 America/New_York|2024-02-29T13:45:30 XYZ|2024-02-29T13:45:30 UTC|2024-02-29T13:45:30 GMT+5|2024-02-29T13:45:30 (UTC)|2023-02-29|2024-13-01|2024-2-9|0001-01-01|0000-01-01
9999-12-31T23:59:59.999Z|1700000000|2024-02-29T25:00:00|2024-02-29T24:00:00|2024-02-29T13:60:00|2024-02-29T13:45:60| 2024-02-29|2024-02-29 |-2024-02-29|+2024-02-29|2024-02|24-02-29|99-02-28|2024-02-29T13|2024-02-29T13Z|29.02.2024|29.02.24|29-Feb-24|Feb-29-24|24-Feb-29|10/Oct/2000:13:55:36 -0700|2024:02:29 13:45:30
2024-02-29 back of 5pm|2024-02-29 front of 5|2024-02-29 Front of 5|2024-02-29 Back of 0|2024-02-29 13:45:30.5 PM|2024-02-29 1:45:30:5 PM|29 Feb|Feb 2024|2024 Feb|2024 XII|5 XII 2024|2024-02-29 2024-02-28|2024-02-29 13:45 14:45|2024-02-29 1345|2024-02-29 134530|1300 2024-01-01|2024-01-01 1300 2025|2024-01-01 1300 2025 1400|2024-02-29;|2024-02-29 #|2024-02-29,13:45
2024-02-29 next year|2024-02-29 last week|2024-02-29 this week|2024-03-03 this week|2024-03-03 sunday this week|2024-02-29 sunday this week|2024-02-29 monday next week|2024-02-29 13:45 today|2024-02-29 1 fortnight|2024-01-31 +1 month|2024-01-31 +1 year +2 days ago|2024-02-29 +99999999999 days|2024-02-29 +9999999999999 years|+12024-02-29|-12024-02-29|+99999999999-01-01|+9999999999999999999-01-01
2024-02-29T13:45:30.123456789Z|2024-02-29T13:45:30.9999|2024-02-29T13:45:30.1|2024-02-29T13:45:30.12Z|2024-02-29T13:45:30.|2024-02-29T13:45:30,5|2024-02-29T13.45.30|2024-02-29t13:45:30z|2024-02-29T13:45:30+0530|2024-02-29T13:45:30+5|2024-02-29T13:45:30+05:30:15|2024-02-29T13:45:30+053015|2024-02-29T13:45:30 +25:00|2024-02-29T13:45:30+24:00|2024-02-29T13:45:30-00:00|2024-02-29T13:45:30+05:3|2024-02-29T13:45Z|2024-02-29T13:45+01|2024-02-29 13:45 -0800|2024-02-29Z|2024-02-29T|2024-02-29 13
2024-02-29 second|2024-02-29 1 xyz|29th Feb 2024|February 29th 2024|Feb 29th, 2024 at 5pm|29TH feb 2024|2024-02-29 Europe|2024-02-29 Nope/Nowhere|5pm 2024-02-29|2024-02-29 5pm UTC|2024-02-29  13:45 |May 2024|May-05-2024|2024-5|1/2/3|1/2/70|jan|jan 5|jan 5 2024|+1 day|Z|2024.045|2024-01-01T10:00:00+01 +02|2024-01-01T10:00:00+01 +02 +03|xxxxxxxxxx|2024-01-01 6 month 2 weeks ago|2024-01-01 12 hours 5 min 3 sec|2024-01-01 +500 msec|2024-01-01 -5 usec|2024-01-01 first day of next month
2024-01-15 first sat of July 2025|2024-01-01 eighth day|2024-01-01 eight days|2024-01-01 previous month|2024-01-01 twelfth month|2024-01-01 sat|2024-01-01 saturdays|2024-01-01 weekday|2024-01-01 5 weekday|2024-01-06 0 weekdays|2024-01-07 -7 weekdays|2024-01-06 +11 weekdays|2024-01-05 +10 weekdays|2024-01-05 10 sundays|2024-01-05 -10 sundays|2024-01-05 sunday ago|2024-01-05 this friday|2024-01-05 next friday|2024-01-05 last friday|2024-01-05 +-5 days|2024-01-05 --5 days|2024-01-05 - 5 days""".replace("\n", "|").split("|")
ZONES = [None, "UTC", "America/New_York", "+01", "GMT", "Asia/Kolkata", "+00:00"]
WORDS = "acdt acst addt adt aedt aest ahdt ahst akdt akst amt apt ast awdt awst awt bdst bdt bmt bst cast cat cddt cdt cemt cest cet cmt cpt cst cwt chst dmt eat eddt edt eest eet emt ept est ewt ffmt fmt gdt gmt gst hdt hkst hkt hmt hpt hst hwt iddt idt imt ist jdt jmt jst kdt kmt kst lst mddt mdst mdt mest met mmt mpt msd msk mst mwt nddt ndt npt nst nwt nzdt nzmt nzst pddt pdt pkst pkt plmt pmt ppmt ppt pst pwt qmt rmt sast sdmt sjmt smt sst tbmt tmt uct utc wast wat wemt west wet wib wita wit wmt yddt ydt ypt yst ywt a b c d e f g h i j k l m n o p q r s t u v w x y z ab wgt brt pyt hovt azost".split()

def text(s, **k): return ("t", [{"$project": {"r": {"$dateFromString": {"dateString": s, **{x: y for x, y in k.items() if y is not None}}}}}])
DATA = {"t": [{"_id": 1}], "f": [{"_id": i, "s": s} for i, s in enumerate(("2024-02-29", "2024-02-29T13:45:30.123Z", "Feb 29 2024", "2024-03-10 02:30", "2024-11-03 01:30"))]}
CASES = [text(s, timezone=z) for s in FIXED for z in ZONES[:3]]
CASES += [text(f"2024-07-01 10:00 {w}", timezone=z) for w in WORDS for z in (None, "America/New_York")]
CASES += [("f", [{"$sort": {"_id": 1}}, {"$project": {"r": {"$dateFromString": {"dateString": "$s", **({"timezone": z} if z else {}), "onError": {"$concat": ["bad ", "$s"]}}}}}]) for z in ZONES]
n = lambda a, b: str(R.randint(a, b))
two = lambda a, b: f"{R.randint(a, b):02d}"
MONTH = ["Jan", "feb", "MAR", "april", "May", "sept", "Sep", "december", "XI", "I", "V", "x", "iii"]
DAY = ["mon", "Tuesday", "wednesdays", "SAT", "sun", "fri", "thu"]
UNIT = ["day", "days", "week", "weeks", "month", "months", "year", "hours", "min", "minutes", "sec", "secs", "msec", "fortnight", "weekday", "weekdays", "ms", "µs", *DAY]
NTH = ["first", "second", "third", "last", "next", "this", "previous", "fifth", "twelfth", "eight"]
def year(): return R.choice(("2024", "1999", "1970", "2023", "24", "70", "69", "5", "0001", "999"))
def date():
    y, m, d = year(), R.choice((two(0, 13), n(1, 12), two(1, 12), two(1, 12))), R.choice((two(0, 32), n(1, 31), two(1, 28), two(1, 28)))
    s, name = R.choice("-/. "), R.choice(MONTH)
    return R.choice((f"{y}-{m}-{d}", f"{y}{s}{m}{s}{d}", f"{d}{s}{m}{s}{y}", f"{m}/{d}/{y}", f"{d}{s}{name}{s}{y}", f"{name}{s}{d}{s}{y}", f"{name} {d}{R.choice(('st', 'nd', 'th', ''))}, {y}", f"{y}{s}{name}{s}{d}", f"{y}{s}{name}", f"{name}{s}{y}", f"{d}{s}{name}", f"{y}-W{two(0, 54)}-{n(0, 8)}", f"{y}W{two(1, 53)}", f"{y}{m}{d}", f"{y}{R.choice(('', '.', '-'))}{R.randint(0, 370):03d}", f"@{R.randint(-10**10, 10**10)}", f"{y}-{m}"))
def time():
    h, m, s, c = R.choice((n(0, 24), two(0, 25), two(0, 23))), R.choice((n(0, 61), two(0, 59))), R.choice((n(0, 61), two(0, 59))), R.choice((":", ":", "."))
    p = R.choice(("am", "PM", "a.m.", "P.M", "p")) if R.random() < 0.3 else ""
    return R.choice((f"{h}{c}{m}", f"{h}{c}{m}{c}{s}", f"{h}{c}{m}{c}{s}", f"{h}{c}{m}{c}{s}.{R.randint(0, 10**R.randint(1, 9))}", f"{h}{m}", f"{h}{m}{s}", f"T{h}{c}{m}", f"t{h}", h)) + R.choice(("", " ")) * bool(p) + p
def zone(): return R.choice(("Z", "UTC", "gmt", "EST", "pdt", "(CET)", "+01", "-0330", "+05:45", "GMT+3", "GMT-02:00", "+123", "+1:30", "Foo", "Europe/Paris", "+01:02:03", "A", "+053015"))
def move(): return R.choice((lambda: f"{R.choice(('+', '-', '', '+ ', '--'))}{n(0, 40)}{R.choice(('', ' '))}{R.choice(UNIT)}", lambda: f"{R.choice(NTH)} {R.choice(UNIT)}", lambda: f"{R.choice(NTH)} {R.choice(DAY)} of", lambda: f"{R.choice(('first', 'last'))} day of", lambda: R.choice(("tomorrow", "yesterday", "now", "noon", "midnight", "today", "ago", "back of 5", "front of 7pm")), lambda: R.choice(DAY)))()
def any_():
    parts = [date()] * (R.random() < 0.95) + [time()] * (R.random() < 0.6) + [zone()] * (R.random() < 0.3) + [move() for _ in range(R.choice((0, 0, 0, 1, 1, 2, 3)))]
    if R.random() < 0.3: R.shuffle(parts)
    s = parts[0] if parts else ""
    for p in parts[1:]: s += R.choice((" ", " ", " ", "T", ",", ", ", "", "  ", "\t")) + p
    return s
CASES += [text(any_(), timezone=R.choice(ZONES[:3]) if R.random() < 0.3 else None) for _ in range(12000)]
# by format
FORMATS = [("29/02/2024", "%d/%m/%Y"), ("2024-060", "%Y-%j"), ("2024 09 4", "%G %V %u"), ("13:45:30.123 2024-02-29", "%H:%M:%S.%L %Y-%m-%d"), ("2024-02-29 +0530", "%Y-%m-%d %z"), ("2024-02-29 -330", "%Y-%m-%d %Z"), ("29 Feb 2024", "%d %b %Y"), ("29 February 2024", "%d %B %Y"), ("100%", "100%%"), ("2024-02", "%Y-%m"), ("2024", "%Y"), ("", "%Y"), ("", ""), ("2024-02-29", ""), ("2024-02-29", "%"), ("2024-02-29", "%q"), ("2024 60 13", "%Y %j %H"), ("2024-02-29 America/New_York", "%Y-%m-%d %z"), ("2024 2 1", "%G %m %d"), ("2024 5", "%Y %U"), ("2023-02-29", "%Y-%m-%d"), ("2023-01-01 24", "%Y-%m-%d %H"), ("2023-01-01 23:59:60", "%Y-%m-%d %H:%M:%S"), ("5 1", "%V %u"), ("2020 5", "%Y %u"), ("2020-01-01 05:06 EST", "%Y-%m-%d %H:%M %z"), ("5 2020", "%j %Y"), ("2020 2021", "%Y %Y"), ("Mon", "%a"), ("%", "%%"), ("2020", "%%"), ("2020é05é06", "%Yé%mé%d")]
CASES += [text(s, format=f, timezone=z) for s, f in FORMATS for z in ZONES[:3]]
LETTERS = "YmdHMSLjuVGBbzZ"
def piece(c): return R.choice({"Y": ("2024", "24", "0001", "20240"), "m": ("1", "02", "12", "13", "0"), "d": ("1", "02", "31", "0", "32"), "H": ("0", "13", "23", "24", "7"), "M": ("0", "13", "59", "60"), "S": ("0", "13", "59", "60"), "L": ("1", "12", "123", "1234"), "j": ("0", "1", "60", "365", "366", "367", "001"), "u": ("0", "1", "7", "8"), "V": ("0", "1", "53", "54", "09"), "G": ("2024", "2020", "20"), "B": ("May", "february", "foo"), "b": ("may", "Feb", "June"), "z": ("+01", "Z", "EST", "+0530", "+05:30", "+1", "x", "UTC", "(PST)"), "Z": ("+90", "-90", "90", "+", "+99999")}[c])
def pair():
    cs = ["Y", "m", "d"] + R.sample(LETTERS, R.randint(0, 4)) if R.random() < 0.6 else R.choice((["G", "V", "u"], ["Y", "j"], [])) + R.sample(LETTERS, R.randint(1, 4))
    if R.random() < 0.3: R.shuffle(cs)
    s = f = ""
    for c in cs:
        sep = R.choice(("-", " ", ":", "/", "", "T"))
        s += piece(c) + (sep if R.random() < 0.96 else "")
        f += "%" + c + (sep if R.random() < 0.98 else "")
    return s, f
CASES += [text(s, format=f, timezone=R.choice(ZONES[:3]) if R.random() < 0.3 else None) for s, f in (pair() for _ in range(5000))]
