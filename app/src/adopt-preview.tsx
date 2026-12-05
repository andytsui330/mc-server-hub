import {useEffect,useState} from 'react';
import {api,type Reply} from './api';

/** 加入現有伺服器前的唯讀預覽：後端只讀檔，畫面只顯示結果；真正加入時後端會再檢查一次。 */
export type AdoptPick={entry?:string;create_launch?:boolean};
type Entry={name:string;kind:string;loader:string;minecraft?:string|null};
type Inspect=Reply&{minecraft?:string|null;loader?:string|null;java_min?:number|null;entry?:string|null;mode?:'managed'|'inventory_only';reason?:string;
 coverage?:{covered:string[];uncovered:{name:string;why:string}[];backup_blocked?:string|null};entries?:Entry[];needs_entry?:boolean;already?:boolean;plugins?:number;
 launch?:{script?:string|null;new_script?:{name:string;preview:string;error?:string}|null;can_create?:boolean};warnings?:string[];evidence?:{field:string;source:string}[]};

const kindName=(e:Entry)=>e.kind==='vanilla'?'原版':e.loader||e.kind;

export function AdoptPreview({dir,onPick}:{dir:string;onPick:(p:AdoptPick)=>void}){
 // view 記下它是哪個資料夾＋入口的結果；換資料夾或入口後，舊結果不能拿來決定要不要建啟動檔
 const [view,setView]=useState<{key:string;v:Inspect}|null>(null),[entries,setEntries]=useState<Entry[]>([]),[entry,setEntry]=useState(''),[create,setCreate]=useState(false);
 const d=dir.trim(),key=d+'\n'+entry,current=view?.key===key?view.v:null;
 useEffect(()=>{setEntry('');setEntries([]);setView(null)},[dir]);
 useEffect(()=>{setCreate(false)},[dir,entry]);
 useEffect(()=>{
  if(!d)return;
  let cancelled=false;
  const timer=setTimeout(()=>void api<Inspect>('/api/adopt/inspect',{dir:d,...(entry?{entry}:{})}).then(v=>{if(cancelled)return;setView({key,v});if(v.needs_entry&&v.entries)setEntries(v.entries)}).catch(e=>{if(!cancelled)setView({key,v:{error:String(e)}})}),400);
  return()=>{cancelled=true;clearTimeout(timer)}
 },[key]);
 const canCreate=!!(create&&current&&!current.error&&current.launch?.can_create);
 useEffect(()=>{onPick({...(entry?{entry}:{}),...(canCreate?{create_launch:true}:{})})},[entry,canCreate]);
 if(!d)return null;
 const picker=entries.length>1&&<div className="f" role="radiogroup" aria-label="實際入口"><span>這個資料夾有多個伺服器 JAR，請選實際入口（平台不靠檔名或日誌猜）</span>{entries.map(e=><label key={e.name} className="check"><input type="radio" name="adopt-entry" value={e.name} checked={entry===e.name} onChange={()=>setEntry(e.name)}/><span>{e.name}（{kindName(e)}{e.minecraft?' '+e.minecraft:''}）</span></label>)}</div>;
 if(!current)return <div id="adopt-preview" aria-busy="true">{picker}<div className="hint" role="status">正在讀取資料夾（只讀，不會改任何檔案）…</div></div>;
 const view_=current;
 if(view_.error)return <div id="adopt-preview">{picker}<div className="hint" role="status">預覽：{view_.error}</div></div>;
 const managed=view_.mode==='managed',cov=view_.coverage,ns=view_.launch?.new_script,blocked=cov?.backup_blocked;
 return <div id="adopt-preview">
  {view_.already&&<div className="hint bad" role="status">這個資料夾已經在清單裡了</div>}
  <div className={'hint'+(managed?' good':' bad')} role="status"><b id="adopt-mode">{managed?(blocked?'可以管理：平台能開關機（但這台目前無法用平台備份）':'可以管理：平台能開關機與備份'):'只登記盤點：平台不開關機、不寫入這個資料夾'}</b>{!managed&&view_.reason&&<><br/><span id="adopt-reason">原因：{view_.reason}</span></>}</div>
  <p className="sub">{view_.minecraft?`版本 ${view_.minecraft}${view_.loader?' · '+view_.loader:''}`:'版本：看不出來'}{view_.java_min?` · 需要 Java ${view_.java_min} 以上`:''}{view_.entry?` · 入口 ${view_.entry}`:''}{view_.plugins?` · 插件 ${view_.plugins} 個`:''}</p>
  {picker}
  {cov&&<div className="sub" id="adopt-coverage">平台備份涵蓋的世界：{cov.covered.length?cov.covered.join('、'):'（沒有）'}{blocked&&<><br/>{blocked}</>}{cov.uncovered.length>0&&<><br/>不在平台備份裡（平台不刪也不搬，請自行備份）：{cov.uncovered.map(u=>`${u.name}（${u.why}）`).join('、')}</>}</div>}
  {!!view_.warnings?.length&&<div className="hint">{view_.warnings.join('；')}</div>}
  {!!view_.evidence?.length&&<details><summary>判斷依據</summary><ul>{view_.evidence.map((e,i)=><li key={i}>{e.field}：{e.source}</li>)}</ul></details>}
  {ns?.error&&<div className="hint">{ns.error}</div>}
  {ns&&view_.launch?.can_create&&<div className="f"><label className="check"><input id="adopt-create-launch" type="checkbox" checked={create} onChange={e=>setCreate(e.target.checked)}/><span>另外建立獨立啟動檔 {ns.name}（只新增這一個檔，不覆蓋、不改其他檔），讓平台可以開關機</span></label><pre className="outbox">{ns.preview}</pre></div>}
 </div>;
}
