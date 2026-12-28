'use strict';
(() => {
  const {s,$,$$,h,put,icon,button,select,tag,title,empty,note,wait,stamp,bytes,ep,rpc,save,show,visible,rules,pages,actions,inputs,changes}=AC;
  // Both panels share one queue. Only the native service resolves opaque
  // discovery keys. DOM attributes are never treated as URLs.
  const cache=new Map(),jobs=new Map(),running=new Map(),watched=new Set();
  const cacheLimit=16*1024*1024,parallel=4;
  let cachedSize=0;
  function evict(key){
    if(cache.has(key)){cachedSize-=cache.get(key).length;cache.delete(key);}
  }
  function paint(img,key,src){
    if(!img.isConnected)return;
    const failed=()=>{
      img.onload=img.onerror=null;
      if(cache.get(key)===src)evict(key);
      if(!img.isConnected)return;
      // Each fallback belongs to this exact subject. Rejoin the same queue
      // on either a transport failure or a browser decode error.
      const data=img.dataset;
      if(data.discoveryCover&&(data.alternateCover||data.cover)){
        if(data.alternateCover)data.discoveryCover=data.alternateCover;
        else delete data.discoveryCover;
        delete data.alternateCover;
        img.removeAttribute('src');
        data.load='pending';draw(img);pump();return;
      }
      img.dataset.load='error';img.hidden=true;
    };
    if(!src)return failed();
    img.onerror=failed;
    img.onload=()=>{img.onload=img.onerror=null;img.dataset.load='ready';img.classList.add('ready');};
    img.src=src;
  }
  async function fetchImage(key,targets){
    let src='';
    try{
      const id=key.slice(2);
      const result=key.startsWith('d:')?await rpc('cover',{cover:id}):await rpc('poster',{subject:Number(id)});
      const value=result?.image;
      if(typeof value==='string'&&/^data:image\/(?:jpeg|png|webp);base64,./.test(value)&&value.length<=cacheLimit){
        src=value;
        while(cache.size>=100||cachedSize+src.length>cacheLimit)evict(cache.keys().next().value);
        cache.set(key,src);cachedSize+=src.length;
      }
    }catch{/* A new render can retry the failed image. */}
    running.delete(key);
    for(const img of targets)paint(img,key,src);
  }
  function pump(){
    while(jobs.size&&running.size<parallel){
      const [key,targets]=jobs.entries().next().value;
      jobs.delete(key);
      for(const img of targets)if(!img.isConnected)targets.delete(img);
      if(!targets.size)continue;
      running.set(key,targets);
      fetchImage(key,targets).finally(pump);
    }
  }
  function draw(img){
    if(!img.isConnected||img.dataset.load!=='pending')return;
    img.dataset.load='loading';
    const key=img.dataset.discoveryCover?'d:'+img.dataset.discoveryCover:'s:'+img.dataset.cover;
    if(cache.has(key)){
      const src=cache.get(key);
      cache.delete(key);cache.set(key,src);
      paint(img,key,src);
    }else if(running.has(key))running.get(key).add(img);
    else{
      if(!jobs.has(key))jobs.set(key,new Set());
      jobs.get(key).add(img);
    }
  }
  const unwatch=img=>{observer.unobserve(img);watched.delete(img);};
  const observer=new IntersectionObserver(entries=>{
    for(const e of entries)if(e.isIntersecting){unwatch(e.target);draw(e.target);}
    pump();
  },{rootMargin:'400px'});
  function posters(root=document,force=false) {
    for(const img of watched)if(!img.isConnected)unwatch(img);
    for(const [key,targets] of jobs){
      for(const img of targets)if(!img.isConnected)targets.delete(img);
      if(!targets.size)jobs.delete(key);
    }
    $$('img[data-cover],img[data-discovery-cover]',root).forEach(img=>{
      if(img.dataset.load&&!(force&&img.dataset.load==='pending'))return;
      img.dataset.load='pending';
      if(force||s.mode?.verify&&img.dataset.cover){unwatch(img);draw(img);}
      else{watched.add(img);observer.observe(img);}
    });
    pump();
  }
  const cover=(t,cls='')=>h`<div class="cover ${cls}"><span aria-hidden="true">${t.title?.slice(0,2)||'番'}</span>${t.subject>0&&h`<img alt="" data-cover="${t.subject}" decoding="async">`}</div>`;
  const localSearch=(list,q)=>{
    const terms=q.toLowerCase().trim().split(/\s+/);
    return list.filter(t=>{
      const key=[t.title,t.romaji,t.note,t.group,t.subject,...t.aliases].join(' ').toLowerCase();
      return terms.every(w=>key.includes(w));
    });
  };
  const season=t=>'第 '+t.season+' 季';
  const latest=t=>t.max?'更新至 '+String(t.max).padStart(2,'0')+' 集':'尚未上架';
  const warn=t=>AC.hasIssue(t.id);
  const state=t=>t.hidden?tag('已隐藏'):t.archived?tag('已归档'):warn(t)?tag('待检查','amber'):!t.active?tag('已暂停'):rules(t.id).some(r=>r.enabled)?tag('订阅中','green'):tag('已登记','mild');
  const resultRow=t=>h`<button class="result" data-go="detail" data-id="${t.id}">${cover(t,'mini')}<span class="grow"><strong>${t.title}</strong><small>${season(t)} · ${latest(t)}</small></span>${state(t)}${icon('next',16)}</button>`;
  const card=t=>h`<button class="book" data-go="detail" data-id="${t.id}" title="${t.title}" aria-label="${t.title}，${latest(t)}">
    <div class="art">${cover(t)}<div class="art-tags">${t.archived||t.hidden||!t.active||warn(t)?state(t):null}</div>
      <div class="art-info"><span>${latest(t)}</span>${rules(t.id).some(r=>r.enabled)&&icon('rules',15)}</div></div>
    <div class="book-title">${t.title}</div><small>${season(t)}<span class="dot"></span>${t.total?'已上架 '+t.total+' 集':'等待更新'}</small>
  </button>`;
  const filters=()=>[
    ['all','在架',t=>!t.hidden&&!t.archived],
    ['following','订阅中',t=>!t.hidden&&!t.archived&&rules(t.id).some(r=>r.enabled)],
    ['archive','已归档',t=>t.archived],['hidden','已隐藏',t=>t.hidden]];
  function shelfBody(){
    const list=localSearch(s.data.shows.filter(filters().find(f=>f[0]===s.tab)[2]),s.query);
    const order={title:(a,b)=>a.title.localeCompare(b.title,'zh-CN'),episodes:(a,b)=>b.total-a.total,
      recent:(a,b)=>(Date.parse(b.last)||0)-(Date.parse(a.last)||0),original:()=>0};
    list.sort(order[s.sort]||order.recent);
    if(!list.length)return empty(s.query?'书架里没有找到':'这里暂时没有番剧',s.query?'试试其他关键词，或检索在线条目。':'可以发现当季新番，或登记已有条目。',button('lookup',s.query?'在线搜索':'发现新番','discover',s.query,'primary'));
    return h`<div class="${s.layout==='list'?'results':'books'}">${list.map(s.layout==='list'?resultRow:card)}</div>`;
  }
  function hero(){
    const items=visible(), count=items.reduce((n,t)=>n+t.total,0);
    const summary=s.data.health;
    const [label,tone]=AC.badge();
    return h`
      <div class="hero-content">
        <div class="eyebrow"><span class="dash"></span>COAST <b>/</b> 追番空间</div>
        <h1 tabindex="-1">我的追番</h1>
        <div class="stats"><span><b>${items.length}</b> 部在架</span><i></i><span><b>${count}</b> 集已收录</span><i></i><span><b>${rules().filter(r=>r.enabled).length}</b> 条订阅</span></div>
        <div class="actions">${button('plan','整理预演','sync','sync','primary') }${button('nav','发现新番','discover','discover','glass')}</div>
      </div>
      <button class="hero-status" data-go="nav" data-id="activity" title="查看同步记录"><i class="light ${tone}"></i>${label}${summary.lastSuccess&&h`<span> · ${stamp(summary.lastSuccess,true)}</span>`}</button>
    `;
  }
  const shelfTabs=()=>filters().map(([id,label,filter])=>h`<button data-go="filter" data-id="${id}" aria-pressed="${String(id===s.tab)}">${label}<small>${s.data.shows.filter(filter).length}</small></button>`);
  function shelf(){
    return h`<section class="hero">${hero()}</section>
    <div class="shelf-bar"><div class="tabs" role="group" aria-label="书架分类">${shelfTabs()}</div>
    <div class="tools">
      <label class="tiny-search">${icon('search',16)}<input type="search" aria-label="筛选本地书架" placeholder="筛选" data-input="shelf" value="${s.query}" maxlength="80"></label>
      ${select('排序','sort',[['recent','最近上架'],['title','按名称'],['episodes','按集数'],['original','登记顺序']],s.sort,'inline')}
      ${button('layout',s.layout==='grid'?'列表视图':'海报视图',s.layout==='grid'?'list':'grid','','icon-only')}
    </div></div>
    <section aria-label="书架" id="books">${shelfBody()}</section>`;
  }
  function redrawBooks(){put($('#books'),shelfBody());posters($('#books'));}
  function updateShelf(){
    // Leave the user's focused search field and IME composition untouched.
    put($('.hero'),hero());put($('.shelf-bar .tabs'),shelfTabs());redrawBooks();
  }
  function updates(){
    const all=visible().flatMap(t=>t.episodes.filter(p=>!p.hidden&&p.created).map(p=>({t,p}))).sort((a,b)=>Date.parse(b.p.created)-Date.parse(a.p.created));
    const byDate=new Map();
    for(const {t,p} of all){
      const day=stamp(p.created).split(' ')[0];
      if(!byDate.has(day))byDate.set(day,new Map());
      const group=byDate.get(day);
      if(!group.has(t.id))group.set(t.id,{t,items:[]});
      group.get(t.id).items.push(p);
    }
    return h`${title('最近上架','按本机上架时间排列，隐藏和归档条目不在此列。',button('plan','整理预演','sync','sync','primary'))}
      ${all.length?[...byDate].map(([day,items])=>h`<section class="day"><h2>${icon('calendar')}${day}</h2>
        <div class="stack">${[...items.values()].map(({t,items})=>h`<div class="pane update"><button class="poster-link" data-go="detail" data-id="${t.id}" aria-label="${t.title}">${cover(t,'small')}</button><div class="grow">
        <div class="row"><button class="link" data-go="detail" data-id="${t.id}">${t.title}</button>${tag(season(t))}</div>
        <div class="chips">${items.sort((a,b)=>a.n-b.n).map(p=>button('episode',ep(p.n),'',t.id,'chip',p.n))}</div>
        <small>${items.length} 集 · ${items.filter(p=>p.indexed).length} 集已索引</small></div></div>`)}</div></section>`):empty('还没有上架记录','只在核实文件上架后显示。')}`;
  }
  function detail(){
    const t=show(s.detail);
    if(!t)return empty('未找到登记','返回书架重试。',button('nav','返回书架','back','shelf'));
    const info=t.episodes.filter(p=>p.indexed&&!p.hidden).length;
    const tabs=[['episodes','分集 '+t.episodes.length],['rules','订阅 '+rules(t.id).length],['downloads','下载任务'],['manage','管理']];
    return h`<div class="detail-top">${cover(t,'feature')}<div class="grow">
      <div class="row">${state(t)}${tag(season(t))}<small>Bangumi · ${t.subject||'未绑定'}</small></div>
      <h1 tabindex="-1">${t.title}</h1><p class="original">${t.romaji!==t.title?t.romaji:''}</p>
      <p class="detail-meta">${latest(t)} · ${info} 集已索引${t.group?' · '+t.group:''}</p>
      ${t.note&&h`<p class="original">${t.note}</p>`}
      <div class="actions">${t.archived?button('plan','恢复登记','history','unarchive','primary',t.id):[
       t.active&&!t.hidden&&button('plan','整理本番','sync','sync','primary',t.id),
       button('subscribe','添加订阅','plus',t.id,'outline'),button('edit','编辑登记','edit',t.id)]}</div></div></div>
      <div class="tabs details" role="group" aria-label="番剧详情分类">${tabs.map(([key,label])=>h`<button data-go="detailTab" data-id="${key}" aria-pressed="${String(s.detailTab===key)}">${label}</button>`)}</div>
      <div id="detail-content">${detailBody(t)}</div>`;
  }
  function detailBody(t) {
    if(s.detailTab==='downloads')return wait('正在核对下载器…');
    if(s.detailTab==='rules')return AC.ruleList(rules(t.id));
    if(s.detailTab==='manage'){
      return h`<div class="pane">${!t.archived&&AC.setting('自动整理',t.active?'定期检查下载完成状态、文件和资料。':'已暂停本番整理，下载规则独立生效。',button('plan',t.active?'暂停整理':'恢复整理',t.active?'pause':'play',t.active?'pauseSort':'resumeSort','outline',t.id))}
       ${AC.setting('媒体库可见性','移到同卷恢复区，保留下载源。恢复整部时保留此前单独隐藏的分集。',button('plan',t.hidden?'恢复整部':'隐藏整部',t.hidden?'eye':'hide',t.hidden?'restore':'hide','outline',t.id))}
       ${AC.setting('登记状态','归档保留文件和上架历史。变更前需先处理仍有效的订阅和草稿。',button('plan',t.archived?'恢复登记':'移入归档','archive',t.archived?'unarchive':'archive','outline',t.id))}</div>`;
    }
    if(!t.episodes.length)return empty('等待首集上架','完成下载后，自动整理会核对来源和文件，再更新书架。',button('detailTab','查看下载','download','downloads'));
    return h`${t.hidden&&note('本番已隐藏，可在管理中恢复整部。')}<div class="episode-grid">${t.episodes.map(p=>h`<button data-go="episode" data-id="${t.id}" data-x="${p.n}" class="episode">
        <span>${ep(p.n)}${p.version>1&&tag('v'+p.version)}</span><small><i class="light ${p.hidden?'':p.pending||!p.indexed?'amber':'green'}"></i>${p.hidden?'已隐藏':!p.indexed?'待索引':p.pending?'待补资料':p.local?'历史收录':'已索引'}</small></button>`)}</div>`;
  }
  async function downloads(t){
    const box=$('#detail-content');
    try{
      const data=await rpc('downloads',{id:t.id});
      if(!box.isConnected)return;
      const states={stalledUP:'等待上传',uploading:'做种中',stoppedUP:'已停止',pausedUP:'已暂停',downloading:'下载中',stalledDL:'等待下载',error:'下载错误',missingFiles:'文件缺失',checkingUP:'正在校验',queuedUP:'等待做种'};
      put(box,data.items.length?h`<p class="hint">${data.items.length} 个任务 · ${stamp(data.checked)} 核对</p><div class="pane">${data.items.map((d,i)=>h`<div class="line">
        <div class="round">${icon('download')}</div><div class="grow"><strong>${d.episodes.length?d.episodes.map(ep).join('、'):'任务 '+(i+1)}</strong><small>${states[d.state]||d.state} · ${(d.progress*100).toFixed(1)}%</small></div>
        ${d.invalid?button('cleanup','核对失效任务','shield',t.id,'outline',d.id):tag(d.ready?'已下载':'未完成',d.ready?'green':'mild')}
      </div>`)}</div>`:empty('没有关联任务','已核对下载器返回的任务和本番目录。','','download'));
    }catch(e){if(box.isConnected)put(box,AC.failure(e,button('detailTab','重试','sync','downloads')));}
  }
  async function episode(id,x){
    const t=show(id),p=t?.episodes.find(v=>v.n===Number(x));
    if(!p)return AC.toast('没有找到这集的上架记录。',true);
    const heading=t.title+' · '+ep(p.n);
    const foot=h`<div class="dialog-foot">${!t.hidden&&button('visibility',p.hidden?'恢复此集':'隐藏此集',p.hidden?'eye':'hide',id,'outline',x)}${button('close','完成','','','primary')}</div>`;
    const box=AC.dialog(heading,p.hidden?h`${note('当前分集已隐藏，保留上架记录和来源。') }${foot}`:wait('正在核对文件、下载来源和 Jellyfin…'));
    if(p.hidden)return;
    try{
      const item=await rpc('episode',{id,number:p.n});if(!box.isConnected)return;
      const evidence=[
        ['发布','未确认','没有独立的 RSS 发布凭据。',false],
        ['规则命中','未确认','订阅存在不能证明当时的命中。',false],
        ['下载',p.local?'独立存档':'已核实',p.local?'历史文件没有下载任务。':'文件已选中，下载完整，来源身份一致。',!p.local],
        ['上架','已核实',bytes(p.bytes)+' · '+item.links+' 个文件链接 · '+stamp(p.created),true],
        ['索引',item.indexed?'已核实':'待索引',item.indexed?'Jellyfin 中的路径、季和集均匹配。':'暂未查到对应分集。',item.indexed],
        ['单集资料',item.managed?'受管':item.nfo?'已存在':'待补充',item.managed?'内容摘要与登记一致。':item.nfo?'保留现有资料。':'等待后台检查。',item.nfo]
      ];
      put(box,h`<div class="row">${tag(season(t))}${tag(ep(p.n),'mild')}<small>${stamp(item.at)} 核验</small></div>
       ${item.name&&h`<h2 class="ep-name">${item.name}</h2>`}${item.overview&&h`<p class="overview">${item.overview}</p>`}
       <div class="proof">${evidence.map(([label,state,desc,good],i)=>h`<div class="line"><div class="round">${i+1}</div><div class="grow"><strong>${label}</strong><small>${desc}</small></div>${tag(state,good?'green':'')}</div>`)}</div>
       ${item.providers?.length>0&&h`<p class="hint">资料来源 · ${item.providers.join('、')}${item.locked?' · 已锁定':''}</p>`}
       ${item.variants.length>0&&h`<details><summary>其他来源与版本（${item.variants.length}）</summary>${item.variants.map(v=>h`<p class="hint">${({seeding_old:'保留的旧版',candidate:'候选版本',excluded:'已排除'})[v.relation]||'历史记录'} · ${bytes(v.bytes)} · ${stamp(v.seen)}</p>`)}</details>`}
       ${foot}`);
    }catch(e){if(box.isConnected)put(box,h`${AC.failure(e,button('episode','再次核对','sync',id,'outline',x))}${foot}`);}
  }
  Object.assign(AC,{localSearch,cover,posters,resultRow,updateShelf,mount:{detail:()=>{
    const t=show(s.detail);
    if(t&&s.detailTab==='downloads')downloads(t);
  }}});
  Object.assign(pages,{shelf,updates,detail});
  Object.assign(actions,{
    filter:key=>{s.tab=key;AC.render();},
    lookup:q=>q?AC.find(q):AC.go('discover'),
    layout:()=>{s.layout=s.layout==='grid'?'list':'grid';save('layout',s.layout);AC.render();},
    detailTab:key=>{s.detailTab=key;AC.render();},episode,
    visibility:(id,x)=>{const p=show(id).episodes.find(v=>v.n===Number(x));return AC.plan(p.hidden?'restore':'hide',{id,number:p.n});},
    cleanup:(id,x)=>AC.plan('cleanup',{id,task:x})
  });
  inputs.shelf=value=>{s.query=value;redrawBooks();};
  changes.sort=value=>{s.sort=value;save('sort',value);redrawBooks();};
})();
