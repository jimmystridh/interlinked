(() => {
  const clean = s => String(s || "").replace(/\s+/g," ").trim().slice(0,200);
  const selector = element => {
    const path = [];
    for (let e = element; e && e.nodeType === 1; e = e.parentElement) {
      if (e.id && document.querySelectorAll("#" + CSS.escape(e.id)).length === 1) {
        path.unshift("#" + CSS.escape(e.id)); break;
      }
      const tag = e.localName;
      let index = 1;
      for(let prev=e.previousElementSibling;prev;prev=prev.previousElementSibling)
        if(prev.localName === tag) index++;
      path.unshift(tag+":nth-of-type("+index+")");
    }
    return path.join(" > ");
  };
  const visible = e => {
    const r = e.getBoundingClientRect();
    const s = getComputedStyle(e);
    return r.width > 0 && r.height > 0 && s.visibility === "visible" && s.opacity !== "0" &&
      r.top < innerHeight && r.bottom > 0 && r.left < innerWidth && r.right > 0;
  };
  const inspect = e => ({
    selector: selector(e), role: e.getAttribute("role") || e.localName,
    label: clean(e.getAttribute("aria-label") || e.getAttribute("alt") || e.getAttribute("placeholder") ||
      (e.matches("input,textarea,[contenteditable]") ? "" : e.innerText))
  });
  const post = data => window.webkit.messageHandlers.selection.postMessage(data);
  let mode="", start=null;
  const box = document.createElement("div");
  box.style.cssText="position:fixed;pointer-events:none;z-index:2147483647;outline:2px solid #3888ff;background:#438fff23;border-radius:4px;";
  function mark(r) {
    document.documentElement.append(box);
    Object.assign(box.style,{left:r.left+"px",top:r.top+"px",width:r.width+"px",height:r.height+"px"});
  }
  window.ilMode = kind => { mode=kind; start=null; box.remove(); };
  addEventListener("keydown",ev=>{ if(mode && ev.key==="Escape"){window.ilMode("");post({cancel:true});}},true);
  addEventListener("pointerdown",ev=>{
    if(!mode) return;
    ev.preventDefault(); ev.stopImmediatePropagation();
    start={x:ev.clientX,y:ev.clientY};
  },true);
  addEventListener("pointermove",ev=>{
    if(!mode) return;
    if(mode==="pick") mark(ev.target.getBoundingClientRect());
    if(mode==="mark" && start) mark({left:Math.min(start.x,ev.clientX),top:Math.min(start.y,ev.clientY),
      width:Math.abs(start.x-ev.clientX),height:Math.abs(start.y-ev.clientY)});
  },true);
  let suppress=false;
  addEventListener("pointerup",ev=>{
    if(!mode || !start) return;
    ev.preventDefault();ev.stopImmediatePropagation();
    suppress=true;setTimeout(()=>suppress=false,400);
    if(mode==="pick") mark(ev.target.getBoundingClientRect());
    const r=box.getBoundingClientRect();
    const data={region:[r.x,r.y,r.width,r.height].map(Math.round),viewport:[innerWidth,innerHeight]};
    if(mode==="pick") Object.assign(data,inspect(ev.target));
    mode="";start=null;
    if(r.width<2 || r.height<2){box.remove();post({cancel:true});return;}
    post(data);
  },true);
  addEventListener("click",ev=>{if(mode||suppress){ev.preventDefault();ev.stopImmediatePropagation();}},true);
  window.ilPerform = (name,a) => {
    if(name==="preview_snapshot"){
      return {title:document.title,path:location.pathname,
        text:document.body.innerText.slice(0,16000),
        elements:Array.from(document.querySelectorAll('button,a[href],input,textarea,select,summary,[role],[tabindex]')).filter(visible).slice(0,90).map(inspect)};
    }
    if(name==="preview_scroll"){window.scrollBy(0,Math.max(-10000,Math.min(10000,a.pixels)));return {ok:true};}
    const e=document.querySelector(a.selector);
    if(!e || !visible(e)) return {error:"No visible element for this selector"};
    if(e.matches("input[type=password],input[type=file],input[type=hidden],input[autocomplete^='cc-'],[disabled]")) return {error:"This control needs manual input"};
    if(name==="preview_click") e.click();
    else if(name==="preview_type" && e.matches("input,textarea") && !e.readOnly){
      e.focus();
      e.value=a.text;
      e.dispatchEvent(new Event("input",{bubbles:true}));
      e.dispatchEvent(new Event("change",{bubbles:true}));
    }else return {error:"Unsupported control"};
    return {ok:true};
  };
})();
