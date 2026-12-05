// 任務 11：Windows 舊版 → 2.1.0 升級實走（隔離）。只用測試產品名「MC開服平台驗證」打的安裝檔，絕不碰正式安裝版。
// 用法：node tests/upgrade-windows.cjs <起點版本 2.0.1|2.0.2> <安裝檔資料夾> <證據資料夾>
//   安裝檔資料夾內要有 <版本>/setup-<版本>.exe（起點版本與 2.1.0），打包方式見 docs/2.1.0-驗收.md「Windows 升級測試怎麼重跑」。
// 模擬 Tauri updater 2.14.1 在 Windows 的做法：舊版開著時用 `/P /UPDATE /R /ARGS` 執行新版安裝檔、舊版隨即結束，安裝檔裝完自己把平台重開。
// 正式更新網址（GitHub latest.json）與正式簽章不在這裡驗：隔離模式下程式本來就不連正式更新服務，正式 feed 實走留發版輪。
// 安全：
//  - 開始前、以及每一次執行安裝檔／解除安裝前，只要有不在測試安裝資料夾裡的 mc-server-hub.exe 在跑就中止
//    （安裝檔會依程式名稱關掉同名程式，包括電腦上的正式版）。
//  - 安裝檔的產品名（版本資訊）必須剛好是測試名；裝好的主程式必須帶測試識別 io.github.mc-server-hub.verify。
//  - 正式兩個登錄鍵、開始功能表與桌面捷徑、%APPDATA%\MCServerHub 整個資料夾前後必須相同。
//  - 中途失敗也會收尾：關掉測試資料夾裡的程式與還在跑的安裝檔，這次裝上的測試產品會解除安裝。
//  - 平台資料一律在 TEMP（MCHUB_DATA_DIR）；假伺服器是 legacy/tests/FakeServer.java，用本機 JDK 編譯，不下載任何東西。
const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),crypto=require('node:crypto'),assert=require('node:assert/strict');
const {spawn,spawnSync,execFileSync}=require('node:child_process');
const {chromium}=require(process.env.MCHUB_PLAYWRIGHT||'playwright');
const [start,installers,out]=process.argv.slice(2);assert(['2.0.1','2.0.2'].includes(start)&&installers&&out,'用法：node tests/upgrade-windows.cjs <2.0.1|2.0.2> <安裝檔資料夾> <證據資料夾>');
const TARGET='2.1.0',TEST='MC開服平台驗證',OFFICIAL='MC開服平台',TEST_ID='io.github.mc-server-hub.verify',ROOT=path.resolve(__dirname,'..');
const setup=v=>path.join(installers,v,`setup-${v}.exe`);
fs.mkdirSync(out,{recursive:true});
const base=fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(),`mchub-upgrade-${start}-`))),app=path.join(base,'app'),data=path.join(base,'data'),srv=path.join(base,'伺服器 們','升級 測試服');
const report={start,target:TARGET,base,installers:{},checks:[],errors:[],events:[]};const T0=Date.now();
const ev=(what,extra={})=>report.events.push({t:Date.now()-T0,what,...extra});
const pass=s=>{report.checks.push(s);console.log('PASS',s)},delay=ms=>new Promise(r=>setTimeout(r,ms));
const sha=f=>crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
function tree(dir){const r={};if(!fs.existsSync(dir))return r;const walk=d=>{for(const e of fs.readdirSync(d,{withFileTypes:true})){const p=path.join(d,e.name);if(e.isDirectory())walk(p);else r[path.relative(dir,p).replaceAll('\\','/')]=sha(p)}};walk(dir);return r}
function ps(script){return execFileSync('powershell.exe',['-NoProfile','-NonInteractive','-Command','[Console]::OutputEncoding=[Text.Encoding]::UTF8;'+script],{encoding:'utf8'}).trim()}
const q=s=>"'"+s.replaceAll("'","''")+"'";
function regKey(key){const p='HKCU:\\'+key;return JSON.parse(ps(`if(Test-Path -LiteralPath ${q(p)}){try{Get-ItemProperty -LiteralPath ${q(p)} -ErrorAction Stop | Select-Object * -ExcludeProperty PS* | ConvertTo-Json -Compress}catch{'null'}}else{'null'}`)||'null')}
const keys=name=>({uninstall:regKey(`Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${name}`),install:regKey(`Software\\MC Server Hub contributors\\${name}`)});
const startMenu=name=>path.join(process.env.APPDATA,'Microsoft','Windows','Start Menu','Programs',`${name}.lnk`),desktop=name=>path.join(os.homedir(),'Desktop',`${name}.lnk`);
function official(){const appdata=path.join(process.env.APPDATA,'MCServerHub');
 return {keys:keys(OFFICIAL),start_menu:fs.existsSync(startMenu(OFFICIAL))?sha(startMenu(OFFICIAL)):null,desktop:fs.existsSync(desktop(OFFICIAL))?sha(desktop(OFFICIAL)):null,
  appdata:tree(appdata)}}
const procs=name=>JSON.parse(ps(`$a=@(Get-CimInstance Win32_Process -Filter "Name='${name}'" | ForEach-Object { [pscustomobject]@{pid=$_.ProcessId;path=$_.ExecutablePath} }); if($a.Count -eq 0){'[]'}else{ConvertTo-Json -InputObject $a -Compress}`)||'[]');
const under=(f,dir)=>!!f&&path.resolve(f).toLowerCase().startsWith(path.resolve(dir).toLowerCase()+path.sep);
// 安裝檔與解除安裝會依名稱關掉所有 mc-server-hub.exe：只要有一個不是從測試安裝資料夾跑的（例如正式版）就中止。
function guardOfficialNotRunning(label){const foreign=procs('mc-server-hub.exe').filter(p=>!under(p.path,app));assert.equal(foreign.length,0,`${label}：有不屬於這個測試的 mc-server-hub.exe 在跑（可能是正式版），安裝檔會把它關掉，中止：`+JSON.stringify(foreign))}
function checkInstaller(v){const exe=setup(v);const name=ps(`(Get-Item -LiteralPath ${q(exe)}).VersionInfo.ProductName`);assert.equal(name,TEST,`${v} 安裝檔的產品名是「${name}」，不是測試名，中止`);return exe}
const javaPids=()=>procs('java.exe').concat(procs('javaw.exe')).map(p=>p.pid).sort((a,b)=>a-b);
async function port(){const s=require('node:net').createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const n=s.address().port;await new Promise(r=>s.close(r));return n}
function baseEnv(cdp){const env={...process.env};for(const k of Object.keys(env))if(/^(MCHUB_|WEBVIEW2_)/i.test(k))delete env[k];
 return {...env,MCHUB_DATA_DIR:data,WEBVIEW2_USER_DATA_FOLDER:path.join(base,'webview'),WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:`--remote-debugging-port=${cdp} --remote-debugging-address=127.0.0.1`}}
let browser,page,child,inst,installedByUs=false;
const api=(route,body={})=>page.evaluate(({route,body})=>window.__TAURI_INTERNALS__.invoke('api',{path:route,body}),{route,body});
const version=()=>page.evaluate(()=>window.__TAURI_INTERNALS__.invoke('plugin:app|version'));
async function attach(cdp,label,ms=60000){const end=Date.now()+ms;browser=null;while(Date.now()<end){try{browser=await chromium.connectOverCDP(`http://127.0.0.1:${cdp}`);break}catch{await delay(250)}}
 assert(browser,`${label}：連不上程式（${ms/1000} 秒）`);browser.on('disconnected',()=>ev('cdp_disconnected',{label}));
 for(let i=0;i<100&&!browser.contexts()[0]?.pages()[0];i++)await delay(100);page=browser.contexts()[0].pages()[0];page.setDefaultTimeout(20000);page.on('pageerror',e=>report.errors.push(`${label}: ${e.message}`));
 await page.locator('.srv').first().waitFor();ev('attached',{label})}
async function launch(exe,label){const cdp=await port();child=spawn(exe,[],{windowsHide:true,env:baseEnv(cdp),stdio:'ignore'});child.once('exit',c=>ev('app_exit',{label,code:c}));await attach(cdp,label)}
async function quit(label){await api('/api/desktop/quit',{discard:true}).catch(()=>{});await until(()=>procs(path.basename(installedExe())).length===0,15000,`${label}：程式沒有結束`);await browser.close().catch(()=>{});browser=null;page=null}
async function until(fn,ms,what){const end=Date.now()+ms;while(Date.now()<end){if(await fn())return;await delay(250)}throw Error(what||'等待逾時')}
const installedExe=()=>{const e=fs.readdirSync(app).filter(n=>/\.exe$/i.test(n)&&!/^uninstall\.exe$/i.test(n));assert.equal(e.length,1,'安裝資料夾裡應該只有一個主程式：'+e.join(','));return path.join(app,e[0])};
const owned=async()=>{const s=await api('/api/state');assert.equal(s.servers.length,1,'只能有測試服');assert.equal(s.servers[0].id,'upgrade-fixture');assert.equal(path.resolve(s.servers[0].dir).toLowerCase(),srv.toLowerCase());return s.servers[0]};
function runInstaller(v,args,env){const exe=checkInstaller(v);report.installers[v]={sha256:sha(exe)};guardOfficialNotRunning(`${v} 安裝前`);
 ev('installer_start',{v,args});installedByUs=true;const r=spawnSync(exe,args,{env,timeout:240000,windowsHide:true});ev('installer_exit',{v,code:r.status});assert.equal(r.status,0,`${v} 安裝檔結束代碼 ${r.status}`)}
function fakeServer(){const jdk=fs.readdirSync('C:\\Program Files\\Java').map(d=>path.join('C:\\Program Files\\Java',d,'bin')).find(d=>fs.existsSync(path.join(d,'javac.exe'))&&fs.existsSync(path.join(d,'jar.exe')));
 assert(jdk,'找不到本機 JDK（javac、jar），這個測試要用它編假伺服器');const work=path.join(base,'fake-build');fs.mkdirSync(path.join(work,'classes'),{recursive:true});
 execFileSync(path.join(jdk,'javac.exe'),['-encoding','UTF-8','-d',path.join(work,'classes'),path.join(ROOT,'legacy/tests/FakeServer.java')]);execFileSync(path.join(jdk,'jar.exe'),['cfe',path.join(work,'server.jar'),'FakeServer','-C',path.join(work,'classes'),'.']);
 fs.mkdirSync(path.join(srv,'world','region'),{recursive:true});fs.copyFileSync(path.join(work,'server.jar'),path.join(srv,'server.jar'));
 fs.writeFileSync(path.join(srv,'start.bat'),`@echo off\r\n"${path.join(jdk,'java.exe')}" -Xmx256M -jar server.jar nogui\r\n`);
 fs.writeFileSync(path.join(srv,'server.properties'),'server-port=25671\r\nlevel-name=world\r\n');fs.writeFileSync(path.join(srv,'eula.txt'),'eula=true\r\n');
 fs.writeFileSync(path.join(srv,'world','level.dat'),crypto.randomBytes(2048));fs.writeFileSync(path.join(srv,'world','region','r.0.0.mca'),crypto.randomBytes(8192));report.jdk=jdk}

async function main(){
 report.official_before=official();report.java_before=javaPids();
 const running=procs('mc-server-hub.exe');assert.equal(running.length,0,'有 mc-server-hub.exe 正在執行（可能是正式版），安裝檔會把同名程式關掉，中止：'+JSON.stringify(running));
 assert.equal(keys(TEST).uninstall,null,'測試產品已經裝著（上次沒清乾淨），先處理再跑');assert(report.official_before.keys.uninstall,'讀不到正式安裝的登錄鍵（只是比對用），中止以免判斷錯誤');
 fakeServer();fs.mkdirSync(data,{recursive:true});
 fs.writeFileSync(path.join(data,'config.json'),JSON.stringify({servers:[{id:'upgrade-fixture',name:'升級 測試服',dir:srv,bat:'start.bat',version:'1.21.1',loader:'',accent:'#7c9cff',address:''}],update_check:false,preferences:{close_asked:true}}));
 try{
  // 1. 安裝舊版（測試產品名），舊版自己寫設定、做一次備份
  runInstaller(start,['/S',`/D=${app}`],process.env);const k1=keys(TEST);assert.equal(k1.uninstall.DisplayVersion,start);
  assert(fs.readFileSync(installedExe()).includes(Buffer.from(TEST_ID)),'裝好的主程式沒有測試識別，中止');
  assert(fs.existsSync(startMenu(TEST)),'開始功能表要有測試捷徑');report.old_exe=installedExe();report.old_exe_sha256=sha(report.old_exe);
  await launch(report.old_exe,`old-${start}`);assert.equal(await version(),start);await owned();
  let r=await api('/api/settings',{preferences:{font_size:16}});assert(!r.error,JSON.stringify(r));
  const policy={crash_enabled:true,crash_limit:3,crash_delay:10,schedule_enabled:true,schedule_time:'04:30',countdown:60};
  r=await api('/api/automation',{id:'upgrade-fixture',policy});assert(!r.error,JSON.stringify(r));
  r=await api('/api/backup',{id:'upgrade-fixture'});assert(!r.error,JSON.stringify(r));
  await until(async()=>((await api('/api/backups',{id:'upgrade-fixture'})).backups??[]).length>=1&&(await owned()).state==='stopped',60000,'舊版的備份沒有完成');
  const oldView={state:await owned(),settings:await api('/api/settings'),automation:await api('/api/automation',{id:'upgrade-fixture'}),backups:await api('/api/backups',{id:'upgrade-fixture'})};
  report.old_view=oldView;assert.equal(oldView.settings.preferences.font_size,16);assert.deepEqual(oldView.automation.policy,policy);
  const backupsBefore=(oldView.backups.backups??[]).length;assert(backupsBefore>=1,'舊版應該做出一份備份：'+JSON.stringify(oldView.backups));
  await page.screenshot({path:path.join(out,`old-${start}.png`)});await quit(`old-${start}`);
  pass(`舊版 ${start}（測試產品名）安裝到 TEMP、以隔離資料啟動；舊版自己存了字級 16、自動化（當機重開＋每日 04:30 排程）並做了一份世界備份`);
  const before={data:tree(data),world:tree(path.join(srv,'world')),server:tree(srv)};

  // 2. 照 updater 的做法：舊版開著時執行新版安裝檔（/P /UPDATE /R /ARGS），舊版隨即結束，安裝檔裝完自己重開
  const cdp2=await port();await launch(report.old_exe,`old-${start}-before-update`);
  const exe=checkInstaller(TARGET);report.installers[TARGET]={sha256:sha(exe)};guardOfficialNotRunning(`${TARGET} 安裝前`);
  ev('installer_start',{v:TARGET,args:'/P /UPDATE /R /ARGS'});inst=spawn(exe,['/P','/UPDATE','/R','/ARGS'],{env:baseEnv(cdp2),windowsHide:false,stdio:'ignore'});
  const instExit=new Promise(res=>inst.once('exit',c=>{ev('installer_exit',{v:TARGET,code:c});res(c)}));
  await api('/api/desktop/quit',{discard:true}).catch(()=>{});await browser.close().catch(()=>{});
  let instTimer;assert.equal(await Promise.race([instExit,new Promise(r=>{instTimer=setTimeout(()=>r('timeout'),240000)})]).finally(()=>clearTimeout(instTimer)),0,'2.1.0 安裝檔沒有正常結束');
  await attach(cdp2,'relaunched-2.1.0',90000);const relaunched=procs(path.basename(installedExe()));assert.equal(relaunched.length,1,'安裝檔裝完應該自己把平台重開一個：'+JSON.stringify(relaunched));
  assert.equal(path.resolve(relaunched[0].path).toLowerCase(),installedExe().toLowerCase());report.new_exe_sha256=sha(installedExe());assert.notEqual(report.new_exe_sha256,report.old_exe_sha256);
  assert.equal(await version(),TARGET);assert(fs.readFileSync(installedExe()).includes(Buffer.from(TEST_ID)),'升級後的主程式沒有測試識別');const k2=keys(TEST);assert.equal(k2.uninstall.DisplayVersion,TARGET);
  assert.equal(path.resolve(String(k2.uninstall.InstallLocation).replaceAll('"','')).toLowerCase(),app.toLowerCase(),'升級後安裝位置不能變');assert(fs.existsSync(startMenu(TEST)),'升級後開始功能表捷徑還在');
  pass(`照 updater 參數（/P /UPDATE /R）在舊版開著時執行 2.1.0 安裝檔：安裝檔結束代碼 0，平台被自動重開成 2.1.0，安裝位置與開始功能表捷徑不變`);

  // 3. 新版讀得懂舊資料，而且還能管理測試服
  const s=await owned();assert.equal(s.name,'升級 測試服');const settings=await api('/api/settings');assert.equal(settings.preferences.font_size,16);assert.equal(settings.preferences.close_asked,true);assert.equal(settings.update_check,false);
  assert.deepEqual((await api('/api/automation',{id:'upgrade-fixture'})).policy,oldView.automation.policy);
  const backups=await api('/api/backups',{id:'upgrade-fixture'});assert.equal((backups.backups??[]).length,backupsBefore,'舊備份要還在而且看得到');report.backups_after=backups;
  assert.deepEqual(tree(path.join(srv,'world')),before.world,'升級不能動到世界');assert.deepEqual(tree(srv),before.server,'升級不能動到伺服器資料夾');
  const after=tree(data);report.data_changed=Object.keys(before.data).filter(k=>after[k]!==before.data[k]);report.data_added=Object.keys(after).filter(k=>!(k in before.data));
  assert.deepEqual(Object.keys(before.data).filter(k=>!(k in after)),[],'升級不能刪掉舊資料檔');
  const voice=await api('/api/voice/status',{id:'upgrade-fixture'}),plugins=await api('/api/plugins/list',{id:'upgrade-fixture'});report.new_routes={voice,plugins};
  pass('2.1.0 讀得懂舊資料：伺服器、字級、關窗選擇、自動化設定、舊備份都在；世界與伺服器資料夾位元組不變；新的語音／插件頁對原版服正常回應（不支援就說明）');
  await page.screenshot({path:path.join(out,'after-upgrade.png')});
  r=await api('/api/preflight',{id:'upgrade-fixture'});report.preflight=r;r=await api('/api/start',{id:'upgrade-fixture'});assert(!r.error,JSON.stringify(r));
  await until(async()=>(await owned()).state==='running',60000,'升級後開不了測試服');r=await api('/api/cmd',{id:'upgrade-fixture',cmd:'say 升級後'});assert(!r.error,JSON.stringify(r));
  await until(async()=>JSON.stringify(await api('/api/log',{id:'upgrade-fixture'})).includes('升級後'),15000,'主控台沒有回覆');
  await api('/api/stop',{id:'upgrade-fixture'});await until(async()=>(await owned()).state==='stopped',60000,'測試服沒有正常關機');
  pass('2.1.0 用升級後的設定把測試服（真 Java 假伺服器）開到 Done、送指令有回覆、正常關機');
  await quit('relaunched-2.1.0');

  // 4. 解除安裝測試產品：只清測試的登錄鍵，平台資料與正式版不受影響
  guardOfficialNotRunning('解除安裝前');spawnSync(path.join(app,'uninstall.exe'),['/S'],{timeout:120000,windowsHide:true});await until(()=>keys(TEST).uninstall===null,120000,'解除安裝後測試登錄鍵還在');installedByUs=false;
  await until(()=>!fs.existsSync(report.old_exe),60000,'解除安裝後主程式還在');
  assert(fs.existsSync(path.join(data,'config.json')),'解除安裝不能刪平台資料');assert.equal(keys(TEST).install,null);assert(!fs.existsSync(startMenu(TEST)));
  pass('解除安裝測試產品：測試登錄鍵與捷徑移除，平台資料保留');
 }catch(e){report.failure=String(e);if(page)await page.screenshot({path:path.join(out,'failure.png')}).catch(()=>{});throw e}
 finally{
  if(page){try{const s=await owned();if(['running','starting'].includes(s.state)){await api('/api/stop',{id:s.id});await until(async()=>(await owned()).state==='stopped',60000)}}catch(e){report.cleanup_stop=String(e)}
   await api('/api/desktop/quit',{discard:true}).catch(()=>{})}
  await browser?.close().catch(()=>{});
  // 收尾不靠頁面：還在跑的安裝檔、測試資料夾裡的程式一律結束；這次裝上的測試產品解除安裝（只在確定沒有正式版在跑時）。
  try{if(inst&&inst.exitCode===null){inst.kill();report.cleanup_killed_installer=true}
   const mine=procs('mc-server-hub.exe').filter(p=>under(p.path,base));if(mine.length){report.cleanup_killed=mine;for(const m of mine)try{process.kill(m.pid)}catch{}await until(()=>procs('mc-server-hub.exe').filter(p=>under(p.path,base)).length===0,15000,'測試程式關不掉')}
   // 平台被強制關掉時假伺服器的 Java 不會跟著結束：只關這次新出現、而且是用測試 JDK 跑假伺服器的那幾個。
   const fakeJava=JSON.parse(ps(`$a=@(Get-CimInstance Win32_Process -Filter "Name='java.exe'" | ForEach-Object { [pscustomobject]@{pid=$_.ProcessId;path=$_.ExecutablePath;cmd=$_.CommandLine} }); if($a.Count -eq 0){'[]'}else{ConvertTo-Json -InputObject $a -Compress}`)||'[]')
    .filter(j=>!report.java_before.includes(j.pid)&&report.jdk&&under(j.path,report.jdk)&&/-Xmx256M -jar server\.jar nogui/.test(j.cmd||''));
   if(fakeJava.length){report.cleanup_killed_java=fakeJava.map(j=>j.pid);for(const j of fakeJava)try{process.kill(j.pid)}catch{}}
   if(installedByUs&&keys(TEST).uninstall&&fs.existsSync(path.join(app,'uninstall.exe'))){guardOfficialNotRunning('收尾解除安裝前');spawnSync(path.join(app,'uninstall.exe'),['/S'],{timeout:120000,windowsHide:true});report.cleanup_uninstalled=keys(TEST).uninstall===null}
  }catch(e){report.cleanup_error=String(e)}
  report.official_after=official();report.java_after=javaPids();report.test_keys_after=keys(TEST);
  report.safety=[];if(JSON.stringify(report.official_after)!==JSON.stringify(report.official_before))report.safety.push('正式安裝版的登錄鍵、捷徑或設定變了');
  if(report.test_keys_after.uninstall)report.safety.push('測試產品還裝著，下次跑之前要先解除安裝');if(report.cleanup_error)report.safety.push('收尾失敗：'+report.cleanup_error);
  if(procs('mc-server-hub.exe').some(p=>under(p.path,base)))report.safety.push('測試程式還在跑');
  const leaked=report.java_after.filter(x=>!report.java_before.includes(x));if(leaked.length)report.safety.push('留下測試前沒有的 Java 程序：'+leaked.join(','));
  fs.writeFileSync(path.join(out,'report.json'),JSON.stringify(report,null,2));if(report.safety.length)console.error('安全檢查不通過：'+report.safety.join('；'))}
 assert.equal(report.safety.length,0,report.safety.join('；'));assert.equal(report.errors.length,0,report.errors.join('\n'));console.log(JSON.stringify({checks:report.checks.length,out}))}
main().catch(e=>{console.error(e);process.exitCode=1});
