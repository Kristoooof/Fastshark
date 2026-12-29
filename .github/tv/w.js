const Q=new URL(location).searchParams,live=Q.get('live')==='1';
const get=async(u)=>{const t0=performance.now();const r=await fetch(u);const h=performance.now();const rd=r.body.getReader();let n=0,parts=0,gap=0,last=h;const all=[];for(;;){const{done,value}=await rd.read();const now=performance.now();if(done)break;gap=Math.max(gap,now-last);last=now;parts++;n+=value.length;if(live)postMessage(value.buffer,[value.buffer]);else all.push(value)}
 if(!live)for(const v of all)postMessage(v.buffer,[v.buffer]);
 return{ms:last-t0,head:h-t0,n,parts,gap}};
(async()=>{const i=await(await fetch('/init.mp4')).arrayBuffer();postMessage(i,[i]);const st=[];const t0=performance.now();for(let s=0;s<12;s++){if(!live){const w=t0+Math.max(0,s-1)*2000-performance.now();if(w>0)await new Promise(r=>setTimeout(r,w))}const x=await get((live?'/live/':'/full/')+s);st.push(x);postMessage({st:x,s})}postMessage({end:1})})();
