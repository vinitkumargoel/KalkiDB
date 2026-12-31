"""A content management system whose users define their own content types. It doesn't know which server it talks to: `srv` runs commands.

types      what a type's fields are; each change makes a new validator for `entries` and moves the old content over
entries    the drafts. `f` holds the fields as the user named them, dots, dollars and all; `i18n.<locale>` the translations
published  what readers see: a copy made at publishing, with its references
revisions  every saved version
jobs       publishing and unpublishing at a time, taken with a lease
locales    each with the one to fall back to"""
import datetime as dt
from bson import Decimal128, Int64, ObjectId, Regex

T0 = dt.datetime(2026, 12, 1, 8)
KINDS = {"text": "string", "rich": "object", "number": "number", "money": "decimal", "date": "date", "flag": "bool", "ref": "objectId", "list": "array", "any": None}
odd = lambda k: "." in k or k.startswith("$") or k == ""          # a path can't say this name

def get(key, of="$f"): return {"$getField": {"field": {"$literal": key}, "input": of}}
def put(key, value, of="$f"): return {"$setField": {"field": {"$literal": key}, "input": of, "value": value}}

class Site:
    def __init__(self, srv, rng):
        self.srv, self.rng, self.now, self.ids, self.types = srv, rng, T0, 0, {}
    def id(self): self.ids += 1; return ObjectId(f"{int(T0.timestamp()):08x}{self.ids:016x}")
    def ask(self, cmd, what, **k): return self.srv.both(cmd, what, **k)
    def find(self, coll, filter, what, ordered=None, **more): return self.ask({"find": coll, "filter": filter, **more}, what, ordered="sort" in more if ordered is None else ordered).get("rows", [])
    def agg(self, coll, p, what, ordered=False, **more): return self.ask({"aggregate": coll, "pipeline": p, "cursor": {}, **more}, what, ordered=ordered).get("rows", [])
    def update(self, coll, q, u, what, **more): return self.ask({"update": coll, "updates": [{"q": q, "u": u, **more}]}, what)

    # -- setting up
    def install(self, locales):
        a = self.ask
        a({"create": "entries", "validator": {}, "changeStreamPreAndPostImages": {"enabled": True}}, "install"); a({"create": "published"}, "install")
        a({"insert": "locales", "documents": [{"_id": k, "back": v} for k, v in locales.items()]}, "install"); self.locales = list(locales)
        a({"createIndexes": "entries", "indexes": [
            {"key": {"type": 1, "status": 1, "updated": -1}, "name": "list"},
            {"key": {"f.$**": 1}, "name": "fields"},
            {"key": {"i18n.$**": 1}, "name": "translations"},
            {"key": {"site": 1, "extra.$**": 1}, "name": "extra"},
            {"key": {"$**": 1}, "name": "words", "wildcardProjection": {"tags": 1, "author": 1, "parent": 1}},
            {"key": {"type": 1, "slug": 1}, "name": "slug", "unique": True, "partialFilterExpression": {"slug": {"$type": "string"}, "deleted": None}},
            {"key": {"path": 1, "pos": 1}, "name": "tree"}, {"key": {"refs.to": 1, "refs.field": 1}, "name": "refs"},
            {"key": {"publishAt": 1}, "name": "due", "sparse": True}]}, "install")
        a({"createIndexes": "published", "indexes": [{"key": {"type": 1, "at": -1}, "name": "feed"}, {"key": {"f.$**": 1}, "name": "fields"},
            {"key": {"type": 1, "url": 1}, "name": "url", "collation": {"locale": "en", "strength": 2}},
            {"key": {"$**": "text"}, "name": "search", "weights": {"title": 10}, "language_override": "lang"}]}, "install")
        a({"createIndexes": "revisions", "indexes": [{"key": {"entry": 1, "v": -1}, "name": "ev", "unique": True}]}, "install")
        a({"createIndexes": "jobs", "indexes": [{"key": {"state": 1, "at": 1}, "name": "due"}]}, "install")
        a({"create": "site", "viewOn": "published", "pipeline": [{"$lookup": {"from": "entries", "localField": "_id", "foreignField": "_id", "pipeline": [{"$project": {"deleted": 1, "author": 1}}], "as": "src"}},
            {"$match": {"src.deleted": None}}, {"$set": {"by": {"$first": "$src.author"}}}, {"$unset": "src"}]}, "install")

    # -- content types
    def rule(self, t):
        """The JSON schema of one type."""
        props, need = {}, []
        for f in t["fields"]:
            p = {} if f["kind"] == "any" else {"bsonType": [KINDS[f["kind"]], "null"] if not f.get("need") else KINDS[f["kind"]]}
            p.update(f.get("rule", {}))
            if f.get("title"): p["title"] = f["title"]
            props[f["key"]] = p
            if f.get("need"): need.append(f["key"])
        s = {"bsonType": "object", "title": f"type {t['_id']}", "properties": {"f": {"bsonType": "object", "properties": props, **({"required": need} if need else {}), **({"additionalProperties": False} if t.get("closed") else {})}}, "required": ["f"]}
        return s
    def validators(self, level="moderate", action="error"):
        v = {"$or": [{"type": {"$nin": sorted(self.types)}}, *[{"type": k, "$jsonSchema": self.rule(t)} for k, t in sorted(self.types.items())]]} if len(self.types) != 1 else {"$jsonSchema": self.rule(next(iter(self.types.values())))}
        return self.ask({"collMod": "entries", "validator": v, "validationLevel": level, "validationAction": action}, "change validator")
    def define(self, name, fields, **more):
        self.types[name] = {"_id": name, "fields": fields, "v": 1, **more}
        self.update("types", {"_id": name}, self.types[name], "define a type", upsert=True); self.validators()
    def add_field(self, name, field, default):
        t = self.types[name]; t["fields"].append(field); t["v"] += 1; k = field["key"]
        self.update("types", {"_id": name}, {"$push": {"fields": field}, "$inc": {"v": 1}}, "add a field")
        if odd(k): self.update("entries", {"type": name}, [{"$set": {"f": put(k, {"$ifNull": [get(k), {"$literal": default}]})}}], "fill an odd field", multi=True)
        else: self.update("entries", {"type": name, f"f.{k}": {"$exists": False}}, {"$set": {f"f.{k}": default}}, "fill a field", multi=True)
        self.validators()
    def rename_field(self, name, old, new):
        t = self.types[name]
        if any(f["key"] == new for f in t["fields"]): return
        for f in t["fields"]:
            if f["key"] == old: f["key"] = new
        self.update("types", {"_id": name}, {"$set": {"fields.$[x].key": new}}, "rename in type", arrayFilters=[{"x.key": old}])
        self.validators(level="off")
        if odd(old) or odd(new): self.update("entries", {"type": name}, [{"$set": {"f": put(new, get(old))}}, {"$set": {"f": {"$unsetField": {"field": {"$literal": old}, "input": "$f"}}}}], "rename an odd field", multi=True)
        else: self.update("entries", {"type": name}, {"$rename": {f"f.{old}": f"f.{new}"}}, "rename a field", multi=True)
        self.validators()
    def convert_field(self, name, key, kind):
        """The user says that a text is a number from now on. What can't be converted goes to `lost`."""
        f = next(f for f in self.types[name]["fields"] if f["key"] == key); f["kind"] = kind; f.pop("rule", None); f.pop("need", None)
        to = {"text": "string", "number": "double", "money": "decimal", "date": "date", "flag": "bool"}.get(kind)
        self.validators(level="off")
        if to:
            v = {"$convert": {"input": get(key), "to": to, "onError": None, "onNull": None}}
            self.update("entries", {"type": name}, [{"$set": {"lost": {"$cond": [{"$and": [{"$eq": [v, None]}, {"$ne": [{"$ifNull": [get(key), None]}, None]}]}, {"$mergeObjects": ["$lost", {"$arrayToObject": [[{"k": {"$literal": key}, "v": get(key)}]]}]}, "$lost"]}, "f": put(key, v)}}], "convert a field", multi=True)
        self.update("types", {"_id": name, "fields.key": key}, {"$set": {"fields.$.kind": kind}}, "convert in type")
        self.validators(level=self.rng.choice(["moderate", "strict"]))
        self.invalid(name)
    def invalid(self, name): return self.find("entries", {"type": name, "$nor": [{"$jsonSchema": self.rule(self.types[name])}]}, "find invalid entries", projection={"_id": 1})

    # -- editing
    def create(self, type, f, author, site, tags, parent=None, slug=None, refs=(), extra=None):
        d = {"_id": self.id(), "type": type, "status": "draft", "v": 1, "site": site, "author": author, "tags": tags, "f": f, "refs": list(refs), "updated": self.now, "path": [], "pos": self.ids}
        if slug is not None: d["slug"] = slug
        if extra is not None: d["extra"] = extra
        if parent:
            p = self.find("entries", {"_id": parent}, "get parent", projection={"path": 1})
            if p: d["parent"] = parent; d["path"] = [*p[0].get("path", []), parent]
        r = self.ask({"insert": "entries", "documents": [d]}, "create an entry")
        if r.get("n"): self.save_revision(d["_id"]); return d["_id"]
    def save_revision(self, i):
        self.agg("entries", [{"$match": {"_id": i}}, {"$project": {"_id": {"$concat": [{"$toString": "$_id"}, "/", {"$toString": "$v"}]}, "entry": "$_id", "v": 1, "at": self.now, "f": 1, "i18n": 1, "tags": 1}},
            {"$merge": {"into": "revisions", "whenMatched": "keepExisting"}}], "save a revision")
    def edit(self, i, key, value, v=None):
        q = {"_id": i, **({"v": v} if v else {})}
        u = [{"$set": {"f": put(key, {"$literal": value}), "v": {"$add": ["$v", 1]}, "updated": self.now}}] if odd(key) else {"$set": {f"f.{key}": value, "updated": self.now}, "$inc": {"v": 1}}
        r = self.ask({"findAndModify": "entries", "query": q, "update": u, "new": True}, "edit a field")
        if r.get("value"): self.save_revision(i)
        return r.get("value")
    def translate(self, i, locale, key, value):
        if odd(key): u = [{"$set": {"i18n": put(locale, put(key, {"$literal": value}, {"$ifNull": [get(locale, "$i18n"), {}]}), {"$ifNull": ["$i18n", {}]}), "v": {"$add": ["$v", 1]}}}]
        else: u = {"$set": {f"i18n.{locale}.{key}": value}, "$inc": {"v": 1}, "$addToSet": {"langs": locale}}
        self.ask({"findAndModify": "entries", "query": {"_id": i}, "update": u, "new": True}, "translate"); self.save_revision(i)
    def blocks(self, i, how, n=0, value=None):
        u = {"add": {"$push": {"f.body.blocks": {"$each": [value], "$position": n}}}, "mark": {"$set": {"f.body.blocks.$[b].done": value}}, "drop": {"$pull": {"f.body.blocks": {"kind": value}}},
             "sort": {"$push": {"f.body.blocks": {"$each": [], "$sort": {"n": 1}, "$slice": 6}}}, "swap": {"$set": {f"f.body.blocks.{n}": value}}, "inc": {"$inc": {"f.body.blocks.$[].n": 1}}}[how]
        o = {"arrayFilters": [{"$or": [{"b.kind": "img"}, {"b.n": {"$gte": 3}}]}]} if how == "mark" else {}
        self.ask({"findAndModify": "entries", "query": {"_id": i, "f.body.blocks": {"$type": "array"}}, "update": u, "new": True, **o}, "edit blocks")
    def revert(self, i, v):
        old = self.find("revisions", {"entry": i, "v": v}, "get a revision")
        if old: self.ask({"findAndModify": "entries", "query": {"_id": i}, "update": [{"$set": {"f": {"$literal": old[0]["f"]}, "v": {"$add": ["$v", 1]}}}], "new": True}, "revert"); self.save_revision(i)
    def diff(self, i, a, b):
        """Which fields two revisions have different."""
        pair = lambda v: {"$objectToArray": {"$ifNull": [{"$first": {"$map": {"input": {"$filter": {"input": "$r", "cond": {"$eq": ["$$this.v", v]}}}, "in": "$$this.f"}}}, {}]}}
        return self.agg("revisions", [{"$match": {"entry": i, "v": {"$in": [a, b]}}}, {"$sort": {"v": 1}}, {"$group": {"_id": "$entry", "r": {"$push": "$$ROOT"}}}, {"$set": {"x": pair(a), "y": pair(b)}},
            {"$project": {"gone": {"$setDifference": ["$x.k", "$y.k"]}, "new": {"$setDifference": ["$y.k", "$x.k"]}, "changed": {"$filter": {"input": "$y", "as": "q", "cond": {"$and": [{"$in": ["$$q.k", "$x.k"]}, {"$not": {"$in": ["$$q", "$x"]}}]}}}}}], "compare revisions")
    def move(self, i, to):
        p = self.find("entries", {"_id": to}, "get parent", projection={"path": 1})
        if not p or i == to or i in p[0].get("path", []): return
        path = [*p[0].get("path", []), to]
        self.srv.begin()
        self.update("entries", {"_id": i}, {"$set": {"parent": to, "path": path}}, "move")
        self.update("entries", {"path": i}, [{"$set": {"path": {"$concatArrays": [path, {"$slice": ["$path", {"$indexOfArray": ["$path", i]}, {"$size": "$path"}]}]}}}], "move the tree below", multi=True)
        self.srv.end()
    def delete(self, i):
        if self.find("entries", {"refs.to": i, "deleted": None}, "who refers to it", projection={"_id": 1, "refs.$": 1}): return
        self.srv.begin()
        self.update("entries", {"_id": i}, {"$set": {"deleted": self.now, "status": "gone"}, "$unset": {"publishAt": 1}}, "delete"); self.ask({"delete": "published", "deletes": [{"q": {"_id": i}, "limit": 1}]}, "delete")
        self.srv.end()

    # -- publishing
    def fields_in(self, locale, of="$f", i18n="$i18n"):
        """The fields in a language: what is not translated comes from the languages it falls back to, then from the original."""
        chain = self.agg("locales", [{"$match": {"_id": locale}}, {"$graphLookup": {"from": "locales", "startWith": "$back", "connectFromField": "back", "connectToField": "_id", "as": "c", "depthField": "d"}},
            {"$project": {"c": {"$sortArray": {"input": "$c", "sortBy": {"d": -1}}}}}], "languages to fall back to")
        names = [*[x["_id"] for x in chain[0]["c"]], locale] if chain else [locale]
        full = lambda l: {"$arrayToObject": {"$filter": {"input": {"$objectToArray": {"$ifNull": [get(l, i18n), {}]}}, "cond": {"$not": {"$in": ["$$this.v", [None, ""]]}}}}}
        return {"$mergeObjects": [of, *[full(l) for l in names]]}
    def resolve(self, depth):
        """References of references, `depth` levels."""
        p = [{"$project": {"type": 1, "f": 1, "refs": 1, "slug": 1}}]
        if depth: p += [{"$lookup": {"from": "entries", "let": {"to": "$refs.to"}, "pipeline": [{"$match": {"$expr": {"$in": ["$_id", {"$ifNull": ["$$to", []]}]}, "deleted": None}}, *self.resolve(depth - 1), {"$sort": {"_id": 1}}], "as": "with"}}, {"$unset": "refs"}]
        return p
    def publish(self, i, locale="en"):
        self.srv.begin()
        self.agg("entries", [{"$match": {"_id": i, "deleted": None}}, {"$limit": 1}], "read to publish")
        r = self.ask({"findAndModify": "entries", "query": {"_id": i, "deleted": None}, "update": {"$set": {"status": "published", "publishedV": 1}, "$unset": {"publishAt": 1}}, "new": True}, "publish")
        d = r.get("value")
        if d:
            title = {"$ifNull": [get("title"), get("名前"), "untitled"]}
            rows = self.agg("entries", [{"$match": {"_id": i}}, {"$project": {"type": 1, "tags": 1, "v": 1, "site": 1, "f": self.fields_in(locale), "title": title, "url": {"$concat": ["/", "$type", "/", {"$ifNull": ["$slug", {"$toString": "$_id"}]}]}, "at": self.now, "refs": 1}}], "make the copy")
            if rows: self.update("published", {"_id": i}, rows[0], "store the copy", upsert=True)
        self.srv.end()
    def schedule(self, i, at, what="publish"):
        self.update("jobs", {"_id": f"{i}/{what}"}, {"$set": {"entry": i, "do": what, "at": at, "state": "wait"}, "$unset": {"until": 1}}, "schedule", upsert=True)
        self.update("entries", {"_id": i}, {"$set": {"publishAt": at}} if what == "publish" else {"$set": {"until": at}}, "schedule")
    def tick(self, minutes):
        self.now += dt.timedelta(minutes=minutes)
        while True:
            r = self.ask({"findAndModify": "jobs", "query": {"$or": [{"state": "wait", "at": {"$lte": self.now}}, {"state": "work", "lease": {"$lt": self.now}}]}, "sort": {"at": 1, "_id": 1}, "update": {"$set": {"state": "work", "lease": self.now + dt.timedelta(minutes=5)}, "$inc": {"tries": 1}}, "new": True}, "take a job")
            j = r.get("value")
            if not j: return
            if j["do"] == "publish": self.publish(j["entry"])
            else: self.ask({"delete": "published", "deletes": [{"q": {"_id": j["entry"]}, "limit": 0}]}, "unpublish"); self.update("entries", {"_id": j["entry"]}, {"$set": {"status": "archived"}}, "unpublish")
            self.update("jobs", {"_id": j["_id"]}, {"$set": {"state": "done"}}, "finish a job")

    # -- reading
    def condition(self, r):
        """One row of the filter a user clicked together, as a query. Odd names need $expr, which compares in another way."""
        k, op, v = r["key"], r["op"], r["value"]
        if odd(k):
            x = get(k); lit = {"$literal": v}
            return {"$expr": {"is": {"$eq": [x, lit]}, "not": {"$ne": [x, lit]}, "over": {"$gt": [x, lit]}, "under": {"$lt": [x, lit]}, "set": {"$ne": [{"$type": x}, "missing"]}, "empty": {"$in": [{"$ifNull": [x, None]}, [None, "", []]]},
                "in": {"$in": [x, {"$literal": v if isinstance(v, list) else [v]}]}, "like": {"$regexMatch": {"input": {"$convert": {"input": x, "to": "string", "onError": "", "onNull": ""}}, "regex": str(v)[:3].replace("(", "").replace("\\", "").replace("[", "").replace("*", ""), "options": "i"}}, "between": {"$and": [{"$gte": [x, lit]}, {"$lte": [x, {"$literal": r["to"]}]}]}}[op]}
        p = f"f.{k}"
        if op == "like": return {p: Regex(str(v)[:3].replace("(", "").replace("\\", "").replace("[", "").replace("*", ""), "i")}
        return {p: {"is": {"$eq": v}, "not": {"$ne": v}, "over": {"$gt": v}, "under": {"$lt": v}, "set": {"$exists": True}, "empty": {"$in": [None, "", []]}, "in": {"$in": v if isinstance(v, list) else [v]}, "between": {"$gte": v, "$lte": r["to"]}}[op]}
    def compile(self, node):
        if "rows" in node:
            parts = [self.compile(n) for n in node["rows"]]
            return {{"all": "$and", "any": "$or", "none": "$nor"}[node["join"]]: parts}
        return self.condition(node)
    def listing(self, type, node, sort, page=0, size=10, coll="entries"):
        q = {"type": type, "deleted": None, **self.compile(node)}
        rows = self.find(coll, q, "a filtered list", sort=[(sort, -1), ("_id", 1)] if False else {sort: -1, "_id": 1}, skip=page * size, limit=size)
        self.ask({"count": coll, "query": q}, "count a filtered list"); return rows
    def facets(self, type, key, node):
        v = get(key)
        return self.agg("entries", [{"$match": {"type": type, **self.compile(node)}}, {"$facet": {
            "values": [{"$unwind": {"path": "$f." + key}} if not odd(key) else {"$match": {}}, {"$group": {"_id": v, "n": {"$sum": 1}}}, {"$sort": {"n": -1, "_id": 1}}, {"$limit": 8}],
            "types": [{"$group": {"_id": {"$type": v}, "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}],
            "tags": [{"$unwind": "$tags"}, {"$sortByCount": "$tags"}, {"$sort": {"count": -1, "_id": 1}}],
            "names": [{"$project": {"k": {"$map": {"input": {"$objectToArray": "$f"}, "in": "$$this.k"}}}}, {"$unwind": "$k"}, {"$group": {"_id": "$k", "n": {"$sum": 1}}}, {"$sort": {"_id": 1}}]}}], "facets")
    def page(self, i, locale, depth=3): return self.agg("entries", [{"$match": {"_id": i}}, *self.resolve(depth), {"$set": {"f": self.fields_in(locale)}}], "a page with its references")
    def page_by_url(self, type, url): return self.find("published", {"type": type, "url": url}, "page by url", collation={"locale": "en", "strength": 2})
    def feed(self, type, locale): return self.agg("site", [{"$match": {"type": type}}, {"$sort": {"at": -1, "_id": 1}}, {"$limit": 10}, {"$lookup": {"from": "entries", "localField": "refs.to", "foreignField": "_id", "pipeline": [{"$set": {"t": {"$ifNull": [get(locale, "$i18n"), "$f"]}}}, {"$project": {"t": 1}}, {"$sort": {"_id": 1}}], "as": "refs"}}], "feed from the view", ordered=True)
    def search(self, words): return self.find("published", {"$text": {"$search": words}}, "search", projection={"s": {"$meta": "textScore"}, "title": 1})
    def tree(self, i): return self.agg("entries", [{"$match": {"_id": i}}, {"$graphLookup": {"from": "entries", "startWith": "$_id", "connectFromField": "_id", "connectToField": "parent", "as": "below", "depthField": "d", "restrictSearchWithMatch": {"deleted": None}}}, {"$project": {"below": {"$sortArray": {"input": {"$map": {"input": "$below", "in": {"i": "$$this._id", "d": "$$this.d"}}}, "sortBy": {"i": 1}}}}}], "the tree")
    def missing(self, locale): return self.agg("entries", [{"$match": {"deleted": None}}, {"$project": {"type": 1, "todo": {"$setDifference": [{"$map": {"input": {"$objectToArray": "$f"}, "in": "$$this.k"}}, {"$map": {"input": {"$objectToArray": {"$ifNull": [get(locale, "$i18n"), {}]}}, "in": "$$this.k"}}]}}}, {"$group": {"_id": "$type", "n": {"$sum": {"$size": "$todo"}}, "all": {"$sum": 1}}}, {"$sort": {"_id": 1}}], "what is not translated", ordered=True)
    def dashboard(self): return self.agg("entries", [{"$group": {"_id": {"t": "$type", "s": "$status"}, "n": {"$sum": 1}, "last": {"$max": "$updated"}, "who": {"$addToSet": "$author"}, "v": {"$avg": "$v"}}}, {"$set": {"who": {"$sortArray": {"input": "$who", "sortBy": 1}}}}, {"$group": {"_id": "$_id.t", "by": {"$push": {"k": "$_id.s", "v": "$$ROOT"}}, "n": {"$sum": "$n"}}},
        {"$set": {"by": {"$arrayToObject": {"$sortArray": {"input": "$by", "sortBy": {"k": 1}}}}}}, {"$sort": {"n": -1, "_id": 1}}], "dashboard", ordered=True)
