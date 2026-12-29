# perl-lsp in the browser

`runtime/` runs the threaded WebAssembly build of the server
(`scripts/wasm/build.sh`) in a page:

- `client.js` is what a page imports. `startServer({ wasm, shim, files })`
  returns an LSP connection (`request`, `notify`, `onNotification`).
- `kernel.js` is a worker that owns one in-memory file system and answers
  WASI calls for every thread.
- `thread.js` is one worker per wasm thread.

The page must be cross-origin isolated (`Cross-Origin-Opener-Policy:
same-origin` and `Cross-Origin-Embedder-Policy: require-corp`), because the
threads share one memory. `shim` is the URL of
[`@bjorn3/browser_wasi_shim`](https://github.com/bjorn3/browser_wasi_shim)'s
`dist/index.js`.

`runCommand({ wasm, shim, files, args })` in `runtime/client.js` runs one CLI
mode to completion in a process of its own and resolves with its exit code,
stdout and stderr. The demo page uses it for `--heatmap /work --html`.

`npm ci && npm run smoke` runs the server on `demo/` in headless Chromium and
checks hover, definition, completion and references across files.

## The demo page

`demo/` is a static page: Monaco as the editor, the server in workers, and
`demo.js` mapping Monaco's providers onto LSP requests.

```
scripts/wasm/build.sh --release
cd web && npm ci
cpm install -L deps --cpanfile demo/project/cpanfile
node build-site.mjs ../target/wasm32-wasip1-threads/release/perl-lsp.wasm site deps/lib/perl5
```

The frameworks the project uses are not in the repo. `demo/project/cpanfile`
pins them, the build ships their `.pm` files as `deps.json`, and the page
places them at `local/lib/perl5` in the server's file system, where the
server looks for a project's dependencies without running `perl`.

The project carries a plugin of its own, `demo/project/.perl-lsp/flags.rhai`,
in the directory the server loads project plugins from. It is an editable
file on the page. The server reads plugins once, as it starts, so the page
starts a new server on the project as it stands after each edit, and shows
what the server says about a plugin that does not compile.

`site/` is self-contained and can be served by any static host. On a host
that cannot send the isolation headers (GitHub Pages), `coi.js` registers a
service worker that adds them and reloads the page once.
With `GOATCOUNTER_URL=https://<code>.goatcounter.com/count` in the build's
environment the page counts visits with [GoatCounter](https://www.goatcounter.com)
and says so; without it the page loads nothing from another host. The "Demo
page" workflow reads it from the repository variable of the same name.

The project the page opens is `demo/project/`, written so each scene in
`demo/scenes.json` has something to show. A scene carries its own `expect`,
and two runners check it: `node test/demo.mjs site` clicks every scene on the
built page, and `python3 ../e2e/demo_scenes.py <perl-lsp> <perl5-dir>` asks
the native binary the same thing over LSP. A scene red in both is the engine;
one red only in the browser is the runtime.

A scene's `id` is also its link: `<page>#<id>` opens the page on that scene, and
clicking a scene puts its link in the address bar. Renaming an id breaks links
people have shared.

Each scene also has a `since`: the first release it works in or, before there
is one, the commit on main that made it work (for a feature in the same pull
request, its commit there). `build-site.mjs` shows a commit as the first
release that holds it, so nobody edits the labels when a release ships; the
next deploy names it. The build needs the whole history and its tags, and
fails on a scene without a `since`. Each release deploys the page to GitHub
Pages from its tag. To deploy between releases, run the "Demo page" workflow by
hand.

Design and limits: `docs/adr/wasm-target.md`.
