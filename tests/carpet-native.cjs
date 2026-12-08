// Windows native WebView2 + loopback SLP only; no real server or installation.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const net = require('node:net');
const crypto = require('node:crypto');
const {spawn} = require('node:child_process');
const {chromium} = require(process.env.MCHUB_PLAYWRIGHT || 'playwright');
const root = path.resolve(__dirname, '..');
const data = fs.mkdtempSync(path.join(os.tmpdir(), 'mchub-carpet-native-audit-'));
const dir = path.join(data, 'fixture');
const evidence = path.join(root, 'target/audit-native-carpet');
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
function realConfig() {
  return Object.fromEntries(['config.json', 'hub_config.json', 'hub_config.1x-backup.json'].map(name => {
    const p = path.join(process.env.APPDATA, 'MCServerHub', name);
    return [name, fs.existsSync(p) ? crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex') : null];
  }));
}
function varint(value) {
  const bytes = [];
  do { const n = value & 127; value >>>= 7; bytes.push(n | (value ? 128 : 0)); } while (value);
  return Buffer.from(bytes);
}
async function listen(server) {
  await new Promise((resolve, reject) => {server.once('error', reject); server.listen(0, '127.0.0.1', resolve);});
  return server.address().port;
}
async function main() {
  const before = realConfig(), checks = [], errors = [];
  let phase = 'anonymous', child, browser, page, exited;
  const sockets = new Set();
  const fixture = net.createServer(socket => {
    sockets.add(socket); socket.on('close', () => sockets.delete(socket)); socket.on('error', () => {});
    socket.setTimeout(2000, () => socket.destroy());
    let buf = Buffer.alloc(0), count = 0, sent = false;
    socket.on('data', chunk => {
      if (sent) return;
      buf = Buffer.concat([buf, chunk]);
      while (buf.length) {
        let size = 0, header = 0;
        for (; header < buf.length && header < 5; header++) {
          size |= (buf[header] & 127) << (7 * header);
          if (!(buf[header] & 128)) { header++; break; }
        }
        if (!header || buf[header - 1] & 128 || buf.length < header + size) return;
        buf = buf.subarray(header + size);
        if (++count < 2) continue;
        const names = phase === 'anonymous' ? [...Array(500).fill('Anonymous Player'), 'Steve', 'steve', 'Farm_Bot']
          : phase === 'many' ? Array.from({length:500}, (_, i) => `Player_${String(i).padStart(9, '0')}`) : ['Ghost_Bot'];
        const online = phase === 'anonymous' ? 40 : phase === 'many' ? 500 : 0;
        const json = Buffer.from(JSON.stringify({players:{online, max:500, sample:names.map(name => ({name}))}, version:{name:'1.21.1',protocol:767},description:{text:'isolated fixture'}}));
        const packet = Buffer.concat([Buffer.from([0]), varint(json.length), json]);
        sent = true; socket.end(Buffer.concat([varint(packet.length), packet])); return;
      }
    });
  });
  const invoke = (route, body = {}) => page.evaluate(({route,body}) => window.__TAURI_INTERNALS__.invoke('api', {path:route,body}), {route,body});
  const waitState = async predicate => {
    for (let i = 0; i < 140; i++) {
      const state = await invoke('/api/state');
      assert.equal(state.servers.length, 1); assert.equal(state.servers[0].id, 'carpet-audit');
      if (predicate(state.servers[0])) return state.servers[0];
      await delay(100);
    }
    throw Error(`SLP phase ${phase} did not arrive`);
  };
  try {
    fs.mkdirSync(dir); fs.mkdirSync(evidence, {recursive:true});
    const port = await listen(fixture);
    const cdpServer = net.createServer(), cdp = await listen(cdpServer);
    await new Promise(resolve => cdpServer.close(resolve));
    fs.writeFileSync(path.join(dir, 'server.properties'), `server-port=${port}\n`);
    fs.writeFileSync(path.join(dir, 'start.bat'), '@echo off\r\n');
    fs.writeFileSync(path.join(data, 'config.json'), JSON.stringify({servers:[{id:'carpet-audit',name:'Carpet fixture',dir,bat:'start.bat',loader:'Fabric',version:'1.21.1',auto_backup:false}],update_check:false,preferences:{sound:false,close_asked:true}}));
    child = spawn(path.join(root, 'target/release/mc-server-hub.exe'), [], {windowsHide:true, stdio:'ignore', env:{...process.env,MCHUB_DATA_DIR:data,WEBVIEW2_USER_DATA_FOLDER:path.join(data,'webview'),WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:`--remote-debugging-port=${cdp} --remote-debugging-address=127.0.0.1`}});
    exited = new Promise(resolve => child.once('exit', resolve));
    for (let i = 0; i < 100; i++) {
      try { browser = await chromium.connectOverCDP(`http://127.0.0.1:${cdp}`); break; } catch {
        assert.equal(child.exitCode, null, 'isolated app exited early'); await delay(150);
      }
    }
    assert(browser, 'WebView2 debugger unavailable');
    page = browser.contexts()[0].pages()[0]; page.setDefaultTimeout(7000);
    page.on('pageerror', error => errors.push(error.message));
    await page.locator('#nav-settings').waitFor();
    assert.equal((await invoke('/api/desktop/status')).isolated, true);
    let s = await waitState(s => s.online === 40);
    assert.equal(s.state, 'external', 'fixture is an external loopback responder, not a managed process');
    assert.deepEqual(s.names, ['Steve', 'Farm_Bot']);
    await page.waitForFunction(() => document.querySelector('.who')?.textContent === 'SteveFarm_Bot');
    checks.push('500 anonymous entries filtered in native backend and React');
    phase = 'many'; s = await waitState(s => s.online === 500);
    assert.equal(s.names.length, 12);
    await page.waitForFunction(() => document.querySelectorAll('.who span').length === 12);
    for (const [width,height] of [[1360,900], [900,600]]) {
      await page.setViewportSize({width,height}); await delay(250);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
      assert(await page.locator('.who').evaluate(e => e.getBoundingClientRect().height <= 98));
      await page.screenshot({path:path.join(evidence, `many-${width}.png`)});
    }
    checks.push('500 valid names limited to 12 with bounded native layout');
    phase = 'zero'; s = await waitState(s => s.online === 0);
    assert.deepEqual(s.names, []);
    await page.waitForFunction(() => document.querySelectorAll('.who span').length === 0);
    await page.screenshot({path:path.join(evidence, 'zero.png')});
    checks.push('native online=0 discards stale Ghost_Bot sample');
    for (const socket of sockets) socket.destroy();
    await new Promise(resolve => fixture.close(resolve));
    s = await waitState(s => s.online === null);
    assert.deepEqual(s.names, []); checks.push('disconnect clears online count and names');
  } finally {
    for (const socket of sockets) socket.destroy();
    if (fixture.listening) await new Promise(resolve => fixture.close(resolve));
    if (page && child?.exitCode === null) {
      await invoke('/api/desktop/quit', {discard:true}).catch(() => {});
      await Promise.race([exited, delay(7000).then(() => {throw Error('isolated app did not quit');})]);
    }
    if (browser) await browser.close();
    assert.deepEqual(realConfig(), before, 'real settings must remain byte-identical');
    fs.writeFileSync(path.join(evidence, 'report.json'), JSON.stringify({checks,errors,realConfigUnchanged:true}, null, 2));
  }
  assert.deepEqual(errors, []); assert.equal(checks.length, 4);
  console.log(JSON.stringify({checks, realConfigUnchanged:true}));
}
main().catch(error => {console.error(error); process.exitCode = 1;});
