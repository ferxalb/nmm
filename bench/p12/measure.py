#!/usr/bin/env python3
"""Run a command and report resource usage as one JSON line on stderr (stdout passes through).
Fields: wall_s, user_s, sys_s, maxrss_kib, read_bytes/write_bytes (from /proc/<pid>/io sampled
until exit: physical storage I/O of the child), rc. Usage: measure.py [--label L] -- cmd args..."""
import json, os, resource, subprocess, sys, time
args = sys.argv[1:]
label = None
if args[:1] == ["--label"]:
    label, args = args[1], args[2:]
if args[:1] == ["--"]:
    args = args[1:]
t0 = time.perf_counter()
p = subprocess.Popen(args)
io = {}
while p.poll() is None:
    try:
        with open(f"/proc/{p.pid}/io") as f:
            io = dict(l.split(": ") for l in f.read().splitlines())
    except OSError:
        pass
    time.sleep(0.05)
wall = time.perf_counter() - t0
ru = resource.getrusage(resource.RUSAGE_CHILDREN)
rec = {"label": label, "cmd": args, "rc": p.returncode, "wall_s": round(wall, 4), "user_s": ru.ru_utime, "sys_s": ru.ru_stime,
       "maxrss_kib": ru.ru_maxrss, "read_bytes": int(io.get("read_bytes", 0)), "write_bytes": int(io.get("write_bytes", 0))}
print(json.dumps(rec), file=sys.stderr)
sys.exit(p.returncode)
