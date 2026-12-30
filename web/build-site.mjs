// Assembles the static demo site:
//   node build-site.mjs <wasm> <out-dir> <perl5-dir>
// <perl5-dir> is where the project's cpanfile was installed, e.g.
//   cpm install -L deps --cpanfile demo/project/cpanfile   ->  deps/lib/perl5
// The result is self-contained (no CDN), so it can be served from any
// static host, GitHub Pages included.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const web = path.dirname(fileURLToPath(import.meta.url));
const [wasm, out, perl5] = process.argv.slice(2);
if (!wasm || !out || !perl5) {
  console.error('usage: node build-site.mjs <perl-lsp.wasm> <out-dir> <perl5-dir>');
  process.exit(2);
}

// The project the page opens ships as one JSON tree, which is also what
// the runtime takes to fill the server's file system.
// `keep` tests each file's path relative to `dir`.
function sources(dir, keep, rel = '') {
  const tree = {};
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    const at = rel + entry.name;
    if (entry.isDirectory()) {
      const sub = sources(full, keep, at + '/');
      if (Object.keys(sub).length) tree[entry.name] = sub;
    } else if (keep.test(at)) {
      tree[entry.name] = fs.readFileSync(full, 'utf8');
    }
  }
  return tree;
}

fs.rmSync(out, { recursive: true, force: true });
fs.cpSync(path.join(web, 'demo'), out, { recursive: true });
fs.cpSync(path.join(web, 'runtime'), path.join(out, 'runtime'), { recursive: true });
fs.cpSync(path.join(web, 'node_modules/@bjorn3/browser_wasi_shim/dist'), path.join(out, 'shim'), { recursive: true });
fs.cpSync(path.join(web, 'node_modules/monaco-editor/min/vs'), path.join(out, 'vs'), { recursive: true });
fs.copyFileSync(wasm, path.join(out, 'perl-lsp.wasm'));
fs.writeFileSync(path.join(out, 'project.json'), JSON.stringify(sources(path.join(web, 'demo/project'), /\.(pm|pl|t|rhai)$|^cpanfile$|^script\/[^/]+$/)));
// Dependencies are a second file: the page gives them to the server whole
// but opens one in the editor only when a jump lands in it.
const deps = sources(perl5, /\.pm$/);
if (!deps['Mojolicious.pm']) throw new Error(`${perl5} does not hold the demo's dependencies`);
fs.writeFileSync(path.join(out, 'deps.json'), JSON.stringify(deps));
fs.rmSync(path.join(out, 'project'), { recursive: true });
// Each scene says since when it works: a release, or the main commit that made
// it work. A commit is shown as the first release that holds it, so a label
// written before a release names the release once there is one.
const REPO = 'https://github.com/tree-sitter-perl/perl-lsp';
const git = (...args) => execFileSync('git', args, { cwd: web, encoding: 'utf8' }).trim();
if (git('rev-parse', '--is-shallow-repository') === 'true') throw new Error('the scene labels need the whole history: git fetch --unshallow --tags');
const releases = new Set(git('tag', '--list', 'v*').split('\n'));
function since({ id, since }) {
  if (!since) throw new Error(`scene ${id} does not say since when it works`);
  const release = releases.has(since) ? since : git('tag', '--list', 'v*', '--sort=version:refname', '--contains', since).split('\n')[0];
  if (release) return { name: release, url: `${REPO}/releases/tag/${release}` };
  return { name: since.slice(0, 9), url: `${REPO}/commit/${since}` };
}
const list = path.join(out, 'scenes.json');
const demo = JSON.parse(fs.readFileSync(list, 'utf8'));
for (const scene of demo.groups.flatMap(g => g.scenes)) scene.since = since(scene);
fs.writeFileSync(list, JSON.stringify(demo));
// Visit counting is a property of one deployment, so it comes from the
// environment: GOATCOUNTER_URL=https://<code>.goatcounter.com/count
const counter = process.env.GOATCOUNTER_URL;
if (counter) {
  if (!/^https:\/\/[\w.-]+\/count$/.test(counter)) throw new Error(`GOATCOUNTER_URL is not a GoatCounter endpoint: ${counter}`);
  const page = path.join(out, 'index.html');
  fs.writeFileSync(page, fs.readFileSync(page, 'utf8').replace('<meta name="goatcounter" content="">', `<meta name="goatcounter" content="${counter}">`));
}
console.log(`site written to ${out}`);
