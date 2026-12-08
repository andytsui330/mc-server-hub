// Daily-use acceptance with real servers. Phases: DAILY_PHASES=java,vanilla,... ; reuse DAILY_DATA to continue.
const L = require('./real-lib.cjs');
const {assert, fs, path, spawn, data, parent, evidence, delay, log, check, treeHash, app, invoke, call, waitFor, lines, until, cmd, start, ready, stop, server, create, listeners, loopback} = L;
const byName = async name => (await invoke('/api/state')).servers.find(s => s.name === name);
const hhmm = () => new Date().toTimeString().slice(0, 5);
const VANILLA = process.env.DAILY_VANILLA || '26.3';

async function installJava(major) {
  const plan = await call('/api/java/plan', {major});
  await call('/api/java/install', {major, token: plan.token, confirm: true});
  let st; for (let i = 0; i < 1200; i++) { st = await invoke('/api/java/status'); if (!st.busy) break; await delay(500); }
  assert.equal(st.ok, true, JSON.stringify(st));
  return {version: plan.version, sha256: plan.sha256, path: st.path};
}

// Put back an older official file plus its matching install record, as if the platform had installed it back then.
async function downgrade(dir, manifest, folder, title, loader, mc) {
  const p = path.join(dir, manifest), m = JSON.parse(fs.readFileSync(p, 'utf8')); const list = Object.values(m).find(v => Array.isArray(v) && v[0]?.project_id);
  const e = list.find(x => (x.title || x.name).includes(title)); assert(e, `${title} not managed`);
  const r = await fetch(`https://api.modrinth.com/v2/project/${e.project_id}/version?loaders=${encodeURIComponent(JSON.stringify([loader]))}&game_versions=${encodeURIComponent(JSON.stringify([mc]))}`); assert(r.ok);
  const deps = v => JSON.stringify(v.dependencies.filter(d => d.dependency_type === 'required').map(d => [d.project_id, d.version_id]));
  const all = (await r.json()).sort((a, b) => b.date_published.localeCompare(a.date_published)); const now = all.find(v => v.id === e.version_id);
  const old = all.find(v => v.date_published < e.date_published && (!now || deps(v) === deps(now))); assert(old, `no older ${title} for ${mc}`);
  const f = old.files.find(x => x.primary) || old.files[0]; const b = Buffer.from(await (await fetch(f.url)).arrayBuffer());
  assert.equal(require('node:crypto').createHash('sha1').update(b).digest('hex'), f.hashes.sha1);
  fs.unlinkSync(path.join(dir, folder, e.filename)); fs.writeFileSync(path.join(dir, folder, f.filename), b);
  Object.assign(e, {version_id: old.id, version_number: old.version_number, date_published: old.date_published, filename: f.filename, sha1: f.hashes.sha1, size: f.size, dependencies: old.dependencies}); if ('url' in e) e.url = f.url; if (folder === 'mods') e.name = old.name;
  fs.writeFileSync(p, JSON.stringify(m));
  // Mods also keep a digest of the record from the last completed change.
  const mark = path.join(dir, '.mchub-mod-transaction.json'); if (folder === 'mods' && fs.existsSync(mark)) fs.writeFileSync(mark, JSON.stringify({...JSON.parse(fs.readFileSync(mark, 'utf8')), manifest_sha1: require('node:crypto').createHash('sha1').update(fs.readFileSync(p)).digest('hex')}));
  return old.version_number;
}
// Every built-in menu command (all item/mob/effect/enchant picks) must still parse on this real server version.
async function menu(id, kind) {
  await check(`${kind}: every built-in menu command is valid on this version`, async () => {
    const {commands, fields} = await call('/api/commands', {id}); const bad = []; let sent = 0;
    const sample = {player: 'Nobody_1', target: 'Nobody_2', item: 'diamond', mob: 'cow', effect: 'speed', ench: 'mending', count: 1, secs: 5, amp: 1, level: 1, x: 0, y: 100, z: 0, msg: '測試', reason: '', bool: 'true', pct: 100};
    const one = async (c, values) => {
      const {seq} = await lines(id); const r = await invoke('/api/run', {id, cmd: c.id, values, confirm: 'strong'}); if (r.error) { bad.push(`${c.id}: ${r.error}`); return; } sent++;
      if (c.special) { await until(id, seq, /難度沒切回去|暫時切到和平/); await delay(3500); await cmd(id, 'difficulty', /difficulty is Normal/i); return; }
      const mark = `END${sent}`; await call('/api/cmd', {id, cmd: `say ${mark}`}); await until(id, seq, new RegExp(`\] ${mark}$|\]: .*${mark}`));
      const t = (await lines(id, seq)).text.filter(l => !l.startsWith('>')); if (t.some(l => /<--\[HERE\]|Unknown or incomplete|Incorrect argument|Can't find element|Unknown (item|effect|entity|enchant)/i.test(l))) bad.push(`${r.sent} => ${t[0]}`);
    };
    for (const c of commands) {
      if (['diff_peaceful', 'kill_hostile'].includes(c.id)) continue;
      const pick = c.fields.find(f => fields[f].picks); const base = Object.fromEntries(c.fields.map(f => [f, sample[f]]));
      if (pick) for (const p of fields[pick].picks) await one(c, {...base, [pick]: p[0], ...(pick === 'ench' ? {level: p[2]} : {})}); else await one(c, base);
    }
    await cmd(id, 'difficulty normal', /difficulty/i); await one(commands.find(c => c.id === 'kill_hostile'), {});
    const p = await call('/api/players', {id}); if (!Array.isArray(p.online)) bad.push(`players.online: ${p.online_note}`);
    assert.deepEqual(bad, []); return {sent};
  });
}
async function voice(id, kind, port, next) {
  const apply = async (action, body = {}) => { const p = await call('/api/voice/plan', {id, action, ...body}); await call('/api/voice/apply', {id, action, token: p.token, confirm: true}); const s = await waitFor(id, 'voice apply', x => x.maintenance?.busy === false, 180000); assert.equal(s.maintenance.ok, true, s.maintenance.text); return p; };
  const up = async want => {
    await start(id); await ready(id); let v; for (let i = 0; i < 40; i++) { v = await call('/api/voice/status', {id}); if (v.service.state === 'started') break; await delay(500); }
    assert.equal(v.service.state, 'started', JSON.stringify(v.service)); assert.equal(v.config.effective.port, want);
    const l = listeners((await call('/api/info', {id})).pid).filter(x => x.startsWith('UDP')); if (l.length !== 1 || l[0] !== `UDP 127.0.0.1:${want}`) await stop(id); assert.deepEqual(l, [`UDP 127.0.0.1:${want}`]);
    const r = await call('/api/voice/probe', {id}); const s = await call('/api/voice/status', {id}); return {svc: v.installed.svc_version, listen: l, entry: r.entry, layers: s.layers};
  };
  await check(`${kind}: Simple Voice Chat install, real service, local probe`, async () => {
    assert.equal((await call('/api/voice/status', {id})).supported, true); assert((await invoke('/api/voice/plan', {id, action: 'configure', values: {port: next}})).error, 'config before first boot');
    const p = await apply('install');
    // SVC ignores a loopback server-ip and binds every interface, so pin it before the first boot.
    const cfg = path.join((await call('/api/info', {id})).dir, kind.startsWith('paper') ? 'plugins' : 'config', 'voicechat', 'voicechat-server.properties'); fs.mkdirSync(path.dirname(cfg), {recursive: true}); fs.writeFileSync(cfg, 'bind_address=127.0.0.1\n');
    const r = await up(port); assert.match(JSON.stringify(r.entry), /"(ok|success|reachable|responded|passed|pass|state":"ok)"?/i); r.warning = p.port_warning; await stop(id); return r;
  });
  await check(`${kind}: voice port change takes effect after restart`, async () => {
    assert((await invoke('/api/voice/plan', {id, action: 'configure', values: {port: 70000}})).error);
    await apply('configure', {values: {port: next}}); const r = await up(next); await stop(id); return r;
  });
}
async function mods(id, dir, loader, mc, title, dep) {
  const t = {id, minecraft: mc, loader}; const mdir = path.join(dir, 'mods');
  const apply = async (route, body) => { const p = await call(route, {...t, ...body}); await call('/api/mods/apply', {id, token: p.token, confirm: true}); const s = await waitFor(id, 'mod apply', x => x.maintenance?.busy === false, 180000); assert.equal(s.maintenance.ok, true, s.maintenance.text); return p; };
  await check(`${loader}: install ${title}${dep ? ' with required dependency' : ''}, server loads it`, async () => {
    const hits = (await call('/api/mods/search', {...t, query: title})).hits, h = hits.find(x => x.title === title); assert(h, JSON.stringify(hits.map(x => x.title)));
    const n = (await call('/api/mods/list', {id})).managed.length; await apply('/api/mods/plan', {project_id: h.project_id}); const list = await call('/api/mods/list', {id}); assert.equal(list.managed.length - n, dep ? 2 : 1, JSON.stringify(list.managed.map(m => m.title)));
    fs.writeFileSync(path.join(mdir, 'notes.txt'), 'mine'); await start(id); await ready(id); await loopback(id); const refused = await invoke('/api/mods/plan', {...t, project_id: h.project_id}); if (!refused.error) assert((await invoke('/api/mods/apply', {id, token: refused.token, confirm: true})).error, 'apply while running'); await stop(id);
    assert.match((await lines(id)).text.join('\n') + fs.readFileSync(path.join(dir, 'logs', 'latest.log'), 'utf8'), new RegExp(title.replace(/\W/g, ''), 'i'));
    return list.managed.map(m => `${m.title} ${m.version_number} ${m.sha1}`);
  });
  await check(`${loader}: no false update, tampered file is protected, real old -> new update`, async () => {
    assert.deepEqual((await call('/api/mods/updates', t)).updates, []); const old = await downgrade(dir, '.mchub-mods.json', 'mods', title, loader, mc);
    const up = (await call('/api/mods/updates', t)).updates; assert.equal(up.length, 1, JSON.stringify(up));
    const row = (await call('/api/mods/list', {id})).managed.find(m => m.project_id === up[0].project_id), jar = path.join(mdir, row.filename), good = fs.readFileSync(jar);
    fs.appendFileSync(jar, 'x'); assert.equal((await call('/api/mods/list', {id})).managed.find(m => m.project_id === row.project_id).modified, true); const bad = treeHash(mdir);
    const r = await invoke('/api/mods/update-plan', {...t, projects: [row.project_id]}); if (!r.error) { await invoke('/api/mods/apply', {id, token: r.token, confirm: true}); assert.equal((await waitFor(id, 'x', x => x.maintenance?.busy === false)).maintenance.ok, false); } assert.deepEqual(treeHash(mdir), bad);
    fs.writeFileSync(jar, good); await apply('/api/mods/update-plan', {projects: [row.project_id]}); assert.equal(fs.readFileSync(path.join(mdir, 'notes.txt'), 'utf8'), 'mine');
    const now = (await call('/api/mods/list', {id})).managed.find(m => m.project_id === row.project_id); assert(!now.missing && !now.modified); if (now.filename !== row.filename) assert(!fs.existsSync(jar), 'old jar must not stay next to the new one');
    await start(id); await ready(id); await stop(id); return {from: old, to: now.version_number, refused: r.error};
  });
}
async function modded(loader, mc, withMods) {
  const name = `${loader}-${mc}`; let id = (await byName(name))?.id;
  if (!id) await check(`${loader} ${mc}: installer, first boot, stop, reopen`, async () => {
    const r = await create(name, loader, mc); assert(!r.error, JSON.stringify(r)); id = r.id; await waitFor(id, 'running', x => { if (x.state === 'stopped' && x.problem) throw Error(x.problem); return x.state === 'running'; }, 400000); await ready(id);
    const i = await call('/api/info', {id}); await loopback(id); await cmd(id, 'say 模組服測試', /模組服測試/);
    await stop(id); await start(id); await ready(id); await loopback(id); await stop(id); return {java: i.java, version: (await server(id)).version};
  });
  if (!id) return; const dir = (await call('/api/info', {id})).dir;
  if (withMods) await mods(id, dir, loader, mc, 'Waystones', true);
  await L.dumpLog(id, name);
}

const phases = {
  // Only an older Java is installed: creating must fail clearly and leave nothing, then work after the in-app Java install.
  async java() {
    await check('java: 26.3 without Java 25 is refused clearly, nothing left', async () => {
      const r = await create('need-java', 'vanilla', VANILLA);
      assert.match(r.error, /需要 Java 25/); assert(r.help_url);
      assert.deepEqual(fs.readdirSync(parent), []); assert.equal((await invoke('/api/state')).servers.length, 0);
      return r.error;
    });
    await check('java: platform installs Temurin 25 into its own folder', async () => {
      const j = await installJava(25); assert(path.resolve(j.path).toLowerCase().startsWith(path.resolve(data).toLowerCase())); return j;
    });
  },

  async vanilla() {
    const name = '原版 測試服'; let s = await byName(name), id = s?.id, dir;
    if (!id) {
      await check('vanilla: create (Chinese name with space) and first boot', async () => {
        const r = await create(name, 'vanilla', VANILLA); assert(!r.error, JSON.stringify(r)); id = r.id;
        await waitFor(id, 'running', x => x.state === 'running', 300000); await ready(id);
      });
    } else await start(id);
    dir = (await call('/api/info', {id})).dir;
    await check('vanilla: loopback only, java child, memory and uptime shown', async () => {
      const i = await call('/api/info', {id}); const l = listeners(i.pid);
      assert(l.length && l.every(x => x.includes('127.0.0.1:')), JSON.stringify(l));
      const x = await waitFor(id, 'memory', x => x.mem_mb > 100 && x.uptime_s > 0 && x.online === 0, 30000);
      assert.equal(x.max, 20); return {java: i.java, ram: i.ram_gb, listeners: l, mem: x.mem_mb};
    });
    await check('vanilla: console command, Chinese text, bad input', async () => {
      await cmd(id, 'say 你好，測試 123', /你好，測試 123/);
      await cmd(id, '/time set day', /Set the time|to time marker/i);
      assert((await invoke('/api/cmd', {id, cmd: '  '})).error); assert((await invoke('/api/cmd', {id, cmd: 'say a\nstop'})).error);
      await cmd(id, 'notacommand', /Unknown or incomplete command/);
      assert.equal((await server(id)).state, 'running');
    });
    await menu(id, `vanilla ${VANILLA}`);
    const act = (action, name, extra = {}) => invoke('/api/players/action', {id, action, name, confirm: true, ...extra});
    const inList = async (key, n) => (await call('/api/players', {id}))[key].some(p => p.name.toLowerCase() === n.toLowerCase());
    const eventually = async (f, want, what) => { for (let i = 0; i < 20; i++) { if (await f() === want) return; await delay(300); } throw Error(what); };
    await check('vanilla: players while running (op/whitelist/ban and undo)', async () => {
      for (const [on, off, key] of [['op', 'deop', 'ops'], ['whitelist-add', 'whitelist-remove', 'whitelist'], ['ban', 'pardon', 'banned']]) {
        assert(!(await act(on, 'Test_Player')).error); await eventually(() => inList(key, 'Test_Player'), true, `${on} not in file`);
        assert(!(await act(off, 'Test_Player')).error); await eventually(() => inList(key, 'Test_Player'), false, `${off} still in file`);
      }
      assert((await act('op', '@a')).error);
      for (let i = 0; i < 40; i++) assert(!(await act('whitelist-add', `Friend_${i}`)).error);
      await eventually(async () => (await call('/api/players', {id})).whitelist.length, 40, 'bulk whitelist');
    });
    await check('vanilla: start/backup/restore/RAM refused while running', async () => {
      for (const [p, b] of [['/api/start', {}], ['/api/backup', {}], ['/api/restore', {name: 'x', confirm: true}], ['/api/server-settings', {ram_gb: 3}], ['/api/remove', {}]]) assert((await invoke(p, {id, ...b})).error, p);
    });
    await check('vanilla: change settings while running, stays after stop', async () => {
      const cur = await call('/api/properties', {id});
      const r = await call('/api/properties', {id, expected_revision: cur.revision, values: {motd: '歡迎光臨 = 測試 #1', difficulty: 'hard', 'max-players': '33'}});
      assert.equal(r.restart_required, true);
      assert((await invoke('/api/properties', {id, expected_revision: cur.revision, values: {difficulty: 'easy'}})).error, 'stale revision must be refused');
    });
    await check('vanilla: normal stop saves the world, process is gone', async () => {
      const {pid} = await call('/api/info', {id}); const {seq} = await lines(id);
      await stop(id); const t = (await lines(id, seq)).text.join('\n');
      assert.match(t, /Saving (worlds|chunks)|All dimensions are saved/); assert.match(t, /結束代碼 0/);
      let alive = true; try { process.kill(pid, 0); } catch { alive = false; } assert.equal(alive, false);
      const p = await call('/api/properties', {id}); assert.equal(p.values.motd, '歡迎光臨 = 測試 #1'); assert.equal(p.values['max-players'], '33');
    });
    await check('vanilla: offline player edits', async () => {
      assert((await act('op', 'NeverSeen')).error); assert((await act('kick', 'Friend_1')).error);
      assert(!(await act('op', 'Friend_1')).error); assert.equal(await inList('ops', 'Friend_1'), true);
      assert(!(await act('whitelist-remove', 'Friend_2')).error); assert.equal(await inList('whitelist', 'Friend_2'), false);
    });
    await check('vanilla: settings/RAM/address/icon/preferences survive app reopen', async () => {
      await call('/api/server-settings', {id, ram_gb: 3, icon: 'pig', color: '#57c1ff'});
      await call('/api/address', {id, address: 'play.example.test'});
      await call('/api/settings', {preferences: {theme: 'light', font_size: 16, default_ram: 3}, join_template: '版本 <版本> 位址 <連線網址>'});
      await L.quitApp(); await L.launch();
      const x = await server(id), i = await call('/api/info', {id}), st = await call('/api/settings');
      assert.deepEqual([x.icon, x.color, x.address, i.ram_gb, st.preferences.theme, st.preferences.font_size, st.preferences.default_ram], ['pig', '#57c1ff', 'play.example.test', 3, 'light', 16, 3]);
      assert.match(i.join_text, /play\.example\.test/);
      await call('/api/settings', {preferences: {theme: 'dark', font_size: 14, default_ram: 2}});
    });
    await check('vanilla: reboot applies settings, RAM and offline op', async () => {
      await start(id); await ready(id);
      assert.equal((await server(id)).xmx_mb, 3072);
      await waitFor(id, 'max 33', x => x.max === 33, 20000);
      await cmd(id, 'difficulty', /difficulty is Hard/i);
      await cmd(id, 'deop Friend_1', /no longer a server operator/i);
      await cmd(id, 'whitelist list', /39 whitelisted/);
    });
    // Real world content: marker block + command storage.
    const block = 'minecraft:';
    const put = async b => { await cmd(id, `setblock 8 150 8 ${block}${b}`, /Changed the block|Could not set/); await cmd(id, `data modify storage test:v v set value "${b}"`, /Modified storage/); };
    const has = async b => { await cmd(id, 'forceload add 8 8', /force loaded|force-loaded|No chunks/i); await delay(1500); const m = await cmd(id, `execute if block 8 150 8 ${block}${b}`, /Test (passed|failed)/); const d = await cmd(id, 'data get storage test:v v', /has the following contents: "?([a-z_]+)/); return m[1] === 'passed' && d[1] === b; };
    const worldDir = () => path.join(dir, 'world');
    const skipLock = r => /session\.lock$/.test(r);
    let backupName;
    await check('backup: real world backup A, then change to B', async () => {
      await cmd(id, 'forceload add 8 8', /force loaded|force-loaded/i); await delay(1500); await put('diamond_block'); assert.equal(await has('diamond_block'), true);
      await stop(id);
      await call('/api/backup', {id}); const b = await waitFor(id, 'backup done', x => !x.backup_busy && x.backup?.ok != null, 120000); assert.equal(b.backup.ok, true, b.backup.text);
      const list = await call('/api/backups', {id}); assert.equal(list.backups.length, 1); backupName = list.backups[0].name;
      assert.deepEqual(treeHash(path.join(dir, 'backups', backupName, 'world'), skipLock), treeHash(worldDir(), skipLock));
      await start(id); await ready(id); await cmd(id, 'forceload add 8 8', /force loaded|No chunks/i); await delay(1500); await put('gold_block'); assert.equal(await has('gold_block'), true); await stop(id);
      return {coverage: list.coverage, files: list.backups[0].files, MB: (list.backups[0].bytes / 1048576).toFixed(1)};
    });
    await check('restore: world returns to A, snapshot keeps B exactly', async () => {
      const b = treeHash(worldDir(), skipLock);
      assert((await invoke('/api/restore', {id, name: backupName})).error, 'needs confirm'); assert((await invoke('/api/restore', {id, name: '../world', confirm: true, })).error || (await waitFor(id, 'bad name', x => !x.backup_busy, 20000)).backup.ok === false);
      await call('/api/restore', {id, name: backupName, confirm: true});
      const r = await waitFor(id, 'restore', x => !x.backup_busy && x.backup?.ok != null, 120000); assert.equal(r.backup.ok, true, r.backup.text);
      assert.deepEqual(treeHash(worldDir(), skipLock), treeHash(path.join(dir, 'backups', backupName, 'world'), skipLock));
      const snaps = fs.readdirSync(path.join(dir, 'backups', '_snapshots')); assert.equal(snaps.length, 1);
      assert.deepEqual(treeHash(path.join(dir, 'backups', '_snapshots', snaps[0], 'world'), skipLock), b);
      await start(id); await ready(id); assert.equal(await has('diamond_block'), true); assert.equal((await server(id)).xmx_mb, 3072);
    });
    await check('backup: schedule while running is skipped with a visible reason', async () => {
      await call('/api/settings', {preferences: {backup_schedule: true, backup_time: '00:00'}});
      const x = await waitFor(id, 'schedule note', x => /跳過/.test(x.backup_schedule_note || ''), 20000); return x.backup_schedule_note;
    });
    await check('automation: scheduled restart countdown can be cancelled', async () => {
      const {seq} = await lines(id);
      await call('/api/automation', {id, policy: {schedule_enabled: true, schedule_time: hhmm(), countdown: 40}});
      await waitFor(id, 'countdown', x => x.restart_pending && /倒數/.test(x.automation_note), 20000);
      await until(id, seq, /平台將在約 \d+ 秒後存檔重開/);
      await call('/api/automation/cancel', {id}); await delay(45000);
      const x = await server(id); assert.equal(x.state, 'running'); assert.equal(x.restart_pending, false); assert(x.uptime_s > 45);
      return x.automation_note;
    });
    await check('automation: crash restarts up to the limit, then stops; manual start resets', async () => {
      await call('/api/automation', {id, policy: {crash_enabled: true, crash_limit: 1, crash_delay: 5}});
      const kill = async () => process.kill((await call('/api/info', {id})).pid);
      await kill(); await waitFor(id, 'pending', x => x.restart_pending, 15000);
      await waitFor(id, 'auto restarted', x => x.state === 'running' && x.restart_attempts === 1, 120000); await ready(id);
      await kill(); const x = await waitFor(id, 'limit', x => x.state === 'stopped' && /上限/.test(x.automation_note), 15000);
      await delay(9000); assert.equal((await server(id)).state, 'stopped');
      await start(id); assert.equal((await server(id)).restart_attempts, 0);
      await kill(); await waitFor(id, 'pending 2', x => x.restart_pending, 15000); await call('/api/automation/cancel', {id}); await delay(9000);
      assert.equal((await server(id)).state, 'stopped', 'cancelled crash restart must not start');
      await call('/api/automation', {id, policy: {}});
      return {note: x.automation_note, problem: x.problem};
    });
    await check('world survives crashes (still boots, marker intact)', async () => { await start(id); await ready(id); assert.equal(await has('diamond_block'), true); await stop(id); });
    await check('backup: custom folder, retention 2, auto backup after stop', async () => {
      const bdir = path.join(data, '備份 區'); fs.mkdirSync(bdir, {recursive: true});
      await call('/api/settings', {preferences: {backup_dir: bdir, backup_keep: 2, backup_schedule: false}});
      for (let i = 0; i < 3; i++) { await call('/api/backup', {id}); const b = await waitFor(id, 'b', x => !x.backup_busy && x.backup?.ok != null, 120000); assert.equal(b.backup.ok, true, b.backup.text); await delay(1100); }
      assert.equal((await call('/api/backups', {id})).backups.length, 2);
      assert(fs.existsSync(path.join(dir, 'backups', backupName)), 'old folder untouched');
      const before = (await call('/api/backups', {id})).backups[0].name;
      await call('/api/server-settings', {id, auto_backup: true}); await start(id); await ready(id); await stop(id);
      await waitFor(id, 'auto backup', x => !x.backup_busy && x.backup?.ok === true, 120000);
      const l = (await call('/api/backups', {id})).backups; assert.equal(l.length, 2); assert.notEqual(l[0].name, before);
      await call('/api/server-settings', {id, auto_backup: false}); await call('/api/settings', {preferences: {backup_dir: '', backup_keep: 10}});
    });
    await check('rapid repeated clicks: start x3, stop x3', async () => {
      const r = await Promise.all([1, 2, 3].map(() => invoke('/api/start', {id}))); assert.equal(r.filter(x => x.ok).length, 1, JSON.stringify(r));
      await waitFor(id, 'running', x => x.state === 'running'); await ready(id);
      await Promise.all([1, 2, 3].map(() => invoke('/api/stop', {id}))); await waitFor(id, 'stopped', x => x.state === 'stopped', 120000);
      assert.equal((await server(id)).problem, null);
    });
    await L.dumpLog(id, 'vanilla');
  },
  async paper() {
    const name = 'paper-test'; let id = (await byName(name))?.id, mc;
    if (!id) await check('paper: catalog, create newest stable, first boot', async () => {
      mc = (await call('/api/paper/catalog')).versions[0]; mc = mc.id ?? mc.version ?? mc;
      const c = await call('/api/paper/catalog', {minecraft: mc}); assert.equal(c.java.state, 'ready', JSON.stringify(c.java));
      assert.match((await create(name, 'paper', mc, {paper_token: 'bad', java_path: c.java.path, java_confirmed: true})).error, /失效/);
      const r = await create(name, 'paper', mc, {paper_token: c.token, java_path: c.java.path, java_confirmed: true}); assert(!r.error, JSON.stringify(r)); id = r.id;
      const s = await waitFor(id, 'running', x => x.state === 'running', 600000); assert.equal(s.loader, 'Paper'); assert.equal(s.problem, null);
      return {mc, build: c.release.build, sha256: c.release.sha256, java: c.java.have};
    }); else await start(id);
    if (!id) return;
    const dir = (await call('/api/info', {id})).dir; mc = (await call('/api/plugins/list', {id})).target.minecraft;
    await check('paper: loopback only, console', async () => {
      await ready(id); const l = listeners((await call('/api/info', {id})).pid); assert(l.every(x => x.includes('127.0.0.1:')), JSON.stringify(l));
      await cmd(id, 'version', /This server is running Paper|Checking version/i); });
    await menu(id, 'paper');
    await check('paper: stop and reopen', async () => { await stop(id); await start(id); await ready(id); await stop(id);
    });
    const apply = async (route, body) => { const p = await call(route, {id, ...body}); await call('/api/plugins/apply', {id, token: p.token, confirm: true}); const s = await waitFor(id, 'plugin apply', x => x.maintenance?.busy === false && x.state === 'stopped', 180000); assert.equal(s.maintenance.ok, true, s.maintenance.text); assert((await invoke('/api/plugins/apply', {id, token: p.token, confirm: true})).error, 'token reuse'); return p; };
    const loadOf = async re => (await call('/api/plugins/list', {id})).load.plugins.filter(p => re.test(p.identity || p.filename)).map(p => p.load);
    let via;
    await check('paper: install plugin with required dependency, both load', async () => {
      const hits = (await call('/api/plugins/search', {id, query: 'ViaBackwards'})).hits; const vb = hits.find(h => h.title === 'ViaBackwards'); assert(vb, JSON.stringify(hits.map(h => h.title)));
      const p = await apply('/api/plugins/plan', {project_id: vb.project_id}); const list = await call('/api/plugins/list', {id});
      assert.equal(list.managed.length, 2, JSON.stringify(list.managed.map(m => m.title))); via = list.managed.find(m => m.title === 'ViaVersion'); assert.equal(via.dependency, true);
      await start(id); await ready(id); assert.deepEqual(await loadOf(/^Via(Version|Backwards)$/), ['loaded', 'loaded']);
      assert((await call('/api/plugins/list', {id})).checkpoints.length >= 1, 'checkpoint before first boot');
      const p2 = await call('/api/plugins/action-plan', {id, plugin_id: vb.project_id, action: 'disable'}); assert((await invoke('/api/plugins/apply', {id, token: p2.token, confirm: true})).error, 'apply while running must be refused'); await stop(id);
      return list.managed.map(m => `${m.title} ${m.version_number} ${m.sha1}`);
    });
    await check('paper: disable/enable keeps plugin data, dependency is protected', async () => {
      const vb = (await call('/api/plugins/list', {id})).managed.find(m => m.title === 'ViaBackwards');
      assert.match((await invoke('/api/plugins/action-plan', {id, plugin_id: via.id, action: 'disable'})).error, /必要相依/);
      const cfg = treeHash(path.join(dir, 'plugins', 'ViaVersion')); assert(Object.keys(cfg).length);
      await apply('/api/plugins/action-plan', {plugin_id: vb.id, action: 'disable'}); await start(id); await ready(id); assert.deepEqual(await loadOf(/^ViaBackwards$/), []); assert.deepEqual(await loadOf(/^ViaVersion$/), ['loaded']); await stop(id);
      await apply('/api/plugins/action-plan', {plugin_id: vb.id, action: 'enable'}); await start(id); await ready(id); assert.deepEqual(await loadOf(/^ViaBackwards$/), ['loaded']); await stop(id);
      assert.deepEqual(Object.keys(treeHash(path.join(dir, 'plugins', 'ViaVersion'))).sort(), Object.keys(cfg).sort());
    });
    await check('paper: no false update, then real old -> new update', async () => {
      assert.deepEqual((await call('/api/plugins/updates', {id})).updates, []);
      fs.writeFileSync(path.join(dir, 'plugins', 'ViaVersion', 'my-note.txt'), 'keep');
      const old = await downgrade(dir, '.mchub-plugins.json', 'plugins', 'ViaBackwards', 'paper', mc);
      const up = (await call('/api/plugins/updates', {id})).updates; assert.equal(up.length, 1, JSON.stringify(up)); assert(!up[0].error, up[0].error);
      await apply('/api/plugins/update-plan', {projects: [up[0].project_id]}); await start(id); await ready(id);
      assert.deepEqual(await loadOf(/^Via(Version|Backwards)$/), ['loaded', 'loaded']); await stop(id);
      assert.equal(fs.readFileSync(path.join(dir, 'plugins', 'ViaVersion', 'my-note.txt'), 'utf8'), 'keep'); assert.deepEqual((await call('/api/plugins/updates', {id})).updates, []);
      return {from: old, to: up[0].version_number};
    });
    await L.dumpLog(id, 'paper');
  },

  // Newest Minecraft with stable Simple Voice Chat builds for both Paper and Fabric clients.
  async paperVoice() {
    const name = 'paper-voice', mc = '1.21.11'; let id = (await byName(name))?.id;
    if (!id) await check('paper 1.21.11: create and first boot', async () => {
      const c = await call('/api/paper/catalog', {minecraft: mc}); assert.equal(c.java.state, 'ready', JSON.stringify(c.java));
      const r = await create(name, 'paper', mc, {paper_token: c.token, java_path: c.java.path, java_confirmed: true}); assert(!r.error, JSON.stringify(r)); id = r.id;
      await waitFor(id, 'running', x => x.state === 'running', 600000); await ready(id); const l = listeners((await call('/api/info', {id})).pid); assert(l.length && l.every(x => x.includes('127.0.0.1:')), JSON.stringify(l)); await stop(id); return {build: c.release.build, java: c.java.have};
    });
    if (id) { await voice(id, 'paper 1.21.11', 24454, 24460); await L.dumpLog(id, name); }
  },

  async fabric() {
    const name = 'fabric-test', mc = '1.21.1'; let id = (await byName(name))?.id;
    if (!id) await check('fabric: create and first boot', async () => { const r = await create(name, 'fabric', mc); assert(!r.error, JSON.stringify(r)); id = r.id; await waitFor(id, 'running', x => x.state === 'running', 300000); await ready(id); });
    if (!id) return; if ((await server(id)).state === 'stopped') await start(id); await check('fabric: loopback only', async () => { const l = listeners((await call('/api/info', {id})).pid); assert(l.length && l.every(x => x.includes('127.0.0.1:')), JSON.stringify(l)); return l; }); await menu(id, 'fabric 1.21.1'); await stop(id);
    const dir = (await call('/api/info', {id})).dir;
    await voice(id, 'fabric', 24454, 24461);
    await mods(id, dir, 'fabric', mc, 'Lithium', false);
    await L.dumpLog(id, 'fabric');
  },
  async forge() { await modded('forge', process.env.DAILY_FORGE || '1.20.1', true); },
  async neoforge() { await modded('neoforge', '1.21.1', true); },
  async forgeNew() { await modded('forge', VANILLA, false); },
  async neoforgeNew() { await modded('neoforge', VANILLA, false); },
  // Adopt stopped copies of the real test servers, then run one outside the platform.
  async adopt() {
    const all = (await invoke('/api/state')).servers; let port = 25610;
    const copyOf = (from, name) => { const to = path.join(data, 'adopt', `${name}-${Date.now()}`); fs.cpSync(from, to, {recursive: true, filter: s => !/^(backups|start\.bat.*|\.mchub.*|.*\.bak)$/.test(path.relative(from, s))});
      const p = path.join(to, 'server.properties'); fs.writeFileSync(p, fs.readFileSync(p, 'utf8').replace(/^server-port=.*$/m, `server-port=${++port}`)); assert.match(fs.readFileSync(p, 'utf8'), /^server-ip=127\.0\.0\.1\r?$/m); return to; };
    const boot = async id => { await start(id); await ready(id); const i = await call('/api/info', {id}); await loopback(id); await stop(id); return i.java; };
    const van = all.find(s => s.name === '原版 測試服'); assert(van, 'run vanilla first'); const dir = copyOf(van.dir, '接管 原版'); let id;
    await check('adopt: inspect is read-only and reports version, missing launcher', async () => {
      const before = treeHash(dir), v = await call('/api/adopt/inspect', {dir}); assert.deepEqual(treeHash(dir), before);
      assert.equal(v.minecraft, VANILLA); assert.equal(v.mode, 'inventory_only'); assert.equal(v.launch.can_create, true); assert.equal(v.java_min, 25); return {entry: v.entry, reason: v.reason};
    });
    await check('adopt: platform adds only a launcher, boots twice, duplicate refused', async () => {
      const before = treeHash(dir); const r = await call('/api/add', {dir, name: '接管測試', create_launch: true}); id = r.id || (await byName('接管測試')).id;
      const after = treeHash(dir); delete after['start.bat']; assert.deepEqual(after, before); assert((await invoke('/api/add', {dir})).error); await boot(id); return {java: await boot(id)};
    });
    if (id) {
      await check('external: server started elsewhere is recognised and protected, then released', async () => {
        const java = (await call('/api/info', {id})).java; const child = spawn(java, ['-Xmx1G', '-jar', 'server.jar', 'nogui'], {cwd: dir, windowsHide: true, stdio: ['pipe', 'ignore', 'ignore']}); const gone = new Promise(r => child.once('exit', r));
        try {
          await waitFor(id, 'external', x => x.state === 'external', 90000); const props = await call('/api/properties', {id});
          const refused = {}; for (const [p, b] of [['/api/start', {}], ['/api/stop', {}], ['/api/backup', {}], ['/api/cmd', {cmd: 'say x'}], ['/api/players/action', {action: 'op', name: 'Friend_1', confirm: true}], ['/api/properties', {expected_revision: props.revision, values: {difficulty: 'easy'}}], ['/api/server-settings', {ram_gb: 3}]]) { refused[p] = (await invoke(p, {id, ...b})).error; assert(refused[p], p); }
          assert.equal(child.exitCode, null, 'external process must not be touched'); const v = await call('/api/adopt/inspect', {dir}); assert(v.in_use); refused.inspect = v.reason;
          return refused;
        } finally { child.stdin.write('stop\n'); await Promise.race([gone, delay(60000).then(() => { throw Error('external server did not stop'); })]); }
      });
      await check('external: usable again after it stops; remove keeps every file', async () => {
        await waitFor(id, 'stopped', x => x.state === 'stopped', 20000); await boot(id); const before = treeHash(dir); await call('/api/remove', {id}); assert.equal(await byName('接管測試'), undefined); assert.deepEqual(treeHash(dir), before);
      });
    }
    for (const s of all.filter(x => /^(paper-test|fabric-test|forge-|neoforge-)/.test(x.name))) await check(`adopt: ${s.name}${/forge/.test(s.name) ? ' with the installer run.bat' : ''}`, async () => {
      const d = copyOf(s.dir, s.name), v = await call('/api/adopt/inspect', {dir: d}); assert(v.minecraft, JSON.stringify(v)); assert(v.mode === 'managed' || v.launch.can_create, v.reason);
      const r = await call('/api/add', {dir: d, name: `a-${s.name}`, create_launch: v.mode !== 'managed'}); const nid = r.id || (await byName(`a-${s.name}`)).id;
      try { return {label: (await server(nid)).version, script: v.launch.script, java: await boot(nid)}; } finally { await L.dumpLog(nid, `adopt-${s.name}`); if ((await server(nid)).state === 'stopped') await call('/api/remove', {id: nid}); }
    });
  },
  // A scheduled restart that is not cancelled: broadcast, clean save, automatic backup, new process.
  async restart() {
    const s = await byName('paper-test'); assert(s, 'run paper first'); const id = s.id;
    await check('automation: scheduled restart completes with save, auto backup and a new process', async () => {
      await call('/api/server-settings', {id, auto_backup: true}); await start(id); await ready(id); const {pid} = await call('/api/info', {id}), {seq} = await lines(id), old = (await call('/api/backups', {id})).backups.length;
      await call('/api/automation', {id, policy: {schedule_enabled: true, schedule_time: hhmm(), countdown: 10}}); await waitFor(id, 'countdown', x => x.restart_pending, 20000);
      let now; for (let i = 0; i < 200; i++) { now = (await call('/api/info', {id})).pid; if (now && now !== pid && (await server(id)).state === 'running') break; await delay(500); }
      assert(now && now !== pid, 'no new process'); await loopback(id); const text = (await lines(id, seq)).text.join('|'); assert.match(text, /秒後存檔重開/); assert.match(text, /結束代碼 0/); assert((await call('/api/backups', {id})).backups.length > old);
      await delay(15000); assert.equal((await call('/api/info', {id})).pid, now, 'must restart only once'); await call('/api/automation', {id, policy: {}}); await stop(id); await call('/api/server-settings', {id, auto_backup: false});
    });
  },
  // With an older managed Java also installed, 26.x modded copies must still pick Java 25.
  async adoptJava() { await check('java: platform installs Temurin 17 next to 25', () => installJava(17)); await phases.adopt(); },

  // "Follow newest" must still hold after visiting another page, also when the server is quiet.
  async follow() {
    const s = await byName('原版 測試服'); assert(s, 'run vanilla first'); const id = s.id, p = app.page; await start(id); await ready(id);
    await check('ui: console is at the newest line after coming back from other pages', async () => {
      const open = () => p.locator('.srv').filter({hasText: s.name}).first().click(); await open(); for (let i = 0; i < 200; i++) await invoke('/api/cmd', {id, cmd: `say follow ${i}`});
      await p.locator('#logs').getByText(/follow 199$/).last().waitFor(); await delay(2500); const gap = () => p.evaluate(() => { const e = document.querySelector('#logs .log'); return Math.round(e.scrollHeight - e.scrollTop - e.clientHeight); });
      const gaps = {stay: await gap()}; for (const [n, go] of [['overview', '#nav-ov'], ['settings', '#nav-settings'], ['management', '#h-manage']]) { await p.locator(go).click(); await delay(200); if (n === 'management') await p.getByRole('button', {name: '返回主控台', exact: true}).click(); else await open(); await delay(300); gaps[n] = await gap(); }
      assert(Object.values(gaps).every(g => g <= 2), JSON.stringify(gaps)); return gaps;
    });
    await stop(id);
  },

  async ui() {
    const s = await byName('原版 測試服'); assert(s, 'run vanilla first'); const id = s.id, p = app.page, shots = path.join(evidence, 'shots'); fs.mkdirSync(shots, {recursive: true});
    const closeX = () => p.evaluate(() => window.__TAURI_INTERNALS__.invoke('close_window')); const visible = async () => (await invoke('/api/desktop/status')).visible;
    const open = () => p.locator('.srv').filter({hasText: s.name}).first().click(); const btn = (name, root = p) => root.getByRole('button', {name, exact: true}); const tab = n => btn(n, p.locator('.manage-tabs')).click();
    const wake = async () => { const c = spawn(L.exe, [], {windowsHide: true, stdio: 'ignore', env: {...process.env, MCHUB_DATA_DIR: data}}); assert.equal(await new Promise(r => c.once('exit', r)), 0); for (let i = 0; i < 30 && !await visible(); i++) await delay(150); assert.equal(await visible(), true); };
    const theme = async t => { await p.locator('#nav-settings').click(); await btn('外觀').click(); if (await p.getByLabel('主題').inputValue() !== t) { await p.getByLabel('主題').selectOption(t); await btn('儲存設定').click(); } await p.waitForFunction(t => document.documentElement.dataset.theme === t, t); };
    await check('ui: backup by real click shows verified result', async () => { await open(); const names = async () => (await call('/api/backups', {id})).backups.map(b => b.name), old = await names(); await p.locator('#h-backup').click(); let now; for (let i = 0; i < 120; i++) { const x = await server(id); now = await names(); if (!x.backup_busy && now.some(b => !old.includes(b))) break; await delay(300); } assert(now.some(b => !old.includes(b)), 'no new backup'); await p.locator('.msg.good').waitFor(); return p.locator('.msg.good').innerText(); });
    await check('ui: unsaved game settings are protected on tab, server, window close; then saved', async () => {
      await p.locator('#h-manage').click(); await tab('遊戲設定'); const f = p.locator('.manage-field').filter({has: p.locator('code', {hasText: /^motd$/})}).locator('input'); await f.fill('草稿保護 測試');
      const ask = p.getByRole('dialog'); for (const go of [() => tab('玩家與權限'), () => p.locator('#nav-ov').click(), () => btn('返回主控台').click()]) { await go(); await ask.waitFor(); await btn('取消', ask).click(); assert.equal(await f.inputValue(), '草稿保護 測試'); }
      await call('/api/settings', {preferences: {close_action: 'quit', close_asked: true}}); await closeX(); await ask.waitFor(); await btn('取消', ask).click(); assert.equal(await f.inputValue(), '草稿保護 測試');
      await btn('儲存遊戲設定').click(); await p.getByText('尚無待儲存修改').waitFor(); assert.equal((await call('/api/properties', {id})).values.motd, '草稿保護 測試'); await btn('返回主控台').click();
    });
    await check('ui: start by preflight page, console input, 2500+ lines stay usable', async () => {
      await p.locator('#h-power').click(); await btn('確認並開機').click(); await waitFor(id, 'running', x => x.state === 'running'); await ready(id); await open();
      await p.locator('#cmd').fill('say 畫面輸入'); await p.locator('#cmd').press('Enter'); await p.locator('#logs').getByText('畫面輸入').last().waitFor();
      for (let i = 0; i < 1500; i++) await invoke('/api/cmd', {id, cmd: `say line ${i}`}); await p.locator('#logs').getByText(/line 1499$/).last().waitFor({timeout: 30000});
      const rows = await p.locator('#logs .log > div').count(); assert(rows <= 2500, String(rows)); const t = Date.now(); await p.locator('#nav-ov').click(); await p.locator('#view-ov').waitFor(); await open(); await p.locator('#cmd').waitFor(); const ms = Date.now() - t; assert(ms < 3000, `${ms}ms`); return {rows, ms};
    });
    await check('ui: window close while running (quit is blocked, tray keeps server alive)', async () => {
      await call('/api/settings', {preferences: {close_action: 'quit', close_asked: true}}); await closeX(); await p.getByText(/還有伺服器在執行/).waitFor(); assert.equal(app.child.exitCode, null); assert.equal(await visible(), true);
      const {pid} = await call('/api/info', {id}); await call('/api/settings', {preferences: {close_action: 'tray'}}); await closeX(); for (let i = 0; i < 20 && await visible(); i++) await delay(100); assert.equal(await visible(), false); await delay(4000);
      assert.equal((await server(id)).state, 'running'); assert.equal((await call('/api/info', {id})).pid, pid); await cmd(id, 'say 縮匣中', /縮匣中/); await wake();
    });
    const sweep = async label => {
      const bad = []; const views = {console: open, overview: () => p.locator('#nav-ov').click(), settings: () => p.locator('#nav-settings').click()};
      for (const t of ['light', 'dark']) { await p.setViewportSize({width: 1360, height: 900}); await theme(t); await btn('一般').click();
        for (const [width, height] of [[1920, 1080], [1366, 768], [1280, 650], [900, 600]]) { await p.setViewportSize({width, height});
          const look = async n => { await delay(150); const r = await p.evaluate(() => ({x: document.documentElement.scrollWidth - innerWidth, out: [...document.querySelectorAll('main button, main input, main select')].filter(e => { const b = e.getBoundingClientRect(); return b.width && (b.right > innerWidth + 1 || b.left < -1); }).map(e => e.id || e.textContent.slice(0, 20))})); if (r.x > 0 || r.out.length) bad.push({label, t, width, n, ...r}); await p.screenshot({path: path.join(shots, `${label}-${t}-${width}-${n}.png`)}); };
          for (const [n, go] of Object.entries(views)) { await go(); await look(n); }
          await open(); await p.locator('#h-manage').click(); const tabs = await p.locator('.manage-tabs button').allInnerTexts(); for (const [i, n] of tabs.entries()) { await tab(n); await p.getByText(/^正在讀取/).waitFor({state: 'detached'}).catch(() => bad.push(`${n} stuck loading`)); await look(`tab${i}`); } await btn('返回主控台').click(); } }
      await p.setViewportSize({width: 1360, height: 900}); assert.deepEqual(bad, []);
    };
    await check('ui: running server, 2 themes x 4 sizes x all pages, nothing cut off', () => sweep('running'));
    await check('ui: stop by real click with confirmation', async () => { await open(); await p.locator('#h-power').click(); const d = p.getByRole('dialog'); await btn('取消', d).click(); assert.equal((await server(id)).state, 'running'); await p.locator('#h-power').click(); await btn('關機', d).click(); await waitFor(id, 'stopped', x => x.state === 'stopped', 120000); });
    await check('ui: 40 servers in the list stay reachable', async () => {
      const ids = []; try {
        for (let i = 0; i < 40; i++) { const d = path.join(data, 'many', `s${i}`); fs.mkdirSync(d, {recursive: true}); fs.writeFileSync(path.join(d, 'start.bat'), '@echo off\r\njava -Xmx1G -jar server.jar nogui\r\n'); fs.writeFileSync(path.join(d, 'server.properties'), `server-ip=127.0.0.1\nserver-port=${26000 + i}\n`); const name = `大量清單 很長的伺服器名稱測試 ${i}`; await call('/api/add', {dir: d, name}); ids.push((await byName(name)).id); }
        await p.setViewportSize({width: 900, height: 600}); await p.locator('.srv[title*="測試 39（"]').click(); await p.locator('#h-name').getByText('測試 39').waitFor(); await p.locator('#nav-settings').click(); await p.getByRole('heading', {name: '設定', exact: true}).waitFor(); await p.screenshot({path: path.join(shots, 'many-900.png')});
        assert.equal(await p.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
      } finally { for (const x of ids) await invoke('/api/remove', {id: x}); await p.setViewportSize({width: 1360, height: 900}); }
    });
    await call('/api/settings', {preferences: {theme: 'dark', close_action: 'quit'}});
  },
};

L.run(async () => {
  for (const p of (process.env.DAILY_PHASES || Object.keys(phases).join(',')).split(',')) { log('=== phase', p); await phases[p](); }
}, Number(process.env.DAILY_MINUTES || 40));
