// Shared harness for real-server acceptance on the native WebView2 build.
// Isolated data dir under TEMP only; every server is pinned to 127.0.0.1 before its JVM reads server.properties.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const net = require('node:net');
const crypto = require('node:crypto');
const {spawn} = require('node:child_process');
const {chromium} = require(process.env.MCHUB_PLAYWRIGHT || 'playwright');

assert.equal(process.env.MCHUB_EULA_OK, '1', 'EULA consent flag missing (isolated test servers only)');
const root = path.resolve(__dirname, '..');
const exe = process.env.MCHUB_EXE || path.join(root, 'target/release/mc-server-hub.exe');
const data = process.env.DAILY_DATA || fs.mkdtempSync(path.join(os.tmpdir(), 'mchub-daily-real-'));
assert(path.resolve(data).toLowerCase().startsWith(path.resolve(os.tmpdir()).toLowerCase() + path.sep), 'data dir must be inside TEMP');
const parent = path.join(data, 'servers');
const evidence = process.env.DAILY_EVIDENCE || path.join(root, 'target/daily-real');
fs.mkdirSync(parent, {recursive: true}); fs.mkdirSync(evidence, {recursive: true});

const delay = ms => new Promise(r => setTimeout(r, ms));
const log = (...a) => { const l = `[${new Date().toISOString()}] ${a.join(' ')}`; console.log(l); fs.appendFileSync(path.join(evidence, 'run.log'), l + '\n'); };
const results = [];
async function check(name, fn) {
  const t = Date.now();
  try { const note = await fn(); results.push({name, ok: true}); log('PASS', name, `(${((Date.now() - t) / 1000).toFixed(1)}s)`, note ? JSON.stringify(note) : ''); return true; }
  catch (e) {
    results.push({name, ok: false, error: e.message}); log('FAIL', name, e.stack || e.message);
    await app.page?.screenshot({path: path.join(evidence, `FAIL-${name.replace(/[^\w-]+/g, '_')}.png`)}).catch(() => {});
    return false;
  }
}
function realConfig() {
  return Object.fromEntries(['config.json', 'hub_config.json', 'hub_config.1x-backup.json'].map(n => {
    const p = path.join(process.env.APPDATA, 'MCServerHub', n);
    return [n, fs.existsSync(p) ? crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex') : null];
  }));
}
// relative path -> sha256 for a whole tree
function treeHash(dir, skip = () => false) {
  const out = {};
  const walk = d => { for (const e of fs.readdirSync(d, {withFileTypes: true})) { const p = path.join(d, e.name), rel = path.relative(dir, p).replaceAll('\\', '/'); if (skip(rel)) continue; if (e.isDirectory()) walk(p); else out[rel] = crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex'); } };
  walk(dir); return out;
}
async function freePort() { const s = net.createServer(); await new Promise(r => s.listen(0, '127.0.0.1', r)); const p = s.address().port; await new Promise(r => s.close(r)); return p; }

const app = {child: null, browser: null, page: null, exited: null, errors: []};
async function launch() {
  const cfg = path.join(data, 'config.json');
  if (!fs.existsSync(cfg)) fs.writeFileSync(cfg, JSON.stringify({servers: [], update_check: false, preferences: {sound: false, close_asked: true, server_dir: parent, default_ram: 2}}));
  const cdp = await freePort();
  app.child = spawn(exe, [], {windowsHide: true, stdio: 'ignore', env: {...process.env, MCHUB_DATA_DIR: data, WEBVIEW2_USER_DATA_FOLDER: path.join(data, 'webview'), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${cdp} --remote-debugging-address=127.0.0.1`}});
  app.exited = new Promise(r => app.child.once('exit', r)); app.browser = null;
  for (let i = 0; i < 120 && !app.browser; i++) {
    try { app.browser = await chromium.connectOverCDP(`http://127.0.0.1:${cdp}`); } catch { assert.equal(app.child.exitCode, null, 'app exited early'); await delay(150); }
  }
  assert(app.browser, 'WebView2 debugger unavailable');
  app.page = app.browser.contexts()[0].pages()[0]; app.page.setDefaultTimeout(10000);
  app.page.on('pageerror', e => { app.errors.push(e.message); log('PAGEERROR', e.message); });
  await app.page.locator('#nav-settings').waitFor();
  assert.equal((await invoke('/api/desktop/status')).isolated, true);
}
async function quitApp() {
  if (app.page && app.child?.exitCode === null) {
    const r = await invoke('/api/desktop/quit', {discard: true}).catch(() => ({}));
    assert(!r?.error, `quit refused: ${r?.error}`);
    await Promise.race([app.exited, delay(15000).then(() => { throw Error('app did not quit'); })]);
  }
  await app.browser?.close().catch(() => {}); app.browser = app.page = null;
}
const invoke = (route, body = {}) => app.page.evaluate(({route, body}) => window.__TAURI_INTERNALS__.invoke('api', {path: route, body}), {route, body});
const ok = r => { assert(r && !r.error && !r.need, JSON.stringify(r)); return r; };
const call = async (route, body) => ok(await invoke(route, body));

async function waitFor(id, desc, pred, ms = 180000) {
  const end = Date.now() + ms; let last;
  while (Date.now() < end) {
    last = (await invoke('/api/state')).servers.find(s => s.id === id);
    if (last && pred(last)) return last;
    await delay(400);
  }
  const l = last || {};
  throw Error(`timeout: ${desc}; last=${JSON.stringify({state: l.state, problem: l.problem, online: l.online, backup: l.backup, maintenance: l.maintenance, note: l.automation_note, attempts: l.restart_attempts})}`);
}
const lines = async (id, since = 0) => { const r = await invoke('/api/log', {id, since}); return {seq: r.seq, text: r.lines.map(l => Array.isArray(l) ? String(l[1]) : l.text ?? String(l))}; };
async function until(id, since, re, ms = 30000) {
  const end = Date.now() + ms;
  while (Date.now() < end) { for (const l of (await lines(id, since)).text) { const m = l.match(re); if (m && !l.startsWith('>')) return m; } await delay(250); }
  throw Error(`console did not show ${re}; tail=${JSON.stringify((await lines(id, since)).text.slice(-6))}`);
}
// Send a console command and wait for the reply pattern.
async function cmd(id, text, re, ms) { const {seq} = await lines(id); await call('/api/cmd', {id, cmd: text}); return re ? until(id, seq, re, ms) : null; }
async function dumpLog(id, name) { fs.writeFileSync(path.join(evidence, `${name}-console.log`), (await lines(id)).text.join('\n')); }
async function start(id, ms = 300000) { await call('/api/start', {id}); return waitFor(id, 'running', s => { if (s.state === 'stopped' && s.problem) throw Error(`start failed: ${s.problem}`); return s.state === 'running'; }, ms); }
async function ready(id, ms = 300000) { const end = Date.now() + ms; while (Date.now() < end) { if ((await lines(id)).text.some(l => /Done \(.*help/.test(l))) return; await delay(400); } throw Error('no Done line'); }
async function stop(id) { await call('/api/stop', {id}); return waitFor(id, 'stopped', s => s.state === 'stopped', 150000); }
const server = async id => (await invoke('/api/state')).servers.find(s => s.id === id);

// Create through the platform. The file is patched the moment it is moved into place, long before the JVM reads it.
async function create(name, loader, version, extra = {}) {
  const props = path.join(parent, name, 'server.properties'); let patched = false;
  const timer = setInterval(() => {
    if (patched || !fs.existsSync(props)) return;
    try {
      // Forge/NeoForge multicast the server to the LAN by default: switch that off before the first boot.
      const off = 'advertiseDedicatedServerToLan = false\n', put = (rel, text) => { const f = path.join(parent, name, rel); fs.mkdirSync(path.dirname(f), {recursive: true}); fs.writeFileSync(f, text); };
      if (loader === 'forge') put('defaultconfigs/forge-server.toml', '[server]\n' + off);
      if (loader === 'neoforge') for (const f of ['neoforge-server.toml', 'neoforge-synced.toml']) put('config/' + f, off);
      fs.appendFileSync(props, 'server-ip=127.0.0.1\nonline-mode=false\nview-distance=4\nsimulation-distance=4\n'); patched = true;
    } catch { /* retry */ }
  }, 10);
  try {
    const r = await invoke('/api/create', {name, loader, version, ram_gb: 2, parent, eula: true, ...extra});
    if (r.error) return {error: r.error};
    let job, last = '';
    for (let i = 0; i < 1800; i++) { job = (await invoke('/api/state')).job; if (job?.msg !== last) { last = job?.msg; log('  job', last); } if (job?.state !== 'running') break; await delay(500); }
    if (job?.error) return {error: job.error, help_url: job.help_url, id: job.id, lines: job.lines?.slice(-15)};
    assert(patched, 'server.properties was not pinned to loopback');
    return {id: job.id};
  } finally { clearInterval(timer); }
}
// TCP/UDP listeners of a pid and its descendants (Oracle's javapath java.exe runs the real JVM as a child).
function listeners(pid) {
  const {spawnSync} = require('node:child_process');
  const rows = JSON.parse(spawnSync('powershell', ['-NoProfile', '-Command', 'Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId | ConvertTo-Json -Compress'], {encoding: 'utf8', windowsHide: true, maxBuffer: 1 << 24}).stdout);
  const tree = new Set([pid]); for (let n = 0; n !== tree.size;) { n = tree.size; for (const r of rows) if (tree.has(r.ParentProcessId)) tree.add(r.ProcessId); }
  return spawnSync('netstat', ['-ano'], {encoding: 'latin1', windowsHide: true}).stdout.split(/\r?\n/).map(l => l.trim().split(/\s+/))
    .filter(c => tree.has(Number(c.at(-1))) && (c[0] === 'TCP' && c[3] === 'LISTENING' || c[0] === 'UDP')).map(c => `${c[0]} ${c[1]}`);
}
// Every socket of a running test server must be loopback; otherwise shut it down at once.
async function loopback(id) {
  const l = listeners((await call('/api/info', {id})).pid);
  if (!l.length || l.some(x => !x.includes(' 127.0.0.1:'))) { await stop(id); assert.fail('not loopback only: ' + JSON.stringify(l)); }
  return l;
}
async function run(main, minutes = 40) {
  const before = realConfig(); let code = 0;
  setTimeout(() => { log('FAIL global timeout'); process.exit(2); }, minutes * 60000).unref();
  log('data', data, 'exe', exe, crypto.createHash('sha256').update(fs.readFileSync(exe)).digest('hex').slice(0, 16));
  try { await launch(); await main(); }
  catch (e) { log('FAIL main', e.stack || e.message); code = 1; }
  finally {
    try {
      for (const s of (await invoke('/api/state')).servers) {
        await invoke('/api/automation/cancel', {id: s.id});
        if (['running', 'starting'].includes(s.state)) { await waitFor(s.id, 'cleanup running', x => x.state !== 'starting', 120000).catch(() => {}); await stop(s.id).catch(e => log('cleanup', e.message)); }
      }
      await quitApp();
    } catch (e) { log('FAIL cleanup', e.message); code = 1; }
    const same = JSON.stringify(before) === JSON.stringify(realConfig());
    const bad = results.filter(r => !r.ok);
    log('SUMMARY', `${results.length - bad.length}/${results.length} passed; real config unchanged=${same}; page errors=${app.errors.length}`, bad.map(b => b.name).join(' | '));
    process.exit(code || bad.length || !same || app.errors.length ? 1 : 0);
  }
}
module.exports = {exe, assert, fs, path, spawn, data, parent, evidence, delay, log, check, treeHash, app, launch, quitApp, invoke, call, waitFor, lines, until, cmd, dumpLog, start, ready, stop, server, create, listeners, loopback, freePort, run, results};
