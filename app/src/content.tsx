import {useEffect,useRef,useState} from 'react';
import {api} from './api';
import {type Server} from './types';
import {External} from './ui';
import {pickPluginJar} from './desktop';
import './content.css';
import type {LoadState,PlanKind,PluginHit,PluginList,PluginPlan,PluginUpdate,RunState} from './content-types';

// 插件管理：伺服器類型與版本由後端從實際資料夾判定，畫面只顯示、不讓使用者改。
// 所有變更都先產生變更清單（後端代號），按確認才換檔；取消不寫任何東西。
// 範例路徑依作業系統：Mac 顯示 Windows 磁碟路徑會讓人看不懂（Mac 驗收發現）
const jarExample=typeof navigator!=='undefined'&&/Mac/i.test(navigator.userAgent)?'例如 /Users/你/Downloads/SomePlugin.jar':'例如 C:\\Users\\你\\Downloads\\SomePlugin.jar';
const loadText:Record<LoadState,string>={loaded:'這次開機已載入',failed:'載入失敗',unconfirmed:'無法確認是否載入',pending_restart:'待重開後確認',starting:'開機中',not_started:'尚未由平台開機'};
const runText:Record<RunState,string>={pending_restart:'有插件檔已換好，要重開伺服器才會載入。安裝或更新後第一次開機前，平台會先快照 plugins 資料夾與伺服器設定。',not_started:'這次平台還沒開過這台；插件有沒有載入成功，要開機後才知道。',ready:'',starting:'伺服器開機中，載入結果還在更新。',stopped_before_ready:'上次開機沒有完成（沒看到 Ready），插件載入結果無法確認。',log_rotated:'伺服器開著，但這次開機的訊息已超出平台保留的主控台紀錄，插件載入結果無法確認。'};
const opText={replace:'放入或換新',park:'移到停用區',restore:'移回 plugins'};
const applyText:Record<PlanKind,string>={install:'會先從 Modrinth 下載並核對 SHA-512，全部就緒才放進 plugins。',update:'會先下載並核對新版，全部就緒才換掉舊 JAR；舊檔留在換檔備份，插件資料不會被改回。',import:'會把你選的檔案複製進 plugins，原檔不動。',disable:'JAR 會移到停用區，插件的設定與資料留在原處。',enable:'JAR 會從停用區移回 plugins。'};
const mb=(n?:number|null)=>((n??0)/1048576).toFixed(1);
const clean=(e:unknown)=>String(e).replace(/^Error: /,'');

/** 依伺服器類型決定管理頁那一格叫什麼：Paper 插件、Fabric／Forge／NeoForge 模組、原版兩者都不能裝。版本未知的舊伺服器維持「模組管理」。 */
export function contentTab(s:Server):'插件管理'|'模組管理'|'模組與插件'{
 const loader=(s.loader??'').toLowerCase();
 if(loader==='paper'||/·\s*paper/i.test(s.version))return '插件管理';
 if(s.modded||['fabric','forge','neoforge'].includes(loader))return '模組管理';
 return (loader===''||loader==='vanilla')&&s.version&&s.version!=='版本未知'?'模組與插件':'模組管理';
}

/** 原版：不能裝插件或模組，說明要換哪種伺服器。 */
export function VanillaContentPanel(){
 return <p id="content-vanilla">原版伺服器不能載入插件或模組。想裝插件請建立 Paper 伺服器；想裝模組請建立 Fabric（或 Forge、NeoForge）伺服器。平台不會把原版世界自動轉成其他類型。</p>
}

type Preview={kind:PlanKind;label:string;route:string;extra:Record<string,unknown>};
const planText:Record<PlanKind,string>={install:'確認並停服後才會下載、核對與換檔。',update:'確認並停服後才會下載、核對與換檔。',import:'確認並停服後才會把檔案複製進 plugins。',disable:'確認並停服後才會把 JAR 移到停用區。',enable:'確認並停服後才會把 JAR 移回 plugins。'};
export function PluginPanel({server,confirm,refresh,guard}:{server:Server;confirm:(title:string,text:string,yes?:string)=>Promise<boolean>;refresh:()=>Promise<void>;guard:(dirty:boolean,busy:boolean)=>void}){
 const [list,setList]=useState<PluginList|null>(null),[loading,setLoading]=useState(true),[busy,setBusy]=useState(false),[error,setError]=useState(''),[message,setMessage]=useState('');
 const [query,setQuery]=useState(''),[searched,setSearched]=useState(''),[hits,setHits]=useState<PluginHit[]|null>(null),[source,setSource]=useState(''),[updates,setUpdates]=useState<PluginUpdate[]|null>(null);
 const [plan,setPlan]=useState<(Preview&{view:PluginPlan})|null>(null),[retry,setRetry]=useState<Preview|null>(null);
 const mounted=useRef(true),errRef=useRef<HTMLDivElement>(null),planRef=useRef<HTMLHeadingElement>(null),msgRef=useRef<HTMLParagraphElement>(null);
 const seq=useRef(0),trigger=useRef<HTMLElement|null>(null),applied=useRef<{p:Preview;text:string}|null>(null);
 useEffect(()=>{guard(false,busy);return()=>guard(false,false)},[busy,guard]);
 useEffect(()=>{if(error)errRef.current?.focus()},[error]);
 useEffect(()=>{if(plan)planRef.current?.focus()},[plan]);
 // 預覽區關掉後，焦點回到原本按的按鈕；按鈕不在了就移到結果訊息。
 const restoreFocus=()=>requestAnimationFrame(()=>{const t=trigger.current;if(t?.isConnected&&!(t as HTMLButtonElement).disabled)t.focus();else msgRef.current?.focus()});
 const fetchList=async()=>{const n=++seq.current;setLoading(true);try{const r=await api<PluginList>('/api/plugins/list',{id:server.id});if(r.error)throw Error(r.error);if(mounted.current&&n===seq.current)setList(r)}finally{if(mounted.current&&n===seq.current)setLoading(false)}};
 const reload=()=>fetchList().catch(e=>{if(mounted.current)setError(clean(e))});
 useEffect(()=>{mounted.current=true;void reload();return()=>{mounted.current=false}},[server.id]);
 // 換檔結束、開關機後重讀：載入結果只看這次由平台開機的主控台訊息。換檔很快時輪詢可能看不到「忙碌中」，所以維護訊息文字變了也重讀。
 // 這個面板送出的換檔在背景失敗時，當成錯誤宣告、可重試；成功就清掉舊的搜尋與更新結果。
 const mark=`${server.maintenance?.busy}|${server.maintenance?.text??''}|${server.state}`,prior=useRef(mark);
 useEffect(()=>{const m=server.maintenance;if(prior.current!==mark&&!m?.busy){const a=applied.current;
  if(a&&m&&m.text!==a.text){applied.current=null;if(m.ok===false){setMessage('');setRetry(a.p);setError(`${m.text}（可按「重試」重新檢查變更清單）`)}else{setError('');setHits(null);setUpdates(null);setMessage(m.text)}}
  void reload()}prior.current=mark},[mark]);
 const task=async(fn:()=>Promise<void>)=>{setBusy(true);setError('');setMessage('');setRetry(null);try{await fn()}catch(e){if(mounted.current)setError(clean(e))}finally{if(mounted.current)setBusy(false)}};
 const env=list?.target;
 const preview=(p:Preview)=>{if(document.activeElement instanceof HTMLElement&&!document.activeElement.closest('.plugin-plan,#plugin-error'))trigger.current=document.activeElement;
  return task(async()=>{setPlan(null);setRetry(p);const r=await api<PluginPlan>(p.route,{id:server.id,platform:env?.platform,minecraft:env?.minecraft,...p.extra});if(r.error)throw Error(r.error);setRetry(null);setPlan({...p,view:r})})};
 // 重試匯入要用欄位裡「現在」的路徑，不重送舊的。
 const again=(p:Preview)=>void preview(p.kind==='import'?{...p,extra:{source_path:source.trim()}}:p);
 const inv=!!list?.inventory_only||server.adopt?.mode==='inventory_only';
 const locked=busy||loading||inv||!list||!!server.maintenance?.busy||!!server.backup_busy||!!list?.transaction;
 const stopped=server.state==='stopped';
 const apply=async()=>{if(!plan)return;const p=plan;if(!await confirm(`確認${p.label}？`,`${applyText[p.kind]}換好後要重開伺服器才生效。請確認伺服器已關機。`,`確認${p.label}`))return;
  await task(async()=>{setPlan(null);setRetry(p);const r=await api('/api/plugins/apply',{id:server.id,token:p.view.token,confirm:true});if(r.error)throw Error(`${r.error}（變更清單已作廢，可按「重試」重新檢查）`);
   setRetry(null);applied.current={p,text:server.maintenance?.text??''};setMessage(`已開始${p.label}；完成後要重開伺服器才會載入。`);restoreFocus();await refresh()})};
 const cancel=()=>{setPlan(null);setMessage('已取消，沒有變更任何檔案');restoreFocus()};
 const load=(f:string)=>list?.load.plugins?.find(p=>p.filename===f);
 const badge=(f:string)=>{const l=load(f);return l?<span className={'plugin-load '+l.load} title={l.detail??undefined}>{loadText[l.load]}</span>:null};
 const active=[...(list?.managed.filter(m=>m.location!=='disabled').map(m=>({id:m.id,title:m.title,file:m.filename,version:m.version_number,missing:m.missing,source:`Modrinth · 平台管理${m.dependency?'（必要相依）':''}`,warn:m.missing?'檔案不見了':m.modified?'檔案和平台安裝時不同，不會自動更新':''}))??[]),
  ...(list?.unknown.map(u=>({id:u.id,title:u.identity??u.filename,file:u.filename,version:u.version??'',missing:false,source:u.imported?'本機匯入 · 不自動更新':u.kind==='mod'?'看起來是模組，Paper 不會載入':'來源不明 · 不自動配對或更新',warn:''}))??[])];
 const run=list?.load.state;
 return <div className="plugin-panel">
  <div ref={errRef} tabIndex={-1} role="alert" aria-live="assertive" id="plugin-error" className={error?'manage-error':''}>{error}{error&&retry&&<> <button className="lnk" disabled={busy} onClick={()=>again(retry)}>重試</button></>}</div>
  <p ref={msgRef} tabIndex={-1} role="status" id="plugin-message" className={message?'manage-feedback':''}>{message}</p>
  {server.maintenance?.busy&&server.maintenance.text&&<p role="status">{server.maintenance.text}</p>}
  {loading&&<p role="status">正在讀取插件清單…</p>}
  {env&&<p id="plugin-env">這台是 <b>Paper {env.minecraft}</b>（依伺服器資料夾判定，這裡不能換類型或版本）。只列出 Modrinth 上標示支援 Paper／Spigot／Bukkit、而且符合這個遊戲版本的插件。</p>}
  {inv&&<p role="status" id="plugin-inventory">這台是「只登記盤點」：只能看清單，平台不安裝、不更新、不停用插件。</p>}
  {list?.transaction&&<p role="alert">{list.transaction.blocked}</p>}
  {list?.load.error&&<p role="alert" id="plugin-run">讀不到這次開機的插件載入結果：{list.load.error}</p>}
  {run&&run!=='ready'&&<p role="status" id="plugin-run">{runText[run]}</p>}
  {run==='ready'&&<p className="sub" id="plugin-run">{list?.load.note}</p>}

  {plan&&<section className="update-notes plugin-plan" aria-labelledby="plugin-plan-h"><h4 id="plugin-plan-h" ref={planRef} tabIndex={-1}>確認{plan.label}</h4>
   <p>將變更 {plan.view.changes.length} 個檔案；{planText[plan.kind]}</p>
   <ul>{plan.view.changes.map(c=><li key={c.relative_path+c.operation}><code>{c.relative_path}</code> · {opText[c.operation]}{c.size?` · ${mb(c.size)} MB`:''}{c.source==='download'?' · 從 Modrinth 下載並核對':c.source==='local'?' · 複製你選的檔案':''}</li>)}</ul>
   {plan.view.notes.files&&<ul>{plan.view.notes.files.map(f=><li key={f.filename}>{f.title??f.filename} {f.from?`${f.from} → `:''}{f.to??f.version_number}{f.dependency?'（必要相依）':''}</li>)}</ul>}
   {plan.view.notes.file&&<p>插件身份：{plan.view.notes.file.identity} {plan.view.notes.file.version}（{plan.view.notes.file.filename}）</p>}
   {!!plan.view.notes.optional?.length&&<p className="sub">另有 {plan.view.notes.optional.length} 個可選相依沒有自動安裝。</p>}
   {plan.view.notes.warning&&<p>{plan.view.notes.warning}</p>}
   {plan.view.download_bytes>0&&<p>需要下載約 {mb(plan.view.download_bytes)} MB。</p>}
   <p className="sub">{plan.view.backup}</p>
   {!stopped&&<p role="status" id="plugin-need-stop">伺服器開著：請先關機再套用。</p>}
   <div className="manage-actions"><button className="b" id="plugin-plan-cancel" onClick={cancel}>取消，不做變更</button><button className="b pri" id="plugin-plan-apply" disabled={locked||!stopped} onClick={()=>void apply()}>確認{plan.label}</button></div>
  </section>}

  <h4>已安裝的插件</h4>
  {active.length?<ul className="backup-list plugin-list">{active.map(p=><li key={p.file}><div><b>{p.title}</b> {badge(p.file)}<small>{[p.file,p.version,p.source].filter(Boolean).join(' · ')}</small>{p.warn&&<small className="plugin-warn">{p.warn}</small>}{load(p.file)?.load==='failed'&&load(p.file)?.detail&&<small className="mono plugin-detail">{load(p.file)?.detail}</small>}</div>{!p.missing&&<button className="b" aria-label={`停用 ${p.title}…`} disabled={locked} onClick={()=>void preview({kind:'disable',label:`停用「${p.title}」`,route:'/api/plugins/action-plan',extra:{plugin_id:p.id,action:'disable'}})}>停用…</button>}</li>)}</ul>:!loading&&<p className="sub">plugins 資料夾裡還沒有插件。</p>}
  {!!list?.disabled.length&&<><h4>停用中</h4><p className="sub">停用的 JAR 放在 .mchub-disabled-plugins；設定與資料仍在 plugins 裡。</p><ul className="backup-list plugin-list">{list.disabled.map(d=>{const t=d.title??d.identity??d.filename;return <li key={d.filename}><div><b>{t}</b><small>{d.filename}{d.managed?' · 平台管理':''}</small></div><button className="b" aria-label={`啟用 ${t}…`} disabled={locked} onClick={()=>void preview({kind:'enable',label:`啟用「${t}」`,route:'/api/plugins/action-plan',extra:{plugin_id:d.id,action:'enable'}})}>啟用…</button></li>})}</ul></>}

  <div className="manage-actions"><button className="b" disabled={locked} onClick={()=>void task(async()=>{const r=await api<{updates:PluginUpdate[];error?:string}>('/api/plugins/updates',{id:server.id,platform:env?.platform,minecraft:env?.minecraft});if(r.error)throw Error(r.error);setUpdates(r.updates);const ok=r.updates.filter(u=>!u.error).length;
   if(r.updates.length&&r.updates.every(u=>u.error))throw Error('這次查不到任何插件的更新資訊（可能連不上 Modrinth），請稍後再試。');setMessage(ok?`找到 ${ok} 個可用更新`:'平台安裝的插件目前沒有相同遊戲版本的正式版更新')})}>檢查更新（只限平台安裝的）</button><button className="b" disabled={busy} onClick={()=>void task(fetchList)}>重新讀取清單</button></div>
  {updates&&updates.length>0&&<><ul>{updates.map(u=><li key={u.project_id}>{u.title} {u.error?`· 查不到：${u.error}`:`${u.current_version_number??''} → ${u.version_number??''}`}</li>)}</ul>{updates.some(u=>!u.error)&&<button className="b" disabled={locked} onClick={()=>void preview({kind:'update',label:'更新插件',route:'/api/plugins/update-plan',extra:{projects:updates.filter(u=>!u.error).map(u=>u.project_id)}})}>檢查更新變更清單</button>}</>}

  <h4>從 Modrinth 搜尋</h4>
  <form className="plugin-search" role="search" onSubmit={e=>{e.preventDefault();const q=query.trim();if(!q)return;void task(async()=>{setHits(null);const r=await api<{hits:PluginHit[];error?:string}>('/api/plugins/search',{id:server.id,platform:env?.platform,minecraft:env?.minecraft,query:q});if(r.error)throw Error(r.error);setSearched(q);setHits(r.hits)})}}><label className="manage-field"><span>搜尋插件<small>例如 LuckPerms、EssentialsX。結果只限這台的遊戲版本。</small></span><input id="plugin-query" value={query} disabled={inv} onChange={e=>setQuery(e.target.value)} autoComplete="off"/></label><button className="b" disabled={busy||inv||!list||!query.trim()}>搜尋</button></form>
  {hits&&(hits.length?<ul className="backup-list plugin-list" aria-label="搜尋結果">{hits.map(h=><li key={h.project_id}><div><b>{h.title}</b><small>{h.description}</small></div><button className="b" aria-label={`檢查安裝與相依：${h.title}`} disabled={locked} onClick={()=>void preview({kind:'install',label:`安裝「${h.title}」`,route:'/api/plugins/plan',extra:{project_id:h.project_id}})}>檢查安裝與相依</button></li>)}</ul>
   :<div role="status" id="plugin-empty"><p>Modrinth 上找不到符合 Paper {env?.minecraft} 的「{searched}」。可以換個關鍵字、<External url={`https://modrinth.com/plugins?q=${encodeURIComponent(searched)}&g=categories:paper&v=${encodeURIComponent(env?.minecraft??'')}`}>到 Modrinth 網站看看</External>，或用下面的「從本機匯入」安裝你已下載的 JAR。</p></div>)}

  <h4>從本機匯入</h4>
  <p className="sub">選你已下載、確認過來源的插件 JAR。平台會複製進 plugins（原檔不動），不會替它配對 Modrinth 或自動更新。</p>
  <div className="plugin-import"><label className="manage-field"><span>插件 JAR 的位置</span><input id="plugin-source" value={source} disabled={inv} onChange={e=>{setSource(e.target.value);if(plan?.kind==='import')setPlan(null)}} placeholder={jarExample} autoComplete="off" spellCheck={false}/></label><div className="manage-actions"><button className="b" disabled={busy||inv} onClick={()=>void pickPluginJar().then(p=>{if(p){setSource(p);if(plan?.kind==='import')setPlan(null)}}).catch(e=>setError(clean(e)))}>選擇檔案…</button><button className="b" id="plugin-import-check" disabled={locked||!source.trim()} onClick={()=>void preview({kind:'import',label:'從本機匯入',route:'/api/plugins/import-plan',extra:{source_path:source.trim()}})}>檢查匯入</button></div></div>

  {list&&<details id="plugin-recovery"><summary>出問題時怎麼復原</summary><p><b>換檔前的檔案：</b>{list.load.recovery?.files}</p><p><b>插件開機後寫入的資料：</b>{list.load.recovery?.data}</p>{list.checkpoints.length>0&&<ul>{list.checkpoints.map(c=><li key={c.path}><code>{c.path}</code> · {mb(c.bytes)} MB</li>)}</ul>}</details>}
 </div>
}
