"""Temporary keys: what they ask counts for the key that they come from, so that whoever makes many of them leaves room for others."""
import base64, hashlib, importlib.util, resource
from s3_lab import *

f = Files(limits={resource.RLIMIT_DATA: 1 << 29})   # a small machine
f.s3.create_bucket(Bucket="one")
k = f.key({"bucket": "one", "level": "manage"})
try:
    made = [f.client(k, "sts").assume_role(RoleArn="arn:aws:iam::000000000000:role/x", RoleSessionName=f"s{i}")["Credentials"] for i in range(6)]
except Exception as e:
    setup(f"no temporary keys: {e}")
temp = [(m["AccessKeyId"], m["SecretAccessKey"], m["SessionToken"]) for m in made]
sys.modules["server"] = type(sys)("server")
sys.modules["server"].EXE = PROGRAM
kit = importlib.util.spec_from_file_location("files_lab", os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(servers.__file__))), "files/lab.py"))
files = importlib.util.module_from_spec(kit)
kit.loader.exec_module(files)
held = []


def hold(t):
    body = b"<Delete>" + b" " * (2 << 20)
    h, address = files.sign(t[:2], "POST", f"127.0.0.1:{f.at}", "/one", {"delete": ""}, {"content-md5": base64.b64encode(hashlib.md5(body).digest()).decode(), "x-amz-security-token": t[2]})
    c = socket.create_connection(("127.0.0.1", f.at))
    c.sendall((f"POST {address} HTTP/1.1\r\n" + "".join(f"{n}: {v}\r\n" for n, v in h.items()) + f"content-length: {len(body)}\r\n\r\n").encode() + body[:-10])
    held.append(c)


for i in range(60):
    why(hold, temp[i % 6])
time.sleep(1)
said = why(f.s3.put_object, Bucket="one", Key="a", Body=b"1") or code_of(f.s3.delete_objects, Bucket="one", Delete={"Objects": [{"Key": "a"}]})
check(said is None, f"another key's request has room beside those of six temporary keys of one: {said}")
[c.close() for c in held]

live = f.client(temp[0][:2], token=temp[0][2])
check(why(live.list_objects_v2, Bucket="one") is None, "a temporary key works")
done()
