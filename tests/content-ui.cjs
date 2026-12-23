// 任務 7：依伺服器類型顯示「插件管理／模組管理／模組與插件」（真 WebView2＋當輪 release binary）。所有資料在本輪 TEMP；正式設定前後雜湊必須相同。
// 會連網的插件路由（Modrinth 搜尋、安裝計畫、更新查詢與更新計畫）在 IPC 網路層（http://ipc.localhost）以假回應模擬；
// 假計畫的代號以 stub- 開頭，套用也由假回應處理。本機匯入、停用／啟用、清單與只登記阻擋都走真後端（只複製或移動測試用假 JAR，不執行任何 JAR）。
// 三層保護（照 Paper 線事故後的做法）：①先用探針證明 IPC 經過網路層，接不上就中止（MCHUB_CONTENT_PROBE_ONLY=1 只跑探針）；
// ②真後端從沒發過 stub- 代號，假回應漏接時套用會被拒；③程式的 HTTP(S)_PROXY 指向關閉的本機埠，任何真下載都會失敗。全程不按開機。
const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),crypto=require('node:crypto'),assert=require('node:assert/strict');
const {spawn,execFileSync}=require('node:child_process');
const {chromium}=require(process.env.MCHUB_PLAYWRIGHT||'playwright');
const root=path.resolve(__dirname,'..'),data=fs.mkdtempSync(path.join(os.tmpdir(),'mchub-content-ui-'));
const stamp=new Date().toISOString().replace(/[-:]/g,'').replace('T','-').slice(0,15);
const evidence=path.join(root,'target/verification-2.1.0',process.env.MCHUB_EVIDENCE_NAME||`task7-content-ui-${stamp}`);fs.mkdirSync(evidence,{recursive:true});
const exe=path.join(root,'target/release/mc-server-hub.exe'),homeServers=path.join(os.homedir(),'MCServers');
const report={data,binary:exe,binary_sha256:crypto.createHash('sha256').update(fs.readFileSync(exe)).digest('hex'),checks:[],errors:[]};
const delay=ms=>new Promise(r=>setTimeout(r,ms));
// 任務 11：失敗時看 WebView2 有沒有留下當機紀錄、RTSS（RivaTuner）有沒有在跑。開發機上歷來的 WebView2 當機紀錄全在 RTSSHooks64.dll 裡（見 docs/2.1.0-驗收.md）。
function webviewCrash(){const dumps=[];for(const d of fs.readdirSync(data).filter(n=>n.startsWith('webview'))){const r=path.join(data,d,'EBWebView','Crashpad','reports');if(fs.existsSync(r))for(const f of fs.readdirSync(r))if(f.endsWith('.dmp'))dumps.push(path.join(r,f))}
 let rtss=false;try{rtss=execFileSync('tasklist',['/FI','IMAGENAME eq RTSS.exe','/NH'],{encoding:'utf8'}).includes('RTSS.exe')}catch{}return {dumps,rtss_running:rtss}}
const invoke=(p,route,body={})=>p.evaluate(({route,body})=>window.__TAURI_INTERNALS__.invoke('api',{path:route,body}),{route,body});
async function port(){const s=require('node:net').createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const n=s.address().port;await new Promise(r=>s.close(r));return n;}
function real(){return Object.fromEntries(['hub_config.json','config.json','hub_config.1x-backup.json'].map(n=>{const p=path.join(process.env.APPDATA,'MCServerHub',n);return[n,fs.existsSync(p)?crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex'):null]}))}
function javaCount(){try{return execFileSync('powershell.exe',['-NoProfile','-Command',"(Get-CimInstance Win32_Process | Where-Object { $_.Name -match '^javaw?\\.exe$' }).Count"],{encoding:'utf8'}).trim()||'0'}catch{return 'unknown'}}
const pass=t=>{report.checks.push(t);console.log('PASS',t)};
function zip(files){const parts=[],central=[];let off=0;for(const [name,text] of Object.entries(files)){const n=Buffer.from(name),d=Buffer.from(text),crc=require('node:zlib').crc32(d);
 const h=Buffer.alloc(30);h.writeUInt32LE(0x04034b50,0);h.writeUInt16LE(20,4);h.writeUInt16LE(0x0800,6);h.writeUInt32LE(crc,14);h.writeUInt32LE(d.length,18);h.writeUInt32LE(d.length,22);h.writeUInt16LE(n.length,26);parts.push(h,n,d);
 const c=Buffer.alloc(46);c.writeUInt32LE(0x02014b50,0);c.writeUInt16LE(20,4);c.writeUInt16LE(20,6);c.writeUInt16LE(0x0800,8);c.writeUInt32LE(crc,16);c.writeUInt32LE(d.length,20);c.writeUInt32LE(d.length,24);c.writeUInt16LE(n.length,28);c.writeUInt32LE(off,42);central.push(c,n);off+=30+n.length+d.length;}
 const cd=Buffer.concat(central),e=Buffer.alloc(22),k=Object.keys(files).length;e.writeUInt32LE(0x06054b50,0);e.writeUInt16LE(k,8);e.writeUInt16LE(k,10);e.writeUInt32LE(cd.length,12);e.writeUInt32LE(off,16);return Buffer.concat([...parts,cd,e]);}
const MC='1.21.11';
const paperJar=()=>zip({'META-INF/MANIFEST.MF':'Manifest-Version: 1.0\nMain-Class: io.papermc.paperclip.Main\n','META-INF/versions.list':`${'a'.repeat(64)}\t${MC}\t${MC}/paper-${MC}.jar\n`,'version.json':JSON.stringify({id:MC,java_version:21})});
const pluginJar=(name,extra='')=>zip({'plugin.yml':`name: ${name}\nversion: 1.0\nmain: test.${name}\napi-version: '1.21'\n${extra}`});
const put=(dir,rel,body)=>{const f=path.join(dir,rel);fs.mkdirSync(path.dirname(f),{recursive:true});fs.writeFileSync(f,body)};
const sha=f=>crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
let browser,page,child,exited;

// 假回應狀態（Node 端）：stubbed 記錄假回應處理過的路由，passed 記錄放行給真後端的會連網路由（必須為空）。
const S={stubbed:[],passed:[],applies:0,ipcFallback:false,searchDelay:0};
const NET=new Set(['/api/plugins/search','/api/plugins/plan','/api/plugins/updates','/api/plugins/update-plan']);
const HIT={project_id:'LuckTest1',slug:'luck-test',title:'LuckTest 權限（測試假資料）',description:'只在測試裡出現的假插件，沒有任何檔案。',downloads:1,project_type:'plugin'};
const PLAN=n=>({token:`stub-install-${n}`,target:{minecraft:MC,platform:'paper'},download_bytes:2097152,text:'將變更 1 個檔案；確認並停服後才會下載、核對與換檔。',backup:'換檔前的舊檔會保留在 .mchub-artifact-backups／；外部資料庫與資料夾外的連結不在範圍內。',
 changes:[{relative_path:'plugins/LuckTest-9.9.9.jar',operation:'replace',before_sha256:null,source:'download',size:2097152}],
 notes:{files:[{project_id:'LuckTest1',title:'LuckTest 權限（測試假資料）',version_number:'9.9.9-test',filename:'LuckTest-9.9.9.jar',size:2097152,dependency:false}],optional:[],warning:'測試假計畫：只管理本平台安裝的插件。'}});
const CORS={'Access-Control-Allow-Origin':'*','Access-Control-Allow-Headers':'*','Access-Control-Allow-Methods':'POST, OPTIONS','Access-Control-Expose-Headers':'Tauri-Response'};
const ipcMatch=u=>u.hostname==='ipc.localhost';
async function installStub(){
 await page.route(ipcMatch,async route=>{
  const req=route.request();
  if(req.method()==='OPTIONS')return route.fulfill({status:204,headers:CORS});
  let args={};try{args=JSON.parse(req.postData()||'{}')}catch{}
  const p=args.path,b=args.body||{};
  const reply=obj=>{S.stubbed.push(p);return route.fulfill({status:200,headers:{...CORS,'Content-Type':'application/json','Tauri-Response':'ok'},body:JSON.stringify(obj)})};
  if(p==='/api/__stub_probe')return reply({stub:true});
  if(p==='/api/plugins/search'){if(S.searchDelay)await delay(S.searchDelay);return reply({hits:/luck/i.test(b.query||'')?[HIT]:[]});}
  if(p==='/api/plugins/plan')return reply(PLAN(S.stubbed.length));
  if(p==='/api/plugins/updates')return reply({updates:[]});
  if(p==='/api/plugins/update-plan')return reply({error:'測試沒有可更新的插件'});
  if(p==='/api/plugins/apply'&&typeof b.token==='string'&&b.token.startsWith('stub-')){S.applies++;return reply({error:'模擬：下載中斷，沒有換任何檔案'});}
  if(NET.has(p))S.passed.push(p);
  return route.continue();
 });
}

async function main(){report.before=real();report.home_servers_before=fs.existsSync(homeServers);report.java_before=javaCount();
 // 三台假服：Paper（真後端加入，可管理）、Paper 沒啟動檔（只登記盤點）、Fabric 與原版（直接寫進本輪 TEMP 設定）
 const paperDir=path.join(data,'伺服器 們','Paper 插件 服'),invDir=path.join(data,'伺服器 們','只登記 Paper'),fabricDir=path.join(data,'伺服器 們','Fabric 服'),vanillaDir=path.join(data,'伺服器 們','原版 服');
 put(paperDir,'paper.jar',paperJar());put(paperDir,'start.bat','@echo off\r\njava -Xmx2G -jar paper.jar nogui\r\n');put(paperDir,'server.properties','server-port=25611\n');
 put(paperDir,'plugins/既有插件.jar',pluginJar('OldThing'));put(paperDir,'plugins/OldThing/config.yml','keep: true\n');
 put(invDir,'paper.jar',paperJar());put(invDir,'server.properties','server-port=25612\n');put(invDir,'plugins/Keep.jar',pluginJar('Keep'));
 put(fabricDir,'server.properties','server-port=25613\n');fs.mkdirSync(path.join(fabricDir,'mods'),{recursive:true});
 put(vanillaDir,'server.properties','server-port=25614\n');
 const src=path.join(data,'下載 的 檔案');put(src,'MyTools.jar',pluginJar('MyTools'));const srcHash=sha(path.join(src,'MyTools.jar'));
 const cfg=(id,name,dir,version,loader)=>({id,name,version,dir,bat:'start.bat',loader,accent:'#7c9cff',address:''});
 fs.writeFileSync(path.join(data,'config.json'),JSON.stringify({servers:[cfg('sfabric01','Fabric 測試服',fabricDir,'1.21.1 · Fabric','fabric'),cfg('svanil001','原版 測試服',vanillaDir,'1.21.1','')],update_check:false,preferences:{close_asked:true}}));
 const dead='http://127.0.0.1:9',env={...process.env};for(const k of Object.keys(env))if(/^no_proxy$/i.test(k))delete env[k];
 try{const cdp=await port();child=spawn(exe,[],{windowsHide:true,env:{...env,MCHUB_DATA_DIR:data,HTTPS_PROXY:dead,HTTP_PROXY:dead,ALL_PROXY:dead,https_proxy:dead,http_proxy:dead,all_proxy:dead,WEBVIEW2_USER_DATA_FOLDER:path.join(data,'webview'),WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:`--remote-debugging-port=${cdp}`},stdio:'ignore'});exited=new Promise(r=>child.once('exit',r));
  for(let i=0;i<120;i++){try{browser=await chromium.connectOverCDP(`http://127.0.0.1:${cdp}`);break}catch{if(child.exitCode!==null)throw Error('程式提早結束');await delay(150)}}assert(browser);
  page=browser.contexts()[0].pages()[0];page.setDefaultTimeout(20000);page.on('pageerror',e=>report.errors.push(e.message));
  page.on('console',m=>{if(m.text().includes('IPC custom protocol failed')){S.ipcFallback=true;report.errors.push('IPC 退回 postMessage：'+m.text());if(report.stub_probe){report.errors.push('探針之後 IPC 退回 postMessage：立刻結束程式');child?.kill()}}});
  await page.locator('.srv').first().waitFor();
  await installStub();
  // 保護①：先證明假回應接得上（IPC 經過網路層）；接不上就重新載入再試，最後仍不行就中止，不帶著失效的假回應往下跑。
  report.probe_attempts=[];for(let i=0;;i++){const r=await invoke(page,'/api/__stub_probe').catch(e=>({thrown:String(e)}));report.probe_attempts.push({r,url:page.url(),fallback:S.ipcFallback,errors:[...report.errors]});if(r&&r.stub===true&&!S.ipcFallback)break;report.errors.length=0;if(i>=3)throw Error('假回應接不上（IPC 不經過網路層），中止');await page.reload();await page.locator('.srv').first().waitFor();S.ipcFallback=false;}
  // 再用一個真的會被攔的插件路由確認：搜尋得到只有假資料才有的標題
  const probe=await invoke(page,'/api/plugins/search',{id:'svanil001',query:'luck'});assert.equal(probe.hits?.[0]?.title,HIT.title,'插件搜尋假回應沒有生效');
  assert.equal(S.passed.length,0);report.stub_probe='ok';pass('探針：IPC 經過網路層，插件搜尋假回應生效（之後才跑完整案例）');
  if(process.env.MCHUB_CONTENT_PROBE_ONLY)return;

  // 加入兩台 Paper（真後端；只讀檢查與登記，來源檔不改）
  let r=await invoke(page,'/api/add',{dir:paperDir,name:'Paper 插件服'});assert.equal(r.mode,'managed',JSON.stringify(r));const paperId=r.id;
  r=await invoke(page,'/api/add',{dir:invDir,name:'只登記 Paper'});assert.equal(r.mode,'inventory_only',JSON.stringify(r));const invId=r.id;
  const openManage=async name=>{const back=page.getByRole('button',{name:'返回主控台',exact:true});if(await back.count())await back.click();await page.locator('.srv').filter({hasText:name}).first().click();await page.locator('#h-manage').click();await page.locator('.manage-tabs').waitFor()};
  const tabs=async()=>(await page.locator('.manage-tabs button').allInnerTexts()).map(s=>s.trim());
  const content=page.locator('.manage-content');

  // 案例 1：Paper 開「插件管理」，Fabric 仍是「模組管理」，原版是「模組與插件」
  await openManage('Paper 插件服');let t=await tabs();assert(t.includes('插件管理')&&!t.includes('模組管理')&&!t.includes('模組與插件'),t.join(','));
  await page.getByRole('button',{name:'插件管理',exact:true}).click();await page.locator('#plugin-env').waitFor();
  assert.match(await page.locator('#plugin-env').innerText(),new RegExp(`Paper ${MC.replace(/\./g,'\\.')}`));
  const installed=page.locator('.plugin-list').first();await installed.getByText('OldThing',{exact:true}).waitFor();assert.match(await installed.innerText(),/來源不明 · 不自動配對或更新/);
  assert.match(await page.locator('#plugin-run').innerText(),/還沒開過/);
  await page.screenshot({path:path.join(evidence,'paper-plugins-1360.png')});
  await openManage('Fabric 測試服');t=await tabs();assert(t.includes('模組管理')&&!t.includes('插件管理'),t.join(','));
  await openManage('原版 測試服');t=await tabs();assert(t.includes('模組與插件'),t.join(','));await page.getByRole('button',{name:'模組與插件',exact:true}).click();
  assert.match(await page.locator('#content-vanilla').innerText(),/Paper.*Fabric/s);await page.screenshot({path:path.join(evidence,'vanilla-content.png')});
  // 偽裝成別的版本送插件寫入：後端照實際資料夾判定並拒絕
  r=await invoke(page,'/api/plugins/import-plan',{id:paperId,platform:'paper',minecraft:'1.20.4',source_path:path.join(src,'MyTools.jar')});assert.match(r.error||'',/實際伺服器不同/);
  r=await invoke(page,'/api/plugins/list',{id:'sfabric01'});assert(r.error,'Fabric 服不能用插件路由');
  pass('paper_opens_plugins_and_fabric_keeps_mods：Paper 顯示插件管理與環境鎖定、原版說明換類型、Fabric 保留模組管理；偽裝版本被後端拒絕');

  // 案例 2：預覽、取消、失敗、重試都保留使用者輸入；真匯入、停用、啟用
  await openManage('Paper 插件服');await page.getByRole('button',{name:'插件管理',exact:true}).click();await page.locator('#plugin-env').waitFor();
  await page.locator('#plugin-query').fill('luck');await page.getByRole('button',{name:'搜尋',exact:true}).click();
  await page.getByRole('button',{name:/^檢查安裝與相依/}).click();
  const plan=page.locator('.plugin-plan');await plan.waitFor();assert.equal(await page.evaluate(()=>document.activeElement?.id),'plugin-plan-h','預覽出現時焦點要移到標題');
  assert.match(await plan.innerText(),/LuckTest-9\.9\.9\.jar.*放入或換新.*從 Modrinth 下載並核對/s);assert.match(await plan.innerText(),/需要下載約 2\.0 MB/);
  await page.screenshot({path:path.join(evidence,'install-preview.png')});
  await page.locator('#plugin-plan-cancel').click();await plan.waitFor({state:'hidden'});await page.getByText('已取消，沒有變更任何檔案',{exact:true}).waitFor();
  assert.equal(await page.locator('#plugin-query').inputValue(),'luck','取消後保留搜尋字');
  await page.getByRole('button',{name:/^檢查安裝與相依/}).click();await plan.waitFor();
  await page.locator('#plugin-plan-apply').click();const dlg=page.getByRole('dialog');await dlg.waitFor();assert.match(await dlg.innerText(),/核對 SHA-512/);
  await dlg.getByRole('button',{name:/^確認安裝/}).click();
  const err=page.locator('#plugin-error');await err.filter({hasText:'模擬：下載中斷'}).waitFor();assert.match(await err.innerText(),/變更清單已作廢/);
  assert.equal(await page.evaluate(()=>document.activeElement?.id),'plugin-error','失敗時焦點移到錯誤訊息');
  assert.equal(await page.locator('#plugin-query').inputValue(),'luck','失敗後保留搜尋字');assert.equal(S.applies,1);
  assert(!fs.existsSync(path.join(paperDir,'plugins/LuckTest-9.9.9.jar')),'假失敗不能留下檔案');
  await page.screenshot({path:path.join(evidence,'install-failure.png')});
  await err.getByRole('button',{name:'重試',exact:true}).click();await plan.waitFor();await page.locator('#plugin-plan-cancel').click();
  // 搜尋沒有結果：給替代方案（換關鍵字、Modrinth 網站、本機匯入）
  await page.locator('#plugin-query').fill('zzz-none');await page.getByRole('button',{name:'搜尋',exact:true}).click();
  const empty=page.locator('#plugin-empty');await empty.waitFor();assert.match(await empty.innerText(),/換個關鍵字.*Modrinth 網站.*從本機匯入/s);
  // 本機匯入（真後端）：錯誤路徑保留輸入；正確路徑預覽→確認→複製進 plugins，原檔不動
  await page.locator('#plugin-source').fill(path.join(src,'不存在.jar'));await page.locator('#plugin-import-check').click();
  await err.filter({hasText:/./}).waitFor();assert.equal(await page.locator('#plugin-source').inputValue(),path.join(src,'不存在.jar'),'失敗後保留路徑');
  await page.locator('#plugin-source').fill(path.join(src,'MyTools.jar'));await page.locator('#plugin-import-check').click();await plan.waitFor();
  assert.match(await plan.innerText(),/插件身份：MyTools 1\.0/);
  await page.locator('#plugin-plan-apply').click();await dlg.getByRole('button',{name:'確認從本機匯入',exact:true}).click();
  await page.locator('.plugin-list').first().getByText('MyTools',{exact:true}).waitFor({timeout:30000});
  assert.equal(sha(path.join(paperDir,'plugins/MyTools.jar')),srcHash);assert.equal(sha(path.join(src,'MyTools.jar')),srcHash,'原檔不動');
  assert.match(await page.locator('.plugin-list').first().innerText(),/本機匯入 · 不自動更新/);
  await page.locator('#plugin-run').filter({hasText:'要重開伺服器才會載入'}).waitFor();
  await page.screenshot({path:path.join(evidence,'import-done.png')});
  // 停用（真後端）：JAR 移到停用區、資料夾留著；再啟用回來
  await page.locator('.plugin-list li').filter({hasText:'OldThing'}).getByRole('button',{name:/^停用 /}).click();await plan.waitFor();
  assert.match(await plan.innerText(),/移到停用區/);await page.locator('#plugin-plan-apply').click();await dlg.getByRole('button',{name:/^確認停用/}).click();
  await page.getByRole('heading',{name:'停用中',exact:true}).waitFor({timeout:30000});
  assert(fs.existsSync(path.join(paperDir,'.mchub-disabled-plugins/既有插件.jar')));assert.equal(fs.readFileSync(path.join(paperDir,'plugins/OldThing/config.yml'),'utf8'),'keep: true\n','停用不碰插件資料');
  await page.locator('.plugin-list li').filter({hasText:'OldThing'}).getByRole('button',{name:/^啟用 /}).click();await plan.waitFor();await page.locator('#plugin-plan-apply').click();await dlg.getByRole('button',{name:/^確認啟用/}).click();
  await page.getByRole('heading',{name:'停用中',exact:true}).waitFor({state:'hidden',timeout:30000});assert(fs.existsSync(path.join(paperDir,'plugins/既有插件.jar')));
  assert.equal(S.passed.length,0,'會連網的路由不能放行到真後端：'+S.passed.join(','));
  pass('preview_cancel_failure_and_retry_keep_user_input：預覽焦點、取消不寫檔、假失敗保留輸入並可重試、無結果給替代方案；真匯入（原檔不動）、停用保留資料、再啟用');

  // 案例 3：只登記盤點：畫面沒有可按的修改控制項，API 也全部拒絕
  await openManage('只登記 Paper');await page.getByRole('button',{name:'插件管理',exact:true}).click();await page.locator('#plugin-inventory').waitFor();
  await page.locator('.plugin-list').first().getByText('Keep',{exact:true}).waitFor();
  assert.equal(await content.locator('button:enabled, input:enabled, select:enabled').count(),0,'只登記：插件頁不能有可按的修改控制項');
  await page.screenshot({path:path.join(evidence,'inventory-plugins.png')});
  const invBefore=fs.readdirSync(path.join(invDir,'plugins'));
  for(const [route,body] of [['/api/plugins/import-plan',{source_path:path.join(src,'MyTools.jar')}],['/api/plugins/action-plan',{plugin_id:'file:Keep.jar',action:'disable'}],['/api/plugins/apply',{token:'x',confirm:true}],['/api/plugins/plan',{project_id:'LuckTest1'}],['/api/plugins/update-plan',{projects:['LuckTest1']}]]){
   r=await page.evaluate(({route,body})=>window.__TAURI_INTERNALS__.invoke('api',{path:route,body}),{route,body:{id:invId,...body}});
   if(!NET.has(route))assert.match(r.error||'',/只登記/,route);}
  // 會連網的兩條在畫面層被假回應接走；直接驗真後端：繞過攔截再送一次
  await page.unroute(ipcMatch);const seen=S.stubbed.length;
  for(const route of ['/api/plugins/plan','/api/plugins/update-plan']){r=await invoke(page,route,{id:invId,project_id:'LuckTest1',projects:['LuckTest1']});assert.match(r.error||'',/只登記/,route);}assert.equal(S.stubbed.length,seen,'這兩條要真的送到後端');
  await installStub();
  assert.deepEqual(fs.readdirSync(path.join(invDir,'plugins')),invBefore);
  pass('inventory_only_cannot_trigger_mutations：只登記的插件頁沒有可按的修改控制項，五條寫入路由後端全部拒絕，資料夾不變');

  // 案例 4：鍵盤、縮放、搜尋狀態
  await openManage('Paper 插件服');await page.getByRole('button',{name:'插件管理',exact:true}).click();await page.locator('#plugin-env').waitFor();
  S.searchDelay=800;await page.locator('#plugin-query').focus();await page.keyboard.press('Control+A');await page.keyboard.type('luck');await page.keyboard.press('Enter');
  await page.getByRole('button',{name:'搜尋',exact:true}).and(page.locator(':disabled')).waitFor();S.searchDelay=0;
  const pick=page.getByRole('button',{name:/^檢查安裝與相依/});await pick.waitFor();
  let reached=false;for(let i=0;i<8&&!reached;i++){await page.keyboard.press('Tab');reached=await pick.evaluate(e=>e===document.activeElement);}assert(reached,'用 Tab 走得到搜尋結果的按鈕');
  await page.keyboard.press('Enter');await plan.waitFor();assert.equal(await page.evaluate(()=>document.activeElement?.id),'plugin-plan-h');
  const sizes=[[1280,650],[1366,768],[1600,900],[Math.round(1366/1.25),Math.round(768/1.25)]];
  for(const [width,height] of sizes){await page.setViewportSize({width,height});await delay(300);
   assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false,`${width}x${height} 不能有水平捲動`);
   assert.equal(await content.evaluate(e=>e.scrollWidth>e.clientWidth+1),false,`${width}x${height} 管理內容不能水平溢出`);
   for(const id of ['#plugin-plan-cancel','#plugin-plan-apply']){const b=page.locator(id);await b.scrollIntoViewIfNeeded();
    assert(await b.evaluate(el=>{const r=el.getBoundingClientRect(),hit=document.elementFromPoint(r.left+r.width/2,r.top+r.height/2);return !!hit&&(hit===el||el.contains(hit))}),`${width}x${height} ${id} 被遮住`);}
   await page.screenshot({path:path.join(evidence,`plugins-${width}x${height}.png`)});}
  await page.setViewportSize({width:1360,height:900});await page.locator('#plugin-plan-cancel').click();
  assert.equal(S.passed.length,0);
  pass('keyboard_zoom_and_search_states_are_accessible：Enter 搜尋有忙碌狀態、Tab 可到結果、預覽焦點；1280×650、1366×768、1600×900、125% 都無水平溢出、按鈕不被遮');
 }catch(e){report.failure=String(e);report.webview_crash=webviewCrash();
  if(report.webview_crash.dumps.length)console.error(`WebView2 主程序在測試中當掉（${report.webview_crash.dumps.length} 份當機紀錄${report.webview_crash.rtss_running?'；RTSS 正在執行，這台電腦上歷來的同類當機都在 RTSSHooks64.dll 裡':''}），不是測試案例本身失敗，請整支重跑`);
  if(page){report.visible=await page.locator('.manage-content').innerText().catch(()=>'');await page.screenshot({path:path.join(evidence,'failure.png')}).catch(()=>{});}throw e;}
 finally{if(page&&browser){try{await page.unroute(ipcMatch).catch(()=>{});await invoke(page,'/api/desktop/quit',{discard:true}).catch(()=>{});await Promise.race([exited,delay(15000).then(()=>{throw Error('未正常退出')})]);await browser.close();}catch(e){report.cleanup=String(e);child?.kill();}}
  if(child&&child.exitCode===null)child.kill();
  report.after=real();report.home_servers_after=fs.existsSync(homeServers);report.java_after=javaCount();report.stub=S;
  fs.writeFileSync(path.join(evidence,'report.json'),JSON.stringify(report,null,2));
  assert.deepEqual(report.after,report.before,'正式設定不得變動');assert.equal(report.home_servers_after,report.home_servers_before,'不得在家目錄建立 MCServers');assert.equal(report.java_after,report.java_before,'不得留下 Java 程序');}
 assert.equal(report.errors.length,0,report.errors.join('\n'));console.log(JSON.stringify({checks:report.checks.length,evidence}));}
main().catch(e=>{console.error(e);process.exitCode=1});
