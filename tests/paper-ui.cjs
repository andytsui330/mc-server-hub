// 任務 2：Paper 建服精靈（真 WebView2＋當輪 release binary）。所有資料在本輪 TEMP；正式設定前後雜湊必須相同。
// 任務 3：加入現有 Paper 服的唯讀預覽與只登記盤點（真後端、TEMP 假資料夾；不按開機、不執行任何 JAR，只比對來源檔前後雜湊）。
// Paper 相關路由（版本查詢、建服、建服工作狀態）在 IPC 網路層（http://ipc.localhost）以假回應模擬：不下載、不執行任何真的 Paper JAR。
// 三層保護：①假版本用不存在的 build 99999，畫面沒顯示它就在送出建立前中止；②真後端從沒發過版本代號，漏送的建立也會被拒；
// ③程式的 HTTP(S)_PROXY 指向關閉的本機埠，任何真下載都會失敗。另用真後端驗「偽造版本代號被拒」。真 Paper 首啟留任務 11 實機。
const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),crypto=require('node:crypto'),assert=require('node:assert/strict');
const {spawn,execFileSync}=require('node:child_process');
const {chromium}=require(process.env.MCHUB_PLAYWRIGHT||'playwright');
const root=path.resolve(__dirname,'..'),data=fs.mkdtempSync(path.join(os.tmpdir(),'mchub-paper-ui-')),parent=path.join(data,'伺服器 存放');
const stamp=new Date().toISOString().replace(/[-:]/g,'').replace('T','-').slice(0,15);
const evidence=path.join(root,'target/verification-2.1.0',process.env.MCHUB_EVIDENCE_NAME||`task2-paper-ui-${stamp}`);fs.mkdirSync(evidence,{recursive:true});
const exe=path.join(root,'target/release/mc-server-hub.exe'),homeServers=path.join(os.homedir(),'MCServers');
const report={data,binary:exe,binary_sha256:crypto.createHash('sha256').update(fs.readFileSync(exe)).digest('hex'),checks:[],errors:[]};
const delay=ms=>new Promise(r=>setTimeout(r,ms));
// 任務 11：失敗時看 WebView2 有沒有留下當機紀錄、RTSS（RivaTuner）有沒有在跑。開發機上歷來的 WebView2 當機紀錄全在 RTSSHooks64.dll 裡（見 docs/2.1.0-驗收.md）。
function webviewCrash(){const dumps=[];for(const d of fs.readdirSync(data).filter(n=>n.startsWith('webview'))){const r=path.join(data,d,'EBWebView','Crashpad','reports');if(fs.existsSync(r))for(const f of fs.readdirSync(r))if(f.endsWith('.dmp'))dumps.push(path.join(r,f))}
 let rtss=false;try{rtss=execFileSync('tasklist',['/FI','IMAGENAME eq RTSS.exe','/NH'],{encoding:'utf8'}).includes('RTSS.exe')}catch{}return {dumps,rtss_running:rtss}}
const invoke=(p,route,body={})=>p.evaluate(({route,body})=>window.__TAURI_INTERNALS__.invoke('api',{path:route,body}),{route,body});
async function port(){const s=require('node:net').createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const n=s.address().port;await new Promise(r=>s.close(r));return n;}
function real(){return Object.fromEntries(['hub_config.json','config.json','hub_config.1x-backup.json'].map(n=>{const p=path.join(process.env.APPDATA,'MCServerHub',n);return[n,fs.existsSync(p)?crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex'):null]}))}
function paperJava(){try{return execFileSync('powershell.exe',['-NoProfile','-Command',"(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'paper-[0-9.]+-[0-9]+\\.jar' }).Count"],{encoding:'utf8'}).trim()||'0'}catch{return 'unknown'}}
const pass=t=>{report.checks.push(t);console.log('PASS',t)};
// 任務 3 用的假 JAR（只有清單檔，不能執行）與來源檔雜湊清單
function zip(files){const parts=[],central=[];let off=0;for(const [name,text] of Object.entries(files)){const n=Buffer.from(name),d=Buffer.from(text),crc=require('node:zlib').crc32(d);
 const h=Buffer.alloc(30);h.writeUInt32LE(0x04034b50,0);h.writeUInt16LE(20,4);h.writeUInt16LE(0x0800,6);h.writeUInt32LE(crc,14);h.writeUInt32LE(d.length,18);h.writeUInt32LE(d.length,22);h.writeUInt16LE(n.length,26);parts.push(h,n,d);
 const c=Buffer.alloc(46);c.writeUInt32LE(0x02014b50,0);c.writeUInt16LE(20,4);c.writeUInt16LE(20,6);c.writeUInt16LE(0x0800,8);c.writeUInt32LE(crc,16);c.writeUInt32LE(d.length,20);c.writeUInt32LE(d.length,24);c.writeUInt16LE(n.length,28);c.writeUInt32LE(off,42);central.push(c,n);off+=30+n.length+d.length;}
 const cd=Buffer.concat(central),e=Buffer.alloc(22),k=Object.keys(files).length;e.writeUInt32LE(0x06054b50,0);e.writeUInt16LE(k,8);e.writeUInt16LE(k,10);e.writeUInt32LE(cd.length,12);e.writeUInt32LE(off,16);return Buffer.concat([...parts,cd,e]);}
const paperJar=(mc,java)=>zip({'META-INF/MANIFEST.MF':'Manifest-Version: 1.0\nMain-Class: io.papermc.paperclip.Main\n','META-INF/versions.list':`${'a'.repeat(64)}\t${mc}\t${mc}/paper-${mc}.jar\n`,'version.json':JSON.stringify({id:mc,java_version:java})});
const vanillaJar=mc=>zip({'META-INF/MANIFEST.MF':'Manifest-Version: 1.0\nMain-Class: net.minecraft.bundler.Main\n','META-INF/versions.list':`${'b'.repeat(64)}\t${mc}\t${mc}/server-${mc}.jar\n`,'version.json':JSON.stringify({id:mc,java_version:17})});
const put=(dir,rel,body)=>{const f=path.join(dir,rel);fs.mkdirSync(path.dirname(f),{recursive:true});fs.writeFileSync(f,body)};
function manifest(dir){const out={};const walk=d=>{for(const e of fs.readdirSync(d,{withFileTypes:true})){const f=path.join(d,e.name),r=path.relative(dir,f).replace(/\\/g,'/');if(e.isDirectory()){out[r+'/']='dir';walk(f)}else out[r]=crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex')}};walk(dir);return out}
let browser,page,child,exited;

// 假回應狀態（在 Node 端）：creates 記錄送出的建立；jobs 是接下來每次建立的工作進度序列。
const S={creates:[],catalogs:0,java:'ready',jobs:[],job:null,state:null,passed:[],ipcFallback:false,listFail:false};
const SHA='f'.repeat(64),BUILD=99999,JAVA_PATH='C:\\Program Files\\Java 21\\bin\\java.exe';
const RELEASE={minecraft:'1.21.11',build:BUILD,channel:'STABLE',support:'UNSUPPORTED',java_min:21,url:`https://fill-data.papermc.io/v1/objects/${SHA}/paper-1.21.11-${BUILD}.jar`,sha256:SHA,size:54846016};
const CORS={'Access-Control-Allow-Origin':'*','Access-Control-Allow-Headers':'*','Access-Control-Allow-Methods':'POST, OPTIONS','Access-Control-Expose-Headers':'Tauri-Response'};
async function installStub(){
 await page.route(u=>u.hostname==='ipc.localhost',async route=>{
  const req=route.request();
  if(req.method()==='OPTIONS')return route.fulfill({status:204,headers:CORS});
  let args={};try{args=JSON.parse(req.postData()||'{}')}catch{}
  const p=args.path,b=args.body||{};
  const reply=obj=>route.fulfill({status:200,headers:{...CORS,'Content-Type':'application/json','Tauri-Response':'ok'},body:JSON.stringify(obj)});
  if(p==='/api/__stub_probe')return reply({stub:true});
  if(p==='/api/mc/versions')return reply({versions:[{id:'1.21.11',fabric:true,forge:{ok:false,why:'測試不提供'},neoforge:{ok:false,why:'測試不提供'}},{id:'1.8.9',fabric:false,forge:{ok:false,why:'測試不提供'},neoforge:{ok:false,why:'測試不提供'}}],ram_total_gb:16,default_parent:parent,default_ram:4});
  if(p==='/api/mc/java')return reply({need:21,ok:true,have:21,path:JAVA_PATH});
  if(p==='/api/paper/catalog'){if(!b.minecraft)return reply(S.listFail?{error:'連不上 PaperMC'}:{versions:['1.21.11']});S.catalogs++;
   const java=S.java==='forged'?{state:'ready',need:21,arch:'x64',have:21,path:S.realJava}:S.java==='need_choice'?{state:'need_choice',need:21,arch:'aarch64',reason:'電腦上沒有 Java 21 以上，平台也找不到這台電腦（aarch64）可用的官方 Java'}:{state:'ready',need:21,arch:'x64',have:21,path:JAVA_PATH};
   return reply({release:RELEASE,token:S.java==='forged'?`forged-${S.catalogs}`:`stub-${S.catalogs}`,java,support_note:'PaperMC 官方已停止支援這個遊戲版本：仍可建立穩定版，但不會再收到修正；有舊世界或指定插件需求再選'});}
  if(p==='/api/create'){S.creates.push(b);
   // 只有「偽造代號」這一步交給真後端；真後端從沒發過任何代號，必定在下載前拒絕。
   if(typeof b.paper_token==='string'&&b.paper_token.startsWith('forged-')){S.passed.push(p);return route.continue();}
   S.job=S.jobs.shift()||null;return reply({ok:true});}
  if(p==='/api/state'&&S.job){const step=S.job.length>1?S.job.shift():S.job[0];return reply({...S.state,job:step});}
  return route.continue();
 });
}

async function main(){report.before=real();report.home_servers_before=fs.existsSync(homeServers);report.paper_java_before=paperJava();fs.mkdirSync(parent,{recursive:true});
 fs.writeFileSync(path.join(data,'config.json'),JSON.stringify({servers:[],update_check:false,preferences:{close_asked:true}}));
 const dead='http://127.0.0.1:9',env={...process.env};for(const k of Object.keys(env))if(/^no_proxy$/i.test(k))delete env[k]; // 保護③不能被繼承的 NO_PROXY 繞過
 try{const cdp=await port();child=spawn(exe,[],{windowsHide:true,env:{...env,MCHUB_DATA_DIR:data,HTTPS_PROXY:dead,HTTP_PROXY:dead,ALL_PROXY:dead,https_proxy:dead,http_proxy:dead,all_proxy:dead,WEBVIEW2_USER_DATA_FOLDER:path.join(data,'webview'),WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:`--remote-debugging-port=${cdp}`},stdio:'ignore'});exited=new Promise(r=>child.once('exit',r));
  for(let i=0;i<120;i++){try{browser=await chromium.connectOverCDP(`http://127.0.0.1:${cdp}`);break}catch{if(child.exitCode!==null)throw Error('程式提早結束');await delay(150)}}assert(browser);
  page=browser.contexts()[0].pages()[0];page.setDefaultTimeout(20000);page.on('pageerror',e=>report.errors.push(e.message));
  // Tauri 的 IPC 一旦退回 postMessage 就不經過網路層，假回應會失效：看到就立刻中止
  page.on('console',m=>{if(m.text().includes('IPC custom protocol failed')){S.ipcFallback=true;report.errors.push('IPC 退回 postMessage：'+m.text())}});
  const realJobIdle=async why=>{assert.equal(S.ipcFallback,false,'IPC 已退回 postMessage');S.job=null;const st=await invoke(page,'/api/state');assert.equal(st.job,null,`真後端不應有建服工作（${why}）`);assert.equal(st.servers.length,0,why)};
  await page.getByRole('button',{name:'建立新伺服器',exact:true}).first().waitFor();
  await installStub();
  // 啟動時 IPC 可能已經退回 postMessage（在掛上 console 監聽之前），之後的呼叫就不經過網路層、假回應無聲失效。
  // 先用探針確認假回應真的接得上；接不上就重新載入頁面（IPC 重設）再試，最後仍不行就中止，絕不帶著失效的假回應往下跑。
  for(let i=0;;i++){const r=await invoke(page,'/api/__stub_probe');if(r&&r.stub===true)break;report.errors.length=0;if(i>=3)throw Error('假回應接不上（IPC 不經過網路層），中止');await page.reload();await page.getByRole('button',{name:'建立新伺服器',exact:true}).first().waitFor();S.ipcFallback=false;}
  report.stub_probe='ok';
  S.state=await invoke(page,'/api/state');assert.equal(S.state.servers.length,0);assert.equal(S.state.job,null);
  const wizard=page.getByRole('dialog',{name:'建立新伺服器',exact:true});
  const open=async()=>{await page.getByRole('button',{name:'建立新伺服器',exact:true}).first().click();await wizard.locator('#w-ver option').first().waitFor({state:'attached'});};
  const choosePaper=async(name)=>{await wizard.locator('#w-name').fill(name);await wizard.locator('#w-ver').selectOption('1.21.11');await wizard.locator('label:has(input[value="paper"])').click();await wizard.locator('#w-paper-release').waitFor();
   // 保護①：一定要是假版本、存放位置一定在本輪 TEMP，否則在送出任何建立前中止
   if(S.ipcFallback)throw Error('IPC 已退回 postMessage，中止（不送出建立）');
   const rel=await wizard.locator('#w-paper-release').innerText();if(!rel.includes(`build ${BUILD}`))throw Error('假回應沒有生效，中止（不送出建立）：'+rel);
   if(await wizard.locator('#w-parent').inputValue()!==parent)throw Error('存放位置不是本輪 TEMP，中止（不送出建立）');};

  // 1. 類型卡與玩法比較
  await open();
  assert.equal(await wizard.getByRole('radio').count(),5,'原版／Paper／Fabric／Forge／NeoForge');
  await wizard.locator('#w-ver').selectOption('1.8.9');assert(await wizard.locator('input[value="paper"]').isDisabled(),'沒有 Paper 的版本不能選');
  await choosePaper('紙服 測試');
  const style=await wizard.locator('#w-paper-style').innerText();assert(style.includes('插件')&&style.includes('紅石')&&style.includes('不能直接裝 Fabric'),style);
  const rel=await wizard.locator('#w-paper-release').innerText();assert(rel.includes(`build ${BUILD}`)&&rel.includes('SHA-256')&&rel.includes('停止支援'),rel);
  pass('Paper 類型卡、玩法與限制、鎖定 build／SHA 與官方支援狀態分開顯示');

  // 2. EULA 與 Java 都要本人確認
  const go=wizard.locator('#w-go');const goIs=async(want,why)=>{for(let i=0;i<60;i++){if(await go.isEnabled()===want)return;await delay(50)}assert.fail(why||`建立鍵應為${want?'可按':'停用'}`)};await goIs(false);
  await wizard.locator('#w-eula').check();await goIs(false,'Java 未確認不可建立');
  await wizard.locator('#w-paper-java-ok').check();await goIs(true);
  await wizard.locator('#w-eula').uncheck();await goIs(false,'EULA 未勾不可建立');
  pass('EULA 與 Java 任一未確認都不能建立');

  // 3. 取消：零寫入、沒有送出建立
  await wizard.getByRole('button',{name:'取消',exact:true}).click();await wizard.waitFor({state:'hidden'});
  assert.equal(fs.readdirSync(parent).length,0);assert.equal(S.creates.length,0);
  pass('取消：沒有送出建立、存放位置零寫入');

  // 4. 下載失敗 → 精靈留著、欄位還在 → 重試用同一個版本代號 → 等到真的 Ready 才算完成
  const dl={state:'running',msg:`下載 Paper 1.21.11 build ${BUILD}（PaperMC 官方，核對 SHA-256）…`,pct:40},first={state:'running',msg:'第一次開機：Paper 會先下載原版遊戲檔，再產生世界（約 1–5 分鐘）…'};
  S.jobs=[[dl,{state:'error',error:'下載不完整（網路可能中斷了），請再試一次。',help_url:'https://adoptium.net/temurin/releases/'}],[dl,first,first,first,first,{state:'done',id:'sfake01'}]];
  await open();await choosePaper('紙服 重試');await wizard.locator('#w-eula').check();await wizard.locator('#w-paper-java-ok').check();await goIs(true);await go.click();
  await wizard.getByText('下載不完整（網路可能中斷了），請再試一次。').waitFor();S.job=null;
  assert.equal(await wizard.getByRole('link',{name:'需要的 Java 下載說明'}).count(),1,'錯誤附的說明連結要保留');
  assert.equal(await wizard.locator('#w-name').inputValue(),'紙服 重試','錯誤後保留欄位');assert(await wizard.locator('#w-eula').isChecked());assert(await wizard.locator('#w-paper-java-ok').isChecked(),'Java 確認保留');const catalogsBefore=S.catalogs;await goIs(true,'可以直接重試');
  pass('下載失敗：精靈不關、欄位與確認保留、錯誤看得到');
  await go.click();await wizard.getByText('第一次開機：Paper 會先下載原版遊戲檔',{exact:false}).waitFor();
  assert.match(await wizard.innerText(),/要等真的開好才算建立完成/);
  await page.keyboard.press('Escape');await delay(300);assert(await wizard.isVisible(),'建立中不能關掉精靈');
  await page.screenshot({path:path.join(evidence,'first-start-waiting.png')});
  await page.getByText('Paper 伺服器已建立，第一次開機完成',{exact:false}).waitFor();S.job=null;
  await realJobIdle('步驟 4 全程是假回應');
  assert.equal(S.creates.length,2);assert.equal(S.catalogs,catalogsBefore,'重試不重新查詢版本');
  assert.equal(S.creates[0].paper_token,S.creates[1].paper_token,'重試沿用同一個版本代號（同 build／SHA）');
  for(const c of S.creates){assert.equal(c.loader,'paper');assert.equal(c.java_confirmed,true);assert.equal(c.eula,true);assert.equal(c.java_path,JAVA_PATH);assert.equal(c.parent,parent);assert(!('paper' in c),'不送版本資料，只送代號');}
  pass('重試沿用同一版本代號；第一次開機等待畫面；看到 Ready 才顯示建立完成');

  // 5. 已下載但第一次開機沒完成：明講狀態，不說建立完成
  await page.getByText('第一次開機完成，可以進遊戲了',{exact:false}).waitFor({state:'hidden',timeout:20000});
  S.jobs=[[first,{state:'error',id:'sfake02',error:'Paper 檔已下載並核對 SHA-256，但第一次開機沒有完成：Paper 第一次開機要另外從 Mojang 官方下載原版遊戲檔（Paperclip），這一步下載失敗了。伺服器已加入清單，但還沒標記為建立完成；修好後直接按開機即可，不用重建。'}]];
  await open();await choosePaper('紙服 首啟失敗');await wizard.locator('#w-eula').check();await wizard.locator('#w-paper-java-ok').check();await goIs(true);await go.click();
  const alertBox=page.getByRole('dialog',{name:'Paper 已下載，但第一次開機沒有完成',exact:true});await alertBox.waitFor();S.job=null;
  assert.match(await alertBox.innerText(),/不用重建/);assert.equal(await page.getByText('第一次開機完成，可以進遊戲了',{exact:false}).count(),0);
  await page.screenshot({path:path.join(evidence,'first-start-not-ready.png')});
  await alertBox.getByRole('button').last().click();await alertBox.waitFor({state:'hidden'});
  pass('JAR 已下載但首啟失敗：顯示未完成與下一步，不顯示建立完成');

  // 5b. 第一次開機很久：已登記後可以關掉精靈、背景繼續；開好但設定沒存進去時明講
  S.jobs=[[first,{...first,id:'sfake03',lines:['[Paperclip] Downloading mojang_1.21.11.jar','Preparing level "world"']}]];
  await open();await choosePaper('紙服 背景');await wizard.locator('#w-eula').check();await wizard.locator('#w-paper-java-ok').check();await goIs(true);await go.click();
  await wizard.getByText('Preparing level "world"').waitFor();await wizard.locator('#w-background').click();await wizard.waitFor({state:'hidden'});
  await page.getByText('Paper 會在背景完成第一次開機',{exact:false}).waitFor();await realJobIdle('背景繼續是假回應');
  S.jobs=[[first,{state:'done',id:'sfake04',error:'伺服器已開好、可以進遊戲；但平台設定沒存進去（磁碟已滿）'}]];
  await open();await choosePaper('紙服 存不進');await wizard.locator('#w-eula').check();await wizard.locator('#w-paper-java-ok').check();await goIs(true);await go.click();
  const saved=page.getByRole('dialog',{name:'Paper 伺服器已開好',exact:true});await saved.waitFor();S.job=null;assert.match(await saved.innerText(),/沒存進去/);
  await saved.getByRole('button').last().click();await saved.waitFor({state:'hidden'});await realJobIdle('存檔失敗是假回應');
  pass('首啟等待可背景繼續並顯示主控台；開好但存檔失敗不說成沒開好');

  // 6. 找不到對應架構的 Java：不能建立，原因看得到
  S.java='need_choice';
  await open();await choosePaper('紙服 沒有Java');await wizard.locator('#w-eula').check();
  assert.match(await wizard.locator('#w-paper-java').innerText(),/aarch64/);await goIs(false);assert.equal(await wizard.locator('#w-paper-java-ok').count(),0);
  for(const [width,height]of[[1360,900],[1366,768],[1280,650],[900,600]]){await page.setViewportSize({width,height});await delay(250);assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);await page.screenshot({path:path.join(evidence,`wizard-paper-${width}.png`)})}
  await wizard.getByRole('button',{name:'取消',exact:true}).click();await wizard.waitFor({state:'hidden'});
  pass('沒有可用 Java：建立鍵停用、說明架構；四種尺寸無水平溢出');

  // 7. 真後端：偽造的版本代號被拒，不建資料夾、不登記（Java 用這台電腦真的有的，讓後端走到版本代號檢查）
  S.realJava=execFileSync('where.exe',['java'],{encoding:'utf8'}).split(/\r?\n/).map(s=>s.trim()).find(p=>p&&fs.existsSync(p));assert(S.realJava,'找不到本機 Java');
  S.java='forged';
  await open();await choosePaper('紙服 偽造');await wizard.locator('#w-eula').check();await wizard.locator('#w-paper-java-ok').check();await goIs(true);await go.click();
  const catalogsForged=S.catalogs;
  const refuse=page.getByRole('dialog',{name:'Paper 版本資訊已過期',exact:true});await refuse.waitFor();assert.match(await refuse.innerText(),/重新向 PaperMC 查詢/);
  await refuse.getByRole('button').last().click();await refuse.waitFor({state:'hidden'});
  await wizard.locator('#w-paper-release').waitFor();assert.equal(S.catalogs,catalogsForged+1,'代號失效後自動重新查詢');
  assert(!(await wizard.locator('#w-paper-java-ok').isChecked()),'重新查詢後 Java 要重新確認');
  await wizard.getByRole('button',{name:'取消',exact:true}).click();await wizard.waitFor({state:'hidden'});
  assert.deepEqual(S.passed,['/api/create'],'只有偽造代號這一次建立交給真後端');
  const st=await invoke(page,'/api/state');assert.equal(st.servers.length,0);assert.equal(st.job,null);assert.equal(fs.readdirSync(parent).length,0);
  pass('真後端拒絕偽造版本代號：沒有登記、沒有建資料夾、沒有開機；畫面自動重新查詢');

  // 8. 查不到 Paper 清單：不能說「這個版本沒有 Paper」
  S.listFail=true;await open();await wizard.locator('#w-ver').selectOption('1.21.11');
  assert.match(await wizard.locator('label:has(input[value="paper"])').innerText(),/查不到 Paper 清單/);
  await wizard.getByRole('button',{name:'取消',exact:true}).click();await wizard.waitFor({state:'hidden'});
  pass('Paper 清單查不到時明講，不誤報為沒有這個版本');

  // 9. 任務 3：加入現有 Paper 服（真後端）。預覽與加入都不能改來源檔；不按開機。
  S.job=null;assert.equal(S.ipcFallback,false);
  const old=path.join(data,'既有 服','老 Paper 服');
  put(old,'我的 伺服器.jar',paperJar('1.21.11',21));put(old,'start.bat','@echo off\r\njava -Xmx2G -jar "我的 伺服器.jar" nogui\r\n');
  put(old,'server.properties','level-name=world\nserver-port=25601\n');put(old,'world/level.dat','w');put(old,'world/dimensions/minecraft/the_nether/region/r.0.0.mca','n');
  put(old,'creative/level.dat','c');put(old,'plugins/範例.jar',zip({'plugin.yml':'name: Demo\n'}));put(old,'logs/latest.log','Starting minecraft server version 1.20.4\n');
  const oldBefore=manifest(old);
  const add=page.getByRole('dialog',{name:'加入現有伺服器',exact:true});
  const openAdd=async()=>{const w=page.getByRole('button',{name:'加入現有資料夾',exact:true});if(await w.count())await w.first().click();else await page.locator('#add-dir').click();await add.waitFor()};
  await openAdd();await add.getByLabel('伺服器資料夾',{exact:true}).fill(old);
  await add.locator('#adopt-mode').filter({hasText:'可以管理'}).waitFor();
  const cov=await add.locator('#adopt-coverage').innerText();assert.match(cov,/world/);assert.match(cov,/creative/,'額外世界要列出來');assert.match(cov,/不在平台備份裡/);
  assert.match(await add.innerText(),/1\.21\.11 · Paper/);assert.match(await add.innerText(),/入口 我的 伺服器\.jar/);
  await add.locator('summary',{hasText:'判斷依據'}).click();assert.match(await add.innerText(),/JAR 內 version\.json/,'每項判斷都要標來源');
  await page.screenshot({path:path.join(evidence,'adopt-preview-managed.png')});
  assert.deepEqual(manifest(old),oldBefore,'預覽不能改任何來源檔');
  await add.getByRole('button',{name:'加入',exact:true}).click();await add.waitFor({state:'hidden'});
  let st2=await invoke(page,'/api/state');const managed=st2.servers.find(x=>x.dir===old);assert(managed,'要登記');assert.equal(managed.adopt.mode,'managed');assert.equal(managed.version,'1.21.11 · Paper');
  assert.deepEqual(manifest(old),oldBefore,'加入管理後來源檔完全相等');
  assert.equal(await page.locator('#h-power').isEnabled(),true,'可管理的服可以按開機（本測試不按）');
  await openAdd();await add.getByLabel('伺服器資料夾',{exact:true}).fill(old+'\\');await add.getByText('這個資料夾已經在清單裡了',{exact:true}).first().waitFor();
  await add.getByRole('button',{name:'取消',exact:true}).click();await add.waitFor({state:'hidden'});
  pass('加入現有 Paper：唯讀預覽標出版本、入口、證據與世界涵蓋（含額外世界）；加入後來源零改動；同資料夾換寫法認得是同一台');

  // 備份頁：列出涵蓋與未涵蓋世界，不說成整台還原（只讀清單，不建立備份）
  await page.locator('#h-manage').click();await page.getByRole('tab',{name:'備份與還原'}).or(page.getByRole('button',{name:'備份與還原',exact:true})).first().click();
  const bc=page.locator('#backup-coverage');await bc.waitFor();const bt=await bc.innerText();
  assert.match(bt,/world/);assert.match(bt,/creative/);assert.match(bt,/不是整台伺服器備份/);
  await page.screenshot({path:path.join(evidence,'adopt-backup-coverage.png')});
  assert.deepEqual(manifest(old),oldBefore,'讀備份清單不能寫入任何東西');
  await page.getByRole('button',{name:/返回|回到/}).first().click().catch(async()=>{await page.keyboard.press('Escape')});
  pass('備份頁列出涵蓋世界與額外世界，明講不是整台伺服器備份');

  // 多個 JAR、沒有啟動檔：要選入口；只登記盤點時開機與備份都停用；建立啟動檔要另外勾
  const multi=path.join(data,'既有 服','多個 JAR');
  put(multi,'paper-backup.jar',vanillaJar('1.20.4'));put(multi,'伺服器 本體.jar',paperJar('1.21.11',21));put(multi,'world/level.dat','w');
  const multiBefore=manifest(multi);
  await openAdd();await add.getByLabel('伺服器資料夾',{exact:true}).fill(multi);
  await add.getByRole('radiogroup',{name:'實際入口'}).waitFor();
  assert.match(await add.getByRole('radiogroup',{name:'實際入口'}).innerText(),/paper-backup\.jar（原版 1\.20\.4）/,'檔名有 paper 也要照內容認成原版');
  await add.getByRole('button',{name:'加入',exact:true}).click();await add.getByText(/請先選實際入口/).first().waitFor();
  await add.getByRole('radio',{name:/伺服器 本體\.jar/}).check();
  await add.locator('#adopt-reason').filter({hasText:'沒有啟動檔'}).waitFor();assert.match(await add.locator('#adopt-mode').innerText(),/只登記盤點/);
  await add.locator('#adopt-create-launch').waitFor();assert.match(await add.locator('pre').last().innerText(),/-jar "伺服器 本體\.jar"/);
  assert.equal(await add.locator('#adopt-create-launch').isChecked(),false,'建立啟動檔預設不勾');
  await page.screenshot({path:path.join(evidence,'adopt-preview-inventory.png')});
  await add.getByRole('button',{name:'加入',exact:true}).click();await add.waitFor({state:'hidden'});
  await page.getByText('已加入（只登記盤點）',{exact:false}).first().waitFor();
  st2=await invoke(page,'/api/state');const inv=st2.servers.find(x=>x.dir===multi);assert.equal(inv.adopt.mode,'inventory_only');
  assert.deepEqual(manifest(multi),multiBefore,'只登記：來源零改動（沒偷偷建啟動檔）');
  const power=page.locator('#h-power');await power.filter({hasText:'只登記'}).waitFor();assert.equal(await power.isDisabled(),true,'只登記不能開機');
  assert.equal(await page.locator('#h-backup').isDisabled(),true,'只登記不能備份');
  await page.getByRole('alert').filter({hasText:'只登記盤點'}).first().waitFor();
  const blocked=await invoke(page,'/api/start',{id:inv.id});assert.match(blocked.error||'',/只登記/,'API 也要擋');
  await page.locator('#h-manage').click();await page.locator('#manage-inventory').waitFor();
  await page.getByRole('button',{name:'遊戲設定',exact:true}).click();await page.locator('#manage-inventory').waitFor();
  const editable=await page.locator('.manage-content button:enabled, .manage-content input:enabled, .manage-content select:enabled').count();assert.equal(editable,0,'只登記：管理頁不能有可按的修改控制項');
  await page.screenshot({path:path.join(evidence,'adopt-inventory-manage.png')});
  await page.getByRole('button',{name:'返回主控台',exact:true}).click();
  await page.screenshot({path:path.join(evidence,'adopt-inventory-server.png')});
  assert.deepEqual(manifest(multi),multiBefore);
  pass('多個 JAR 要自己選入口；沒有啟動檔先只登記：開機、備份在畫面與 API 都擋下，來源零改動；建立啟動檔要另外勾選');
 }catch(e){report.failure=String(e);report.webview_crash=webviewCrash();
  if(report.webview_crash.dumps.length)console.error(`WebView2 主程序在測試中當掉（${report.webview_crash.dumps.length} 份當機紀錄${report.webview_crash.rtss_running?'；RTSS 正在執行，這台電腦上歷來的同類當機都在 RTSSHooks64.dll 裡':''}），不是測試案例本身失敗，請整支重跑`);
  if(page){await page.screenshot({path:path.join(evidence,'failure.png')}).catch(()=>{});}throw e;}
 finally{if(page&&browser){try{await page.unroute(()=>true).catch(()=>{});await invoke(page,'/api/desktop/quit',{discard:true}).catch(()=>{});await Promise.race([exited,delay(15000).then(()=>{throw Error('未正常退出')})]);await browser.close();}catch(e){report.cleanup=String(e);child?.kill();}}
  report.after=real();report.home_servers_after=fs.existsSync(homeServers);report.paper_java_after=paperJava();report.creates=S.creates;
  fs.writeFileSync(path.join(evidence,'report.json'),JSON.stringify(report,null,2));
  assert.deepEqual(report.after,report.before,'正式設定不得變動');assert.equal(report.home_servers_after,report.home_servers_before,'不得在家目錄建立 MCServers');assert.equal(report.paper_java_after,report.paper_java_before,'不得留下 Paper 程序');}
 assert.equal(report.errors.length,0,report.errors.join('\n'));console.log(JSON.stringify({checks:report.checks.length,evidence}));}
main().catch(e=>{console.error(e);process.exitCode=1});
