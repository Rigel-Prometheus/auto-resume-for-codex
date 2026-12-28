// The home page: copy buttons and the demo of the panel. Text comes from _data/home/.
{
const $=(s,e=document)=>e.querySelector(s), $$=(s,e=document)=>[...e.querySelectorAll(s)];
// The guide used to be the home page: send old links to its sections on to it.
{ let id=''; try{id=decodeURIComponent(location.hash.slice(1))}catch{}
  if(id&&!document.getElementById(id)) location.replace(document.body.dataset.guide+location.hash); }
const code=$('.ask code');
for(const b of $$('[data-copy]')){ // if the browser refuses to copy, select the prompt instead
  const label=b.textContent; let timer;
  b.onclick=async e=>{
    e.preventDefault();
    try{await navigator.clipboard.writeText(code.textContent.trim());b.textContent=b.dataset.copy}
    catch{code.scrollIntoView({block:'center'});getSelection().selectAllChildren(code);return}
    clearTimeout(timer);timer=setTimeout(()=>b.textContent=label,2500);
  };
}
const ICO='<svg viewBox="0 0 100 100" fill="none" aria-hidden="true"><circle cx="50" cy="57" r="31"/><path d="M50 26V16M40 13h20"/><path d="M43 43 66 57 43 71Z" fill="currentColor" stroke-width="6"/></svg>';
const T=JSON.parse($('#demo-text').textContent), DEF=T.prompt;
for(const el of $$('.demo')){
  let text=DEF;
  const draw=s=>{
    const esc=t=>t.replace(/[&<>]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;'}[c]));
    el.innerHTML=`<div class="d-bar"><i></i><i></i><i></i><span>${T.chat}</span></div>
    <div class="d-body">${s=='sent'?'':`<div class="d-me">${T.ask}</div>`}
    <div class="d-ai">${T.progress}</div>
    ${s=='sent'?`<div class="d-me d-new">${esc(text)}</div><div class="d-ai d-new" style="animation-delay:.7s">${T.resumed}</div>`:''}</div>
    <div class="d-float">${s=='open'?`<div class="d-card"><div class="d-top"><span>${T.chat}</span><button type="button" data-to="idle" aria-label="${T.close}">−</button></div>
      <textarea aria-label="${T.field}"></textarea>
      <div class="d-act"><div class="d-when">${T.when} <span>${T.in}</span></div><button type="button" class="d-q" data-to="queued">${T.queue}</button></div>
      <div class="d-ft"><i></i>${T.awake}</div></div>`:''}
    ${s=='queued'?`<button type="button" class="d-skip" data-to="sent">${T.skip}</button>`:''}
    ${s=='sent'?`<button type="button" class="d-skip" data-to="open">${T.again}</button>`:''}
    ${s=='open'?'':`<button type="button" class="d-pill" data-to="open"><b></b>${s=='queued'?`<span class="go">${ICO}${T.left}</span>`:'auto-resume <em>+</em>'}</button>`}</div>`;
    const t=$('textarea',el); if(t){t.value=text;t.oninput=()=>text=t.value||DEF}
    for(const b of $$('[data-to]',el)) b.onclick=()=>{if(s=='sent')text=DEF;zoom(b.dataset.to);$('.d-float button',el)?.focus({preventScroll:true})};
  };
  // The panel grows out of the pill and shrinks back into it: both share the bottom right corner.
  const zoom=to=>{
    const old=$('.d-card,.d-pill',el), still=matchMedia('(prefers-reduced-motion:reduce)').matches;
    const a=old.getBoundingClientRect(), typed=$('textarea',old)?.value, ghost=old.cloneNode(true), wasCard=old.matches('.d-card');
    draw(to);
    const now=$('.d-card,.d-pill',el), b=now.getBoundingClientRect(), box=el.getBoundingClientRect();
    if(still||wasCard==now.matches('.d-card')) return;
    if(typed!=null) $('textarea',ghost).value=typed;
    ghost.inert=true; ghost.setAttribute('aria-hidden','true');
    ghost.style.cssText=`position:absolute;margin:0;width:${a.width}px;right:${box.right-a.right-el.clientLeft}px;bottom:${box.bottom-a.bottom-el.clientTop}px;transform-origin:100% 100%;pointer-events:none`;
    el.append(ghost); now.style.transformOrigin='100% 100%';
    const o={duration:wasCard?440:480,easing:'cubic-bezier(.4,0,.2,1)',fill:'both'};
    const small=Math.min(a.width,b.width)/Math.max(a.width,b.width);
    if(wasCard){ // zoom out: the panel shrinks into the pill
      ghost.animate([{transform:'scale(1)',opacity:1},{opacity:1,offset:.45},{transform:`scale(${small})`,opacity:0}],o).onfinish=()=>ghost.remove();
      now.animate([{transform:`scale(${1/small})`,opacity:0},{opacity:0,offset:.35},{transform:'scale(1)',opacity:1}],{...o,fill:'backwards'});
    }else{ // zoom in: the pill grows into the panel
      ghost.animate([{transform:'scale(1)',opacity:1},{transform:`scale(${1/small})`,opacity:0,offset:.5},{transform:`scale(${1/small})`,opacity:0}],o).onfinish=()=>ghost.remove();
      now.animate([{transform:`scale(${small})`,opacity:0},{opacity:1,offset:.45},{transform:'scale(1)',opacity:1}],{...o,fill:'backwards'});
    }
    $('.d-skip',el)?.animate([{opacity:0,transform:'translateY(6px)'},{opacity:1,transform:'none'}],{duration:240,delay:360,fill:'backwards',easing:'ease-out'});
  };
  draw('open');
}
}
