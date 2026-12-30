"""A server that listens for other machines without a sign-in only warned of it."""
from tls_kit import *
ways = {"without --auth": ("--bind_ip", "0.0.0.0"), "one of two": ("--bind_ip", "127.0.0.1,0.0.0.0"), "all": ("--bind_ip_all",)}
came = {n: bool(starts(*o)) for n, o in ways.items()}
k = kit()
fine = {"--auth": ("--auth", "--bind_ip", "0.0.0.0"), "--noAuth": ("--noAuth", "--bind_ip", "0.0.0.0"), "certificates": ("--bind_ip", "0.0.0.0", *encrypted(k)), "this machine": ("--bind_ip", "127.0.0.1")}
lost = [n for n, o in fine.items() if not starts(*o)]
if lost:
    setup(f"does not start any more with {lost}")
verdict(any(came.values()), f"open to all: {came}", dead_ok=True)
