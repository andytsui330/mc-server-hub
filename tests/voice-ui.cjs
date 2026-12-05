// 任務 10：語音嚮導（真 WebView2＋當輪 release binary）。所有資料在本輪 TEMP；正式設定前後雜湊必須相同。
// 會連網的語音路由（/api/voice/pair、/api/voice/share、安裝預覽 /api/voice/plan action=install）在 IPC 網路層（http://ipc.localhost）以假回應模擬；
// 假安裝計畫的代號以 stub- 開頭，套用也由假回應處理（模擬失敗）。狀態、設定預覽與寫入、測試代號、回報、檢查都走真後端（只改測試用設定檔，不執行任何 JAR）。
// 三層保護（照 Paper 線事故後的做法）：①先用探針證明 IPC 經過網路層，接不上就中止（MCHUB_VOICE_PROBE_ONLY=1 只跑探針）；
// ②真後端從沒發過 stub- 代號，假回應漏接時套用會被拒；③程式的 HTTP(S)_PROXY 指向關閉的本機埠，任何真下載都會失敗。全程不按開機、不送 UDP 到外部。
const fs=require('node:fs'),path=require('node:path'),os=require('node:os'),crypto=require('node:crypto'),assert=require('node:assert/strict');
const {spawn,execFileSync}=require('node:child_process');
const {chromium}=require(process.env.MCHUB_PLAYWRIGHT||'playwright');
const root=path.resolve(__dirname,'..'),data=fs.mkdtempSync(path.join(os.tmpdir(),'mchub-voice-ui-'));
const stamp=new Date().toISOString().replace(/[-:]/g,'').replace('T','-').slice(0,15);
const evidence=path.join(root,'target/verification-2.1.0',process.env.MCHUB_EVIDENCE_NAME||`task10-voice-ui-${stamp}`);fs.mkdirSync(evidence,{recursive:true});
const exe=path.join(root,'target/release/mc-server-hub.exe'),homeServers=path.join(os.homedir(),'MCServers');
const report={data,binary:exe,binary_sha256:crypto.createHash('sha256').update(fs.readFileSync(exe)).digest('hex'),checks:[],errors:[]};
const delay=ms=>new Promise(r=>setTimeout(r,ms));
// 任務 11 查偶發：失敗時看 WebView2 有沒有留下當機紀錄、RTSS（RivaTuner，會把 RTSSHooks64.dll 注入每個程式）有沒有在跑。
// 這台開發機上歷來 8 份 WebView2 當機紀錄全是 msedgewebview2 主程序在 RTSSHooks64.dll 裡存取違規（0xc0000005），與平台程式無關。
function webviewCrash(){const dumps=[];for(const d of fs.readdirSync(data).filter(n=>n.startsWith('webview'))){const r=path.join(data,d,'EBWebView','Crashpad','reports');if(fs.existsSync(r))for(const f of fs.readdirSync(r))if(f.endsWith('.dmp'))dumps.push(path.join(r,f))}
 let rtss=false;try{rtss=execFileSync('tasklist',['/FI','IMAGENAME eq RTSS.exe','/NH'],{encoding:'utf8'}).includes('RTSS.exe')}catch{}return {dumps,rtss_running:rtss}}
const invoke=(p,route,body={})=>p.evaluate(({route,body})=>window.__TAURI_INTERNALS__.invoke('api',{path:route,body}),{route,body});
async function port(){const s=require('node:net').createServer();await new Promise(r=>s.listen(0,'127.0.0.1',r));const n=s.address().port;await new Promise(r=>s.close(r));return n;}
function real(){return Object.fromEntries(['hub_config.json','config.json','hub_config.1x-backup.json'].map(n=>{const p=path.join(process.env.APPDATA,'MCServerHub',n);return[n,fs.existsSync(p)?crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex'):null]}))}
// 記下 Java 程序的 PID：結束時不能多出測試開始前沒有的 Java（只比數量會被別的 Java 剛好結束蓋過）。
function javaPids(){const out=execFileSync('powershell.exe',['-NoProfile','-Command',"@(Get-CimInstance Win32_Process | Where-Object { $_.Name -match '^javaw?\\.exe$' } | ForEach-Object { $_.ProcessId }) -join ','"],{encoding:'utf8'}).trim();return out?out.split(',').map(Number).sort((a,b)=>a-b):[]}
// 家目錄 MCServers：原本沒有就不能出現；原本就有則內容（名稱與修改時間）不能變。
function homeSnap(){if(!fs.existsSync(homeServers))return null;return fs.readdirSync(homeServers).sort().map(n=>{const st=fs.statSync(path.join(homeServers,n));return `${n}|${st.mtimeMs}`})}
const pass=t=>{report.checks.push(t);console.log('PASS',t)};
function zip(files){const parts=[],central=[];let off=0;for(const [name,text] of Object.entries(files)){const n=Buffer.from(name),d=Buffer.from(text),crc=require('node:zlib').crc32(d);
 const h=Buffer.alloc(30);h.writeUInt32LE(0x04034b50,0);h.writeUInt16LE(20,4);h.writeUInt16LE(0x0800,6);h.writeUInt32LE(crc,14);h.writeUInt32LE(d.length,18);h.writeUInt32LE(d.length,22);h.writeUInt16LE(n.length,26);parts.push(h,n,d);
 const c=Buffer.alloc(46);c.writeUInt32LE(0x02014b50,0);c.writeUInt16LE(20,4);c.writeUInt16LE(20,6);c.writeUInt16LE(0x0800,8);c.writeUInt32LE(crc,16);c.writeUInt32LE(d.length,20);c.writeUInt32LE(d.length,24);c.writeUInt16LE(n.length,28);c.writeUInt32LE(off,42);central.push(c,n);off+=30+n.length+d.length;}
 const cd=Buffer.concat(central),e=Buffer.alloc(22),k=Object.keys(files).length;e.writeUInt32LE(0x06054b50,0);e.writeUInt16LE(k,8);e.writeUInt16LE(k,10);e.writeUInt32LE(cd.length,12);e.writeUInt32LE(off,16);return Buffer.concat([...parts,cd,e]);}
const MC='1.21.1';
const paperJar=()=>zip({'META-INF/MANIFEST.MF':'Manifest-Version: 1.0\nMain-Class: io.papermc.paperclip.Main\n','META-INF/versions.list':`${'a'.repeat(64)}\t${MC}\t${MC}/paper-${MC}.jar\n`,'version.json':JSON.stringify({id:MC,java_version:21})});
const svcJar=()=>zip({'plugin.yml':'name: voicechat\nversion: 2.6.21\nmain: de.maxhenkel.voicechat.Voicechat\napi-version: 1.21\n'});
const put=(dir,rel,body)=>{const f=path.join(dir,rel);fs.mkdirSync(path.dirname(f),{recursive:true});fs.writeFileSync(f,body)};
const sha=f=>crypto.createHash('sha256').update(fs.readFileSync(f)).digest('hex');
const CFG='plugins/voicechat/voicechat-server.properties';
let browser,page,child,exited;

// 假回應狀態（Node 端）：stubbed 記錄假回應處理過的路由，passed 記錄放行給真後端的會連網路由（必須為空）。
const S={stubbed:[],applies:0,ipcFallback:false,status:null,seen:[]};
// 診斷（任務 11 查偶發）：程式、瀏覽器連線、頁面的生命週期事件，時間以測試開始起算的毫秒。
const T0=Date.now();report.events=[];const ev=(what,extra={})=>report.events.push({t:Date.now()-T0,what,...extra});
const SHARE=(b)=>`【Minecraft 遊戲內語音：玩家安裝說明】（測試假資料）\n語音模組：Simple Voice Chat 2.6.21，玩家端請裝 Fabric 版「fabric-${MC}-2.6.21」\n加入伺服器時填的位址：${b.endpoint}\n測試代號：${b.test_id}\n`;
const PLAN=n=>({token:`stub-voice-${n}`,action:'install',backend:'plugins',side:'server',svc_version:'2.6.21',text:'在開服電腦安裝 Simple Voice Chat 2.6.21（Paper 插件，放 plugins）；請先自己把伺服器關機，再按確認，平台才會下載、核對與換檔。（測試假計畫）',
 plan:{changes:[{relative_path:'plugins/voicechat-bukkit-2.6.21.jar',operation:'replace',source:'download',size:1048576}]}});
const CORS={'Access-Control-Allow-Origin':'*','Access-Control-Allow-Headers':'*','Access-Control-Allow-Methods':'POST, OPTIONS','Access-Control-Expose-Headers':'Tauri-Response'};
const ipcMatch=u=>u.hostname==='ipc.localhost';
async function installStub(){
 await page.route(ipcMatch,async route=>{
  const req=route.request();
  if(req.method()==='OPTIONS')return route.fulfill({status:204,headers:CORS});
  let args={};try{args=JSON.parse(req.postData()||'{}')}catch{}
  const p=args.path,b=args.body||{};
  // 診斷（任務 11 查偶發）：攔截器實際看到的請求；只記形狀不記內容。
  if(S.seen.length<300)S.seen.push({t:Date.now()-T0,method:req.method(),url:req.url(),body_bytes:(req.postDataBuffer()||Buffer.alloc(0)).length,path:p??null});
  const reply=obj=>{S.stubbed.push(p);return route.fulfill({status:200,headers:{...CORS,'Content-Type':'application/json','Tauri-Response':'ok'},body:JSON.stringify(obj)})};
  if(p==='/api/__stub_probe')return reply({stub:true});
  if(p==='/api/__direct_probe')return reply({direct:true});
  if(p==='/api/voice/status'&&S.status&&b.id===S.status.id)return reply(S.status.body);
  if(p==='/api/voice/pair')return reply({svc_version:'2.6.21',stub:true});
  if(p==='/api/voice/share')return reply({text:SHARE(b),note:'測試假資料'});
  if(p==='/api/voice/plan'&&b.action==='install')return reply(PLAN(S.stubbed.length));
  if(p==='/api/voice/apply'&&typeof b.token==='string'&&b.token.startsWith('stub-')){S.applies++;return reply({error:'模擬：下載中斷，沒有換任何檔案'});}
  return route.continue();
 });
}

async function main(){report.before=real();report.home_servers_before=homeSnap();report.java_before=javaPids();
 report.safety=[];
 const base=path.join(data,'伺服器 們'),A=path.join(base,'語音 已裝'),B=path.join(base,'語音 未裝'),C=path.join(base,'語音 待首次啟動'),F=path.join(base,'Forge 服'),V=path.join(base,'原版 服');
 const cfgA='# Simple Voice Chat config\r\n# 註解要留著\r\nport=-1\r\nbind_address=\r\nvoice_host=\r\nforce_voice_chat=true\r\nfuture_key=keep\r\n';
 for(const [d,p] of [[A,25621],[B,25622],[C,25623]]){put(d,'paper.jar',paperJar());put(d,'start.bat','@echo off\r\njava -Xmx2G -jar paper.jar nogui\r\n');put(d,'server.properties',`server-port=${p}\n`);}
 put(A,'plugins/voicechat.jar',svcJar());put(A,CFG,cfgA);put(C,'plugins/voicechat.jar',svcJar());
 put(F,'server.properties','server-port=25624\n');fs.mkdirSync(path.join(F,'mods'),{recursive:true});put(V,'server.properties','server-port=25625\n');
 const entry=(id,name,dir,version,loader)=>({id,name,version,dir,bat:'start.bat',loader,accent:'#7c9cff',address:''});
 fs.writeFileSync(path.join(data,'config.json'),JSON.stringify({servers:[entry('sforge001','Forge 測試服',F,'1.21.1 · Forge','forge'),entry('svanil001','原版 測試服',V,'1.21.1','')],update_check:false,preferences:{close_asked:true}}));
 // 保護③的前提：代理指到的本機埠真的沒人在聽（連得上就中止）。
 const closed=await new Promise(res=>{const c=require('node:net').connect(9,'127.0.0.1');c.once('connect',()=>{c.destroy();res(false)});c.once('error',()=>res(true))});assert(closed,'127.0.0.1:9 有程式在聽，代理保護不成立，中止');
 const dead='http://127.0.0.1:9',env={...process.env};for(const k of Object.keys(env))if(/^no_proxy$/i.test(k))delete env[k];
 try{let targets;
  const appEnv={...env,MCHUB_DATA_DIR:data,HTTPS_PROXY:dead,HTTP_PROXY:dead,ALL_PROXY:dead,https_proxy:dead,http_proxy:dead,all_proxy:dead};
  // 開程式、連上 WebView2、裝好攔截，回傳攔截探針有沒有接上（n 只用來標示診斷紀錄）。
  const launch=async n=>{const cdp=await port();browser=null;
   child=spawn(exe,[],{windowsHide:true,env:{...appEnv,WEBVIEW2_USER_DATA_FOLDER:path.join(data,`webview-${n}`),WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:`--remote-debugging-port=${cdp}`},stdio:'ignore'});exited=new Promise(r=>child.once('exit',r));child.once('exit',(code,signal)=>ev('app_exit',{launch:n,code,signal}));
   for(let i=0;i<120;i++){try{browser=await chromium.connectOverCDP(`http://127.0.0.1:${cdp}`);break}catch{if(child.exitCode!==null)throw Error('程式提早結束');await delay(150)}}assert(browser);
   // 診斷：連線斷掉時，WebView2 的偵錯埠還在不在（在＝只有測試連線斷；不在＝WebView2 本身沒了），程式本身還在不在。
   browser.on('disconnected',()=>{const t=Date.now()-T0,app=child.exitCode===null&&child.signalCode===null;fetch(`http://127.0.0.1:${cdp}/json/version`,{signal:AbortSignal.timeout(2000)}).then(r=>r.ok,()=>false).then(webview=>report.events.push({t,what:'cdp_disconnected',launch:n,app_alive:app,webview_port_alive:webview}));});
   targets=()=>browser.contexts().map(c=>c.pages().map(x=>x.url()));ev('connected',{launch:n,targets:targets()});
   // 偵錯埠可能比頁面先出現：等頁面在了才拿
   for(let i=0;i<100&&!browser.contexts()[0]?.pages()[0];i++)await delay(100);page=browser.contexts()[0]?.pages()[0];assert(page,'連上 WebView2 但 10 秒內沒有頁面');page.setDefaultTimeout(20000);page.on('pageerror',e=>report.errors.push(e.message));
   page.on('close',()=>ev('page_close',{launch:n}));page.on('crash',()=>ev('page_crash',{launch:n}));page.on('framenavigated',f=>{if(f===page.mainFrame())ev('navigated',{launch:n,url:f.url()})});
   page.on('console',m=>{if(m.text().includes('IPC custom protocol failed')){S.ipcFallback=true;report.errors.push('IPC 退回 postMessage：'+m.text());if(report.stub_probe){report.errors.push('探針之後 IPC 退回 postMessage：立刻結束程式');child?.kill()}}});
   await page.locator('.srv').first().waitFor();
   await installStub();
   const r=await invoke(page,'/api/__stub_probe').catch(e=>({thrown:String(e)}));
   // 診斷：沒接上時，分辨「網路層攔截整個失效」和「Tauri 在連上前就改走 postMessage（不經網路層）」。
   // direct：頁面直接 fetch ipc.localhost，攔截器有沒有收到；console：用新的 CDP 連線重播連上前的主控台訊息。
   let diag=null;if(!(r&&r.stub===true)){const direct=await page.evaluate(()=>fetch('http://ipc.localhost/__direct_probe',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({path:'/api/__direct_probe'})}).then(x=>x.text()).catch(e=>'ERR '+e)).catch(e=>'EVAL '+e);
    const logs=[];try{const s=await page.context().newCDPSession(page);s.on('Runtime.consoleAPICalled',e=>logs.push(e.type+': '+e.args.map(a=>a.value??a.description??'').join(' ').slice(0,300)));s.on('Log.entryAdded',e=>logs.push('log '+e.entry.level+': '+String(e.entry.text).slice(0,300)));await s.send('Runtime.enable');await s.send('Log.enable');await delay(500);await s.detach();}catch(e){logs.push('CDP '+e)}
    diag={direct:String(direct).slice(0,200),console:logs.slice(0,40)};}
   report.probe_attempts.push({launch:n,r,fallback:S.ipcFallback,errors:[...report.errors],seen:S.seen.length,targets:targets(),url:page.url(),diag});
   return !!(r&&r.stub===true&&!S.ipcFallback);};
  // 保護①：先證明假回應接得上（IPC 經過網路層），沒接上就不跑任何案例。
  // 任務 11 試過「同一支測試裡換全新程式重試」：2 次攔不到時換 3 個程式都一樣失敗、從沒救回來，所以拿掉，失敗就中止、整支重跑。
  report.probe_attempts=[];if(!(await launch(1)))throw Error('假回應接不上（IPC 不經過網路層），中止；沒有任何案例在未攔截下執行，請整支重跑');
  // 再用一個真的會被攔的語音路由確認：拿到只有假資料才有的欄位
  const probe=await invoke(page,'/api/voice/pair',{id:'svanil001'});assert.equal(probe.stub,true,'語音配對假回應沒有生效');
  report.stub_probe='ok';pass('探針：IPC 經過網路層，語音配對假回應生效（之後才跑完整案例）');
  if(process.env.MCHUB_VOICE_PROBE_ONLY)return;

  const ids={};for(const [d,n] of [[A,'語音 已裝'],[B,'語音 未裝'],[C,'語音 待首次啟動']]){const r=await invoke(page,'/api/add',{dir:d,name:n});assert.equal(r.mode,'managed',JSON.stringify(r));ids[n]=r.id;}
  const openVoice=async name=>{const back=page.getByRole('button',{name:'返回主控台',exact:true});if(await back.count())await back.click();await page.locator('.srv').filter({hasText:name}).first().click();await page.locator('#h-manage').click();await page.locator('.manage-tabs').waitFor();
   await page.getByRole('button',{name:'語音',exact:true}).click();await page.locator('.voice-panel').waitFor();await page.locator('#voice-env').waitFor()};
  const panel=page.locator('.voice-panel'),heading=page.locator('#voice-step-h');
  const step=async n=>{await page.locator('.voice-step').nth(n-1).click();await heading.filter({hasText:new RegExp(`^${n}\\.`)}).waitFor();
   // Mac 驗收看到「點步驟 5 高亮停在 4」：每次切換都核對只有目前這步是高亮（aria-current＋pri）
   const lit=await page.locator('.voice-step').evaluateAll(bs=>bs.map((b,i)=>b.getAttribute('aria-current')==='step'||b.classList.contains('pri')?i+1:0).filter(Boolean));
   assert.deepEqual(lit,[n],`切到步驟 ${n} 後高亮的是 ${lit.join(',')}`)};
  const shaA=sha(path.join(A,CFG));

  // 案例 1：每步標明在哪台電腦做；開服端不要麥克風，玩家端才給啟動器／作業系統指引；沒有改防火牆的按鈕
  await openVoice('語音 已裝');
  const pills=(await page.locator('.voice-step').allInnerTexts()).map(s=>s.replace(/\s+/g,' '));
  assert.equal(pills.length,5,pills.join('|'));
  for(const i of [0,1,2])assert.match(pills[i],/在開服電腦/,pills[i]);assert.match(pills[3],/在玩家電腦/);assert.match(pills[4],/網路/);
  await step(1);assert.match(await panel.innerText(),/開服這台電腦不需要麥克風或耳機/);
  for(const n of [2,3]){await step(n);assert.doesNotMatch(await page.locator(`#voice-step-${n}`).innerText(),/麥克風/,`第 ${n} 步（開服電腦）不該要求麥克風`);}
  await step(4);const s4=await page.locator('#voice-step-4').innerText();assert.match(s4,/每位玩家自己的電腦/);assert.match(s4,/Windows：.*麥克風/s);assert.match(s4,/Mac：.*麥克風/s);assert.match(s4,/不會寄送/);
  await step(5);const s5=await page.locator('#voice-step-5').innerText();
  for(const t of ['1. 下載安裝','2. 語音服務','3. 本機 UDP','4a. 區網玩家','4b. 外網玩家','5. 雙向通話'])assert(s5.includes(t),t);
  assert.equal(await panel.getByRole('button',{name:/防火牆|路由器/}).count(),0,'不能有改防火牆或路由器的按鈕');assert.match(s5,/平台不會自動改防火牆或路由器/);
  await page.screenshot({path:path.join(evidence,'wizard-step5.png')});
  pass('wizard_separates_host_client_and_network：五步各標開服電腦／玩家電腦／網路；開服步驟不提麥克風，玩家步驟有 Windows 與 Mac 指引；五個層級分開、沒有改防火牆的按鈕');

  // 案例 2：重開頁面接著做；已裝不重裝；既有 -1／true 不被改；待首次啟動有說明；安裝預覽取消不寫檔、失敗可重試
  await openVoice('語音 已裝');assert.match(await heading.innerText(),/^4\./,'已裝＋設定好：從第 4 步接著做');
  await step(2);assert.match(await page.locator('#voice-installed').innerText(),/已經有 Simple Voice Chat 2\.6\.21/);assert.equal(await page.locator('#voice-install-check').count(),0,'已裝不能出現安裝按鈕');
  await step(3);assert.equal(await page.locator('#voice-port').inputValue(),'-1');assert.equal(await page.locator('#voice-force').inputValue(),'true');
  assert.match(await page.locator('#voice-step-3').innerText(),/設定是 -1：跟遊戲埠同號/);assert(await page.locator('#voice-config-check').isDisabled(),'沒改就不能送出');
  await page.locator('#voice-force').selectOption('false');await page.locator('#voice-config-check').click();
  const plan=page.locator('.voice-plan');await plan.waitFor();assert.equal(await page.evaluate(()=>document.activeElement?.id),'voice-plan-h');
  const pt=await plan.innerText();assert.match(pt,/force_voice_chat：true → false/);assert.doesNotMatch(pt,/port：/,'只改選的那一項');
  await page.locator('#voice-plan-apply').click();const dlg=page.getByRole('dialog');await dlg.waitFor();await dlg.getByRole('button',{name:'確認寫入語音設定',exact:true}).click();
  await page.locator('#voice-force').and(page.locator(':enabled')).waitFor();
  for(let i=0;i<100&&sha(path.join(A,CFG))===shaA;i++)await delay(100);
  assert.equal(fs.readFileSync(path.join(A,CFG),'utf8'),cfgA.replace('force_voice_chat=true','force_voice_chat=false'),'只改 force_voice_chat，-1、註解與未知鍵原樣保留');
  await page.locator('#voice-port').waitFor();await delay(300);assert.equal(await page.locator('#voice-port').inputValue(),'-1');
  // 返回主控台再回來：從還沒完成的步驟接著做，檔案不會被再改
  const after=sha(path.join(A,CFG));await openVoice('語音 已裝');assert.match(await heading.innerText(),/^4\./);assert.equal(sha(path.join(A,CFG)),after);
  // 已裝但還沒第一次開機：停在第 3 步並說明，不搶先建立設定檔
  await openVoice('語音 待首次啟動');assert.match(await heading.innerText(),/^3\./);assert.match(await page.locator('#voice-first-start').innerText(),/還沒產生.*先正常開機一次/s);
  assert(!fs.existsSync(path.join(C,CFG)));
  // 沒裝：停在第 2 步；預覽→取消不寫檔；確認→模擬失敗→錯誤可重試
  await openVoice('語音 未裝');assert.match(await heading.innerText(),/^2\./);
  await page.locator('#voice-install-check').click();await plan.waitFor();assert.match(await plan.innerText(),/voicechat-bukkit-2\.6\.21\.jar/);
  await page.locator('#voice-plan-cancel').click();await plan.waitFor({state:'hidden'});await page.getByText('已取消，沒有變更任何檔案',{exact:true}).waitFor();
  await page.locator('#voice-install-check').click();await plan.waitFor();await page.locator('#voice-plan-apply').click();await dlg.waitFor();await dlg.getByRole('button',{name:'確認安裝語音模組',exact:true}).click();
  const err=page.locator('#voice-error');await err.filter({hasText:'模擬：下載中斷'}).waitFor();assert.match(await err.innerText(),/重新產生變更清單/);assert.equal(await page.evaluate(()=>document.activeElement?.id),'voice-error');
  assert.equal(S.applies,1);assert(!fs.existsSync(path.join(B,'plugins/voicechat-bukkit-2.6.21.jar')),'假失敗不能留下檔案');
  await err.getByRole('button',{name:'重試',exact:true}).click();await plan.waitFor();await page.locator('#voice-plan-cancel').click();
  await page.screenshot({path:path.join(evidence,'install-retry.png')});
  pass('resume_does_not_reinstall_or_overwrite_existing_config：重開頁面從未完成的步驟接著做；已裝不給安裝按鈕；-1／true 原樣顯示，只改選的一項且其他位元組保留；待首次啟動說明且不建檔；預覽取消不寫檔、失敗可重試');

  // 案例 3：朋友指引帶測試代號；回報標明來源、端點、時間與通話結果；不確定不能算外網；沒開機不能檢查
  await openVoice('語音 已裝');await step(4);await page.locator('#voice-endpoint').fill('mc.example.com');await page.locator('#voice-share').click();
  const tid=(await page.locator('#voice-test-id b').innerText()).trim();assert.match(tid,/^[A-Z2-9]{6}$/);assert.match(await page.locator('#voice-share-text').inputValue(),new RegExp(`測試代號：${tid}`));
  assert.match(await page.locator('#voice-test-id-note').innerText(),/伺服器現在沒開.*不會算進目前狀態/s,'沒開機發的代號要先講清楚');
  await step(5);assert.equal(await page.locator('#voice-report-id').inputValue(),tid);
  assert.match(await page.locator('#voice-report-id option:checked').innerText(),/舊代號/,'不屬於這次開機的代號要標舊代號');
  assert(await page.locator('#voice-probe').isDisabled());assert.match(await page.locator('#voice-probe-need-run').innerText(),/開機後才能檢查/);
  let r=await invoke(page,'/api/voice/probe',{id:ids['語音 已裝'],host:'127.0.0.1',port:24454});assert.match(r.error||'',/沒有在執行/,'後端也拒絕沒開機的檢查');
  await page.locator('#voice-report-endpoint').fill('mc.example.com');await page.locator('#voice-report-time').fill('2026-12-03T20:00');
  await page.locator('#voice-report-player').selectOption('ok');await page.locator('#voice-report-two').selectOption('ok');await page.locator('#voice-report-send').click();
  const hist=page.locator('#voice-history');await hist.waitFor();const h1=await hist.locator('li').first().innerText();
  assert.match(h1,/使用者回報/);assert.match(h1,new RegExp(tid));assert.match(h1,/不確定（不算區網或外網）/);assert.match(h1,/mc\.example\.com/);assert.match(h1,/測試時間 2026-12-03T20:00/);assert.match(h1,/互相聽到：成功/);assert.match(h1,/舊結果/,'沒開機時的回報不算目前結果');
  const layers=await page.locator('#voice-layers').innerText();assert.match(layers,/4b\. 外網玩家\s*未驗證/);assert.match(layers,/4a\. 區網玩家\s*未驗證/);
  // 不是平台發的代號：後端拒絕；多送的文字欄位不存
  r=await invoke(page,'/api/voice/report',{id:ids['語音 已裝'],test_id:'ZZZZZZ',network:'wan',player_test:'ok'});assert(r.error);
  r=await invoke(page,'/api/voice/report',{id:ids['語音 已裝'],test_id:tid,network:'wan',player_test:'ok',command:'stop',note:'$(shutdown)'});assert.equal(r.ok,true);assert.equal(r.entry.command,undefined);assert.equal(r.entry.source,'user');
  await page.screenshot({path:path.join(evidence,'report-provenance.png')});
  pass('manual_lan_wan_report_has_visible_provenance：指引帶測試代號；回報顯示使用者回報、代號、網路（不確定不算外網）、端點、時間、通話結果，沒開機的回報標成舊結果；沒開機不能檢查；外來代號與多餘文字不收');

  // 案例 3b：伺服器開著、有「目前」證據時的畫面（假狀態，只驗畫面怎麼呈現；哪些證據算目前、不確定不算外網由 Rust 測試 voice_probe 驗）
  const base=await invoke(page,'/api/voice/status',{id:ids['語音 已裝']});const now=Date.now(),ctx=base.evidence_context;
  const probeOk={kind:'platform_probe',source:'platform',network:'this_computer',label:'平台檢測（從開服這台電腦送出，不代表外網）',test_id:null,at:now-3000,state:'responded',endpoint:'127.0.0.1:24454',rtt_ms:1,matches_server:true,context:ctx,current:true};
  const probeOther={...probeOk,at:now-2000,endpoint:'127.0.0.1:24999',matches_server:false};
  const wan={kind:'user_report',source:'user',network:'wan',label:'使用者回報（服主自述，平台沒有自己驗證）',test_id:'ABC234',at:now-1000,endpoint:'mc.example.com',tested_at:null,player_test:'ok',two_way:'not_tested',context:ctx,current:true};
  const view=(e,state)=>({state,source:e.source,label:e.label,test_id:e.test_id,at:e.at,endpoint:e.endpoint});
  S.status={id:ids['語音 已裝'],body:{...base,running:true,service:{state:'started',port:24454,text:'這次開機語音服務已啟動。'},test_ids:[tid,'ABC234'],test_ids_current:['ABC234'],evidence_notes:['測試提醒：這次開機語音服務用的是 UDP 24454，但設定檔現在是 24460。'],
   layers:{local_udp:view(probeOk,'ok'),lan:{state:'unverified'},wan:view(wan,'ok'),two_way:{state:'unverified'},stale:0},history:[probeOk,probeOther,wan]}};
  try{await openVoice('語音 已裝');assert.match(await heading.innerText(),/^5\./,'這次開機發過代號：從第 5 步接著做');
   assert.equal(await page.locator('#voice-report-id').inputValue(),'ABC234','預設選這次開機的代號');assert.doesNotMatch(await page.locator('#voice-report-id option:checked').innerText(),/舊代號/);
   const L=await page.locator('#voice-layers').innerText();assert.match(L,/3\. 本機 UDP\s*通過/);assert.match(L,/4b\. 外網玩家\s*朋友回報：成功/,'朋友回報不能顯示成平台通過');assert.match(L,/4a\. 區網玩家\s*未驗證/);
   const local=await page.locator('#voice-layers li').filter({hasText:'3. 本機 UDP'}).innerText();assert.doesNotMatch(local,/代號/,'平台檢測沒有朋友代號');assert.match(local,/不代表外網/);
   assert.match(await page.locator('#voice-evidence-notes').innerText(),/24460/);
   const items=await page.locator('#voice-history li').allInnerTexts();assert.equal(items.length,3);
   assert.match(items[1],/不是這台的語音埠，不算數/);assert.doesNotMatch(items[2],/不是這台/);assert.doesNotMatch(items[2],/代號/,'平台檢測紀錄不顯示代號');assert.match(items[0],/代號 ABC234/);
   assert(!(await page.locator('#voice-probe').isDisabled()),'伺服器開著才可以按檢查');
   await page.screenshot({path:path.join(evidence,'current-evidence.png')});}
  finally{S.status=null;}
  pass('current_evidence_is_labelled_by_source：有目前證據時，本機 UDP 標平台檢測且沒有代號；外網只顯示「朋友回報」；別的埠的檢測標「不是這台的語音埠」；版本／埠不一致的提醒會顯示；預設選這次開機的代號');

  // 案例 4：Forge 與原版沒有一鍵語音，只有說明與官方連結
  for(const name of ['Forge 測試服','原版 測試服']){await openVoice(name);await page.locator('#voice-manual').waitFor();
   assert.match(await page.locator('#voice-manual').innerText(),/手動|官方說明/);assert.equal(await page.locator('.voice-step').count(),0);
   assert.equal(await panel.locator('button:enabled').count(),0,`${name}：語音頁不能有可按的一鍵按鈕`);assert.equal(await panel.getByRole('link',{name:/官方安裝說明/}).count(),1);}
  for(const [route,body] of [['/api/voice/plan',{action:'configure',values:{port:24460}}],['/api/voice/test_id',{}],['/api/voice/report',{test_id:'ABC234'}]]){r=await invoke(page,route,{id:'sforge001',...body});assert(r.error,route);}
  await page.screenshot({path:path.join(evidence,'unsupported.png')});
  pass('unsupported_combinations_do_not_offer_one_click_voice：Forge／原版只有說明與官方連結，沒有步驟列與可按的按鈕；後端語音寫入路由也拒絕');

  // 案例 5：鍵盤、縮放、長主機名
  await openVoice('語音 已裝');await step(5);const first=page.locator('.voice-step').first();await first.focus();
  let reached=false;for(let i=0;i<6&&!reached;i++){await page.keyboard.press('Tab');reached=await page.locator('.voice-step').nth(3).evaluate(e=>e===document.activeElement);}assert(reached,'用 Tab 走得到步驟按鈕');
  await page.keyboard.press('Enter');await heading.filter({hasText:/^4\./}).waitFor();assert.equal(await page.evaluate(()=>document.activeElement?.id),'voice-step-h','切換步驟後焦點到標題');
  await page.locator('#voice-endpoint').fill('very-long-host-name-for-testing-wrapping-'.repeat(4)+'example.com');
  const sizes=[[1280,650],[1366,768],[1600,900],[Math.round(1366/1.25),Math.round(768/1.25)]];const content=page.locator('.manage-content');
  for(const n of [3,4,5])for(const [width,height] of sizes){await page.setViewportSize({width,height});await step(n);await delay(200);
   assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false,`${width}x${height} 第 ${n} 步不能有水平捲動`);
   assert.equal(await content.evaluate(e=>e.scrollWidth>e.clientWidth+1),false,`${width}x${height} 第 ${n} 步管理內容不能水平溢出`);
   await page.screenshot({path:path.join(evidence,`voice-step${n}-${width}x${height}.png`)});}
  // 變更清單打開時也不能溢出（真後端的設定預覽，不寫檔）
  await page.setViewportSize({width:1280,height:650});await step(3);await page.locator('#voice-port').fill('24460');await page.locator('#voice-config-check').click();await page.locator('.voice-plan').waitFor();await delay(200);
  assert.equal(await content.evaluate(e=>e.scrollWidth>e.clientWidth+1),false,'1280x650 變更清單打開時不能水平溢出');assert(await page.locator('#voice-port').isDisabled(),'變更清單打開時不能再改草稿');
  await page.screenshot({path:path.join(evidence,'voice-plan-1280x650.png')});await page.locator('#voice-plan-cancel').click();await page.locator('.voice-plan').waitFor({state:'hidden'});
  assert.equal(await page.evaluate(()=>document.activeElement?.id),'voice-config-check','取消後焦點回到檢查按鈕');
  await page.setViewportSize({width:1360,height:900});
  for(const route of ['/api/voice/pair','/api/voice/share','/api/voice/plan'])assert(S.stubbed.includes(route),`會連網的 ${route} 必須由假回應處理`);
  pass('keyboard_zoom_and_long_host：Tab 可到步驟、Enter 切換後焦點到標題；1280×650、1366×768、1600×900 與 125% 縮放（以等效視窗 1093×614 模擬）的第 3／4／5 步（含超長主機名）及打開的變更清單都無水平溢出；取消後焦點回到按鈕');
 }catch(e){report.failure=String(e);report.webview_crash=webviewCrash();
  if(report.webview_crash.dumps.length)console.error(`WebView2 主程序在測試中當掉（${report.webview_crash.dumps.length} 份當機紀錄${report.webview_crash.rtss_running?'；RTSS 正在執行，這台電腦上歷來的同類當機都在 RTSSHooks64.dll 裡':''}），不是測試案例本身失敗，請整支重跑`);
  if(page){report.visible=await page.locator('.manage-content').innerText().catch(()=>'');
   report.overflow=await page.locator('.manage-content').evaluate(c=>{const R=c.getBoundingClientRect().right;return[...c.querySelectorAll('*')].filter(e=>e.getBoundingClientRect().right>R+1).slice(0,12).map(e=>`${e.tagName}#${e.id}.${e.className} right=${Math.round(e.getBoundingClientRect().right)} > ${Math.round(R)}`)}).catch(e=>String(e));await page.screenshot({path:path.join(evidence,'failure.png')}).catch(()=>{});}throw e;}
 finally{if(page&&browser){try{await page.unroute(ipcMatch).catch(()=>{});await invoke(page,'/api/desktop/quit',{discard:true}).catch(()=>{});let timer;await Promise.race([exited,new Promise((_,no)=>{timer=setTimeout(()=>no(Error('未正常退出')),15000)})]).finally(()=>clearTimeout(timer));await browser.close();}catch(e){report.cleanup=String(e);child?.kill();}}
  else await browser?.close().catch(()=>{});
  if(child&&child.exitCode===null)child.kill();
  report.after=real();report.home_servers_after=homeSnap();report.java_after=javaPids();report.stub=S;
  if(JSON.stringify(report.after)!==JSON.stringify(report.before))report.safety.push('正式設定變動了');
  if(JSON.stringify(report.home_servers_after)!==JSON.stringify(report.home_servers_before))report.safety.push('家目錄 MCServers 被建立或改動');
  const leaked=report.java_after.filter(x=>!report.java_before.includes(x));if(leaked.length)report.safety.push('留下測試開始前沒有的 Java 程序：'+leaked.join(','));
  fs.writeFileSync(path.join(evidence,'report.json'),JSON.stringify(report,null,2));
  if(report.safety.length)console.error('安全檢查不通過：'+report.safety.join('；'));}
 assert.equal(report.safety.length,0,report.safety.join('；'));
 assert.equal(report.errors.length,0,report.errors.join('\n'));console.log(JSON.stringify({checks:report.checks.length,evidence}));}
main().catch(e=>{console.error(e);process.exitCode=1});
