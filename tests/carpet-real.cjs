// Real Fabric + Carpet acceptance on Windows native WebView2.
// Everything lives in a fresh TEMP data dir; the server binds 127.0.0.1 only.
// Needs: MCHUB_EXE (native test exe), MCHUB_PLAYWRIGHT (optional), CARPET_MC (default 1.21.1),
// MCHUB_EULA_OK=1 (Andy agreed to the Minecraft EULA for isolated test servers only).
// CARPET_MIXED=1: online-mode server; waits for one real player and mixes them with fake players instead of the normal run.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const net = require('node:net');
const crypto = require('node:crypto');
const {spawn} = require('node:child_process');
const {chromium} = require(process.env.MCHUB_PLAYWRIGHT || 'playwright');
const root = path.resolve(__dirname, '..');
const exe = process.env.MCHUB_EXE || path.join(root, 'target/release/mc-server-hub.exe');
const mc = process.env.CARPET_MC || '1.21.1';
const port = Number(process.env.CARPET_PORT || 26065);
const keep = process.env.CARPET_KEEP_DATA;
const mixed = process.env.CARPET_MIXED === '1';
const data = keep || fs.mkdtempSync(path.join(os.tmpdir(), 'mchub-carpet-real-'));
const parent = path.join(data, 'servers');
const evidence = process.env.CARPET_EVIDENCE || path.join(root, 'target/carpet-real');
const delay = ms => new Promise(r => setTimeout(r, ms));
const log = (...a) => { const line = `[${new Date().toISOString()}] ${a.join(' ')}`; console.log(line); fs.appendFileSync(path.join(evidence, 'run.log'), line + '\n'); };
assert.equal(process.env.MCHUB_EULA_OK, '1', 'EULA consent flag missing');

function realConfig() {
  return Object.fromEntries(['config.json', 'hub_config.json', 'hub_config.1x-backup.json'].map(name => {
    const p = path.join(process.env.APPDATA, 'MCServerHub', name);
    return [name, fs.existsSync(p) ? crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex') : null];
  }));
}
function varint(v) { const b = []; do { const n = v & 127; v >>>= 7; b.push(n | (v ? 128 : 0)); } while (v); return Buffer.from(b); }
// Independent Server List Ping, not the app's code path.
function slp(host = '127.0.0.1') {
  return new Promise((resolve, reject) => {
    const sock = net.connect(port, host); let buf = Buffer.alloc(0);
    sock.setTimeout(4000, () => { sock.destroy(); reject(Error('slp timeout')); });
    sock.on('error', reject);
    sock.on('connect', () => {
      const hb = Buffer.from(host);
      const hs = Buffer.concat([varint(0), varint(767), varint(hb.length), hb, Buffer.from([port >> 8, port & 255]), varint(1)]);
      sock.write(Buffer.concat([varint(hs.length), hs, varint(1), Buffer.from([0])]));
    });
    sock.on('data', c => {
      buf = Buffer.concat([buf, c]);
      try {
        let i = 0; const rd = () => { let v = 0, s = 0, b; do { if (i >= buf.length) throw 0; b = buf[i++]; v |= (b & 127) << s; s += 7; } while (b & 128); return v; };
        const len = rd(); if (buf.length < i + len) return; rd(); const sl = rd();
        sock.destroy(); resolve(JSON.parse(buf.subarray(i, i + sl).toString('utf8')));
      } catch { /* need more */ }
    });
  });
}
async function cdpPort() { const s = net.createServer(); await new Promise(r => s.listen(0, '127.0.0.1', r)); const p = s.address().port; await new Promise(r => s.close(r)); return p; }

let child, browser, page, exited;
async function launch() {
  const cdp = await cdpPort();
  child = spawn(exe, [], {windowsHide: true, stdio: 'ignore', env: {...process.env, MCHUB_DATA_DIR: data, WEBVIEW2_USER_DATA_FOLDER: path.join(data, 'webview'), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${cdp} --remote-debugging-address=127.0.0.1`}});
  exited = new Promise(r => child.once('exit', r));
  for (let i = 0; i < 120 && !browser; i++) {
    try { browser = await chromium.connectOverCDP(`http://127.0.0.1:${cdp}`); } catch { assert.equal(child.exitCode, null, 'app exited early'); await delay(150); }
  }
  assert(browser, 'WebView2 debugger unavailable');
  page = browser.contexts()[0].pages()[0]; page.setDefaultTimeout(10000);
  page.on('pageerror', e => log('PAGEERROR', e.message));
  await page.locator('#nav-settings').waitFor();
  assert.equal((await invoke('/api/desktop/status')).isolated, true);
}
async function quitApp() {
  if (page && child?.exitCode === null) {
    await invoke('/api/desktop/quit', {discard: true}).catch(() => {});
    await Promise.race([exited, delay(15000).then(() => { throw Error('app did not quit'); })]);
  }
  if (browser) await browser.close().catch(() => {});
  browser = page = undefined;
}
const invoke = (route, body = {}) => page.evaluate(({route, body}) => window.__TAURI_INTERNALS__.invoke('api', {path: route, body}), {route, body});
const ok = r => { assert(!r?.error, JSON.stringify(r)); return r; };
let sid;
async function server() { const st = await invoke('/api/state'); return st.servers.find(s => s.id === sid); }
async function waitFor(desc, pred, ms = 180000) {
  const end = Date.now() + ms; let last;
  while (Date.now() < end) { last = await server(); if (last && pred(last)) return last; await delay(500); }
  throw Error(`timeout: ${desc}; last=${JSON.stringify(last && {state: last.state, online: last.online, names: last.names})}`);
}
let seq = 0;
async function consoleUntil(re, ms = 30000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const r = await invoke('/api/log', {id: sid, since: seq}); seq = r.seq;
    for (const l of r.lines) { const t = typeof l === 'string' ? l : Array.isArray(l) ? String(l[1]) : (l.text ?? JSON.stringify(l)); fs.appendFileSync(path.join(evidence, 'console.log'), t + '\n'); const m = t.match(re); if (m) return m; }
    await delay(300);
  }
  throw Error(`console did not show ${re}`);
}
async function cmd(c) { ok(await invoke('/api/cmd', {id: sid, cmd: c})); }
async function gameList() {
  await cmd('list');
  const m = await consoleUntil(/There are (\d+) of a max of \d+ players online:(.*)$/);
  return {online: Number(m[1]), names: m[2].split(',').map(s => s.trim().toLowerCase()).filter(Boolean)};
}
const uiNames = () => page.evaluate(() => [...document.querySelectorAll('.who span')].map(e => e.textContent));
// Compare all four layers: game console, independent SLP, backend snapshot, native UI.
async function verify(label, expected) {
  expected = expected.map(n => n.toLowerCase());
  const game = await gameList();
  assert.equal(game.online, expected.length, `${label}: game count ${JSON.stringify(game)}`);
  assert.deepEqual([...game.names].sort(), [...expected].sort(), `${label}: game names`);
  const ping = await slp();
  const visible = (ping.players.sample || []).map(p => p.name).filter(n => n !== 'Anonymous Player' && n.toLowerCase() !== 'anonymous player');
  const s = await waitFor(`${label} backend`, s => s.online === expected.length && s.names.length === Math.min(12, visible.length), 30000);
  assert.equal(ping.players.online, expected.length, `${label}: slp online`);
  const sample = (ping.players.sample || []).map(p => p.name);
  for (const n of s.names) assert(expected.includes(n.toLowerCase()), `${label}: backend shows unknown name ${n}`);
  await page.waitForFunction(n => document.querySelectorAll('.who span').length === n, s.names.length, {timeout: 15000});
  const ui = await uiNames();
  for (const n of ui) assert(expected.includes(n.toLowerCase()), `${label}: UI shows stale/unknown ${n}`);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false, `${label}: horizontal overflow`);
  const shot = path.join(evidence, `${label}.png`); await page.screenshot({path: shot});
  log('PASS', label, JSON.stringify({game: game.names.length, slpOnline: ping.players.online, slpSample: sample, backend: s.names, ui}));
  return {game, ping, s, ui};
}
// Instructions are shown inside the game; \\u escapes keep the console encoding out of the picture.
async function tell(text) {
  const json = `{"text":"${[...text].map(c => c < '\x7f' ? c : '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0')).join('')}"}`;
  await cmd('title @a times 10 160 20'); await cmd(`title @a title ${json}`); await cmd(`tellraw @a ${json}`);
}
async function mixedRun() {
  const LOGIN = /: (\w{2,16})\[\/127\.0\.0\.1:\d+\] logged in/, hour = 3600000;
  // The game's status reply samples at most 12 random players, so above 12 the real name may legitimately be absent.
  const withReal = async (label, real, bots) => {
    const { ui } = await verify(label, [real, ...bots]);
    if (bots.length < 12) assert.deepEqual(ui, [real], `${label}: real player name must be listed`);
    else assert(ui.every(n => n === real), `${label}: only the real name may be listed`);
  };
  await cmd('carpet allowSpawningOfflinePlayers true');
  // Online mode looks every bot name up at Mojang, so wait for the game's own list before the strict comparison.
  const settle = async (bots, present) => {
    for (const end = Date.now() + 90000; Date.now() < end; await delay(1000)) {
      const { names } = await gameList();
      if (bots.every(b => names.includes(b.toLowerCase()) === present)) return delay(3000);
    }
    throw Error(`bots did not ${present ? 'join' : 'leave'} in 90 s: ${bots}`);
  };
  const spawnAll = async bots => { for (const b of bots) await cmd(`player ${b} spawn`); await settle(bots, true); };
  const killAll = async bots => { for (const b of bots) await cmd(`player ${b} kill`); await settle(bots, false); };
  await spawnAll(['Bot_A', 'Bot_B']); await verify('m00-two-bots', ['Bot_A', 'Bot_B']);
  log(`READY: join 127.0.0.1:${port} with Minecraft ${mc}`);
  const real = (await consoleUntil(LOGIN, 3 * hour))[1]; await delay(4000);
  await tell('測試中，請先留在遊戲裡');
  await withReal('m01-real-joins-two-bots', real, ['Bot_A', 'Bot_B']);
  await killAll(['Bot_A']); await withReal('m02-one-bot-removed', real, ['Bot_B']);
  await killAll(['Bot_B']); await withReal('m03-only-real', real, []);
  const many = Array.from({length: 15}, (_, i) => `Mix_Bot_${i}`);
  await spawnAll(many.slice(0, 11)); await withReal('m04a-real-plus-11', real, many.slice(0, 11));
  await spawnAll(many.slice(11)); await withReal('m04b-real-plus-15', real, many);
  await killAll(many.slice(1)); await withReal('m05-real-plus-one', real, many.slice(0, 1));
  await tell('請離開，等 15 秒再加入');
  await consoleUntil(new RegExp(`: ${real} left the game`), hour); await delay(1000);
  if (!(await gameList()).names.includes(real.toLowerCase())) { const r = await verify('m06-real-left-bot-stays', many.slice(0, 1)); assert.deepEqual(r.ui, []); }
  while (!(await gameList()).names.includes(real.toLowerCase())) await delay(2000);
  await delay(4000);
  await withReal('m07-real-rejoined', real, many.slice(0, 1));
  await tell('測試完成，伺服器即將關閉'); await delay(6000);
  ok(await invoke('/api/stop', {id: sid}));
  await waitFor('stopped with players on', s => s.state === 'stopped' && s.online == null && s.names.length === 0, 120000);
  await page.waitForFunction(() => document.querySelectorAll('.who span').length === 0);
  log('PASS m08-stop-with-real-player-clears'); log('ALL PASS');
}
async function openServerPage() {
  const card = page.locator(`[data-id="${sid}"], .server-card, .srv`).first();
  if (await card.count()) await card.click().catch(() => {});
}

async function main() {
  fs.mkdirSync(evidence, {recursive: true}); fs.mkdirSync(parent, {recursive: true});
  for (const f of ['run.log', 'console.log']) fs.rmSync(path.join(evidence, f), {force: true});
  const before = realConfig();
  log('data', data, 'exe', exe, 'mc', mc);
  if (!keep) fs.writeFileSync(path.join(data, 'config.json'), JSON.stringify({servers: [], update_check: false, preferences: {sound: false, close_asked: true, server_dir: parent, default_ram: 2}}));
  await launch();
  try {
    let st = await invoke('/api/state');
    if (!st.servers.length) {
      log('create fabric', mc);
      // The platform boots the new server by itself: pin it to loopback before the JVM reads the file.
      const fresh = path.join(parent, 'carpet-real', 'server.properties');
      const pin = setInterval(() => { try { if (fs.existsSync(fresh)) { fs.appendFileSync(fresh, 'server-ip=127.0.0.1\n'); clearInterval(pin); } } catch { /* retry */ } }, 10);
      ok(await invoke('/api/create', {name: 'carpet-real', loader: 'fabric', version: mc, ram_gb: 2, parent, eula: true}));
      for (let i = 0; i < 900; i++) {
        st = await invoke('/api/state');
        if (st.job?.state !== 'running') break;
        if (i % 20 === 0) log('job', JSON.stringify(st.job?.progress ?? st.job));
        await delay(1000);
      }
      log('job end', JSON.stringify(st.job));
      assert(!st.job?.error, `create failed: ${st.job?.error}`);
    }
    sid = st.servers[0]?.id ?? (await invoke('/api/state')).servers[0].id;
    let s = await server(); log('server', JSON.stringify({state: s.state, port: s.port, dir: s.dir}));
    if (s.state !== 'stopped') {
      await waitFor('first boot running', s => s.state === 'running', 300000);
      await consoleUntil(/Starting Minecraft server on 127\.0\.0\.1:/);
      ok(await invoke('/api/stop', {id: sid}));
      await waitFor('stopped after first boot', s => s.state === 'stopped', 120000);
    }
    const info = ok(await invoke('/api/info', {id: sid}));
    const dir = info.dir;
    const current = ok(await invoke('/api/properties', {id: sid}));
    ok(await invoke('/api/properties', {id: sid, values: {'server-port': String(port), 'max-players': '60', 'online-mode': String(mixed)}, expected_revision: current.revision}));
    const propsFile = path.join(dir, 'server.properties');
    let props = fs.readFileSync(propsFile, 'utf8');
    props = /^server-ip=.*$/m.test(props) ? props.replace(/^server-ip=.*$/m, 'server-ip=127.0.0.1') : props + '\nserver-ip=127.0.0.1\n';
    fs.writeFileSync(propsFile, props);
    const installed = ok(await invoke('/api/mods/list', {id: sid}));
    if (!JSON.stringify(installed).toLowerCase().includes('carpet')) {
      const hits = ok(await invoke('/api/mods/search', {id: sid, query: 'carpet'})).hits;
      log('search hits', hits.slice(0, 5).map(h => `${h.title}:${h.project_id}`).join(' | '));
      const carpet = hits.find(h => /^carpet$/i.test(h.title)) || hits.find(h => /carpet/i.test(h.title));
      assert(carpet, 'Carpet not found in mod search');
      const plan = ok(await invoke('/api/mods/plan', {id: sid, project_id: carpet.project_id}));
      log('plan', JSON.stringify(plan.files.map(f => ({filename: f.filename, version: f.version_number, sha1: f.sha1, size: f.size}))));
      fs.writeFileSync(path.join(evidence, 'carpet-plan.json'), JSON.stringify(plan, null, 2));
      ok(await invoke('/api/mods/apply', {id: sid, token: plan.token, confirm: true}));
      const done = await waitFor('mod apply finished', s => s.maintenance && s.maintenance.busy === false && s.state === 'stopped', 180000);
      assert.equal(done.maintenance.ok, true, `mod apply failed: ${done.maintenance.text}`);
      const list = ok(await invoke('/api/mods/list', {id: sid}));
      log('mods after apply', JSON.stringify(list).slice(0, 400));
    }
    // --- Boot with Carpet ---
    ok(await invoke('/api/start', {id: sid}));
    s = await waitFor('running with carpet', s => s.state === 'running', 300000);
    await consoleUntil(/Done \(|carpet/i, 120000).catch(() => {});
    await openServerPage();
    await verify('00-empty', []);
    if (mixed) return await mixedRun();
    // spawn 3
    const bots = ['Bot_A', 'Bot_B', 'Bot_C'];
    for (const b of bots) await cmd(`player ${b} spawn`);
    await delay(3000);
    await verify('01-three-bots', bots);
    await cmd('player Bot_B kill'); await delay(2000);
    await verify('02-partial-remove', ['Bot_A', 'Bot_C']);
    await cmd('player Bot_A kill'); await cmd('player Bot_C kill'); await delay(2000);
    await verify('03-all-removed-zero', []);
    await cmd('player Bot_D spawn'); await delay(2000);
    await verify('04-rejoin-after-zero', ['Bot_D']);
    // repeated spawn/kill cycles
    for (let i = 0; i < 5; i++) { await cmd('player Cycle_Bot spawn'); await delay(1500); await cmd('player Cycle_Bot kill'); await delay(1500); }
    await verify('05-after-5-cycles', ['Bot_D']);
    // many names (long names up to 16 chars)
    const many = Array.from({length: 30}, (_, i) => `Farm_Bot_${String(i).padStart(7, '0')}`.slice(0, 16));
    await cmd('carpet allowSpawningOfflinePlayers true');
    for (const b of many) await cmd(`player ${b} spawn`);
    await delay(12000);
    for (const [w, h] of [[1360, 900], [900, 600]]) { await page.setViewportSize({width: w, height: h}); await delay(300); }
    const r = await verify('06-many-31', ['Bot_D', ...many]);
    assert(await page.locator('.who').evaluate(e => e.getBoundingClientRect().height <= 98), 'player list grew too tall');
    for (const b of many) await cmd(`player ${b} kill`);
    await delay(4000);
    await verify('07-many-removed', ['Bot_D']);
    // normal restart: fake players do not persist across restart by default
    ok(await invoke('/api/stop', {id: sid}));
    await waitFor('stopped (normal)', s => s.state === 'stopped' && s.online == null && s.names.length === 0, 120000);
    await page.waitForFunction(() => document.querySelectorAll('.who span').length === 0);
    log('PASS 08-stopped-clears');
    ok(await invoke('/api/start', {id: sid}));
    await waitFor('running after restart', s => s.state === 'running', 300000);
    await delay(3000);
    await verify('09-after-restart', []);
    await cmd('player Bot_E spawn'); await delay(2000);
    await verify('10-spawn-after-restart', ['Bot_E']);
    // Quitting while a server runs must be refused (by design), and the server must stay up.
    const refused = await invoke('/api/desktop/quit', {discard: true});
    assert(refused.error, 'quit should be refused while server runs');
    assert.equal(child.exitCode, null); assert.equal((await slp()).players.online, 1);
    log('PASS 11-quit-refused-while-running', refused.error);
    // Platform reopen: stop, quit, relaunch, start again.
    ok(await invoke('/api/stop', {id: sid}));
    await waitFor('stopped before reopen', s => s.state === 'stopped', 120000);
    await quitApp(); await launch();
    s = await waitFor('stopped after reopen', s => s.state === 'stopped' && s.online == null && s.names.length === 0, 30000);
    ok(await invoke('/api/start', {id: sid}));
    await waitFor('running after reopen', s => s.state === 'running', 300000); await delay(3000);
    await verify('12-after-app-reopen', []);
    await cmd('player Bot_F spawn'); await delay(2000);
    await verify('13-spawn-after-reopen', ['Bot_F']);
    ok(await invoke('/api/stop', {id: sid}));
    await waitFor('stopped before external', s => s.state === 'stopped', 120000);
    // External start: server launched outside the platform while the app is closed.
    await quitApp();
    const bat = path.join(dir, info.bat || 'start.bat');
    const ext = spawn('cmd.exe', ['/d', '/c', bat], {cwd: dir, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe']});
    let extOut = ''; ext.stdout.on('data', d => { extOut += d; fs.appendFileSync(path.join(evidence, 'external-console.log'), d); });
    const extDone = new Promise(r => ext.once('exit', r));
    for (let i = 0; i < 240 && !/Done \(/.test(extOut); i++) await delay(500);
    assert(/Done \(/.test(extOut), 'external server did not finish booting');
    await launch();
    s = await waitFor('external detected', s => s.state === 'external' && s.online === 0, 60000);
    ext.stdin.write('player Ext_Bot spawn\n'); await delay(3000);
    s = await waitFor('external one bot', s => s.online === 1, 30000);
    assert.equal((await slp()).players.online, 1);
    await page.waitForFunction(() => document.querySelectorAll('.who span').length === 0);
    await page.screenshot({path: path.join(evidence, '14-external-one.png')});
    ext.stdin.write('player Ext_Bot kill\n');
    s = await waitFor('external zero', s => s.online === 0 && s.names.length === 0, 30000);
    log('PASS 14-external-start', JSON.stringify({state: s.state}));
    ext.stdin.write('stop\n');
    for (let i = 0; i < 120 && !/All dimensions are saved/.test(extOut); i++) await delay(500);
    ext.stdin.end('\n'); // answer start.bat's trailing pause
    await Promise.race([extDone, delay(20000)]); if (ext.exitCode === null) ext.kill();
    s = await waitFor('external gone', s => s.state === 'stopped' && s.online == null && s.names.length === 0, 30000);
    log('PASS 15-external-stop-clears');
    log('ALL PASS');
  } finally {
    try { const s = sid && page && await server(); if (s && s.state === 'running') { await invoke('/api/stop', {id: sid}); await waitFor('cleanup stop', s => s.state === 'stopped', 120000).catch(() => {}); } } catch {}
    await quitApp().catch(e => log('quit error', e.message));
    const after = realConfig();
    log('real config unchanged', JSON.stringify(before) === JSON.stringify(after));
    assert.deepEqual(after, before, 'real APPDATA config changed');
  }
}
setTimeout(() => { log('FAIL global timeout'); process.exit(2); }, (mixed ? 300 : 20) * 60000).unref();
main().catch(e => { log('FAIL', e.stack || e.message); process.exitCode = 1; }).finally(() => setTimeout(() => process.exit(), 2000).unref());
