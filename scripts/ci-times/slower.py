#!/usr/bin/env python3
"""Lists the tests and demo scenes that CI shows getting slower.

    scripts/ci-times/slower.py [--days 7] [--recent 1] [--repo owner/name]

Reads the times CI already prints (nextest's line per test, the demo page
test's line per scene) from the logs of the last DAYS days, and compares the
last RECENT days with the days before. It reports and never fails a build: a
time depends on the runner, so it says where to look, not what is wrong.

GitHub's runners differ by about 2x, so every time is divided by its job's
speed: the median, over the job's tests, of its time against that test's usual
time. A test is listed when its corrected median grew by half and by at least
half a second, with the first commit that ran it slow, or when it sits past half
of its limit, which is what catches a slow drift. Each job's whole run is
reported too, as its number of tests and their corrected sum (what the job
waits for, divided by the runner's parallelism), so a suite that grows by many
tests of ordinary cost, none of them slow, still shows.

A slower test is a question about the engine first. Never shrink the test to
answer it; the lasting guard is a test that asserts a work count.

Needs `gh`, signed in. Logs are kept in ~/.cache/perl-lsp-ci-times, since a
finished job's log never changes.
"""
import argparse, collections, concurrent.futures, datetime, json, os, re, statistics, subprocess, sys

# Job name prefix -> the seconds one of its tests or scenes is killed at.
JOBS = {"Rust tests": 5.0, "Wasm build": 30.0}
ANSI = re.compile(r"\x1b\[[0-9;]*m")
TEST = re.compile(r"(?:PASS|FAIL|TIMEOUT) \[\s*([\d.]+)s\] (?:\([^)]*\) )?(\S+ \S+)")
SCENE = re.compile(r"✓ ([\w-]+) \((\d+) ms")
SAMPLES = 5  # fewer runs than this on either side say nothing


def gh(path):
    done = subprocess.run(["gh", "api", path], capture_output=True, text=True, errors="replace")
    if done.returncode:
        raise RuntimeError(f"gh api {path}: {done.stderr.strip()}")
    return done.stdout


def runs(repo, since):
    """Every finished CI run since a date. A search returns at most 1,000, so
    each day is asked for on its own."""
    day, today = since.date(), datetime.datetime.now(datetime.timezone.utc).date()
    while day <= today:
        page = 1
        while True:
            found = json.loads(gh(f"repos/{repo}/actions/workflows/ci.yml/runs?created={day}&status=completed&per_page=100&page={page}"))["workflow_runs"]
            yield from found
            if len(found) < 100:
                break
            page += 1
        day += datetime.timedelta(days=1)


def jobs(repo, run):
    listed = json.loads(gh(f"repos/{repo}/actions/runs/{run['id']}/jobs?filter=all&per_page=100"))["jobs"]
    return [j for j in listed if j["conclusion"] in ("success", "failure") and any(j["name"].startswith(p) for p in JOBS)]


def times(repo, job, cache):
    """{name: seconds} the job printed; a test run twice keeps its slowest."""
    kept = os.path.join(cache, f"{job['id']}.json")
    if os.path.exists(kept):
        with open(kept) as f:
            return json.load(f)
    out = {}
    for line in ANSI.sub("", gh(f"repos/{repo}/actions/jobs/{job['id']}/logs")).splitlines():
        if m := TEST.search(line):
            name, took = m[2], float(m[1])
        elif m := SCENE.search(line):
            name, took = m[1], int(m[2]) / 1000
        else:
            continue
        out[name] = max(took, out.get(name, 0))
    with open(kept + ".part", "w") as f:
        json.dump(out, f)
    os.replace(kept + ".part", kept)
    return out


def started(job):
    return datetime.datetime.fromisoformat(job["started_at"].replace("Z", "+00:00"))


def speeds(samples):
    """Each job's speed: the median of its times against each test's usual time."""
    seen = collections.defaultdict(list)
    for _, took in samples:
        for name, t in took.items():
            seen[name].append(t)
    usual = {name: statistics.median(ts) for name, ts in seen.items()}
    out = []
    for _, took in samples:
        ratios = [t / usual[name] for name, t in took.items() if usual[name] > 0.05]
        out.append(statistics.median(ratios) if ratios else 1)
    return out


def corrected(samples):
    """Each job's times over its speed, as {name: [(job, seconds)]}, oldest first."""
    out = collections.defaultdict(list)
    for (job, took), speed in zip(samples, speeds(samples)):
        for name, t in took.items():
            out[name].append((job, t / speed))
    return out


def whole(samples, split):
    """The median test count and corrected sum of the jobs before `split` and after."""
    sides = ([], [])
    for (job, took), speed in zip(samples, speeds(samples)):
        sides[started(job) >= split].append((len(took), sum(took.values()) / speed))
    return [(statistics.median(n for n, _ in side), statistics.median(t for _, t in side)) if len(side) >= SAMPLES else None for side in sides]


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--days", type=float, default=7)
    ap.add_argument("--recent", type=float, default=1)
    ap.add_argument("--repo", default="tree-sitter-perl/perl-lsp")
    a = ap.parse_args()
    now = datetime.datetime.now(datetime.timezone.utc)
    since, split = now - datetime.timedelta(days=a.days), now - datetime.timedelta(days=a.recent)
    cache = os.path.expanduser("~/.cache/perl-lsp-ci-times")
    os.makedirs(cache, exist_ok=True)

    lost = []
    def attempt(f, *args):
        try:
            return f(*args)
        except (RuntimeError, ValueError) as e:
            lost.append(str(e))
            return None
    with concurrent.futures.ThreadPoolExecutor(12) as pool:
        found = [j for js in pool.map(lambda r: attempt(jobs, a.repo, r), runs(a.repo, since)) for j in js or []]
        took = list(pool.map(lambda j: attempt(times, a.repo, j, cache), found))

    for prefix, limit in JOBS.items():
        samples = sorted(((j, t) for j, t in zip(found, took) if t and j["name"].startswith(prefix)), key=lambda s: s[0]["started_at"])
        slower, near = [], []
        for name, ts in corrected(samples).items():
            new = [t for job, t in ts if started(job) >= split]
            old = [t for job, t in ts if started(job) < split]
            if len(new) < SAMPLES:
                continue
            is_now = statistics.median(new)
            if len(old) >= SAMPLES:
                was = statistics.median(old)
                if is_now >= 1.5 * was and is_now - was >= 0.5:
                    first = next(job for job, t in ts if started(job) >= split and t > (was + is_now) / 2)
                    slower.append((is_now / max(was, 0.01), name, was, is_now, first))
            if is_now > limit / 2:
                near.append((is_now, name))
        print(f"## {prefix}: {len(samples)} jobs")
        was, now = whole(samples, split)
        if now:
            line = f"\nWhole run: {now[0]:.0f} tests, {now[1]:.0f} s summed"
            if was:
                grew = now[1] / was[1] - 1
                line += f" (was {was[0]:.0f} tests, {was[1]:.0f} s: {grew:+.0%})"
                if grew >= 0.05:
                    line += "  GREW"
            print(line)
        print(f"\nAt least 1.5 times as slow as before: {len(slower) or 'none'}")
        for _, name, was, is_now, first in sorted(slower, key=lambda s: -s[0]):
            print(f"  {was:6.2f} s -> {is_now:6.2f} s  {name}  (first at {first['head_sha'][:9]}, {first['head_branch']})")
        print(f"\nPast half of the {limit:g} s limit: {len(near) or 'none'}")
        for is_now, name in sorted(near, reverse=True):
            print(f"  {is_now:6.2f} s  {name}")
        print()
    if lost:
        # Said out loud: a report over half the logs reads like a quiet week.
        sys.exit(f"{len(lost)} logs could not be read, first: {lost[0]}")


main()
