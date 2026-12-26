"""What the frames in a file of LARP_PC_JOB_TRACE (hustler-pc/src/engine/job_trace.rs) waited for.

  python job-paths.py FILE [FRAME]

Goes back from the end of each frame of the update thread: to what ended its last wait, to the job that did, to what that job had waited for, and so
on to the frame's beginning. What it comes by is the frame's path: only what stands there can make a frame shorter. FRAME writes one path out whole.
"""
import array, bisect, collections, sys
JOB, WAIT, SET, RELEASE, QUEUED, SLEEP, MARK, INNER = range(1, 9)
w = array.array("Q"); w.frombytes(open(sys.argv[1], "rb").read())
assert w[0] == int.from_bytes(b"JOBTRACE", "little")
US = w[1] / 1e6; at = 4; threads = {}
for _ in range(w[3]):
    tid, used = w[at], w[at + 1]; at += 2; end = at + used; recs = []
    while at < end:
        k, n = w[at] & 0xFF, w[at] >> 8; behind = tuple(w[at + 5:at + 5 + n]) if k == JOB else ()
        recs.append((w[at + 1], w[at + 2], k, n, w[at + 3], w[at + 4], behind)); at += 5 + len(behind)
    threads[tid] = recs
t0 = min(r[0] for rs in threads.values() for r in rs)
ms = lambda t: (t - t0) / US / 1000
class Thread: pass
T = {}
runs = collections.defaultdict(list); behind_of = collections.defaultdict(list); queued = collections.defaultdict(list); sets = collections.defaultdict(list)
for tid, rs in threads.items():
    t = T[tid] = Thread(); t.id = tid
    t.jobs = sorted(r for r in rs if r[2] == JOB); t.job_from = [r[0] for r in t.jobs]
    t.waits = sorted((r for r in rs if r[2] in (WAIT, SLEEP) and r[1] - r[0] > 2 * US and not (r[2] == WAIT and r[3] == 0x102)), key=lambda r: r[1]); t.wait_to = [r[1] for r in t.waits]
    t.marks = [r for r in rs if r[2] == MARK]
    t.inner = sorted(r for r in rs if r[2] == INNER); t.inner_from = [r[0] for r in t.inner]
    for r in rs:
        if r[2] == JOB:
            runs[r[4]].append((r[0], r[1], tid, r[5]))
            for b in r[6]: behind_of[b].append((r[1], tid, r))
        elif r[2] == QUEUED: queued[r[4]].append((r[0], tid))
        elif r[2] in (SET, RELEASE): sets[r[4]].append((r[0], r[1], tid, r[5]))
for d in (runs, behind_of, queued, sets):
    for v in d.values(): v.sort(key=lambda x: x[0])
U = max(T.values(), key=lambda t: sum(m[3] == 2 for m in t.marks))
starts = [m[0] for m in U.marks if m[3] == 1]
def in_job(t, at):
    i = bisect.bisect_left(t.job_from, at) - 1
    return t.jobs[i] if i >= 0 and t.jobs[i][1] >= at else None
def last(lst, at, key=0):
    i = bisect.bisect_right(lst, at, key=lambda x: x[key]) - 1
    return lst[i] if i >= 0 else None
fn = lambda x: f"+{x:#x}"
def parts(t, a, b, who):
    """What a job did from a to b, by the functions behind it."""
    i = max(bisect.bisect_right(t.inner_from, a) - 1, 0); left = b - a
    while i < len(t.inner) and t.inner[i][0] < b:
        x, y = max(t.inner[i][0], a), min(t.inner[i][1], b)
        if x < y: yield x, y, "runs", who + " " + fn(t.inner[i][4]); left -= y - x
        i += 1
    if left > 0: yield b - left, b, "runs", who
def walk(t, at, stop):
    """Back from thread t at a time: pieces (from, to, what, by)."""
    out = []; steps = 0
    while at > stop and steps < 20000:
        steps += 1
        j = in_job(t, at); low = j[0] if j else stop
        i = bisect.bisect_right(t.wait_to, at) - 1; wait = t.waits[i] if i >= 0 and t.waits[i][1] > low else None
        who = ("job " + fn(j[5])) if j else f"thread {t.id}"
        if wait:
            if j: out.extend(reversed(list(parts(t, wait[1], at, who))))
            else: out.append((wait[1], at, "runs", who + " after " + fn(wait[5])))
            if wait[2] == SLEEP: out.append((wait[0], wait[1], "sleeps", who)); at = wait[0]; continue
            s = last(sets[wait[4]], wait[1])
            if s and s[0] > wait[0]:
                out.append((s[0], wait[1], "wakes", who + " at " + fn(wait[5]))); at = s[0]; t = T[s[2]]; continue
            if s and s[1] >= wait[0] - 50 * US: at = wait[0]; out.append((wait[0], wait[1], "wakes", who + " at " + fn(wait[5]))); continue
            out.append((wait[0], wait[1], "waits for something else", who + " at " + fn(wait[5]))); at = wait[0]; continue
        if not j: out.append((stop, at, "runs", who + " from the beginning")); break
        out.extend(reversed(list(parts(t, j[0], at, who)))); at = j[0]
        p = last(behind_of[j[4]], at); q = last(queued[j[4]], at)
        prev = last(runs[j[4]], at - 1)  # this job's run before: what is older is another job's in the same place
        if prev and p and p[0] < prev[0]: p = None
        if p and (not q or p[0] >= q[0]): out.append((p[0], at, "queues", who)); at = p[0]; t = T[p[1]]
        elif q: out.append((q[0], at, "queues", who)); at = q[0]; t = T[q[1]]
        else: out.append((stop, at, "before that", who)); break
    return out
total = collections.Counter(); byrun = collections.Counter(); byq = collections.Counter(); byw = collections.Counter(); n = 0; paths = []
for a, b in zip(starts, starts[1:]):
    p = walk(U, b, a); paths.append((a, b, p)); n += 1
    for x, y, what, who in p:
        d = max(0, y - max(x, a)) / US / 1000; total[what] += d
        {"runs": byrun, "queues": byq}.get(what, byw)[(what, who)] += d
def middle(v): v = sorted(v); return v[len(v) // 2]
print(f"{n} frames of {middle([(b - a) / US / 1000 for a, b in zip(starts, starts[1:])]):.2f} ms (the middle one); update thread {U.id}")
print("what a frame goes by, ms:", ", ".join(f"{k} {v / n:.2f}" for k, v in total.most_common()))
for name, c, most in (("RUNS", byrun, 45), ("QUEUES (ready, but nobody took it yet)", byq, 15), ("WAKES AND WAITS", byw, 30)):
    print("==", name)
    for (what, who), v in c.most_common(most): print(f"  {v / n:6.3f} {what if c is byw else ''} {who}")
a, b = starts[0], starts[-1]; count = collections.Counter(); time_ = collections.Counter(); longest = collections.Counter()
on_path = collections.Counter()
for (_, who), v in byrun.items():
    if who.startswith("job "): on_path[who.split()[-1]] += v
workers = [t for t in T.values() if len(t.jobs) > 20 * n]
for t in T.values():
    for r in t.jobs + [(*i[:4], 0, i[4]) for i in t.inner]:
        if a <= r[0] < b: count[r[5]] += 1; d = (r[1] - r[0]) / US / 1000; time_[r[5]] += d; longest[r[5]] = max(longest[r[5]], d)
print(f"== ALL JOBS: {sum(len(t.jobs) for t in T.values()) / n:.0f} a frame, {sum(r[1] - r[0] for t in T.values() for r in t.jobs) / US / 1000 / n:.1f} ms of them, {len(workers)} busy workers")
for f, v in time_.most_common(60): print(f"  {fn(f)} {count[f] / n:7.1f} x {1000 * v / count[f]:7.1f} us = {v / n:6.2f} ms, the longest {longest[f]:.2f} ms; on the path {on_path[fn(f)] / n:.2f}")
edges = sorted([(r[0], 1) for t in workers for r in t.jobs] + [(r[1], -1) for t in workers for r in t.jobs]); level = 0; prev = a; busy = collections.Counter()
for t_, d in edges:
    if prev < t_ and a < t_ < b: busy[level] += t_ - max(prev, a)
    prev = t_; level += d
s = sum(busy.values()); print("== WORKERS BUSY AT ONCE, share of the time:", ", ".join(f"{k}: {100 * v / s:.1f} %" for k, v in sorted(busy.items())))
if len(sys.argv) > 2:
    a, b, p = paths[int(sys.argv[2])]
    print("== FRAME", sys.argv[2], f"from {ms(a):.2f}")
    for x, y, what, who in reversed(p):
        if y - x > 5 * US: print(f"  {(x - a) / US / 1000:7.3f} {(y - x) / US / 1000:7.3f} {what} {who}")
