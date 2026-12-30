// Drives the built demo page: `node test/demo.mjs <site-dir> [screenshot]`.
// Served WITHOUT the isolation headers, as GitHub Pages serves it, so the
// page has to get isolation from its own service worker before the server
// can start. Then every scene is clicked and its visible outcome checked
// against the `expect` it carries in `demo/scenes.json`.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';
import { serveDirectory } from './serve.mjs';

// What the page shows for each kind of answer. A scene's `expect` is shared
// with the native runner (`e2e/demo_scenes.py`): `text` is something the
// answer contains, `lands` the file and line a jump ends on, `report` text in
// the report dialog, `status` the status line.
const SHOWN_IN = {
  hover: '.monaco-hover-content',
  complete: '.suggest-widget',
  definition: '.reference-zone-widget',
  references: '.reference-zone-widget',
  implementation: '.reference-zone-widget',
  outline: '.quick-input-widget',
  signature: '.parameter-hints-widget',
  rename: '.rename-box',
  diagnostic: '.marker-widget',
  codeAction: '.action-widget',
  inlay: '.view-lines',
  incomingCalls: '#results',
  outgoingCalls: '#results',
  subtypes: '#results',
};
const scenes = JSON.parse(fs.readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), '../demo/scenes.json'), 'utf8')).groups.flatMap(g => g.scenes);
const EXPECT = Object.fromEntries(scenes.map(s => {
  const e = s.expect;
  if (e.lands) return [s.id, { file: e.lands[0], line: e.lands[1] }];
  if (e.report) return [s.id, e];
  if (e.status) return [s.id, ['#status', e.status]];
  assert.ok(SHOWN_IN[s.action], `scene ${s.id}: no place to look for a ${s.action} answer`);
  return [s.id, [SHOWN_IN[s.action], e.text]];
}));

// Whether the scene's answer is on the page now.
async function shows(page, expected) {
  if (!Array.isArray(expected)) {
    return page.evaluate(({ file, line }) => {
      const current = document.querySelector('nav [aria-current="true"]')?.dataset.path;
      const editor = window.monaco.editor.getEditors()[0];
      return current === file && editor.getModel().getLineContent(editor.getPosition().lineNumber).includes(line);
    }, expected);
  }
  const [where, text] = expected;
  // Monaco draws a space in code as a non-breaking one.
  const either = page.locator(where).filter({ hasText: text.replaceAll(' ', '\u00a0') }).or(page.locator(where).filter({ hasText: text }));
  return either.first().isVisible();
}

// Plays the scene until `holds`, and returns how many times it was asked. It
// is asked again only once the server owes no answer and the page has had
// time to draw the last one: asking again earlier throws away the answer on
// its way, so one slower than the wait would never be seen.
async function until(holds, page, id) {
  for (let asks = 1, deadline = Date.now() + 30000; ; asks++) {
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    await page.click(`[data-scene="${id}"]`);
    for (let quiet = Date.now(); Date.now() - quiet < 500;) {
      if (await holds()) return asks;
      if (Date.now() > deadline) throw new Error(`no right answer in 30 s, asked ${asks} times`);
      if (await page.evaluate(() => window.serverOwes()) > 0) quiet = Date.now();
      await page.waitForTimeout(50);
    }
  }
}

// A scene's link plays it: on a page that opens with it, and on one already
// open. Each is asked once, by the address alone.
async function linksOpenScenes(url) {
  const answer = async (on, id) => {
    const [where, text] = EXPECT[id];
    await on.locator(where).filter({ hasText: text }).first().waitFor({ timeout: 90000 })
      .catch(e => { throw new Error(`#${id} did not play its scene`, { cause: e }); });
    assert.equal(await on.getAttribute('#scenes [aria-current]', 'data-scene'), id);
    assert.ok(await on.isVisible(`[data-scene="${id}"]`));
  };
  // A first visit: the reload that turns isolation on keeps the link, and the
  // warning this scene shows arrives after the scene has opened.
  const linked = await browser.newPage();
  await linked.goto(`${url}#flow-deref`);
  await answer(linked, 'flow-deref');
  await linked.evaluate(() => { location.hash = 'path-or-do'; });
  await answer(linked, 'path-or-do');
  await linked.click('[data-scene="infer"]');
  assert.equal(new URL(linked.url()).hash, '#infer', 'clicking a scene puts its link in the address');
  await linked.close();
}

const site = path.resolve(process.argv[2] ?? 'site');
const server = await serveDirectory(site, { isolated: false });
const browser = await chromium.launch();
const failures = [];
let dead = false;
try {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.on('pageerror', e => { if (e.message !== 'Canceled') console.error('[page]', e.message); });
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  // The page reloads itself once to turn isolation on (`demo/coi.js`). Until
  // then its status can be an error, or not on the page yet, so only the
  // isolated page is asked, and nothing is read before it has a status.
  await page.waitForFunction(() => crossOriginIsolated && document.getElementById('status')?.className, null, { timeout: 90000 })
    .catch(async e => { throw new Error(`the page is not ready after 90 s; its status is: ${await page.textContent('#status')}`, { cause: e }); });
  assert.match(await page.textContent('#status'), /^Server ready/);

  const ids = await page.$$eval('[data-scene]', buttons => buttons.map(b => b.dataset.scene));
  assert.deepEqual(ids.filter(id => !EXPECT[id]), [], 'every scene has an expectation');
  const labels = await page.$$eval('#scenes li', items => items.map(li => li.querySelector('.since')?.textContent));
  assert.deepEqual(labels.filter(l => !/^since (v\d+\.\d+\.\d+|[0-9a-f]{9})$/.test(l)), [], 'every scene says since when it works');

  const found = async query => {
    await page.fill('#scene-search', query);
    return page.$$eval('[data-scene]', buttons => buttons.filter(b => b.offsetParent).map(b => b.dataset.scene));
  };
  assert.deepEqual(await found('Return early'), ['flow-return'], 'every word counts, in any order and case');
  assert.deepEqual(await found('control eval'), ['flow-eval'], 'a group name counts');
  assert.deepEqual(await found('no such scene'), []);
  assert.equal(await page.textContent('#no-scenes'), 'No scene matches.');
  assert.deepEqual(await found(''), ids, 'an empty search shows every scene');

  await linksOpenScenes(page.url());

  for (const id of ids) {
    const expected = EXPECT[id];
    try {
      // Cross-file answers arrive once the resolver has landed the other
      // files, so each scene is retried until it shows or time runs out.
      if (expected.report) {
        await page.keyboard.press('Escape');
        await page.click(`[data-scene="${id}"]`);
        await page.locator('#report[open]').waitFor({ timeout: 120000 });
        await page.frameLocator('#report iframe').getByText(expected.report).first().waitFor({ timeout: 10000 });
        if (process.argv[3]) await page.screenshot({ path: process.argv[3].replace(/\.png$/, `-${id}.png`) });
        await page.click('#report button');
        console.log(`  ✓ ${id}`);
        continue;
      }
      const asked = Date.now();
      const asks = await until(() => shows(page, expected), page, id);
      console.log(`  ✓ ${id} (${Date.now() - asked} ms${asks > 1 ? `, asked ${asks} times` : ''})`);
    } catch (e) {
      failures.push(id);
      console.log(`  ✗ ${id}: ${String(e.message).split('\n')[0]}`);
      if (expected.report) console.log('    the page says: ' + await page.textContent('#results'));
      if (process.argv[3]) await page.screenshot({ path: process.argv[3].replace(/\.png$/, `-${id}.png`) });
      // A dead server answers nothing more: the remaining scenes would
      // each wait out their deadline to say the same thing.
      if ((await page.textContent('#status')).includes('trapped')) {
        dead = true;
        break;
      }
    }
  }
  // A thread that died may have taken no scene with it; the run still
  // failed.
  if (!dead && (await page.evaluate(() => (window.serverLog ?? []).join(''))).includes('RuntimeError')) {
    dead = true;
    failures.push('a server thread trapped');
  }
  // A trap is printed whole: the frames that say what the thread was doing
  // are at the far end of its backtrace.
  if (failures.length) console.log('server log:\n' + (await page.evaluate(() => (window.serverLog ?? []).join(''))).slice(dead ? -60000 : -40000));
  await page.keyboard.press('Escape');
  await page.click('[data-scene="chain"]');
  await page.locator('.monaco-hover-content').first().waitFor({ timeout: 5000 }).catch(() => {});
  if (process.argv[3]) await page.screenshot({ path: process.argv[3] });
} finally {
  await browser.close();
  server.close();
}
console.log(failures.length ? `demo page test FAILED: ${failures.join(', ')}` : 'demo page test passed');
process.exit(failures.length ? 1 : 0);
