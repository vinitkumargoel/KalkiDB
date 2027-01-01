"""The file with the first user's password is used at the first start only: emptied, deleted or given twice later, a server that has users starts, and says so in its log. Without users it doesn't start."""
from lab import *
from door_lab import check, done

data = servers.folder()
os.makedirs(HOME, exist_ok=True)
file = f"{HOME}/password"


def start(dir, text, **env):
    if text is None:
        os.path.exists(file) and os.remove(file)
    else:
        with open(file, "w") as f:
            f.write(text)
        os.chmod(file, 0o600)
    s = Server("--auth", dir=dir, start=False)
    s.env = {"KALKIDB_ROOT_USERNAME": "boss", "KALKIDB_ROOT_PASSWORD_FILE": file, **env}
    return s, s.start()


s, up = start(data, "long enough")
if not up:
    setup(s.log())
s.stop()
for what, text, env in (("an empty file", "", {}), ("no file", None, {}), ("two passwords", "long enough", {"KALKIDB_ROOT_PASSWORD": "x"}), ("a name that means nothing", "long enough", {"KALKIDB_ROOT_PASS": "x"})):
    s, up = start(data, text, **env)
    signs = up and attempt(pymongo.MongoClient("127.0.0.1", s.port, username="boss", password="long enough").admin.command, "usersInfo", 1)
    check(up and not isinstance(signs, str) and "KALKIDB_ROOT" in s.log(), f"{what}: a server with users starts, and says so")
    s.stop() if up else None
    s, up = start(servers.folder(), text, **env)
    ALL.remove(s)   # (it ended as it should)
    check(not up, f"{what}: one without users doesn't")
done()
