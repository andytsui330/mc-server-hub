// npm run build (app/) first. Use the already installed Playwright via MCHUB_PLAYWRIGHT.
// The real React build runs in Chromium; every route is fulfilled locally and IPC is a fixture.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {after, before, test} = require('node:test');
const {chromium} = require(process.env.MCHUB_PLAYWRIGHT || 'playwright');

const dist = path.resolve(__dirname, '../app/dist');
const origin = 'https://mc-hub-ui.test';
const mime = {'.html':'text/html; charset=utf-8', '.js':'text/javascript', '.css':'text/css', '.woff2':'font/woff2'};
let browser;

before(async () => {
  const executablePath = process.env.MCHUB_BROWSER_EXE;
  browser = await chromium.launch(executablePath ? {executablePath} : {});
});
after(async () => browser?.close());

async function open(t, data) {
  const page = await browser.newPage({viewport:{width:900, height:600}});
  t.after(() => page.close());
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, [], '頁面不得有 JavaScript 錯誤'));
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    const asset = url.pathname === '/' ? 'index.html' : url.pathname.slice(1);
    const file = path.resolve(dist, asset);
    if (!file.startsWith(dist + path.sep) || !fs.existsSync(file)) return route.fulfill({status:404});
    return route.fulfill({path:file, contentType:mime[path.extname(file)]});
  });
  await page.addInitScript(options => {
    window.fixture = {requests:[], latest:false, configPort:'24454', bindAddress:''};
    let id = 0;
    const version = {state:'available', version:'99.9.9'};
    const servers = options.voice ? [{id:'fake', name:'語音驗證服', version:'1.21.1 · Fabric', loader:'fabric', state:'stopped', port:25565}] : [];
    let settings = {custom_commands:[], links:[], join_template:'', update_check:true, preferences:{sound:false}};
    const fixtureResponses = {
      '/api/settings': (body) => {
        if (Object.keys(body).length) settings = {...settings, ...body};
        return settings;
      },
      '/api/state': () => ({servers, ...(window.fixture.latest || options.update ? {update:version.version} : {})}),
      '/api/log': () => ({seq:0, lines:[]}),
      '/api/commands': () => ({commands:[], fields:{}}),
      '/api/players': () => ({ops:[], known:[], whitelist:[], banned:[], online:null, mode:'offline'}),
      '/api/mc/versions': () => ({versions:[{id:'1.21.1'}], default_ram:options.ram ?? 4, ram_total_gb:options.total ?? 16, default_parent:'C:/fixture'}),
      '/api/mc/java': () => ({ok:true, need:21, have:21}),
      '/api/paper/catalog': () => ({versions:['1.21.1']}),
      '/api/create': () => ({error:'只記錄送出的建服資料'}),
      '/api/voice/status': () => ({
        supported:true, loader:'fabric', minecraft:'1.21.1', installed:{filename:'fixture-voice.jar', svc_version:'2.6'},
        config:{exists:true, values:{port:window.fixture.configPort, bind_address:window.fixture.bindAddress},
          effective:{port:Number(window.fixture.configPort), bind_address:'*'}, conflicts:[], notes:[]},
      }),
      '/api/updates/status': () => version,
      '/api/updates/install': () => ({state:'installed', message:'只記錄送出的更新請求'}),
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {unregisterListener:()=>{}};
    window.__TAURI_INTERNALS__ = {
      metadata:{currentWindow:{label:'main'}, currentWebview:{label:'main'}},
      transformCallback() { return ++id; },
      unregisterCallback() {},
      async invoke(cmd, args) {
        if (cmd === 'plugin:app|version') return '2.1.1';
        if (cmd === 'plugin:event|listen') return args.handler;
        if (cmd !== 'api') return null;
        window.fixture.requests.push({path:args.path, body:args.body});
        return fixtureResponses[args.path]?.(args.body) ?? {ok:true};
      },
    };
  }, data);
  await page.goto(origin, {waitUntil:'domcontentloaded'});
  await page.locator('#nav-settings').waitFor();
  return page;
}

for (const [ram, total, expected] of [[3,16,3], [20,3,2], [4,1,1]]) {
  test('建服 ' + total + ' GB 主機使用 ' + ram + ' GB 設定，顯示與送出都用 ' + expected + ' GB', async t => {
    const page = await open(t, {ram, total});
    await page.locator('#add-new').click();
    await page.locator('#w-ver option:checked').waitFor({state:'attached'});
    await page.locator('#w-name').fill('Fixture');
    await page.locator('#w-eula').check();
    const selected = await page.locator('#w-ram').inputValue();
    await page.locator('#w-go').click();
    const sent = await page.evaluate(() => window.fixture.requests.find(call => call.path === '/api/create').body.ram_gb);
    assert.equal(sent, Number(selected), '用畫面上顯示的容量建服');
    assert.equal(sent, expected);
  });
}

test('重新讀取語音狀態後保留已編輯的埠，並更新沒有編輯的位址', async t => {
  const page = await open(t, {voice:true});
  await page.locator('#h-manage').click();
  await page.getByRole('button', {name:'語音', exact:true}).click();
  await page.getByRole('button', {name:/^3\. 設定語音埠/}).click();
  await page.locator('#voice-port').fill('24455');
  await page.getByRole('button', {name:/^5\. 連線檢查與回報/}).click();
  await page.evaluate(() => window.fixture.bindAddress = '127.0.0.1');
  await page.getByRole('button', {name:'重新讀取狀態', exact:true}).click();
  await page.getByRole('button', {name:/^3\. 設定語音埠/}).click();
  await page.getByText('進階：監聽位址與對外語音位址', {exact:true}).click();
  assert.equal(await page.locator('#voice-port').inputValue(), '24455');
  assert.equal(await page.locator('#voice-bind').inputValue(), '127.0.0.1');
  await page.getByRole('button', {name:'還原成目前設定', exact:true}).click();
  assert.equal(await page.locator('#voice-port').inputValue(), '24454');
});

test('待儲存的偏好要先成功儲存，再呼叫更新安裝', async t => {
  const page = await open(t, {update:true});
  await page.locator('#update').click();
  await page.getByRole('checkbox', {name:/啟動時檢查更新/}).uncheck();
  await page.getByText('有尚未儲存的設定').waitFor();
  await page.getByRole('button', {name:'下載並更新', exact:true}).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('button', {name:'下載並更新', exact:true}).click();
  await page.getByText('只記錄送出的更新請求', {exact:true}).waitFor();
  const mutations = await page.evaluate(() => window.fixture.requests.filter(call =>
    call.path === '/api/settings' && 'update_check' in call.body || call.path === '/api/updates/install'));
  assert.deepEqual(mutations.map(call => call.path), ['/api/settings', '/api/updates/install']);
  assert.equal(mutations[0].body.update_check, false);
});

test('已經在設定頁時，頂欄新版提示仍能帶到更新頁', async t => {
  const page = await open(t, {});
  await page.locator('#nav-settings').click();
  await page.getByRole('heading', {name:'一般', exact:true}).waitFor();
  await page.evaluate(() => window.fixture.latest = true);
  await page.locator('#update').click();
  assert.equal(await page.getByRole('heading', {name:'更新', exact:true}).isVisible(), true);
});
