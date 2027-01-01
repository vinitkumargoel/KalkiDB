"""What it takes to read a program counts as a script's memory too."""
from lab import *
s = Server("--memoryLimit", "1024")
s.c.t.c.insert_one({"_id": 1})
before, peak, over = s.memory(), [0], threading.Event()
def watch():
    while not over.is_set():
        peak[0] = max(peak[0], s.memory())
        time.sleep(.02)
th = threading.Thread(target=watch)
th.start()
for body in ("return eval('[' + '1,'.repeat(8e6) + ']').length", "return eval('1+'.repeat(1000) + '1;' + 'a=b(1);'.repeat(2e6))"):
    r = attempt(lambda: list(s.c.t.c.aggregate([{"$project": {"r": {"$function": {"body": "function() {" + body + "}", "args": [], "lang": "js"}}}}], maxTimeMS=20000)))
    print(str(r)[:150], peak[0], "MB")
over.set()
th.join()
small = s.c.t.c.aggregate([{"$project": {"r": {"$function": {"body": "function() { return eval('[' + '1,'.repeat(1e5) + ']').length }", "args": [], "lang": "js"}}}}]).next()["r"]
verdict(peak[0] > before + 300 or small != 100000, f"{peak[0]:.0f} MB at most; a program of usual size gives {small}")
