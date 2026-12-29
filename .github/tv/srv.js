const http=require('http'),fs=require('fs');const D=__dirname;
const seg=n=>fs.readFileSync(`${D}/s${String(n).padStart(3,'0')}.m4s`);
http.createServer((q,r)=>{const u=new URL(q.url,'http://x');const p=u.pathname;r.setHeader('Access-Control-Allow-Origin','*');
 if(p==='/log'){let b='';q.on('data',d=>b+=d).on('end',()=>{console.log(b);r.end()});return}
 let m;if(m=p.match(/^\/(live|full)\/(\d+)/)){const b=seg(+m[2]);r.setHeader('Content-Type','video/mp4');
  if(m[1]==='full'){r.setHeader('Content-Length',b.length);return r.end(b)}
  // as it is made: 2 s in 60 parts
  const N=60;let i=0;const t0=Date.now();const t=setInterval(()=>{while(i<N&&Date.now()-t0>=(i+1)*2000/N){r.write(b.subarray(b.length*i/N|0,b.length*(i+1)/N|0));i++}if(i===N){clearInterval(t);r.end()}},5);q.on('close',()=>clearInterval(t));return}
 try{const f=p==='/'?'/tv.html':p;r.setHeader('Content-Type',f.endsWith('.html')?'text/html':f.endsWith('.js')?'text/javascript':'video/mp4');r.end(fs.readFileSync(D+f))}catch{r.statusCode=404;r.end()}
}).listen(8860);
