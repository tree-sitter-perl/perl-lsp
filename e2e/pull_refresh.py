#!/usr/bin/env python3
"""Pull verbs are re-asked when the store moves under an open document.

Semantic tokens and inlay hints are PULLED: the client keeps the answer it
got at open until something tells it to ask again. A dependency that lands
after the open (here `File::Spec`, resolved from @INC on the resolver
thread) changes those answers, so the server sends
`workspace/semanticTokens/refresh` and `workspace/inlayHint/refresh` — but
only to a client that advertised `refreshSupport` for them; a request a
client never said it handles is an error on its side.

Raw LSP over stdio, because the assertion is which server->client requests
arrive, which nvim's client consumes without a trace. Emits the harness
summary line (`N passed, M failed`) so run.sh sums it like any suite.
"""
import json, os, subprocess, sys, tempfile, threading, time, queue

BIN = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "./target/release/perl-lsp")
TOKENS = "workspace/semanticTokens/refresh"
HINTS = "workspace/inlayHint/refresh"

passed = 0
failed = 0


def report(name, ok, detail=""):
    global passed, failed
    if ok:
        passed += 1
        print(f"  ✓ {name}")
    else:
        failed += 1
        print(f"  ✗ {name}: {detail}")


class Client:
    def __init__(self, root, refresh):
        self.proc = subprocess.Popen(
            [BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, cwd=root)
        self.pending = {}
        self.seen = []
        self.wlock = threading.Lock()
        threading.Thread(target=self._read_loop, daemon=True).start()
        caps = {}
        if refresh:
            caps = {"workspace": {
                "semanticTokens": {"refreshSupport": True},
                "inlayHint": {"refreshSupport": True}}}
        msg = self.request(1, "initialize", {
            "processId": os.getpid(), "rootUri": "file://" + root,
            "capabilities": caps}, timeout=30)
        if msg is None:
            raise RuntimeError("no initialize response in 30s")
        self.notify("initialized", {})

    def _send(self, m):
        b = json.dumps(m).encode()
        with self.wlock:
            self.proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b)
            self.proc.stdin.flush()

    def _read_loop(self):
        try:
            while True:
                headers = {}
                line = self.proc.stdout.readline()
                if not line:
                    return
                while line.strip():
                    k, _, v = line.strip().partition(b":")
                    headers[k.lower()] = v.strip()
                    line = self.proc.stdout.readline()
                body = self.proc.stdout.read(int(headers.get(b"content-length", b"0")))
                try:
                    m = json.loads(body)
                except Exception:
                    continue
                if "method" in m and "id" in m:
                    self.seen.append(m["method"])
                    self._send({"jsonrpc": "2.0", "id": m["id"], "result": None})
                elif "id" in m and m["id"] in self.pending:
                    self.pending[m["id"]].put(m)
        except Exception:
            pass

    def notify(self, method, params):
        self._send({"jsonrpc": "2.0", "method": method, "params": params})

    def request(self, rid, method, params, timeout=60):
        q = queue.Queue()
        self.pending[rid] = q
        msg = {"jsonrpc": "2.0", "id": rid, "method": method}
        if params is not None:
            msg["params"] = params
        self._send(msg)
        try:
            return q.get(timeout=timeout)
        except queue.Empty:
            return None

    def open(self, path):
        with open(path) as f:
            text = f.read()
        self.notify("textDocument/didOpen", {"textDocument": {
            "uri": "file://" + path, "languageId": "perl",
            "version": 1, "text": text}})

    def wait_for(self, methods, deadline_s):
        end = time.monotonic() + deadline_s
        while time.monotonic() < end:
            if all(m in self.seen for m in methods):
                return True
            time.sleep(0.05)
        return False

    def close(self):
        self.request(99, "shutdown", None, timeout=15)
        self._send({"jsonrpc": "2.0", "method": "exit"})
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def main():
    with tempfile.TemporaryDirectory(prefix="perl-lsp-pull-refresh-") as root:
        script = os.path.join(root, "app.pl")
        with open(script, "w") as f:
            f.write("use strict;\nuse File::Spec;\n"
                    "my $p = File::Spec->catfile('a', 'b');\nprint $p;\n")
        # A private cache, so the landing is a real one on every run.
        os.environ["XDG_CACHE_HOME"] = os.path.join(root, ".cache")

        c = Client(root, refresh=True)
        c.open(script)
        ok = c.wait_for([TOKENS, HINTS], 60)
        report("dependency landing re-asks semantic tokens + inlay hints", ok,
               f"saw only {sorted(set(c.seen))}")
        c.close()

        c = Client(root, refresh=False)
        c.open(script)
        # The same landing; give it the time the first client needed.
        c.request(10, "textDocument/documentSymbol",
                  {"textDocument": {"uri": "file://" + script}}, timeout=60)
        time.sleep(3)
        stray = [m for m in c.seen if m in (TOKENS, HINTS)]
        report("no refresh to a client without refreshSupport", not stray,
               f"sent {stray}")
        c.close()

    print(f"\n{passed} passed, {failed} failed")
    sys.exit(1 if failed else 0)


main()
