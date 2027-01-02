"""A sharded cluster whose shards are reached over a way that can break connections, or hold back what is sent, for the tests of this folder. No test by itself."""
from lab import *


def relay(to, looks):
    """A way to a server, and its port. Each piece that goes there is shown to looks(), which may take its time. True: the connection breaks instead."""
    def quiet(f):
        try:
            return f()
        except OSError:
            return None

    def pipe(a, b, there):
        def go():
            while d := a.recv(1 << 16):
                if there and looks(d):
                    break
                b.sendall(d)
        quiet(go)
        for s in (a, b):
            quiet(lambda: s.shutdown(2))

    def run():
        while True:
            a, _ = door.accept()
            b = quiet(lambda: socket.create_connection(("127.0.0.1", to)))
            if not b:
                a.close()
                continue
            for s in (a, b):
                s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            for x in ((a, b, True), (b, a, False)):
                threading.Thread(target=pipe, args=x, daemon=True).start()
    door = socket.create_server(("127.0.0.1", 0), backlog=200)
    threading.Thread(target=run, daemon=True).start()
    return door.getsockname()[1]


class Relayed(Cluster):
    """`looks`: see relay(). `configs`: how many config servers."""

    def __init__(self, looks, configs=1, **more):
        super().__init__(**more)
        self.looks, self.configs = looks, configs

    def _set(self, name, role):
        config = role == "--configsvr"
        all = [Server(role, "--replSet", name) for _ in range(self.configs if config else 1)]
        for i, s in enumerate(all):
            s.name = name + ("bcd"[i - 1] if i else "")
            self.servers[s.name] = s
            if not config:
                s.port = relay(s.port, self.looks)
        initiate(all, name, **({"configsvr": True} if config else {}))
        if config:
            self.all_configs = all
        return all[0]
