#!/usr/bin/env python3
"""Phase 1.6 (Workstream A): syscall-level write attribution for `nmm serve`.

Attaches `strace -f` to a running server for the load phase and sums, per path class, the
bytes passed to write/pwrite64/writev/pwritev and the number of distinct 4 KiB pages touched
per file generation (an estimate of what `/proc/<pid>/io` write_bytes counts at page
granularity). Usage: strace_attrib.py STRACE_LOG > report.json
"""
import json, re, sys, collections

line_re = re.compile(r'^(\d+)\s+(?:<\.\.\. )?(\w+)(?: resumed>)?\(?(.*?)\)?\s+=\s+(-?\d+)')
fd_re = re.compile(r'^(\d+)<([^>]*)>')

def cls(path):
    p = path
    for pat, name in [(r'/manifest/', 'manifest'), (r'/seg/', 'segment'), (r'/staging/|\.tmp', 'staging'),
                      (r'/ckpt/', 'catalog_ckpt'), (r'/index/.*side', 'idx_side'), (r'meta\.json|\.managed\.json', 'tantivy_meta'),
                      (r'/index/.*\.(idx|pos|term|store|fast|fieldnorm|del)$', 'tantivy_seg'), (r'/index/', 'index_other'),
                      (r'/pin|gc', 'pin_gc'), (r'socket:|pipe:|TCP', 'net')]:
        if re.search(pat, p):
            return name
    return 'other'

bytes_by = collections.Counter(); calls_by = collections.Counter(); pages = collections.defaultdict(set)
offs = {}
for l in open(sys.argv[1], errors='replace'):
    m = re.match(r'^(\d+)\s+(\w+)\((.*)\)\s+=\s+(-?\d+)', l)
    if not m:
        continue
    pid, sc, args, ret = m.group(1), m.group(2), m.group(3), int(m.group(4))
    if sc not in ('write', 'pwrite64', 'writev', 'pwritev', 'pwritev2') or ret <= 0:
        continue
    f = fd_re.match(args)
    if not f:
        continue
    path = f.group(2)
    c = cls(path)
    if c == 'net':
        continue
    bytes_by[c] += ret; calls_by[c] += 1
    if sc.startswith('pwrite'):
        off = int(args.rsplit(',', 1)[1].strip())
    else:
        off = offs.get(path, 0)
        offs[path] = off + ret
    for pg in range(off // 4096, (off + ret - 1) // 4096 + 1):
        pages[c].add((path, pg))
out = {c: {"bytes": bytes_by[c], "calls": calls_by[c], "page_bytes": 4096 * len(pages[c])} for c in bytes_by}
json.dump(out, sys.stdout, indent=1)
