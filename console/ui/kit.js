'use strict';
// Rendering accepts literal markup only from tagged templates. Paths, names and
// all other interpolated values are text, including text from public services.
const AC = (() => {
  const $ = (q, root = document) => root.querySelector(q);
  const $$ = (q, root = document) => Array.from(root.querySelectorAll(q));
  const raw = Symbol('local template');
  const escape = v => String(v).replace(/[&<>"']/g, c =>
    ({'&':'&amp;', '<':'&lt;', '>':'&gt;', '"':'&quot;', "'":'&#39;'})[c]);
  const encode = value => value == null || value === false ? ''
    : Array.isArray(value) ? value.map(encode).join('')
    : value[raw] ?? escape(value);
  function h(parts, ...values) {
    return {[raw]: parts.reduce((str, part, i) => str + part + encode(values[i]), '')};
  }
  const put = (node, value) => { node.innerHTML = encode(value); };
  const paths = {
    shelf: 'M4 5v15M8 4v16M12 7v13M15 5l5 14',
    discover: 'M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0ZM16 8l-2.5 5.5L8 16l2.5-5.5Z',
    updates: 'M3 6h12M3 12h7M3 18h10M18 10v8m-4-4 4 4 4-4',
    rules: 'M4 4a16 16 0 0 1 16 16M4 10a10 10 0 0 1 10 10M6 19a1 1 0 1 1-2 0 1 1 0 1 1 2 0Z',
    activity: 'M2 13h5l3-9 4 16 3-9 2 2h3',
    settings: 'M4 6h11m4 0h1M4 12h1m4 0h11M4 18h8m4 0h4M15 4v4m-6 2v4m6 2v4',
    sync: 'M3 11a9 9 0 0 1 15-6l3 3m0-5v5h-5M21 13a9 9 0 0 1-15 6l-3-3m0 5v-5h5',
    plus: 'M12 5v14M5 12h14', close: 'M6 6l12 12M6 18 18 6', arrow: 'M5 12h14m-6-6 6 6-6 6',
    back: 'M19 12H5m6-6-6 6 6 6', next: 'm9 6 6 6-6 6', down:'m6 9 6 6 6-6',
    search: 'M17 10.5a6.5 6.5 0 1 1-13 0 6.5 6.5 0 0 1 13 0ZM16 16l5 5',
    check: 'm4 12 5 5L20 6', clock: 'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM12 7v5l3 2',
    alert: 'M10.3 4a2 2 0 0 1 3.4 0l8 14a2 2 0 0 1-1.7 3H4a2 2 0 0 1-1.7-3ZM12 9v4m0 3v.5',
    system: 'M4 4h16a1 1 0 0 1 1 1v11H3V5a1 1 0 0 1 1-1ZM12 16v4m-4 0h8',
    grid: 'M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h6v6h-6z',
    list: 'M4 6h.5m4 0H20M4 12h.5m4 0H20M4 18h.5m4 0H20',
    sort: 'M4 6h16M4 12h11M4 18h6',
    edit: 'M4 20l4-1 12-12-3-3L5 16Zm10-13 3 3',
    archive: 'M3 4h18v5H3ZM5 9v11h14V9m-9 4h4',
    pause: 'M8 5v14m8-14v14', play:'M6 4v16l13-8Z',
    eye:'M2 12q10-15 20 0-10 15-20 0Zm13 0a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z',
    hide:'M3 3l18 18M8 6q8-3 14 6l-3 4M5 8l-3 4q6 9 14 6',
    download:'M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4',
    link:'M10 13a5 5 0 0 0 7 0l3-3a5 5 0 0 0-7-7l-2 2m3 6a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l2-2',
    calendar:'M4 5h16v15H4ZM4 10h16M8 3v4m8-4v4M8 14h1m3 0h1m3 0h1M8 17h1m3 0h1',
    film:'M3 4h18v16H3zM7 4v16M17 4v16M3 9h4m10 0h4M3 15h4m10 0h4',
    shield:'M12 2 4 5v6q0 6 8 11 8-5 8-11V5ZM8 12l3 3 5-6',
    exit:'M9 4H4v16h5m6-13 5 5-5 5M8 12h12',
    star:'m12 2 2.4 7.6L22 12l-7.6 2.4L12 22l-2.4-7.6L2 12l7.6-2.4Z',
    more:'M5 12h.2m6.7 0h.2m6.7 0h.2',
    heart:'M12 21 3.5 12A5.6 5.6 0 0 1 12 5a5.6 5.6 0 0 1 8.5 7Z',
    history:'M3 11a9 9 0 1 1 2 7M3 5v6h6m3-4v5l3 2'
  };
  const icon = (name,size=19) => name && h`<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${paths[name]}"/></svg>`;
  const button = (act,label,glyph='',id='',kind='quiet',x='',disabled=false) =>
    h`<button type="button" data-go="${act}" data-id="${id}" data-x="${x}" class="btn ${kind}" aria-label="${label}" title="${label}" ${disabled && h`disabled`}>${icon(glyph,17)}<span>${label}</span></button>`;
  const tag = (label,tone='') => h`<span class="tag ${tone}">${label}</span>`;
  const title = (label,subtitle,actions) => h`<div class="heading"><div><h1 tabindex="-1">${label}</h1>${subtitle && h`<p>${subtitle}</p>`}</div><div class="actions">${actions}</div></div>`;
  const empty = (heading,description,action='',glyph='shelf') => h`<div class="empty"><div class="empty-icon">${icon(glyph,27)}</div><h3>${heading}</h3><p>${description}</p>${action}</div>`;
  const wait = text => h`<div class="waiting" role="status"><span class="spinner"></span>${text || '正在读取…'}</div>`;
  const note = (text,kind='') => h`<div class="note ${kind}">${icon(kind==='warn'?'alert':'shield',18)}<div>${text}</div></div>`;
  const field = (label,name,value='',opt={}) => h`<label class="field ${opt.wide?'wide':''}"><span>${label}</span><input type="${opt.type||'text'}" name="${name}" value="${value??''}" placeholder="${opt.hint||''}" maxlength="${opt.length||180}" ${opt.required && h`required`} ${opt.readonly && h`readonly`} ${opt.min!=null && h`min="${opt.min}"`} ${opt.max!=null && h`max="${opt.max}"`} autocomplete="off"></label>`;
  const select = (label,name,values,current='',cls='') => h`<label class="field ${cls}"><span>${label}</span><select name="${name}" aria-label="${label}">${values.map(row=>{
    const [v,t]=Array.isArray(row)?row:[row,row];
    return h`<option value="${v}" ${String(current)===String(v)&&h`selected`}>${t}</option>`;
  })}</select></label>`;
  const check = (label,name,checked) => h`<label class="check"><input type="checkbox" name="${name}" ${checked && h`checked`}>${label}</label>`;
  const submit = (text,glyph='next',kind='primary') => h`<button type="submit" class="btn ${kind}">${icon(glyph,17)}${text}</button>`;
  const stamp = (v,short=false) => {
    const d=new Date(v);
    if (!v||!Number.isFinite(+d)) return '暂无记录';
    return d.toLocaleString('zh-CN',{year:short?undefined:'numeric',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',hour12:false});
  };
  const bytes = n => n>1073741824?(n/1073741824).toFixed(2)+' GB':n>0?(n/1048576).toFixed(1)+' MB':'未知大小';
  const ep = n => '第 '+String(n).padStart(2,'0')+' 集';
  const invoke = (command,args={}) => window.__TAURI__.core.invoke(command,args);
  const rpc = (method,input={}) => invoke('request',{method,input});
  const pref = (key,fallback) => {try{return localStorage.getItem('ac02.'+key)??fallback;}catch{return fallback;}};
  const save = (key,value) => {try{localStorage.setItem('ac02.'+key,value);}catch{/* The view is still usable. */}};
  const s = {page:'shelf',data:null,detail:null,active:null,tab:'all',query:'',sort:pref('sort','recent'),layout:pref('layout','grid'),zoom:Number(pref('zoom','100')),epoch:0,ready:false};
  // Overview responses are replaced atomically. Reuse their indexes across
  // card renders and keystrokes instead of scanning every rule for every show.
  let index;
  function catalogIndex(){
    const data=s.data;
    if(index&&index.data===data)return index;
    const shows=new Map(data?.shows.map(t=>[t.id,t]));
    const byId=new Map(),byShow=new Map(),all=[];
    for(const r of data?.rules??[]){
      byId.set(r.id,r);
      if(!['draft','enabled','paused','disabled'].includes(r.state))continue;
      all.push(r);
      if(!byShow.has(r.showId))byShow.set(r.showId,[]);
      byShow.get(r.showId).push(r);
    }
    const issues=new Set([...(data?.alerts??[]),...(data?.review??[])].map(a=>a.showId));
    const subjects=new Set(data?.shows.map(t=>t.subject).filter(id=>id>0));
    index={data,shows,subjects,byId,byShow,all,issues};
    return index;
  }
  const show = id => catalogIndex().shows.get(id);
  const hasSubject = id => catalogIndex().subjects.has(id);
  const rule = id => catalogIndex().byId.get(id);
  const rules = id => id?(catalogIndex().byShow.get(id)??[]):catalogIndex().all;
  const hasIssue = id => catalogIndex().issues.has(id);
  const visible = () => s.data.shows.filter(t=>!t.archived&&!t.hidden);
  return {s,$,$$,h,put,icon,button,tag,title,empty,wait,note,field,select,check,submit,stamp,bytes,ep,invoke,rpc,pref,save,show,rule,rules,hasIssue,visible,
    hasSubject,pages:Object.create(null),actions:Object.create(null),forms:Object.create(null),inputs:Object.create(null),changes:Object.create(null)};
})();
