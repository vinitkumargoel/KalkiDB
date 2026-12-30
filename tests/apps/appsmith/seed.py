"""Makes one large Appsmith database out of a few real people. usage: seed.py <copies> <from port> <to port>...

<from> holds what Appsmith itself wrote for some people (`python3 seed.py people <web port>` makes them). Everything that belongs to one of them
(workspace, roles, applications, pages, queries, JavaScript objects, data sources, themes) is written <copies> times to each server in <to>, with new ids
and a new email address each time. All servers get the same bytes and the same indexes."""
import hashlib, re, struct, sys, time
import bson, pymongo
from bson.raw_bson import RawBSONDocument
from bson.codec_options import CodecOptions

SOLO = ["SampleAppIDETest.json", "ContextSwitching.json", "SampleAppIDETest.json", "PartialImportExport/PartialImportExportSampleApp.json"]


def connect(port):
    return pymongo.MongoClient("127.0.0.1", port, directConnection=True).get_database("appsmith", codec_options=CodecOptions(document_class=RawBSONDocument))


def people(port):
    from api import Api
    from ops import Person
    Api(port).first()
    for i, app in enumerate(SOLO):
        p = Person(port, f"u{i:012d}@example.com", app)
        p.members(), p.theme(), p.publish(), p.save_layout(), p.favourite(), p.view(), p.home()


def belongings(db):
    """For each person: {collection: [raw document]}."""
    for u in list(db.user.find({"email": {"$regex": "^u[0-9]{12}@"}})):
        ws = [bson.ObjectId(g["defaultDomainId"]) for g in db.permissionGroup.find({"assignedToUserIds": str(u["_id"]), "defaultDomainType": "Workspace"})]
        w = [str(x) for x in ws]
        apps = [str(a["_id"]) for a in db.application.find({"workspaceId": {"$in": w}})]
        ds = [str(d["_id"]) for d in db.datasource.find({"workspaceId": {"$in": w}})]
        own = {"user": {"_id": u["_id"]}, "userData": {"userId": str(u["_id"])}, "workspace": {"_id": {"$in": ws}}, "permissionGroup": {"defaultDomainId": {"$in": w + [str(u["_id"])]}},
               "application": {"workspaceId": {"$in": w}}, "datasource": {"workspaceId": {"$in": w}}, "datasourceStorage": {"datasourceId": {"$in": ds}}}
        own |= {c: {"applicationId": {"$in": apps}} for c in ("newPage", "newAction", "actionCollection", "theme")}
        yield u["email"], {c: [d.raw for d in db[c].find(q)] for c, q in own.items()}


def template(email, own):
    """Each document cut at the places where ids and the address stand."""
    ids = [bson.decode(d)["_id"] for ds in own.values() for d in ds]
    find = re.compile(b"(" + b"|".join([re.escape(i.binary) for i in ids] + [str(i).encode() for i in ids] + [email.encode()]) + b")")
    names = {i.binary: i.binary for i in ids} | {str(i).encode(): i.binary for i in ids}
    return {c: [find.split(d) for d in ds] for c, ds in own.items()}, names


def copy(parts, names, n, at):
    new, email = {}, b"u%012d@example.com" % n
    for i in set(names.values()):
        new[i] = struct.pack(">I", at + n * 60 + struct.unpack(">I", i[:4])[0] % 60) + hashlib.md5(b"%d" % n + i).digest()[:8]
    m = {k: new[v] if len(k) == 12 else new[v].hex().encode() for k, v in names.items()}
    return [RawBSONDocument(b"".join(x if j % 2 == 0 else m.get(x, email) for j, x in enumerate(d))) for d in parts]


if __name__ == "__main__":
    if sys.argv[1] == "people":
        sys.exit(people(int(sys.argv[2])))
    n, src, to = int(sys.argv[1]), connect(int(sys.argv[2])), [connect(int(p)) for p in sys.argv[3:]]
    for name in src.list_collection_names():
        docs = list(src[name].find())
        for t in to:
            t[name].drop()
            t.create_collection(name)
            if docs:
                t[name].insert_many(docs)
    who = [template(*b) for b in belongings(src)]
    started = [0.0] * len(to)
    for i in range(0, n, 20):
        batch = {}
        for k in range(i, min(n, i + 20)):
            parts, names = who[k % len(who)]
            for c, ds in parts.items():
                batch.setdefault(c, []).extend(copy(ds, names, 1000 + k, 1_700_000_000))
        for j, t in enumerate(to):
            b = time.time()
            for c, ds in batch.items():
                if ds:
                    t[c].insert_many(ds, ordered=False)
            started[j] += time.time() - b
    for j, t in enumerate(to):
        b = time.time()
        for name in src.list_collection_names():
            ix = [{k: v for k, v in i.items() if k != "ns"} for i in src.command("listIndexes", name)["cursor"]["firstBatch"]]
            ix = [i for i in ix if i["name"] != "_id_"]
            if ix:
                t.command("createIndexes", name, indexes=ix)
        print(f"{sys.argv[3 + j]}: inserts {started[j]:.1f} s, indexes {time.time() - b:.1f} s,", {c: t[c].estimated_document_count() for c in ("user", "newPage", "newAction", "actionCollection", "permissionGroup")})
