import {useEffect,useLayoutEffect,useRef,useState} from 'react';
import {api,type Reply} from './api';
import {type Server} from './types';
import {External,copyToClipboard,isMac} from './ui';
import type {VoiceEvidence,VoiceLayer,VoicePlanView,VoiceStatus} from './content-types';

// 語音嚮導：五步，每步標明「在哪台電腦做」。進度一律從後端讀（已裝、設定檔、測試紀錄），
// 所以返回、重開頁面或等第一次開機後都能接著做；不會默默重裝或改掉既有設定。
// 平台不改防火牆或路由器；朋友那邊的結果只記成「使用者回報」，不會變成平台驗證。
const clean=(e:unknown)=>String(e).replace(/^Error: /,'');
type Step=1|2|3|4|5;
const steps:{n:Step;title:string;where:string}[]=[
 {n:1,title:'確認伺服器能不能用',where:'在開服電腦'},
 {n:2,title:'安裝語音模組',where:'在開服電腦'},
 {n:3,title:'設定語音埠',where:'在開服電腦'},
 {n:4,title:'給朋友的安裝指引',where:'在玩家電腦'},
 {n:5,title:'連線檢查與回報',where:'網路'},
];
const layerText:Record<VoiceLayer['state'],string>={unverified:'未驗證',ok:'通過',failed:'失敗',no_response:'沒有回應',error:'檢查出錯'};
const layerState=(l?:VoiceLayer)=>l?.source==='user'&&(l.state==='ok'||l.state==='failed')?(l.state==='ok'?'朋友回報：成功':'朋友回報：失敗'):layerText[l?.state??'unverified'];
const resultText={ok:'成功',failed:'失敗',not_tested:'沒測'} as const;
const netText={this_computer:'從開服這台電腦',lan:'同一個區網',wan:'外網',unknown:'不確定（不算區網或外網）'} as const;
const when=(ms?:number)=>ms?new Date(ms).toLocaleString('zh-TW',{hour12:false}):'';

/** 依後端狀態算出還沒完成的第一步（重開頁面就從這裡接著做）。 */
function firstOpen(st:VoiceStatus):Step{
 if(!st.supported)return 1;
 const inst=st.installed;
 if(!inst||inst.error||inst.disabled)return 2;
 const c=st.config;
 if(!c||c.error||!c.exists||c.ambiguous||c.conflicts?.length||st.port_warning)return 3;
 // 這次開機發過代號、或已有這次的朋友回報，才算給過指引（沒開機時發的舊代號不算）。
 if(!st.test_ids_current?.length&&!st.history?.some(h=>h.kind==='user_report'&&h.current))return 4;
 return 5;
}

export function VoicePanel({server,confirm,refresh,guard}:{server:Server;confirm:(title:string,text:string,yes?:string)=>Promise<boolean>;refresh:()=>Promise<void>;guard:(dirty:boolean,busy:boolean)=>void}){
 const [st,setSt]=useState<VoiceStatus|null>(null),[step,setStep]=useState<Step>(1),[busy,setBusy]=useState(false),[error,setError]=useState(''),[message,setMessage]=useState('');
 const [plan,setPlan]=useState<VoicePlanView|null>(null),[retry,setRetry]=useState<(()=>void)|null>(null);
 const [draft,setDraft]=useState<Record<string,string>>({}),[endpoint,setEndpoint]=useState(server.address??''),[share,setShare]=useState<{text:string;test_id:string;note?:string}|null>(null);
 const [probe,setProbe]=useState({host:'',port:''}),[report,setReport]=useState({test_id:'',network:'unknown',endpoint:'',tested_at:'',player_test:'not_tested',two_way:'not_tested'});
 const mounted=useRef(true),seq=useRef(0),picked=useRef(false),errRef=useRef<HTMLDivElement>(null),planRef=useRef<HTMLHeadingElement>(null),stepRef=useRef<HTMLHeadingElement>(null);
 const lastValues=useRef<NonNullable<VoiceStatus['config']>['values']>(undefined);
 const original=(k:string)=>st?.config?.values?.[k]??'';
 const dirty=!!st?.config&&Object.keys(draft).some(k=>draft[k]!==original(k));
 useEffect(()=>{guard(dirty,busy);return()=>guard(false,false)},[dirty,busy,guard]);
 useEffect(()=>{if(error)errRef.current?.focus()},[error]);
 useEffect(()=>{if(plan)planRef.current?.focus()},[plan]);
 const load=async(savedDraft:Record<string,string>={})=>{const n=++seq.current;const r=await api<VoiceStatus>('/api/voice/status',{id:server.id});if(r.error)throw Error(r.error);if(!mounted.current||n!==seq.current)return;
  setSt(r);
  if(r.config?.values){
   const values=r.config.values,previous=lastValues.current;
   lastValues.current=values;
   setDraft(current=>Object.fromEntries(['port','force_voice_chat','bind_address','voice_host'].map(key=>{
    const edited=current[key]!==undefined&&current[key]!== (previous?.[key]??'')&&current[key]!==savedDraft[key];
    return [key,edited?current[key]:(values[key]??'')];
   })));
  }
  setProbe(p=>p.host||p.port?p:{host:r.config?.public_endpoint?.host??'',port:String(r.config?.public_endpoint?.port??r.config?.effective?.port??'')});
  setReport(p=>({...p,test_id:p.test_id&&r.test_ids?.includes(p.test_id)?p.test_id:(r.test_ids_current?.at(-1)??'')}));
  if(!picked.current){picked.current=true;setStep(firstOpen(r))}};
 const reload=(savedDraft?:Record<string,string>)=>load(savedDraft).catch(e=>{if(mounted.current)setError(clean(e))});
 useEffect(()=>{mounted.current=true;picked.current=false;void reload();return()=>{mounted.current=false}},[server.id]);
 // 換檔結束、開關機後重讀狀態（安裝結果、設定檔是否產生、這次開機的語音服務）。
 // 只有「這一頁按確認開始的換檔」結束時才顯示結果；別的工作（插件、Java）或舊訊息不會在這裡重播。
 const mark=`${server.maintenance?.busy}|${server.maintenance?.text??''}|${server.state}`,prior=useRef(mark),ours=useRef<{action:'install'|'configure';draft:Record<string,string>}|null>(null);
 useEffect(()=>{if(prior.current!==mark&&!server.maintenance?.busy){const m=server.maintenance,a=ours.current;
   if(a&&m){ours.current=null;if(m.ok===false&&m.text){setError(m.text);setRetry(()=>()=>preview(a.action))}else if(m.text)setMessage(m.text)}void reload(m?.ok===true?a?.draft:undefined)}prior.current=mark},[mark]);
 const task=async(fn:()=>Promise<void>,again?:()=>void)=>{setBusy(true);setError('');setMessage('');setRetry(null);try{await fn()}catch(e){if(mounted.current){setError(clean(e));if(again)setRetry(()=>again)}}finally{if(mounted.current)setBusy(false)}};
 const focusStep=useRef(false);
 useLayoutEffect(()=>{if(focusStep.current){focusStep.current=false;stepRef.current?.focus()}},[step]);
 const go=(n:Step)=>{focusStep.current=true;setStep(n);setPlan(null);if(n===step){focusStep.current=false;stepRef.current?.focus()}};

 // 變更清單關掉後，焦點回到開清單的按鈕（按鈕暫時不能按就回到步驟標題），不會掉到頁面最上面。
 const refocusTo=useRef<'install'|'configure'|null>(null);
 useLayoutEffect(()=>{const a=refocusTo.current;if(plan||busy||!a)return;refocusTo.current=null;const b=document.getElementById(a==='install'?'voice-install-check':'voice-config-check') as HTMLButtonElement|null;if(b&&!b.disabled)b.focus();else stepRef.current?.focus()},[plan,busy]);
 const refocus=(a:'install'|'configure')=>{refocusTo.current=a};
 const inv=!!st?.inventory_only||server.adopt?.mode==='inventory_only';
 const stopped=server.state==='stopped';
 const locked=busy||!st||inv||!!server.maintenance?.busy||!!server.backup_busy||!!st?.transaction;
 const inst=st?.installed&&!st.installed.error?st.installed:null,cfg=st?.config;

 const preview=(action:'install'|'configure')=>{const run=()=>void task(async()=>{setPlan(null);
   const values=Object.fromEntries(Object.entries(draft).filter(([k,v])=>v!==original(k)).map(([k,v])=>[k,k==='force_voice_chat'?v==='true':v]));
   const r=await api<VoicePlanView>('/api/voice/plan',{id:server.id,action,...(action==='configure'?{values}:{})});if(r.error)throw Error(r.error);setPlan(r)},run);run()};
 const apply=async()=>{if(!plan)return;const p=plan,label=p.action==='install'?'安裝語音模組':'寫入語音設定';
  if(!await confirm(`確認${label}？`,p.action==='install'?'會從 Modrinth 下載並核對檔案，放進開服電腦的伺服器資料夾。請先確認伺服器已關機；裝好後要正常開機一次，語音設定檔才會產生。':'只改你選的語音設定，其他內容原樣保留，舊檔留在換檔備份。請先確認伺服器已關機；改完重開伺服器才生效，之前的連線檢查結果會失效。',`確認${label}`))return;
  await task(async()=>{const r=await api('/api/voice/apply',{id:server.id,action:p.action,token:p.token,confirm:true});setPlan(null);if(r.error)throw Error(`${r.error}（請按「重試」重新產生變更清單再確認）`);
   const submitted=Object.fromEntries((p.notes?.changes??[]).map(({key})=>[key,draft[key]]));
   ours.current={action:p.action,draft:submitted};setMessage(`已開始${label}，完成後畫面會更新。`);refocus(p.action);await refresh()},()=>preview(p.action))};
 const cancel=()=>{const a=plan?.action;setPlan(null);setMessage('已取消，沒有變更任何檔案');if(a)refocus(a)};

 const makeShare=()=>void task(async()=>{const t=await api<Reply&{test_id:string;note?:string}>('/api/voice/test_id',{id:server.id});if(t.error)throw Error(t.error);
  const r=await api<Reply&{text:string}>('/api/voice/share',{id:server.id,endpoint:endpoint.trim(),test_id:t.test_id});if(r.error)throw Error(r.error);
  setShare({text:r.text,test_id:t.test_id,note:t.note});setReport(p=>({...p,test_id:t.test_id}));await reload()});
 const runProbe=()=>void task(async()=>{const port=probe.port.trim();const r=await api<Reply&{entry:VoiceEvidence}>('/api/voice/probe',{id:server.id,host:probe.host.trim(),...(port?{port}:{})});if(r.error)throw Error(r.error);
  setMessage(r.entry.state==='responded'?'平台檢測完成：從這台電腦收到語音服務的回應（不代表外網玩家一定連得到）。':`平台檢測完成：${r.entry.detail??''}`);await reload()});
 const sendReport=()=>void task(async()=>{const b:Record<string,unknown>={id:server.id,test_id:report.test_id,network:report.network,player_test:report.player_test,two_way:report.two_way};
  if(report.endpoint.trim())b.endpoint=report.endpoint.trim();if(report.tested_at)b.tested_at=report.tested_at;
  const r=await api('/api/voice/report',b);if(r.error)throw Error(r.error);setMessage('已記錄朋友的測試結果（標成使用者回報）。');await reload()});

 const where=(n:Step)=>steps[n-1].where;
 const pill=(n:Step,done:boolean)=><button key={n} className={'b voice-step'+(step===n?' pri':'')} aria-current={step===n?'step':undefined} disabled={busy} onClick={()=>go(n)}><span>{n}. {steps[n-1].title}</span><small>{where(n)}{done?' · 已完成':''}</small></button>;
 const done=(n:Step)=>!!st&&firstOpen(st)>n;
 const layer=(name:string,l:VoiceLayer|undefined,extra?:string)=><li key={name}><b>{name}</b><span className={'check-state '+(l?.state==='ok'&&l.source!=='user'?'ok':l?.state==='unverified'||!l||l.source==='user'&&l.state==='ok'?'warning':'error')}>{layerState(l)}</span><p>{l&&l.state!=='unverified'?`${l.label??''} · ${when(l.at)}${l.endpoint?` · ${l.endpoint}`:''}${l.test_id?` · 代號 ${l.test_id}`:''}`:extra??'還沒有這次設定與這次開機的結果。'}</p></li>;

 if(!st)return <div className="voice-panel"><div ref={errRef} tabIndex={-1} role="alert" id="voice-error" className={error?'manage-error':''}>{error}</div>{!error?<p role="status">正在讀取語音狀態…</p>:<div className="manage-actions"><button className="b" id="voice-reload" onClick={()=>{setError('');void reload()}}>重新讀取</button></div>}</div>;
 return <div className="voice-panel">
  <div ref={errRef} tabIndex={-1} role="alert" aria-live="assertive" id="voice-error" className={error?'manage-error':''}>{error}{error&&retry&&<> <button className="lnk" disabled={busy} onClick={()=>retry()}>重試</button></>}</div>
  <p role="status" id="voice-message" className={message?'manage-feedback':''}>{message}</p>
  {server.maintenance?.busy&&server.maintenance.text&&<p role="status">{server.maintenance.text}</p>}
  <p id="voice-env">遊戲內語音使用 Simple Voice Chat：開服電腦裝伺服器端，每位玩家在自己電腦裝 Fabric 版。這台是 <b>{st.loader?st.loader[0].toUpperCase()+st.loader.slice(1):'類型不明'} {st.minecraft||'（版本不明）'}</b>（依伺服器資料夾判定）。</p>
  {inv&&<p role="status" id="voice-inventory">這台是「只登記盤點」：只能看語音狀態，平台不安裝、不改設定。</p>}
  {st.transaction&&<p role="alert">{st.transaction.blocked}</p>}
  {st.supported&&<nav className="voice-steps" aria-label="語音設定步驟">{steps.map(s=>pill(s.n,done(s.n)))}</nav>}
  <section className="voice-body" aria-labelledby="voice-step-h"><h4 id="voice-step-h" ref={stepRef} tabIndex={-1}>{step}. {steps[step-1].title}<small className="voice-where">{where(step)}</small></h4>

  {step===1&&(st.supported?<div id="voice-step-1"><p>這台可以用語音一鍵設定：伺服器端裝 {st.loader==='paper'?'Paper 插件版':'Fabric 模組版'}，玩家端一律裝 Fabric 版，兩邊版本要一樣。</p><p className="sub">開服這台電腦不需要麥克風或耳機；麥克風、耳機與按鍵設定都在玩家自己的電腦上。</p><div className="manage-actions"><button className="b pri" onClick={()=>go(2)}>下一步：安裝語音模組</button></div></div>
   :<div id="voice-manual"><p>{st.manual?.text??'這台伺服器目前沒有語音一鍵設定。'}</p><p className="sub">一鍵流程只支援「Paper 或 Fabric 伺服器＋玩家用 Fabric」。Forge、NeoForge、原版或其他玩家載入器，請照官方說明手動安裝；平台不提供專用按鈕，避免裝錯版本。</p>{st.manual?.help_url&&<External url={st.manual.help_url}>開啟 Simple Voice Chat 官方安裝說明</External>}</div>)}

  {step===2&&st.supported&&<div id="voice-step-2">
   {st.installed?.error?<p role="alert" id="voice-installed-error">讀不到已裝的語音模組：{st.installed.error}。平台不會自動重裝或覆蓋；請先人工檢查 {st.loader==='paper'?'plugins':'mods'} 資料夾。</p>
   :inst?<><p id="voice-installed">這台已經有 Simple Voice Chat {inst.svc_version??inst.version}（{inst.filename}）。平台不會重裝或換版本；玩家端會配合這個版本。</p>
     {inst.disabled&&<p role="alert">它目前在停用區，伺服器不會載入；請到「插件管理」啟用後再回來。</p>}
     {!!inst.duplicates?.length&&<p role="alert">另外還找到 {inst.duplicates.map(d=>d.filename).join('、')}：同時放兩份可能互相衝突，請自己留一份。</p>}
     <div className="manage-actions"><button className="b pri" onClick={()=>go(3)}>下一步：設定語音埠</button></div></>
   :<><p>會從 Modrinth 下載和玩家端相同版本的 Simple Voice Chat，放進這台的 {st.loader==='paper'?'plugins':'mods'} 資料夾。先看變更清單，按確認才會下載。</p>
     {st.port_warning&&<p role="status">{st.port_warning}</p>}
     <div className="manage-actions"><button className="b pri" id="voice-install-check" disabled={locked} onClick={()=>preview('install')}>檢查安裝內容</button></div></>}
  </div>}

  {step===3&&st.supported&&<div id="voice-step-3">
   {!inst?<p>請先完成第 2 步安裝語音模組。</p>
   :cfg?.error?<p role="alert" id="voice-config-error">讀不到語音設定檔：{cfg.error}。重新開機不一定能解決，平台也不會改寫；請先人工檢查這個檔案。</p>
   :!cfg?.exists?<p id="voice-first-start" role="status">語音設定檔還沒產生（{cfg?.path}）。請先正常開機一次，讓 Simple Voice Chat 自己產生設定，再正常關機後回到這裡。平台不會搶先建立設定檔。</p>
   :cfg.ambiguous?<p role="alert">{cfg.ambiguous}，平台不會改寫；請先人工整理 {cfg.path}。</p>
   :<><p>目前生效：語音用 UDP <b>{cfg.effective.port??'（看不懂）'}</b>{cfg.effective.port_source==='game_port'?'（設定是 -1：跟遊戲埠同號）':cfg.effective.port_source==='default'?'（預設值）':''}，監聽 {cfg.effective.bind_address==='*'?'所有位址':cfg.effective.bind_address}{cfg.effective.bind_source==='server-ip'?'（沿用 server-ip）':''}；強制語音{cfg.effective.force_voice_chat?'開':'關'}。</p>
     {st.port_warning&&<p role="alert">{st.port_warning}</p>}
     {cfg.conflicts.map(c=><p role="alert" key={c.kind+c.port}>{c.text}</p>)}
     {cfg.notes.map(n=><p className="sub" key={n}>{n}</p>)}
     <fieldset disabled={locked||!!plan}>
      <label className="manage-field"><span>語音埠（UDP）<small>保留目前值就不會改。填 -1 代表跟遊戲埠同號。{st.suggested_port?`建議可用：${st.suggested_port}。`:''}</small></span><input id="voice-port" value={draft.port??''} inputMode="numeric" onChange={e=>setDraft(d=>({...d,port:e.target.value}))}/></label>
      {st.suggested_port&&String(st.suggested_port)!==draft.port&&<button className="lnk" onClick={()=>setDraft(d=>({...d,port:String(st.suggested_port)}))}>改用建議的 {st.suggested_port}</button>}
      <label className="manage-field"><span>強制語音<small>開啟後，沒裝語音模組的玩家會被擋在伺服器外。</small></span><select id="voice-force" value={draft.force_voice_chat??''} onChange={e=>setDraft(d=>({...d,force_voice_chat:e.target.value}))}>{!['true','false'].includes(draft.force_voice_chat??'')&&<option value={draft.force_voice_chat??''}>保留目前值：{draft.force_voice_chat||'未設定'}</option>}<option value="false">關（建議）</option><option value="true">開</option></select></label>
      <details><summary>進階：監聽位址與對外語音位址</summary>
       <label className="manage-field"><span>監聽位址（bind_address）<small>留空＝跟 server.properties 的 server-ip（server-ip 是 127.0.0.1 這類本機位址時，會改聽所有位址）；填 * 或這台電腦的一個 IP。</small></span><input id="voice-bind" value={draft.bind_address??''} onChange={e=>setDraft(d=>({...d,bind_address:e.target.value}))} spellCheck={false}/></label>
       <label className="manage-field"><span>對外語音位址（voice_host）<small>只有玩家要連的語音位址跟遊戲位址不同（例如轉發到別的埠）才填。</small></span><input id="voice-host" value={draft.voice_host??''} onChange={e=>setDraft(d=>({...d,voice_host:e.target.value}))} spellCheck={false}/></label>
      </details>
     </fieldset>
     <div className="manage-actions"><button className="b" disabled={busy||!dirty||!!plan} onClick={()=>setDraft(Object.fromEntries(Object.keys(draft).map(k=>[k,original(k)])))}>還原成目前設定</button><button className="b pri" id="voice-config-check" disabled={locked||!dirty||!!plan} onClick={()=>preview('configure')}>檢查設定變更</button>{!dirty&&<button className="b" onClick={()=>go(4)}>不改，下一步</button>}</div></>}
  </div>}

  {step===4&&st.supported&&<div id="voice-step-4">
   <p>這一步在<b>每位玩家自己的電腦</b>做。平台只產生一段文字給你複製，不會寄送，也不會改朋友的電腦。</p>
   <label className="manage-field"><span>朋友加入伺服器時填的位址<small>就是多人遊戲 →「新增伺服器」要填的那個；不要填語音埠。</small></span><input id="voice-endpoint" value={endpoint} onChange={e=>setEndpoint(e.target.value)} placeholder="例如 mc.example.com 或 203.0.113.5:25565" spellCheck={false} autoComplete="off"/></label>
   <div className="manage-actions"><button className="b pri" id="voice-share" disabled={busy||inv||!endpoint.trim()} onClick={makeShare}>產生測試代號與玩家指引</button></div>
   {share&&<><p role="status" id="voice-test-id">測試代號 <b>{share.test_id}</b>：請朋友測完把代號和結果告訴你，再到第 5 步記錄。</p>{share.note&&<p className="sub" id="voice-test-id-note">{share.note}</p>}<textarea id="voice-share-text" className="voice-share" readOnly value={share.text} rows={14} aria-label="給朋友的安裝指引"/><div className="manage-actions"><button className="b" onClick={()=>void copyToClipboard(share.text).then(ok=>setMessage(ok?'已複製，請自己貼給朋友。':'複製失敗，請手動選取文字。'))}>複製指引</button></div></>}
   <h4>玩家電腦的麥克風權限</h4>
   {(isMac?['mac','win']:['win','mac']).map(k=>k==='win'?<p key="win" id="voice-win"><b>Windows：</b>設定 → 隱私權與安全性 → 麥克風 → 開啟「允許桌面應用程式存取麥克風」。進遊戲後按 V 選麥克風、耳機並試聽。</p>:<p key="mac" id="voice-mac"><b>Mac：</b>系統設定 → 隱私權與安全性 → 麥克風 → 允許你用的啟動器（或 Java）。第一次開語音時系統會詢問，請按允許；之後改了權限要重開遊戲。</p>)}
   <p className="sub">平台無法檢查朋友電腦上的設定，所以這裡不會替玩家端打勾。</p>
  </div>}

  {step===5&&st.supported&&<div id="voice-step-5">
   <p>下面每一項分開看：哪一項通過，就只代表那一項。平台檢測只能從開服這台電腦送出，不能證明外網玩家連得到；區網、外網與雙向通話只能由朋友實測、你來回報。</p>
   <ul className="preflight-list" id="voice-layers">
    <li><b>1. 下載安裝</b><span className={'check-state '+(inst?'ok':'warning')}>{inst?'已安裝':'未安裝'}</span><p>{inst?`檔案檢查：${inst.filename}（${inst.svc_version??inst.version}）`:'還沒有在這台找到 Simple Voice Chat。'}</p></li>
    <li><b>2. 語音服務（這次開機）</b><span className={'check-state '+(st.service?.state==='started'?'ok':st.service?.state==='failed'?'error':'warning')}>{st.service?.state==='started'?'已啟動':st.service?.state==='failed'?'出錯':'未確認'}</span><p>主控台紀錄：{st.service?.text}{st.service?.port?`（UDP ${st.service.port}）`:''}</p></li>
    {layer('3. 本機 UDP',st.layers?.local_udp,'還沒有這次開機的平台檢測結果。')}
    {layer('4a. 區網玩家',st.layers?.lan)}
    {layer('4b. 外網玩家',st.layers?.wan)}
    {layer('5. 雙向通話',st.layers?.two_way)}
   </ul>
   {!!st.evidence_notes?.length&&<div id="voice-evidence-notes" role="status">{st.evidence_notes.map(n=><p className="sub" key={n}>{n}</p>)}</div>}
   {!!st.layers?.stale&&<p className="sub">有 {st.layers.stale} 筆舊結果（版本、語音埠、位址改過，或伺服器重開過）不算進上面的狀態，留在下面的紀錄供參考。</p>}
   <h4>從這台電腦檢查語音服務</h4>
   <p className="sub">送三次語音服務的檢測封包（最多 5 秒）。沒有回應時平台無法判斷原因（服務沒啟動、allow_pings 關掉、埠不對、或中間被擋都有可能）。外網朋友要連進來，通常要在路由器把 UDP {cfg?.effective?.port??''} 轉到這台電腦，Windows 防火牆也要允許 Java 使用 UDP；平台不會自動改防火牆或路由器。</p>
   <div className="voice-probe"><label className="manage-field"><span>主機<small>留空＝這台電腦自己（127.0.0.1）。</small></span><input id="voice-probe-host" value={probe.host} onChange={e=>setProbe(p=>({...p,host:e.target.value}))} spellCheck={false}/></label><label className="manage-field"><span>UDP 埠</span><input id="voice-probe-port" value={probe.port} inputMode="numeric" onChange={e=>setProbe(p=>({...p,port:e.target.value}))}/></label></div>
   {!st.running&&<p role="status" id="voice-probe-need-run">伺服器沒有在執行：開機後才能檢查。</p>}
   <div className="manage-actions"><button className="b" id="voice-probe" disabled={busy||!st.running} onClick={runProbe}>從這台電腦檢查</button><button className="b" disabled={busy} onClick={()=>void task(load)}>重新讀取狀態</button></div>
   <h4>記錄朋友的測試結果</h4>
   <p className="sub">這裡填的是你轉述朋友的結果，會標成「使用者回報」，平台不會當成自己驗證過。網路不確定就選「不確定」，不會算成外網通過。</p>
   <p className="sub">標「舊代號」的是伺服器沒開時、或改設定／重開前發的代號：用它回報會記下來，但不算進目前狀態。</p>
   <fieldset className="voice-report" disabled={busy||inv}>
    <label className="manage-field"><span>測試代號</span><select id="voice-report-id" value={report.test_id} onChange={e=>setReport(r=>({...r,test_id:e.target.value}))}><option value="">請選擇</option>{[...(st.test_ids??[])].reverse().map(t=><option key={t} value={t}>{t}{st.test_ids_current?.includes(t)?'':'（舊代號）'}</option>)}</select></label>
    <label className="manage-field"><span>朋友的網路</span><select id="voice-report-net" value={report.network} onChange={e=>setReport(r=>({...r,network:e.target.value}))}><option value="unknown">不確定</option><option value="lan">跟開服電腦同一個區網</option><option value="wan">外網（不同地方的網路）</option></select></label>
    <label className="manage-field"><span>朋友連的位址<small>選填。</small></span><input id="voice-report-endpoint" value={report.endpoint} onChange={e=>setReport(r=>({...r,endpoint:e.target.value}))} spellCheck={false}/></label>
    <label className="manage-field"><span>測試時間<small>選填。</small></span><input id="voice-report-time" type="datetime-local" value={report.tested_at} onChange={e=>setReport(r=>({...r,tested_at:e.target.value}))}/></label>
    <label className="manage-field"><span>朋友有沒有連上語音</span><select id="voice-report-player" value={report.player_test} onChange={e=>setReport(r=>({...r,player_test:e.target.value}))}><option value="not_tested">沒測</option><option value="ok">有連上</option><option value="failed">連不上</option></select></label>
    <label className="manage-field"><span>雙方能互相聽到嗎</span><select id="voice-report-two" value={report.two_way} onChange={e=>setReport(r=>({...r,two_way:e.target.value}))}><option value="not_tested">沒測</option><option value="ok">可以</option><option value="failed">不行</option></select></label>
    <div className="manage-actions"><button className="b pri" id="voice-report-send" disabled={!report.test_id} onClick={sendReport}>記錄這次回報</button></div>
   </fieldset>
   {!!st.history?.length&&<><h4>檢查與回報紀錄</h4><ul className="backup-list voice-history" id="voice-history">{[...st.history].reverse().map((h,i)=><li key={i}><div><b>{h.label}</b>{!h.current&&<span className="plugin-load">舊結果</span>}{h.kind==='platform_probe'&&h.matches_server===false&&<span className="plugin-load">不是這台的語音埠，不算數</span>}<small>{when(h.at)}{h.test_id?` · 代號 ${h.test_id}`:''} · {netText[h.network??'unknown']}{h.endpoint?` · ${h.endpoint}`:''}{h.tested_at?` · 測試時間 ${h.tested_at}`:''}</small><small>{h.kind==='platform_probe'?(h.state==='responded'?`收到回應${h.rtt_ms!=null?`（約 ${h.rtt_ms} 毫秒）`:''}`:h.detail):`連上語音：${resultText[h.player_test??'not_tested']} · 互相聽到：${resultText[h.two_way??'not_tested']}`}</small></div></li>)}</ul></>}
  </div>}

  {plan&&<section className="update-notes plugin-plan voice-plan" aria-labelledby="voice-plan-h"><h4 id="voice-plan-h" ref={planRef} tabIndex={-1}>確認{plan.action==='install'?'安裝語音模組':'語音設定變更'}<small className="voice-where">在開服電腦</small></h4>
   {plan.action==='install'?<><p>{plan.text}</p>{plan.port_warning&&<p role="status">{plan.port_warning}</p>}<ul>{(plan.plan?.files??[]).map(f=><li key={f.filename}><code>{f.filename}</code></li>)}{(plan.plan?.changes??[]).filter(c=>c.relative_path).map(c=><li key={c.relative_path}><code>{c.relative_path}</code></li>)}</ul></>
   :<><ul>{(plan.notes?.changes??[]).map(c=><li key={c.key}><code>{c.key}</code>：{c.from??'（沒有）'} → {c.to}</li>)}</ul>{plan.notes?.warning&&<p>{plan.notes.warning}</p>}</>}
   {!stopped&&<p role="status" id="voice-need-stop">伺服器開著：請先關機再按確認。</p>}
   <div className="manage-actions"><button className="b" id="voice-plan-cancel" onClick={cancel}>取消，不做變更</button><button className="b pri" id="voice-plan-apply" disabled={locked||!stopped} onClick={()=>void apply()}>確認{plan.action==='install'?'安裝':'寫入'}</button></div>
  </section>}
  </section>
 </div>
}
