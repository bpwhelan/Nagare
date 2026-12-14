// Build frontend first. Run with a local Playwright installation:
// PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs node scripts/profile-timeline.mjs [book.srt]
// With no SRT argument this uses a generated long transcript, never private media.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { resolve, extname } from 'node:path';
import { pathToFileURL } from 'node:url';
import { execFileSync } from 'node:child_process';
import { tmpdir } from 'node:os';

const { chromium } = await import(process.env.PLAYWRIGHT_MODULE
  ? pathToFileURL(process.env.PLAYWRIGHT_MODULE).href : 'playwright');
const timestamp = value => value.split(/[:,.]/).map(Number).reduce((sum, n, i) => sum + n * [3600000, 60000, 1000, 1][i], 0);
const lines = process.argv[2]
  ? (await readFile(process.argv[2], 'utf8')).trim().split(/\r?\n\s*\r?\n/).map((block, index) => {
    const parts = block.split(/\r?\n/);
    const [start, end] = parts[1].split(' --> ');
    return { index, start_ms: timestamp(start), end_ms: timestamp(end), text: parts.slice(2).join('\n') };
  })
  : Array.from({ length: 7500 }, (_, index) => ({ index, start_ms: index * 5000, end_ms: index * 5000 + 4000, text: `字幕 ${index} — ローズ・オリアナにとってそれは、いつも同じ瞬間だ。` }));
const root = resolve('frontend/dist');
const server = createServer(async (req, res) => {
  try {
    const path = req.url.split('?')[0];
    const file = resolve(root, '.' + (path === '/' ? '/index.html' : path));
    assert.ok(file.startsWith(root));
    res.setHeader('Content-Type', ({ '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css' })[extname(file)] || 'application/octet-stream');
    res.end(await readFile(file));
  } catch { res.writeHead(404).end(); }
});
await new Promise(r => server.listen(0, '127.0.0.1', r));
const browser = await chromium.launch({ headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 }, colorScheme: 'dark' });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  const commands = [];
  const state = { sessions: [], active_session_id: 'audiobookshelf|profile', now_playing: {
    history_id: 'audiobookshelf|profile', server_kind: 'audiobookshelf', title: 'Long audiobook',
    position_ms: lines[0].start_ms, duration_ms: lines.at(-1).end_ms, is_paused: true, supports_remote_control: true,
  } };
  await page.route('**/api/**', route => {
    commands.push({ path: new URL(route.request().url()).pathname, body: route.request().postDataJSON() });
    return route.fulfill({ json: route.request().url().endsWith('/state') ? state : {} });
  });
  let socket;
  await page.routeWebSocket('**/ws', ws => {
    socket = ws;
    ws.send(JSON.stringify({ type: 'init', state, subtitles: { lines } }));
  });
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Performance.enable');
  await page.goto(`http://127.0.0.1:${server.address().port}`);
  await page.waitForFunction(count => document.querySelectorAll('.lines > .line').length === count, lines.length);
  await page.waitForTimeout(1200);
  async function measure() {
    await cdp.send('HeapProfiler.collectGarbage');
    const metrics = Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map(m => [m.name, m.value]));
    const dom = await cdp.send('Memory.getDOMCounters');
    let rendererPrivateMB;
    if (process.platform === 'win32') {
      const browserCdp = await browser.newBrowserCDPSession();
      const { processInfo } = await browserCdp.send('SystemInfo.getProcessInfo');
      const pids = processInfo.filter(p => p.type === 'renderer').map(p => p.id);
      rendererPrivateMB = Number(execFileSync('powershell.exe', ['-NoProfile', '-Command', `(Get-Process -Id ${pids.join(',')} | Measure-Object -Property PrivateMemorySize64 -Sum).Sum`], { encoding: 'utf8' }).trim()) / 1048576;
      await browserCdp.detach();
    }
    return { heapMB: metrics.JSHeapUsedSize / 1048576, rendererPrivateMB, ...dom, taskSeconds: metrics.TaskDuration };
  }
  const loaded = await measure();
  console.log('Loaded:', JSON.stringify(loaded));
  const beforeUpdates = performance.now();
  for (let index = 0; index < 100; index++) {
    const line = lines[Math.floor(index * (lines.length - 1) / 99)];
    state.now_playing.position_ms = (line.start_ms + line.end_ms) / 2;
    socket.send(JSON.stringify({ type: 'position', state }));
    await page.waitForTimeout(50);
  }
  console.log('Active:', await page.locator('.line.active').getAttribute('data-index'));
  await page.waitForFunction(index => document.querySelector('.line.active')?.dataset.index === String(index), lines.length - 1);
  const afterPlayback = await measure();
  const updateWallSeconds = (performance.now() - beforeUpdates) / 1000;
  assert.equal(await page.locator('.line.active').count(), 1);
  assert.ok(afterPlayback.jsEventListeners < 1000, 'listeners must not scale with transcript length');

  // All rows remain searchable/selectable, including far beyond the viewport.
  assert.equal(await page.evaluate(text => window.find(text), lines.at(-1).text.split('\n')[0]), true);
  await page.evaluate(() => window.getSelection().removeAllRanges());
  const follow = page.getByRole('checkbox', { name: 'Follow playback' });
  const viewport = page.locator('.timeline-container');
  const waitForFollow = () => page.waitForFunction(() => {
    const active = document.querySelector('.line.active')?.getBoundingClientRect();
    const view = document.querySelector('.timeline-container').getBoundingClientRect();
    return document.querySelector('.follow-toggle.following') && active && active.top >= view.top && active.bottom <= view.bottom;
  }, null, { timeout: 12000 });
  await viewport.hover();
  await page.mouse.wheel(0, -480);
  await page.locator('.follow-toggle:not(.following)').waitFor();
  await page.waitForTimeout(250);
  const manualScroll = await viewport.evaluate(el => el.scrollTop);
  // Holding a game key on the host page keeps the view steady beyond the idle delay.
  await page.keyboard.down('w');
  state.now_playing.position_ms = lines[200].start_ms + 1;
  socket.send(JSON.stringify({ type: 'position', state }));
  await page.waitForTimeout(6500);
  assert.equal(await viewport.evaluate(el => el.scrollTop), manualScroll);
  assert.equal(await follow.isChecked(), true);

  socket.send(JSON.stringify({ type: 'full_update', state, subtitles: { lines: [], loading: true } }));
  await page.waitForSelector('.subtitle-loading');
  socket.send(JSON.stringify({ type: 'full_update', state, subtitles: { lines } }));
  await page.waitForSelector('.line.active');
  assert.equal(await viewport.evaluate(el => el.scrollTop), manualScroll, 'loading restores the reading position');
  await page.keyboard.up('w');
  await page.waitForTimeout(3300);
  await page.mouse.wheel(0, -180);
  await page.waitForTimeout(3300);
  assert.equal(await page.locator('.follow-toggle.following').count(), 0, 'new input resets the idle delay');
  await waitForFollow(); // The playback position can be unchanged on the server.

  if (!process.argv[2]) {
    await page.getByRole('button', { name: 'Find', exact: true }).click();
    const search = page.getByRole('searchbox', { name: 'Find in subtitles' });
    await search.fill('字幕 ４２');
    await page.waitForSelector('.find-match[data-index="42"]');
    await search.press('Enter');
    await page.waitForSelector('.find-match[data-index="420"]');
    await search.press('Shift+Enter');
    await page.waitForSelector('.find-match[data-index="42"]');
    const searchScroll = await viewport.evaluate(el => el.scrollTop);
    state.now_playing.position_ms = lines[6000].start_ms;
    socket.send(JSON.stringify({ type: 'full_update', state, subtitles: { lines } }));
    await page.waitForSelector('.active[data-index="6000"]');
    await page.waitForTimeout(6500);
    assert.equal(await viewport.evaluate(el => el.scrollTop), searchScroll);
    await search.fill('missing phrase');
    assert.equal(await page.locator('.find-count').textContent(), 'No matches');
    await search.press('Escape');
    assert.equal(await search.count(), 0);
    assert.equal(await follow.isChecked(), true);
    await waitForFollow();
  }

  const settle = () => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  async function replaceTrack(track, native = []) {
    state.now_playing.position_ms = track[0].start_ms + 1;
    socket.send(JSON.stringify({ type: 'full_update', state, subtitles: { lines: track, native_lines: native } }));
    await page.waitForFunction(count => document.querySelectorAll('.lines > .line').length === count, track.length);
    await settle();
  }
  const small = [
    { index: 0, start_ms: 1000, end_ms: 15000, text: '<ruby>漢字<rt>かんじ</rt></ruby>\nFirst line' },
    { index: 1, start_ms: 5000, end_ms: 7000, text: 'Second line' },
    { index: 2, start_ms: 10000, end_ms: 12000, text: 'Third line' },
  ];
  const native = small.map(line => ({ ...line, text: `Translation ${line.index}` }));
  await replaceTrack(small, native);
  assert.equal(await page.locator('.text ruby').count(), 1);
  assert.equal(await page.locator('.text br').count(), 1);
  assert.equal(await page.locator('.native-text').count(), 3);
  const seekCount = () => commands.filter(c => c.path === '/api/seek').length;
  const lastSeek = () => commands.filter(c => c.path === '/api/seek').at(-1)?.body.position_ms;
  await page.locator('.line[data-index="1"] .text').click();
  await settle();
  assert.equal(lastSeek(), 5000);
  await page.locator('.line[data-index="2"]').press('Enter');
  await settle();
  assert.equal(lastSeek(), 10000);
  const toggle = page.locator('.line[data-index="1"] .native-toggle');
  const beforeToggle = seekCount();
  await toggle.click();
  await toggle.press('Enter');
  assert.equal(await toggle.getAttribute('aria-pressed'), 'false', 'Enter toggles native text exactly once');
  await toggle.press('Space');
  assert.equal(await toggle.getAttribute('aria-pressed'), 'true');
  assert.equal(seekCount(), beforeToggle, 'native controls must not seek');

  // A server refresh/timing adjustment must preserve extension markup and selection.
  await page.locator('.line[data-index="1"] .text').evaluate(el => {
    el.innerHTML = '<span data-dictionary-highlight>Second line</span>';
    window.getSelection().selectAllChildren(el.firstChild);
  });
  const shifted = small.map(line => ({ ...line, start_ms: line.start_ms + 100, end_ms: line.end_ms + 100 }));
  await replaceTrack(shifted, native);
  assert.equal(await page.locator('[data-dictionary-highlight]').count(), 1);
  assert.equal(await page.evaluate(() => window.getSelection().toString()), 'Second line');
  await page.evaluate(() => window.getSelection().removeAllRanges());
  assert.equal(await toggle.getAttribute('aria-pressed'), 'false', 'a fresh native track resets reveals');

  // Dictionary dismissal consumes the click even if the popup closes on pointerdown.
  await page.evaluate(() => {
    const popup = document.createElement('iframe');
    popup.className = 'yomitan-popup';
    popup.style.cssText = 'position:fixed;right:0;bottom:0;width:10px;height:10px';
    document.body.append(popup);
  });
  await page.waitForFunction(() => document.querySelector('.line').getAttribute('aria-disabled') === 'true');
  const beforePopup = seekCount();
  await page.locator('.line[data-index="1"] .text').click({ force: true });
  assert.equal(seekCount(), beforePopup);
  await page.locator('.line[data-index="1"]').evaluate(el => {
    el.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, pointerId: 12 }));
    document.querySelector('.yomitan-popup').remove();
  });
  await page.waitForFunction(() => document.querySelector('.line').getAttribute('aria-disabled') === 'false');
  await page.locator('.line[data-index="1"]').evaluate(el => {
    el.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, pointerId: 12 }));
    el.click();
  });
  assert.equal(seekCount(), beforePopup);
  await page.locator('.line[data-index="1"] .text').click();
  await settle();
  assert.equal(lastSeek(), 5100);

  // Hover-pause must not resume when moving between descendants of the same row.
  await page.mouse.move(0, 0);
  await page.getByLabel('Hover-pause', { exact: true }).first().check();
  state.now_playing.is_paused = false;
  await replaceTrack(shifted, native);
  const pauseCommands = () => commands.filter(c => c.path === '/api/play-pause');
  await page.locator('.line.active .text').hover();
  await settle();
  assert.equal(pauseCommands().at(-1)?.body.paused, true);
  const pausedCount = pauseCommands().length;
  await page.locator('.line.active .native-toggle').hover();
  assert.equal(pauseCommands().length, pausedCount);
  await page.mouse.move(0, 0);
  await settle();
  assert.equal(pauseCommands().at(-1)?.body.paused, false);
  await page.getByLabel('Hover-pause', { exact: true }).first().uncheck();
  state.now_playing.is_paused = true;

  // Crossing overlapping end times, in both directions, keeps every row's style correct.
  for (const position of [8000, 13000, 20000, 6000, 0]) {
    state.now_playing.position_ms = position;
    socket.send(JSON.stringify({ type: 'full_update', state }));
    await settle();
    assert.equal(await page.evaluate(({ track, position }) => [...document.querySelectorAll('.line')].every((row, i) => row.classList.contains('active') || row.classList.contains('past') === (track[i].end_ms < position)), { track: shifted, position }), true);
  }

  // Repeated large/small track replacement must release old rows and listeners.
  for (let iteration = 0; iteration < 5; iteration++) {
    await replaceTrack(lines);
    await replaceTrack(small, native);
  }
  await replaceTrack(lines);
  const afterTrackChanges = await measure();
  assert.ok(afterTrackChanges.heapMB < afterPlayback.heapMB + 3, 'track changes must not retain old transcripts');
  assert.ok(afterTrackChanges.nodes <= afterPlayback.nodes + 100,
    `DOM nodes before and after track replacement: ${afterPlayback.nodes} → ${afterTrackChanges.nodes}`);
  assert.ok(afterTrackChanges.jsEventListeners <= afterPlayback.jsEventListeners + 20);

  await waitForFollow();
  state.now_playing.position_ms = (lines[3000].start_ms + lines[3000].end_ms) / 2;
  socket.send(JSON.stringify({ type: 'full_update', state }));
  await page.waitForFunction(() => {
    const row = document.querySelector('.line.active').getBoundingClientRect();
    const container = document.querySelector('.timeline-container').getBoundingClientRect();
    return Math.abs((row.top + row.bottom - container.top - container.bottom) / 2) < 3;
  });
  // Loading temporarily destroys the action. The new list must still recenter.
  socket.send(JSON.stringify({ type: 'full_update', state, subtitles: { lines: [], loading: true } }));
  await page.waitForFunction(() => document.querySelector('.subtitle-loading'));
  socket.send(JSON.stringify({ type: 'full_update', state, subtitles: { lines } }));
  await page.waitForFunction(() => {
    const active = document.querySelector('.line.active');
    if (!active) return false;
    const row = active.getBoundingClientRect();
    const container = document.querySelector('.timeline-container').getBoundingClientRect();
    return Math.abs((row.top + row.bottom - container.top - container.bottom) / 2) < 3;
  });

  await follow.uncheck();
  await page.locator('.timeline-container').evaluate(el => { el.scrollTop = 0; });
  await page.waitForTimeout(6500);
  assert.equal(await follow.isChecked(), false);
  assert.equal(await viewport.evaluate(el => el.scrollTop), 0, 'deliberately turning follow off is persistent');
  await page.screenshot({ path: resolve(tmpdir(), 'nagare-timeline-desktop.png') });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.screenshot({ path: resolve(tmpdir(), 'nagare-timeline-mobile.png') });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  assert.deepEqual(errors, []);
  console.log(JSON.stringify({ lines: lines.length, loaded, afterPlayback, afterTrackChanges, updateWallSeconds, interactions: 'passed', screenshots: tmpdir() }, null, 2));
} finally {
  await browser.close();
  await new Promise(r => server.close(r));
}
