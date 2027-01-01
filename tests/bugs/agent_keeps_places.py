"""One agent whose requests never end leaves places at the door for the others."""
from door_lab import *

L = Doors()
L.c.shop.c.insert_one({"_id": 1})
one, two = L.agent({"db": "shop"}), L.agent({"db": "shop"})
check(not two.call("list_collections")[1], "an agent comes in")
held = []
for _ in range(160):
    c = socket.create_connection(("127.0.0.1", L.mcp), 5)
    c.sendall(f"POST /mcp HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {one.key}\r\nContent-Type: application/json\r\nContent-Length: 500000\r\n\r\n".encode() + b"{")
    held.append(c)
time.sleep(3)   # (who is refused may send the rest first)


def comes_in():
    try:
        # (a connection of its own, as an earlier one may have kept its place)
        return not agents.Agent(L.mcp, two.key).call("list_collections")[1]
    except Exception as e:
        print(type(e).__name__, str(e)[:200])
        return False


check(comes_in(), "and still does while another one has as many requests under way as it can")
[c.close() for c in held]
check(until(comes_in, 10), "and after that")
done()
