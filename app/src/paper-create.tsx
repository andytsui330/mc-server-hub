// 建服精靈的 Paper 區塊：後端鎖定 build 與 SHA-256，畫面只拿版本代號；Java 要使用者本人確認。
import {useEffect,useState,type MutableRefObject} from 'react';
import {api,type Reply} from './api';
import {JavaDownload} from './java-download';
import {External} from './ui';

export type PaperRelease={minecraft:string;build:number;channel:string;support:string;java_min:number;url:string;sha256:string;size:number};
export type PaperJava={state:'ready'|'download'|'need_choice';need:number;arch:string;have?:number;path?:string;reason?:string};
export type PaperCatalog=Reply&{release:PaperRelease;token:string;java:PaperJava;support_note:string};
/** 交回給精靈：可以建立時才有 token 與已確認的 Java 路徑。 */
export type PaperPick={token:string;javaPath:string;ready:boolean};
/** 精靈保留的查詢結果：建立失敗回到表單時沿用同一個版本代號與 Java 確認，不重新查詢（重試要用同一個 build）。 */
export type PaperMemo=MutableRefObject<{version:string;data:PaperCatalog;confirmed:boolean}|null>;

/** 玩法比較：先講想怎麼玩，再講限制。 */
export function PaperPlayStyle(){return <div className="hint" id="w-paper-style">Paper・插件伺服器：想玩生存，再加領地、傳送、權限等插件。<br/>要知道的限制：部分紅石、農場機制和原版不同；不能直接裝 Fabric／Forge 模組。想照官方玩法選「原版」，有指定模組選 Fabric／Forge／NeoForge。<External url="https://docs.papermc.io/paper/vanilla/">Paper 與原版的差異</External></div>}

export function PaperPanel({version,onPick,onBusy,memo}:{version:string;onPick:(p:PaperPick|null)=>void;onBusy:(b:boolean)=>void;memo:PaperMemo}){
 const kept=memo.current?.version===version?memo.current:null;
 const [data,setData]=useState<PaperCatalog|null>(kept?.data??null),[error,setError]=useState(''),[nonce,setNonce]=useState(0),[confirmed,setConfirmed]=useState(kept?.confirmed??false);
 useEffect(()=>{if(nonce===0&&memo.current?.version===version)return;let cancelled=false;memo.current=null;setData(null);setError('');setConfirmed(false);onPick(null);void api<PaperCatalog>('/api/paper/catalog',{minecraft:version}).then(d=>{if(cancelled)return;if(d.error){setError(d.error);return}setData(d)}).catch(e=>!cancelled&&setError(String(e)));return()=>{cancelled=true}},[version,nonce,onPick,memo]);
 useEffect(()=>{if(data)memo.current={version,data,confirmed};onPick(data&&data.java.state==='ready'&&data.java.path&&confirmed?{token:data.token,javaPath:data.java.path,ready:true}:null)},[data,confirmed,onPick,memo,version]);
 if(error)return <div className="hint err" role="alert" id="w-paper-error">查不到 Paper {version}：{error} <button className="lnk" onClick={()=>setNonce(n=>n+1)}>重新查詢</button></div>;
 if(!data)return <div className="hint" aria-live="polite">正在向 PaperMC 官方查詢 {version} 的穩定版…</div>;
 const r=data.release,j=data.java,mb=(r.size/1048576).toFixed(1);
 return <div id="w-paper">
  <div className={'hint'+(r.support==='SUPPORTED'?' good':' bad')} id="w-paper-release">會安裝：Paper {r.minecraft} build {r.build}（穩定版，約 {mb} MB，從 PaperMC 官方下載並核對 SHA-256；重試也用同一個 build）。<br/>{data.support_note}。</div>
  {j.state==='ready'?<>
   <div className="hint good" id="w-paper-java">這個版本需要 Java {j.need} 以上；將使用 Java {j.have}：<span style={{overflowWrap:'anywhere'}}>{j.path}</span></div>
   <label className="check"><input id="w-paper-java-ok" type="checkbox" checked={confirmed} onChange={e=>setConfirmed(e.target.checked)}/><span>我確認這台 Paper 伺服器使用上面這個 Java</span></label>
  </>:<div className="hint bad" id="w-paper-java">這個版本需要 Java {j.need} 以上，電腦上還沒有。{j.state==='need_choice'?<> {j.reason} 可以到「設定」指定已安裝的 Java 路徑後 <button className="lnk" onClick={()=>setNonce(n=>n+1)}>重新檢查</button>。</>:<> 裝好後會自動重新檢查。</>}</div>}
  {j.state==='download'&&<JavaDownload key={j.need} major={j.need} onBusy={onBusy} onDone={()=>setNonce(n=>n+1)}/>}
 </div>;
}
