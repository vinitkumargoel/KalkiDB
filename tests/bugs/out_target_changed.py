"""$out does not undo what somebody did to its target while it ran."""
from lab import *
s, = replset(1)
c, bad = s.c, []
c.t.src.insert_many([{"_id": i, "a": 1} for i in range(40)])
slow = {"$set": {"z": {"$function": {"body": "function(){const e=Date.now()+30;while(Date.now()<e){};return 1}", "args": [], "lang": "js"}}}}


def case(what, change, holds, fails=True):
    c.t.drop_collection("dst")
    c.t.drop_collection("dst2")
    c.t.dst.insert_one({"_id": "old"})
    c.t.dst.create_index("b")
    out = []
    th = threading.Thread(target=lambda: out.append(attempt(lambda: list(c.t.src.aggregate([slow, {"$out": "dst"}])))))
    th.start()
    time.sleep(.5)
    change()
    th.join()
    print(what, "->", str(out[0])[:170])
    if fails != (" 125:" in str(out[0])[:40]) or not holds():
        bad.append(what)


dst = c.t.dst
case("an index", lambda: dst.create_index("a", unique=True), lambda: "a_1" in dst.index_information())
case("an index less", lambda: dst.drop_index("b_1"), lambda: "b_1" not in dst.index_information())
case("a validator", lambda: c.t.command("collMod", "dst", validator={"q": 1}), lambda: "validator" in dst.options())
case("drop", dst.drop, lambda: "dst" not in c.t.list_collection_names())
case("rename", lambda: dst.rename("dst2"), lambda: sorted(c.t.list_collection_names()) == ["dst2", "src"])
case("a write", lambda: dst.insert_one({"_id": "more"}), lambda: dst.count_documents({}) == 40, fails=False)
case("nothing", lambda: 0, lambda: dst.count_documents({}) == 40 and "b_1" in dst.index_information(), fails=False)
left = [n for n in c.t.list_collection_names() if n.startswith("tmp")]
verdict(bad or left, f"undone or wrong: {bad}; left behind: {left}")
