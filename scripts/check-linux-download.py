#!/usr/bin/env python3
"""check-linux-download.py BINARY PROJECT

Checks PROJECT with the Linux release binary and fails if the binary is not
static, the run breaks, or its threads queue for a lock. The last is counted,
not timed: each wait gives up the CPU, which the kernel reports as a voluntary
context switch. Mojolicious on four cores takes about 5,000 of them with
jemalloc and 3,500,000 with musl's own malloc (docs/adr/linux-allocator.md).
"""
import os
import re
import resource
import subprocess
import sys
import tempfile

LIMIT = 100_000

binary, project = os.path.abspath(sys.argv[1]), sys.argv[2]

kind = subprocess.run(["file", "-b", binary], capture_output=True, text=True, check=True).stdout
if "statically linked" not in kind and "static-pie linked" not in kind:
    sys.exit(f"not a static binary: {kind}")

with tempfile.TemporaryDirectory() as cache:
    run = subprocess.run(
        [binary, "--check", project, "--lang", "perl"],
        env={**os.environ, "XDG_CACHE_HOME": cache},
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
    )
waits = resource.getrusage(resource.RUSAGE_CHILDREN).ru_nvcsw

# 1 is "found something to report"; a run that broke prints no summary.
summary = re.search(r"\d+ diagnostics in ([1-9]\d*) files", run.stdout)
if run.returncode not in (0, 1) or not summary:
    sys.exit(f"the check broke, exit {run.returncode}:\n{run.stdout[-2000:]}")

print(f"{summary[0]}; threads waited {waits:,} times (limit {LIMIT:,}) on {os.cpu_count()} cores")
if waits > LIMIT:
    sys.exit("threads are queuing for a lock: is the build back on musl's malloc?")
