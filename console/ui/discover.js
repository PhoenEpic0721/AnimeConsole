'use strict';
(() => {
  const {s,$,h,put,icon,button,tag,title,wait,empty,note,field,select,check,submit,stamp,rpc,show,rules,actions,forms,pages}=AC;
  const today=()=>{const t=new Date();return {year:t.getFullYear(),quarter:Math.floor(t.getMonth()/3)+1,day:t.getDay()};};
  const days=['周日','周一','周二','周三','周四','周五','周六','剧场版','OVA'];
  const seasons=['冬季','春季','夏季','秋季'];
  const d={...today(),q:'',serial:0,index:[],last:null,limit:10};
  const all=-1;
  const same=(a,b)=>a?.year===b.year&&a?.quarter===b.quarter;
  const quarters=year=>d.index.filter(v=>v.year===year).map(v=>v.quarter).sort((a,b)=>a-b);
  // A year change is provisional until its directory arrives. A quarter
  // explicitly chosen by the user must survive refreshes and retries.
  function resolveYearChoice(){
    if(d.preferredQuarter==null)return;
    const listed=quarters(d.year);
    d.quarter=listed.includes(d.preferredQuarter)?d.preferredQuarter:
      listed.at(-1)??(d.year>today().year?1:d.preferredQuarter);
  }
  const yearOptions=()=>d.index.length&&!d.indexFailed?[...new Set([d.year,...d.index.map(v=>v.year)])].sort((a,b)=>b-a):
    Array.from({length:today().year-1998},(_,i)=>today().year+1-i);
  const queryForm=()=>h`<form data-form="find" class="querybar">${icon('search')}<input type="search" name="q" aria-label="在线搜索" value="${d.q}" required maxlength="60" placeholder="输入中文名、日文名或罗马音" autocomplete="off">${submit('搜索','')}</form>`;
  function poster(r,kind=''){
    const palette=Array.from(r.title||'').reduce((n,c)=>(n*31+c.codePointAt(0))%5,0);
    const local=AC.hasSubject(r.subject);
    return h`<span class="discovery-poster ${kind}" data-palette="${palette}" aria-hidden="true">
      ${(r.cover||local)&&h`<img alt="" decoding="async"
        ${r.cover&&h`data-discovery-cover="${r.cover}"`}
        ${r.alternate&&h`data-alternate-cover="${r.alternate}"`}
        ${local&&h`data-cover="${r.subject}"`}>`}
      <span class="poster-placeholder"><b>${Array.from(r.title||'番').slice(0,6).join('')}</b>
        <span>${icon('film',15)} 封面暂缺</span></span></span>`;
  }
  function candidate(r){
    const meta=r.linkable===false?[r.weekday,'蜜柑 · 暂无资源']:
      r.mikan?[r.weekday,'蜜柑 '+r.mikan]:[r.date,r.episodes?r.episodes+' 集':'','Bangumi '+r.subject];
    const body=h`${poster(r)}<span class="candidate-body"><strong>${r.title}</strong>
      <small>${meta.filter(Boolean).join(' · ')}</small>
      ${AC.hasSubject(r.subject)&&tag('已登记','green')}</span>`;
    return r.linkable===false?h`<div class="candidate upcoming">${body}</div>`:
      h`<button type="button" class="candidate" data-go="${r.mikan?'match':'subject'}" data-id="${r.mikan||r.subject}"
        data-x="${r.title}">${body}</button>`;
  }
  function resources(data){
    if(!data.resources.length)return '';
    return h`<section class="resource-list"><div class="section-head"><h3>蜜柑资源 <small>${data.resourceCount} 条</small></h3>
      <small>按蜜柑返回顺序显示 · 合集计为一条资源</small></div>
      <div class="pane">${data.resources.slice(0,d.limit).map((r,i)=>h`<div class="line resource">
        <span class="grow"><strong>${r.title}</strong><small>${[r.published,r.size].filter(Boolean).join(' · ')}</small></span>
        ${button('copyResource','复制详情链接','link',i,'outline compact')}</div>`)}</div>
      ${d.limit<data.resources.length?button('moreResources','再显示 '+Math.min(10,data.resources.length-d.limit)+' 条','down'):
        data.resourceCount>data.resources.length&&h`<p class="hint">已显示前 ${data.resources.length} 条，可缩小关键词范围。</p>`}</section>`;
  }
  function found(data){
    const showCount=data.mikan.length+data.bangumi.length;
    const none=!showCount&&!data.resources.length;
    const hint=k=>!data.available[k]?'此来源读取失败。':'未找到相关条目。';
    const priority=data.resources.length&&!data.mikan.length;
    const sources=priority?[['bangumi','Bangumi']]:[['mikan','蜜柑番组'],['bangumi','Bangumi']];
    const shows=h`<div class="discovery-sources">${sources.map(([k,t])=>h`<section><div class="section-head"><h3>${t} <small>${data.available[k]?data[k].length+' 部':'—'}</small></h3></div>
      ${data[k].length?h`<div class="discovery-grid">${data[k].map(candidate)}</div>`:h`<p class="pane hint inset">${hint(k)}</p>`}</section>`)}</div>`;
    const files=resources(data);
    return h`${data.partial&&note(data.failed.map(AC.message).join(' ')+' 已保留可读取的结果。','warn')}
      ${none?empty(data.partial?'可用来源暂无匹配':'没有匹配条目',data.partial?'部分来源读取失败，请稍后重试。':'试着缩短关键词或使用原名。',button('register','手动登记','plus'),'search'):
        h`<div class="catalog-results">${priority&&note('蜜柑已找到资源，暂未提供对应番组。订阅需先核实番组和字幕组。')}
          ${priority&&showCount?h`<div class="priority-results">${files}${shows}</div>`:h`${showCount?shows:''}${files}`}</div>`}`;
  }
  function calendar(data){
    const byDay=Array.from({length:days.length},()=>[]);
    for(const entry of data.items)byDay[entry.day]?.push(entry);
    const list=d.day===all?data.items:byDay[d.day]||[];
    if(!data.items.length)return empty('本季暂无排期','蜜柑计划尚未列出这一季的番组。可以切换季度，或直接搜索番名。',back(),'calendar');
    return h`<div class="week" role="group" aria-label="按放送日筛选">${[all,1,2,3,4,5,6,0,7,8].map(i=>h`<button type="button" data-go="weekday" data-id="${i}" aria-pressed="${String(d.day===i)}"><span>${days[i]||'全季'}</span><small>${i===all?data.items.length:byDay[i].length} 部</small></button>`)}</div>
      ${list.length?h`<div class="calendar-list discovery-grid">${list.map(r=>candidate({...r,weekday:d.day===all?days[r.day]:''}))}</div>`:empty('暂无条目','该分类尚未排期，其他日期仍有番组。',button('weekday','查看全季','calendar',all),'calendar')}
      <p class="hint">蜜柑计划 · ${data.year} 年${seasons[data.quarter-1]} · ${stamp(data.at)}${data.cached?' · 近期记录':''}</p>`;
  }
  const back=()=>button('calendar',d.last?'返回上次日历':'回到本季','back');
  function catalog(){
    const qs=quarters(d.year);
    const options=qs.length&&!d.indexFailed?[...new Set([...qs,d.quarter])].sort():[1,2,3,4];
    const controls=d.q?button('calendar','返回日历','calendar'):h`
      ${select('年份','year',yearOptions(),d.year,'inline')}
      ${select('季度','quarter',options.map(i=>[i,seasons[i-1]]),d.quarter,'inline')}
      ${button('currentSeason','回到本季','calendar')}`;
    return h`<div class="section-head catalog-heading"><h2 tabindex="-1">${d.q?'搜索结果':'放送日历'}
      <small>${d.q?d.q:d.year+' 年'+seasons[d.quarter-1]}</small></h2>
      <div class="tools">${controls}${button('refetch',d.error||d.result?.partial?'重试':'刷新','sync','','quiet','',d.loading)}</div></div>
      ${!d.q&&d.indexFailed&&h`<p class="hint">季度目录暂时无法刷新，可以手动选择年份和季度。</p>`}
      ${!d.q&&d.result?.partial&&note('部分排期无法识别，已显示能核实的番组。请稍后重试。','warn')}
      <span class="screen-reader" role="status">${d.loading?'正在读取':d.error?'读取未完成':d.q&&d.result?`找到 ${d.result.mikan.length+d.result.bangumi.length} 部番剧和 ${d.result.resourceCount} 条蜜柑资源`:d.result?`${days[d.day]||'全季'} · ${d.day===all?d.result.items.length:d.result.items.filter(t=>t.day===d.day).length} 部番剧`:''}</span>
      <div aria-busy="${String(!!d.loading)}">${d.loading?wait(d.q?'正在检索番组与资源…':'正在获取放送日历…'):
        d.error?AC.failure(d.error,d.q?'':back()):d.result?d.q?found(d.result):calendar(d.result):wait()}</div>`;
  }
  function draw(focus){
    if(s.page!=='discover')return;
    const target=$('#catalog'),active=document.activeElement;
    if(!focus&&target.contains(active)){
      if(active.name)focus='[name="'+CSS.escape(active.name)+'"]';
      else if(active.dataset.go)focus='[data-go="'+CSS.escape(active.dataset.go)+'"][data-id="'+CSS.escape(active.dataset.id??'')+'"]';
      else focus='h2';
    }
    put(target,catalog());
    AC.posters?.(target);
    if(focus&&!$('#panel').open)($(focus,target)||$('h2',target)).focus({preventScroll:true});
  }
  function discover(){
    return h`<div class="discovery-hero"><div class="scene scene-2"></div><div class="discover-body"><h1 tabindex="-1">发现新番</h1>${queryForm()}</div></div>
      <div id="catalog">${catalog()}</div>`;
  }
  async function fetchDiscovery(refresh=false){
    const serial=++d.serial;
    d.loading=true;d.error='';d.result=null;d.limit=10;
    if(s.page!=='discover'||$('#panel').open)AC.go('discover');
    else draw();
    try{
      if(!d.q&&(!d.indexAt||refresh||Date.now()-d.indexAt>(d.indexFailed?30000:900000))){
        const index=await AC.rpc('seasons',{refresh}).catch(()=>null);
        if(serial!==d.serial)return;
        d.indexFailed=!index?.seasons?.length;d.indexAt=Date.now();
        if(!d.indexFailed){d.index=index.seasons;resolveYearChoice();}
        draw();
      }
      const snapshot=await AC.rpc(d.q?'search':'calendar',d.q?{q:d.q,refresh}:{year:d.year,quarter:d.quarter,refresh});
      if(d.serial!==serial)return;
      d.result=snapshot;
      if(!d.q&&snapshot.items.length){
        d.preferredQuarter=null;
        if(d.day==null||(!d.explicitDay&&!snapshot.items.some(t=>t.day===d.day)))d.day=all;
        if(!snapshot.partial||!d.last)d.last={year:d.year,quarter:d.quarter,day:d.day,result:snapshot,explicitDay:d.explicitDay};
      }
    }catch(e){if(d.serial===serial)d.error=String(e);}
    finally{if(d.serial===serial){d.loading=false;draw();}}
  }
  function openSeason(year,quarter,day=all){
    const t=today();
    const preferredQuarter=quarter==null?(year===t.year?t.quarter:d.quarter):null;
    Object.assign(d,{year,quarter,preferredQuarter,day,q:'',explicitDay:false});
    resolveYearChoice();
    const input=$('.querybar [name=q]',$('#surface'));if(input)input.value='';
    return fetchDiscovery();
  }
  function currentSeason(){const t=today();return openSeason(t.year,t.quarter,t.day);}
  function restore(){
    if(!d.last)return currentSeason();
    ++d.serial;
    Object.assign(d,d.last,{q:'',preferredQuarter:null,loading:false,error:'',result:{...d.last.result,cached:true}});
    if(s.page!=='discover'||$('#panel').open)AC.go('discover');
    $('.querybar [name=q]',$('#surface')).value='';draw('[name=year]');
  }
  function find(q){
    if(!q)return restore();
    d.q=q;
    const input=$('[data-form=find] input');if(input)input.value=q;
    return fetchDiscovery();
  }
  function specFields(v={}){
    const any=[['','不限']];
    const pick=(label,key,opts)=>select(label,key,any.concat(opts),v[key]||'');
    return h`<details class="more-fields"><summary>画质与格式偏好</summary><div class="fields">
      ${pick('分辨率','resolution',['2160','1440','1080','720'].map(p=>[p,p+'p']))}
      ${pick('来源','source',['BD','WEB-DL','WEBRip','TV'])}
      ${pick('视频编码','codec',['HEVC','AVC'])}${pick('位深','bitdepth',[['10','10 bit'],['8','8 bit']])}
      ${pick('封装','container',['mp4','mkv','avi','ts','m4v','webm','mov','rmvb','flv'])}
      ${check('排除 AI 放大','forbid',v.forbidAiUpscale)}</div></details>`;
  }
  function spec(data) {
    const out={forbidAiUpscale:data.forbid==='on'};
    for(const k of ['resolution','source','codec','bitdepth','container'])if(data[k])out[k]=data[k];
    return out;
  }
  function edit(t={},origin=null){
    const fixed=Boolean(t.id&&(t.episodes.length||rules(t.id).some(r=>r.state!=='draft')));
    const num={type:'number',required:true,min:1,readonly:fixed};
    const valid=str=>(str||'').replace(/[\\/:*?"<>|]/g,' ').trim().replace(/[. ]+$/,'').slice(0,120);
    const box=AC.dialog(t.id?'编辑登记':'登记番剧',h`<form data-form="edit">
      ${origin&&note('请核对本机目录名和季数。登记只保存到书架，订阅需另外确认。')}
      <div class="fields">
       ${field('书架名称与目录名','title',t.title||valid(origin?.title),{required:true,readonly:!!t.id,length:120,wide:true})}
       ${field('用于命名的标题或罗马音','romaji',t.romaji||valid(origin?.original||origin?.title),{required:true,wide:true})}
       ${field('Bangumi 条目编号','subject',t.subject||origin?.subject,{...num,max:999999999,readonly:fixed||!!origin})}
       ${field('季数','season',t.season||1,{...num,max:999})}
       ${field('字幕组偏好','group',t.group||'') }${field('备注','note',t.note||'',{length:500})}
      </div>
      <details class="more-fields"><summary>集号映射</summary><p class="hint">季内集数默认从 1 开始，留空时不应用累计起点。</p><div class="fields">
        ${field('集号偏移','offset',t.offset||0,{...num,min:-10000,max:10000})}
        ${field('累计起点','start',t.start||'',{...num,required:false,max:100000})}</div></details>
      ${specFields(t.spec)}${fixed&&note('已关联分集或订阅，目录、编号、季数和集号映射已锁定。')}
      <div class="dialog-foot">${button('close','取消')}${submit(t.id?'预览修改':'预览登记')}</div></form>`);
    const form=$('form',box);form.boundShow=t.id;form.origin=origin;
  }
  forms.edit=(f,form)=>{
    const data={title:f.title.trim(),romaji:f.romaji.trim(),season:+f.season,subject:+f.subject,group:f.group.trim(),note:f.note.trim(),offset:+f.offset,start:+f.start,spec:spec(f)};
    if(form.boundShow)data.id=form.boundShow;
    const origin=form.origin;
    return AC.plan(data.id?'edit':'register',data,result=>{
      const id=result.showId;AC.go('detail',id);
      if(origin?.mikan)subscribe(id,origin);
    });
  };
  const chooseExisting=(id,origin)=>h`<div class="actions">
    ${button('detail','查看已登记番剧','shelf',id,'outline')}
    ${origin?.mikan&&!show(id).archived&&button('fromMatch','选择字幕组','rules',id,'primary')}
  </div>`;
  async function match(mikan,label,subject){
    const entries=d.q?[...(d.result?.mikan||[]),...(d.result?.bangumi||[])]:d.result?.items||[];
    const entry=entries.find(r=>mikan?r.mikan===mikan:r.subject===subject&&!r.mikan);
    const wrap=(content,cover=entry?.cover,id=subject,alternate)=>h`<div class="match-details">${poster({title:label,cover,subject:id,alternate},'match-poster')}<div>${content}</div></div>`;
    const box=AC.dialog(label,wrap(wait('正在核对条目和字幕组…')));
    const update=(content,cover,id,alternate)=>{put(box,wrap(content,cover,id,alternate));AC.posters?.(box);};
    try{
      const groups=mikan?await rpc('groups',{mikan}):null;
      if(!box.isConnected)return;
      const id=groups?.subject||subject;
      if(!id){
        update(h`${note('没有唯一的 Bangumi 关联，暂时无法启用订阅。','warn')}<div class="dialog-foot">${button('lookup','用番名查找','search',label,'primary')}</div>`,entry?.cover||groups?.cover);
        return;
      }
      const existing=s.data.shows.find(t=>t.subject===id);
      const info=await rpc('subject',{subject:id}).catch(()=>null);
      if(!box.isConnected)return;
      const origin={...info,subject:id,title:info?.title||label||info?.original,mikan,groups:groups?.groups};
      box.origin=origin;
      const [cover,alternate]=new Set([entry?.cover,info?.cover,groups?.cover].filter(Boolean));
      update(h`<div class="row">${tag('Bangumi '+id,'mild') }${mikan?tag('蜜柑 '+mikan):''}${info?.date&&tag(info.date)}</div>
        ${info?h`<h3>${info.original}</h3><p class="overview">${info.summary||'暂无简介'}</p>`:note('条目详情暂不可用，已保留来源编号。','warn')}
        ${groups&&h`<p class="hint">可选字幕组 · ${groups.groups.length} 个</p><div class="chips">${groups.groups.map(g=>tag(g.name))}</div>`}
        <div class="dialog-foot">${existing?chooseExisting(existing.id,origin):button('newMatch',mikan?'登记并选择订阅':'登记到书架','plus','','primary')}</div>`,cover,id,alternate);
    }catch(e){if(box.isConnected)update(AC.failure(e,button(mikan?'match':'subject','重试','sync',mikan||subject,'outline',label)));}
  }
  function subscribe(id,origin={},intent={}){
    const t=show(id);
    if(!t||t.archived)return AC.toast('请先恢复番剧登记。',true);
    if(!origin.groups?.length){
      const box=AC.dialog('为「'+t.title+'」添加订阅',h`<form data-form="source">
        ${note('通过蜜柑条目获取字幕组。系统会核对它与本番 Bangumi 编号的关系。')}
        ${field('蜜柑条目编号','mikan',intent.mikan||'',{required:true,min:1,max:999999999,type:'number'})}
        <div class="dialog-foot">${button('lookup','按番名查找','search',t.title,'outline') }${submit('读取字幕组')}</div></form>`);
      $('form',box).bound={id,intent};return;
    }
    const groups=origin.groups;
    const group=intent.group||groups[0].id;
    const box=AC.dialog(intent.draftId?'编辑订阅草稿':'设置订阅',h`<form data-form="subscription">
      <h3>${t.title}</h3><p class="hint">第 ${t.season} 季 · 蜜柑 ${origin.mikan} · Bangumi ${t.subject}</p>
      <div class="fields">
        ${select('字幕组','group',groups.map(g=>[g.id,g.name]),group)}
        ${field('规则名称','rule',intent.rule||t.title,{required:true})}
        ${select('字幕偏好','subtitle',[['','不限'],['jianti_neiqian','简体内嵌'],['jianri','简日双语'],['jianti_neifeng','简繁内封'],['fanri','繁日双语'],['fanti_neiqian','繁体内嵌']],intent.subtitle||'')}
        ${field('分集筛选','filter',intent.filter||'',{hint:'例如 1-12'})}
        ${field('必须包含','include',intent.include||'')}
        ${field('额外排除词','exclude',(intent.exclude||[]).join('，'),{hint:'用逗号分开'})}
      </div>${specFields(intent.spec||t.spec)}
      ${check('核对通过后启用自动下载','enabled',intent.enabled??true)}
      <div id="sample"></div>
      <div class="dialog-foot">${button('draft','保存草稿','edit','', 'quiet') }${button('coverage','样本预演','eye','','outline') }${submit('预览订阅')}</div>
    </form>`,true);
    const form=$('form',box);
    form.bound={id,origin,draftId:intent.draftId};form.generation=0;
    form.addEventListener('input',()=>{form.generation++;$('#sample',form).replaceChildren();});
  }
  forms.source=async(data,form)=>{
    const {id,intent}=form.bound;
    const mikan=Number(data.mikan),result=await rpc('groups',{mikan});
    if(!form.isConnected)return;
    if(+form.elements.mikan.value!==mikan)return;
    if(result.subject!==show(id)?.subject)throw 'subject_mismatch';
    if(!result.groups?.length)return AC.toast('该番组暂时没有可选字幕组，请稍后重试。',true);
    if(intent.group&&!result.groups.some(g=>g.id===intent.group))return AC.toast('草稿中的字幕组已失效，请重新核对来源。',true);
    subscribe(id,result,intent);
  };
  function collect(form){
    const f=Object.fromEntries(new FormData(form));
    const {id,origin,draftId}=form.bound;
    const group=origin.groups.find(g=>g.id===+f.group);
    return {id,mikan:origin.mikan,group:group.id,groupName:group.name,rule:f.rule.trim(),include:f.include.trim(),
      exclude:f.exclude.split(/[，,]/).map(v=>v.trim()).filter(Boolean),filter:f.filter.trim(),subtitle:f.subtitle||null,
      spec:spec(f),enabled:f.enabled==='on',draftId:draftId||null};
  }
  const blockers={
    'same_name_rule_already_exists':'规则名称已经存在','zero_matched_samples':'当前没有命中的样本',
    'episode_filter_not_safely_modeled':'无法安全解释分集筛选','qb_filter_intent_mismatch':'下载器与所选条件不一致',
    'unrecognized_samples_present':'存在无法识别的样本','no_samples_available_can_save_draft_only':'没有可用样本，只能保存草稿',
    'qb_filter_would_download_unrecognized_samples':'下载器可能获取未识别样本',
    'sample_title_missing_cannot_prove_rule_safety':'有样本缺少标题','snapshot_not_fresh_or_incomplete':'样本过期或不完整'
  };
  function coverage(p){
    const unavailable=p.blocked||!p.ruleChecksPass;
    const errors=[...(p.enabled?p.enableBlockers:p.writeBlockers)||[]];
    if(p.sharedFeed)errors.push('已有规则使用同一订阅源');
    if(!p.associated)errors.push('无法确定唯一条目关联');
    return h`<div class="sample"><div class="row"><h3>订阅样本</h3>${tag(unavailable?'需要调整':'检查通过',unavailable?'amber':'green')}</div>
      <div class="metrics">${[['样本',p.totalSamples],['命中',p.matchedCount],['排除',p.excludedCount],['未识别',p.unrecognizedCount],['可新增',p.newEpisodeCount]].map(([name,n])=>h`<div><b>${n??'—'}</b><small>${name}</small></div>`)}</div>
      <p class="hint">命中集号 · ${p.seasonEpisodes?.join('、')||'暂未确认'}　已有 ${p.alreadyOwnedEpisodeCount??'—'} 集</p>
      ${errors.length>0&&note([...new Set(errors)].map(v=>{const [k,n]=v.split(':');return (blockers[k]||k)+(n?' '+n:'');}).join('，'),'warn')}
      ${p.rows?.length>0&&h`<details><summary>逐项查看 ${p.rows.length} 条样本</summary>
       <div class="sample-rows">${p.rows.map(v=>h`<div class="line"><div class="grow"><strong>${v.title}</strong><small>${v.resolvedEpisode?AC.ep(v.resolvedEpisode):'集号未确认'} · ${v.qbFilterPass?'下载器通过':'下载器排除'}</small></div>${tag(({matched:'命中',match:'命中',excluded:'排除',unrecognized:'未识别'})[v.decision]||v.decision,v.qbFilterPass?'mild':'')}</div>`)}</div></details>`}
    </div>`;
  }
  forms.subscription=(_,form)=>AC.plan('subscribe',collect(form));
  async function previewSample(){
    const form=$('#panel form'),target=$('#sample',form);
    if(!form.reportValidity())return;
    const ticket=++form.generation;
    put(target,wait('核验字幕组、订阅源和下载规则…'));
    try{const report=await rpc('coverage',collect(form));if(ticket===form.generation)put(target,coverage(report));}
    catch(e){if(ticket===form.generation)put(target,note(AC.message(e),'warn'));}
    if(target.isConnected)target.scrollIntoView({block:'nearest'});
  }
  function ruleList(list){
    if(!list.length)return empty('没有匹配的订阅','通过发现新番选择番剧和字幕组。',button('nav','发现新番','discover','discover','primary'),'rules');
    return h`<div class="stack">${list.map(r=>{
      const t=show(r.showId),draft=r.state==='draft';
      return h`<article class="pane rule"><button class="poster-link" data-go="detail" data-id="${t.id}" aria-label="${t.title}">${AC.cover(t,'small')}</button>
       <div class="grow"><div class="row">${tag(draft?'草稿':r.enabled?'已启用':'已停用',draft?'mild':r.enabled?'green':'')}
        ${!draft&&tag(r.bound?'已绑定':'需核实',r.bound?'':'amber')}<small>第 ${t.season} 季</small></div>
       <h3>${r.name}</h3><small>${r.group||t.group||t.title} · ${stamp(r.updated,true)}</small></div>
       <div class="actions">${draft?[button('editDraft','编辑','edit',r.id,'outline'),button('rulePlan','丢弃','close',r.id,'quiet','discardDraft')]:
       [button('rulePlan',r.enabled?'停用':'恢复',r.enabled?'pause':'play',r.id,'outline',r.enabled?'pauseRule':'resumeRule',!r.bound),
        button('rulePlan','撤订','',r.id,'quiet','unsubscribe',!r.bound)]}</div></article>`;
    })}</div>`;
  }
  function subscriptionList(){
    const list=rules(),states=[['全部',()=>true],['已启用',r=>r.enabled],['已停用',r=>!r.enabled&&r.state!=='draft'],['草稿',r=>r.state==='draft']];
    const filter=s.ruleTab||0;
    return h`${title('订阅管理','字幕组与自动下载规则 · '+list.length+' 条',button('choose','添加订阅','plus','','primary'))}
      <div class="tabs details">${states.map(([k,fn],i)=>h`<button data-go="ruleTab" data-id="${i}" aria-pressed="${String(i===filter)}">${k}<small>${list.filter(fn).length}</small></button>`)}</div>
      ${ruleList(list.filter(states[filter][1]))}`;
  }
  Object.assign(AC,{find,subscribe,coverage,ruleList,discovery:d});
  Object.assign(pages,{discover,rules:subscriptionList});
  AC.mount.discover=()=>{if(!d.result&&!d.loading&&!d.error)fetchDiscovery();};
  Object.assign(actions,{
    register:()=>edit(),edit:id=>edit(show(id)),calendar:restore,currentSeason,refetch:()=>fetchDiscovery(true),
    weekday:id=>{
      d.day=+id;d.explicitDay=true;
      if(same(d.last,d))Object.assign(d.last,{day:d.day,explicitDay:true});
      draw('[data-go=weekday][data-id="'+d.day+'"]');
    },
    moreResources:()=>{d.limit+=10;draw('[data-go=copyResource][data-id="'+(d.limit-10)+'"]');},
    copyResource:async i=>{
      const id=d.result?.resources?.[+i]?.id;
      if(!/^[0-9a-f]{40}$/.test(id))return;
      const url='https://mikanani.me/Home/Episode/'+id;
      try{await navigator.clipboard.writeText(url);AC.toast('已复制蜜柑资源详情链接');}
      catch{const box=AC.dialog('复制蜜柑详情链接',h`<input aria-label="资源详情链接" readonly value="${url}">`);$('input',box).select();}
    },
    subject:(id,label)=>match(null,label,+id),match:(id,label)=>match(+id,label),
    newMatch:()=>edit({},$('#panel .dialog-body').origin),
    fromMatch:id=>subscribe(id,$('#panel .dialog-body').origin),subscribe:id=>subscribe(id),
    choose:()=>AC.dialog('选择已登记的番剧',h`<div class="stack">${AC.visible().map(t=>h`<button class="result" data-go="subscribe" data-id="${t.id}">${AC.cover(t,'mini')}<strong class="grow">${t.title}</strong>${icon('next')}</button>`)}${button('nav','发现其他番剧','search','discover')}</div>`),
    draft:()=>{const form=$('#panel form');if(form.reportValidity())return AC.plan('draft',collect(form));},
    editDraft:async id=>{
      const box=AC.dialog('编辑订阅草稿',wait('正在读取草稿…'));
      try{
        const r=await rpc('draft',{id});
        if(box.isConnected)subscribe(r.id,{},r);
      }catch(e){if(box.isConnected)put(box,AC.failure(e,button('editDraft','重试','sync',id)));}
    },
    coverage:previewSample,
    ruleTab:id=>{s.ruleTab=+id;AC.render();},
    rulePlan:(id,type)=>AC.plan(type,{id:AC.rule(id).showId,ruleId:id})
  });
  forms.find=f=>find(f.q.trim());
  AC.changes.year=value=>openSeason(+value);
  AC.changes.quarter=value=>openSeason(d.year,+value);
})();
