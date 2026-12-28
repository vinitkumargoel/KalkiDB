#!/usr/bin/env python3
"""Runs DocumentDB's SQL tests on a PostgreSQL of its own, against functions that only tell what they were called with, and
writes that down. usage: record.py DOCUMENTDB_DIR OUT_DIR. README.md says what comes before and after."""
import collections, concurrent.futures, contextlib, glob, json, os, re, shutil, subprocess, sys, tempfile
HERE = os.path.dirname(os.path.abspath(__file__))
root, out = sys.argv[1], os.path.abspath(sys.argv[2]); os.makedirs(out, exist_ok=True)
home = tempfile.mkdtemp(prefix="record-", dir="/dev/shm" if os.path.isdir("/dev/shm") else None)
PSQL = ["psql", "-h", home, "-U", "postgres", "-X", "-q"]   # by its socket: it listens on no port
@contextlib.contextmanager
def postgres():
    """A PostgreSQL that is gone afterwards, with the database "tpl" that holds the recording functions."""
    bins = sorted(glob.glob("/usr/lib/postgresql/*/bin"), key=lambda d: int(d.split("/")[-2])); find = lambda p: shutil.which(p) or (f"{bins[-1]}/{p}" if bins else sys.exit(f"no {p}: install PostgreSQL"))
    # it refuses to run as root
    who = ["runuser", "-u", "postgres", "--"] if os.geteuid() == 0 else []
    if who: shutil.chown(home, "postgres")
    # a helper of theirs waits for workers that never come, so statements end after 20 seconds
    ctl = lambda *a: subprocess.run([*who, find("pg_ctl"), "-D", f"{home}/data", "-w", *a], check=True, stdout=subprocess.DEVNULL, cwd="/")
    try:
        subprocess.run([*who, find("initdb"), "-D", f"{home}/data", "-U", "postgres", "-A", "trust", "-E", "UTF8", "--locale=C.UTF-8", "-N"], check=True, stdout=subprocess.DEVNULL, cwd="/")
        ctl("start", "-l", f"{home}/log", "-o", f"-k {home} -c listen_addresses= -c fsync=off -c full_page_writes=off -c max_connections=50 -c statement_timeout=20s")
        try:
            subprocess.run([*PSQL, "-c", "create database tpl"], check=True)
            made = subprocess.run([sys.executable, f"{HERE}/stand_in.py", root], check=True, capture_output=True, text=True).stdout
            subprocess.run([*PSQL, "-d", "tpl", "-o", "/dev/null"], input=made, check=True, text=True, stderr=subprocess.DEVNULL); yield
        finally: ctl("stop", "-m", "immediate")
    finally: shutil.rmtree(home, ignore_errors=True)
SUITES = {"main": ("pg_documentdb/src/test/regress/sql", "documentdb_test_helpers"), "dist": ("internal/pg_documentdb_distributed/src/test/regress/sql", "documentdb_distributed_test_helpers")}
WORDS = r"(?:ANALYZE|VERBOSE|COSTS\s+(?:OFF|ON)|BUFFERS(?:\s+OFF)?|TIMING\s+OFF|SUMMARY\s+OFF)"
def plain(s):   # what is explained is run
    s = re.sub(r"\bEXPLAIN\s*\([^)]*\)", " ", s, flags=re.I); s = re.sub(rf"\bEXPLAIN\s+(?:{WORDS}\s+)*(?=SELECT|WITH|EXECUTE|CALL|UPDATE|DELETE|INSERT|\()", " ", s, flags=re.I)
    return s.replace("SET client_min_messages", "SET dt.min_messages").replace("set client_min_messages", "set dt.min_messages")
def prepare(suite):
    src, helpers = SUITES[suite]; d = f"{out}/src-{suite}"; subprocess.run(["rm", "-rf", d]); os.makedirs(f"{d}/sql")
    for f in glob.glob(f"{root}/{src}/*.sql"): open(f"{d}/sql/{os.path.basename(f)}", "w").write(plain(open(f).read()))
    subprocess.run(PSQL + ["-c", f"drop database if exists tpl_{suite}", "-c", f"create database tpl_{suite} template tpl"], check=True, capture_output=True)
    r = subprocess.run(PSQL + ["-d", f"tpl_{suite}", "-f", f"sql/{helpers}.sql"], cwd=d, capture_output=True, text=True)
    if r.stderr: print(r.stderr, file=sys.stderr)  # psql ends with 0 even when a statement failed
    if suite == "dist": subprocess.run(PSQL + ["-d", "tpl_dist"], input="""CREATE OR REPLACE FUNCTION documentdb_distributed_test_helpers.evaluate_query_expression(documentdb_core.bson, documentdb_core.bson) RETURNS bool LANGUAGE plpgsql AS $$ BEGIN PERFORM dt.tell('evaluate_query_expression', ARRAY[$1::text, $2::text]); RETURN true; END $$;
CREATE OR REPLACE FUNCTION documentdb_distributed_test_helpers.evaluate_expression_get_first_match(documentdb_core.bson, documentdb_core.bson) RETURNS documentdb_core.bson LANGUAGE plpgsql AS $$ BEGIN PERFORM dt.tell('evaluate_query_expression', ARRAY[$1::text, $2::text]); RETURN $2; END $$;""", text=True)
    return d
def one(job):
    suite, name, d = job; db = f"r_{suite}_{abs(hash(name))}"
    subprocess.run(PSQL + ["-c", f"create database {db} template tpl_{suite}"], check=True, capture_output=True)
    path, n, skipped = f"{out}/{suite}.{name}.jsonl", 0, 0; errors = collections.Counter(); calls = collections.Counter()
    p = subprocess.Popen(["timeout", "120", *PSQL, "-d", db, "-e", "-o", "/dev/null", "-v", "ON_ERROR_ROLLBACK=on", "-f", f"sql/{name}.sql"], cwd=d, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    with open(path, "w") as f:
        text = []
        def flush():
            t = "\n".join(text).strip(); text.clear()
            if t: f.write(json.dumps({"sql": t[:3000]}) + "\n")
        for line in p.stdout:
            i = line.find("INFO:  @CALL ")
            if i >= 0:
                flush(); n += 1
                if len(line) > 300_000: skipped += 1; continue
                c = json.loads(line[i + 13:]); calls[c["f"]] += 1; f.write(json.dumps(c) + "\n")
            elif "ERROR:  " in line: errors[re.sub(r'"[^"]{60,}"', '"..."', line.split("ERROR:  ")[1].strip())[:150]] += 1
            elif re.match(r"(CONTEXT|LINE \d+|HINT|DETAIL|PL/pgSQL|SQL statement|SQL function|psql:|\s+\^)", line): pass
            elif len(line) < 100_000: text.append(line.rstrip())
        flush()
    p.wait(); subprocess.run(PSQL + ["-c", f"drop database if exists {db} with (force)"], capture_output=True)
    return name, calls, errors, skipped, p.returncode
def main():
    jobs = []
    for s in SUITES:
        d = prepare(s)
        # what other files include only makes sense there
        text = "".join(open(f).read() for f in glob.glob(f"{d}/sql/*.sql")); inc = set(re.findall(r"\\ir? +(?:sql/)?(\w+)\.sql", text))
        jobs += [(s, n, d) for n in sorted(os.path.basename(f)[:-4] for f in glob.glob(f"{d}/sql/*.sql")) if n not in inc and "setup" not in n and "test_helpers" not in n]
    errs, calls = collections.Counter(), collections.Counter()
    with concurrent.futures.ThreadPoolExecutor(int(os.environ.get("J", os.cpu_count() or 2))) as pool:
        for n, c, e, skipped, code in pool.map(one, jobs):
            errs += e; calls += c
            if skipped or code: print(n, "skipped", skipped, "exit", code)
    print(len(jobs), "files", sum(calls.values()), "calls", sum(errs.values()), "errors")
    for c in (calls, errs): print("\n".join(f"{n} {k}" for k, n in c.most_common(70)))
if __name__ == "__main__":
    with postgres(): main()
