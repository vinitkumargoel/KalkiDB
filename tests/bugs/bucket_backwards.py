"""A bucket with its readings in falling order takes about as long as one in rising order."""
from bucket_lab import *

s = Server()
w = Wire(s.port, 50)
w.ok({"create": "s", "timeseries": {"timeField": "t"}}, "db")
date, n, took = datetime.datetime.fromtimestamp(T / 1000, datetime.timezone.utc), 60000, []
for i, order in enumerate((range(n), reversed(range(n)))):
    b = bucket(0, {}, n=n, version=1)
    b["_id"] = ObjectId(struct.pack(">IQ", T // 1000, i))
    b["data"] = {"t": {str(k): date for k in order}}
    start = time.time()
    r = insert(w, b)
    took.append(time.time() - start)
    print(f"{took[-1]:.2f} s", str(r)[:100])
verdict(took[1] > 4 * took[0] + .3, f"{took[1]:.1f} s instead of {took[0]:.1f} s for {n} readings")
