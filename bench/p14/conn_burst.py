#!/usr/bin/env python3
"""Reproduce a stranded keep-alive connection in the HTTP server's connection thread pool.
Opens N connections in a burst, sends one request on each, and keeps every connection open.
A connection whose first response does not arrive within --stall-s is counted as stranded.
Then the earlier connections close one by one, and the time it takes a stranded connection
to be answered is recorded. Repeats --rounds times (idle --idle-s between rounds).
Usage: conn_burst.py --port P [--conns 64] [--rounds 10]"""
import argparse, json, socket, time

ap = argparse.ArgumentParser()
ap.add_argument("--port", type=int, required=True); ap.add_argument("--conns", type=int, default=64)
ap.add_argument("--rounds", type=int, default=10); ap.add_argument("--stall-s", type=float, default=2.0)
ap.add_argument("--idle-s", type=float, default=1.0); ap.add_argument("--path", default="/healthz")
a = ap.parse_args()
req = f"GET {a.path} HTTP/1.1\r\nHost: x\r\nConnection: keep-alive\r\n\r\n".encode()
rounds = []
for r in range(a.rounds):
    socks = [socket.create_connection(("127.0.0.1", a.port)) for _ in range(a.conns)]
    t0 = time.perf_counter()
    for s in socks:
        s.sendall(req)
    stuck = []
    for i, s in enumerate(socks):
        s.settimeout(max(0.01, a.stall_s - (time.perf_counter() - t0)))
        try:
            if not s.recv(4096):
                stuck.append(i)
        except socket.timeout:
            stuck.append(i)
    # release the answered connections one at a time; a stranded one should then be served
    released_after = None
    if stuck:
        answered = [s for i, s in enumerate(socks) if i not in stuck]
        t1 = time.perf_counter()
        for s in answered:
            s.close()
            st = socks[stuck[0]]; st.settimeout(0.2)
            try:
                if st.recv(4096):
                    released_after = round(time.perf_counter() - t1, 3); break
            except socket.timeout:
                pass
    rounds.append({"round": r, "conns": a.conns, "stranded": len(stuck), "served_after_closing_s": released_after})
    for s in socks:
        try: s.close()
        except OSError: pass
    time.sleep(a.idle_s)
print(json.dumps({"rounds": rounds, "rounds_with_stranded": sum(1 for x in rounds if x["stranded"]),
                  "stranded_total": sum(x["stranded"] for x in rounds)}))
