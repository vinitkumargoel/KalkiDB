"""KalkiDB and SQLite inside a Python program, one request at a time. usage: bench.py [rounds]
Both make a document or a row of 10 values and read all of them back. Prints the median of the rounds, per second.
SQLite: a table with a column for each value and whole numbers as ids, write-ahead log, synchronous = normal. Before: pip install ./packages/python"""
import shutil, sqlite3, statistics, sys, tempfile, time
import kalkidb as engine  # the function below has the name of the module
N, SECS = 50_000, 1.0

def doc(i): return {"_id": i, "username": f"user{i:012}", "email": f"user{i}@example.com", "age": i % 60, "group": i * 7919 % 1000, "balance": i / 7, "created": 1700000000000 + i, "active": True, "city": "Bengaluru", "bio": "x" * 80}
def kalkidb(folder):
    c = engine.Client(folder); t = c.bench.docs; t.insert_many([doc(i) for i in range(N)]); t.create_index([("group", 1), ("created", -1)])
    yield "Insert", lambda i: t.insert_one(doc(N + i))
    yield "Read by id", lambda i: t.find_one({"_id": i * 7919 % N})
    yield "Update", lambda i: t.update_one({"_id": i * 7919 % N}, {"$inc": {"age": 1}})
    yield "Indexed query, 20 results", lambda i: list(t.find({"group": i % 1000}, sort=[("created", -1)], limit=20))
    c.close()
def sqlite(folder):
    c = sqlite3.connect(folder + ".db", isolation_level=None); x = c.execute; x("pragma journal_mode = wal"); x("pragma synchronous = normal"); x("pragma mmap_size = 2147418112")
    x("create table docs (id integer primary key, username text, email text, age integer, grp integer, balance real, created integer, active integer, city text, bio text)")
    insert = "insert into docs values (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"; x("begin"); c.executemany(insert, [tuple(doc(i).values()) for i in range(N)]); x("commit"); x("create index i on docs (grp, created desc)")
    yield "Insert", lambda i: x(insert, tuple(doc(N + i).values()))
    yield "Read by id", lambda i: x("select * from docs where id = ?", (i * 7919 % N,)).fetchone()
    yield "Update", lambda i: x("update docs set age = age + 1 where id = ?", (i * 7919 % N,))
    yield "Indexed query, 20 results", lambda i: x("select * from docs where grp = ? order by created desc limit 20", (i % 1000,)).fetchall()
    c.close()

results = {}
for _ in range(int(sys.argv[1]) if len(sys.argv) > 1 else 3):
    for name, make in ("SQLite", sqlite), ("KalkiDB", kalkidb):
        folder = tempfile.mkdtemp()
        for work, f in make(folder + "/data"):
            assert work == "Insert" or f(1), work
            n, start = 0, time.perf_counter()
            while (took := time.perf_counter() - start) < SECS:
                for n in range(n, n + 100): f(n)
                n += 1
            results.setdefault(work, {}).setdefault(name, []).append(n / took)
        shutil.rmtree(folder)
for work, r in results.items(): print(f"{work:26}", *(f"{name} {statistics.median(v):>9,.0f}  " for name, v in r.items()))
