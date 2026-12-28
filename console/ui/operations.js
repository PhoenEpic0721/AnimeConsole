'use strict';
(() => {
  const {s,$,h,put,icon,button,select,tag,title,note,empty,wait,stamp,bytes,ep,rpc,show,actions,pages}=AC;
  const names={
    sync:'整理',scheduled:'定时整理',pause:'暂停外部写入',resume:'恢复外部写入',backup:'创建备份',
    subscribe:'创建订阅',draft:'保存订阅草稿',discardDraft:'丢弃草稿',pauseRule:'停用订阅',resumeRule:'恢复订阅',unsubscribe:'撤订',
    reviewAccept:'确认复核结果',reviewRestore:'撤回已核实的变更',register:'登记番剧',edit:'编辑登记',pauseSort:'暂停整理',resumeSort:'恢复整理',
    archive:'移入归档',unarchive:'恢复登记',hide:'隐藏',restore:'恢复显示',cleanup:'清理失效任务',fill:'补充单集资料',refresh_episode:'单集刷新',refresh:'通知媒体库',
    link:'新建硬链接',upgrade:'保留旧版并换版',index:'核实索引',series:'登记剧集资料',feed:'添加订阅源',rule:'变更下载规则',restore_nfo:'撤回资料文件',recover_visibility:'撤回可见性变更'
  };
  const states={original:'保持原状',expected:'符合预期',partial:'部分完成',unexpected:'存在意外变化',manual:'需要人工检查',running:'执行中',succeeded:'成功',failed:'失败',review:'待复核',resolved:'已复核',cancelled:'已取消',preview:'待确认',dispatched:'已发送',prepared:'已准备',skipped:'已跳过'};
  const explanations={
    register:'只添加登记，不会自动创建下载规则。请核对新目录名、条目编号和季数。',edit:'仅更新本地登记。已存在的媒体文件和远端规则保持原样。',
    backup:'复制当前数据库和配置引用，并校验完整性和外键。视频、下载目录和 Windows 凭据不包含在副本中。',
    pause:'暂停后台整理和所有外部写入。仍可读取书架、编辑本地登记或备份。',resume:'恢复外部写入。下一次定时整理将按当前登记检查新文件和缺失资料。',
    subscribe:'先建立停用规则，回读匹配后才按选择启用。启用后下载器可能立即开始下载。',draft:'只保存本地意图，可稍后继续编辑。',
    pauseRule:'停止此规则以后的自动下载。已有下载和订阅源都会保留。',resumeRule:'恢复此规则的自动下载。下载器可能立即处理符合条件的文章。',
    unsubscribe:'从下载器撤下这条规则，保留订阅源、下载文件和历史记录。重新订阅需要重新核对样本。',discardDraft:'草稿将从待办中移除，下载器保持原样。',
    reviewRestore:'只移动当前核实过的文件。若文件身份或服务状态变化，操作会停止。',reviewAccept:'根据当前回读更新本地记录，不会重新发送外部请求。',
    hide:'把指定的上架文件移至同卷恢复区，保留下载源和单集资料。媒体库可能需要时间更新索引。',
    restore:'从恢复区放回原来的位置。已占用的位置不会被替换。',cleanup:'只移除这一个失效下载任务，明确保留文件。若仍有引用或文件存在，将拒绝执行。',
    archive:'从在架列表中移除，暂停整理并保留历史与文件。',unarchive:'返回在架列表，重新纳入自动整理范围。',
    pauseSort:'跳过本番的定时整理。现有订阅和下载仍会继续。',resumeSort:'本番将在下一轮自动整理中重新检查。'
  };
  const stateTag=state=>tag(states[state]||state,state==='succeeded'||state==='resolved'||state==='expected'?'green':['failed','review','unexpected','partial'].includes(state)?'amber':'');
  const setting=(name,body,control)=>h`<div class="setting"><div class="grow"><strong>${name}</strong><p>${body}</p></div><div class="actions">${control}</div></div>`;
  const metrics=rows=>h`<div class="metrics">${rows.map(([label,n])=>h`<div><b>${n??'—'}</b><small>${label}</small></div>`)}</div>`;
  const kv=(key,value)=>h`<div class="kv"><small>${key}</small><strong>${value??'未确认'}</strong></div>`;
  const explain=code=>code&&code!=='none'?AC.message(code):'';
  function syncReport(p){
    const c=p.counts||{};
    return h`${metrics([['下载链接',c.linked||0],['独立存档',c.archive_preserved||0],['已索引',c.indexed||0],['订阅',c.rules||0]])}
      ${p.issues?.map(v=>note((show(v.showId)?.title||'本机')+(v.number?' · '+ep(v.number):'')+'　'+AC.message(v.code),'warn'))}
      ${p.readOnly?h`<h3>计划变更 · ${p.actions||0} 项</h3>`:h`<p>已核实变更 ${p.changed||0} 项</p>`}
      ${p.changes?.map(x=>h`<div class="line"><div class="grow"><strong>${show(x.showId)?.title}</strong><small>${ep(x.number)}</small></div>${tag(names[x.kind],'mild')}</div>`)}
      ${p.observations?.map(x=>h`<div class="summary">${kv('拟用标题',x.proposedTitle)}${kv('简介',x.fillOverview?'补齐缺失内容':'保留原状')}
       ${kv('首播日期',x.preserveDate?'保留媒体库现值':x.proposedDate||'不写入日期')}${kv('已绑定来源',x.sources)}</div>`)}
      ${p.readOnly&&note(p.actions?'确认前会重新检查。遇到冲突的分集将保留原状。':'本轮没有需要改动的项目。')}`;
  }
  function proposal(kind,p,input){
    if(kind==='sync')return syncReport(p);
    const t=show(p.showId||input.id);
    return h`${note(explanations[kind]||'请核对本次范围。',p.blocked?'warn':'')}
       <div class="summary">
        ${(t||p.title)&&kv('番剧',p.title||t.title)}
        ${p.number&&kv('分集',ep(p.number))}
        ${p.name&&kv('规则',p.name)}
        ${p.group&&kv('字幕组',p.group)}
        ${p.episodes?.length>0&&kv('涉及集号',p.episodes.join('、'))}
        ${p.season!=null&&kv('季数',p.season)}${p.subject&&kv('Bangumi',p.subject)}
        ${input.romaji&&kv('命名标题',input.romaji)}${input.note&&kv('备注',input.note)}
        ${input.offset!=null&&kv('集号偏移 / 累计起点',input.offset+' / '+(input.start||'未设置'))}
        ${p.task&&kv('任务标识',p.task.slice(0,10))}
        ${kind==='subscribe'&&kv('自动下载',p.enabled?'核对后启用':'保持停用')}
        ${kind==='backup'&&kv('备份内容',p.shows+' 部 / '+p.episodes+' 集 / '+p.rules+' 条规则记录')}
       </div>
       ${kind==='subscribe'&&AC.coverage(p)}${p.coverage&&kind==='resumeRule'&&AC.coverage(p.coverage)}`;
  }
  let pending=null,expiryTimer;
  const decision=$('#confirm');
  function decisionBox(heading,body){
    clearTimeout(expiryTimer);
    put(decision,h`<div class="dialog-head"><h2 id="decision-title" tabindex="-1">${heading}</h2></div><div class="dialog-body">${body}</div>`);
    if(!decision.open)decision.showModal();
    $('#decision-title',decision).focus({preventScroll:true});
    decision.scrollTop=0;
  }
  function expirePreview(){
    const submit=$('[data-go=confirm]',decision);
    if(!submit||!pending)return;
    submit.disabled=true;
    $('#expires',decision).textContent=AC.message('expired');
    if(document.activeElement===submit||!decision.contains(document.activeElement))$('[data-go=cancel]',decision).focus();
  }
  decision.addEventListener('close',()=>{if(!decision.open){clearTimeout(expiryTimer);pending=null;}});
  async function plan(type,input={},done){
    if(s.writing||decision.open)return;
    if(s.stale)throw s.stale;
    s.writing=true;
    const readonly=!s.data.health.active||s.mode.verify;
    try{
      if(readonly&&type!=='sync')throw 'read_only';
      decisionBox('核对'+names[type],wait(type==='sync'?'检查媒体、下载和索引…':'正在核对操作范围…'));
      const ticket=readonly?{proposal:await rpc('previewSync',input)}:await rpc('plan',{type,input});
      const p=ticket.proposal;
      const danger=['unsubscribe','discardDraft','cleanup','hide','reviewRestore'].includes(type);
      const locked=readonly||p.blocked||(p.issues?.length>0&&!p.actions);
      pending={ticket,type,done,locked};
      decisionBox(names[type]+'预览',h`${proposal(type,p,input)}
        ${!readonly&&h`<p class="hint" id="expires" role="status">有效至 ${new Date(ticket.expires*1000).toLocaleTimeString('zh-CN')} · 操作 ${ticket.id.slice(0,8)}</p>`}
        <div class="dialog-foot">${button('cancel',locked?'关闭':'取消','','','outline')}
        ${!locked&&button('confirm',type==='sync'&&!p.actions?'记录检查结果':'确认'+names[type],'check','',danger?'danger':'primary')}</div>`);
      if(!locked)expiryTimer=setTimeout(expirePreview,Math.max(0,ticket.expires*1000-Date.now()));
    }catch(e){
      decisionBox('预览未完成',h`${note(AC.message(e),'warn')}<div class="dialog-foot">${button('cancel','返回','','','outline')}</div>`);
    }finally{s.writing=false;}
  }
  async function cancel(){
    if(s.writing)return;const current=pending;pending=null;decision.close();
    if(current?.ticket.id)await rpc('cancel',{id:current.ticket.id}).catch(()=>AC.toast('本次没有确认，预览将在到期后失效。'));
  }
  decision.addEventListener('cancel',event=>{event.preventDefault();cancel();});
  async function confirm(){
    if(!pending||pending.locked||s.writing||!decision.open)return;
    const {ticket,type,done}=pending;
    if(!ticket.id||ticket.proposal.blocked)return;
    if(Date.now()>=ticket.expires*1000)return expirePreview();
    s.writing=true;pending=null;
    decisionBox('正在'+names[type],wait('确认执行范围并核实结果，请稍候…'));
    try{
      let status;
      try{status=await rpc('confirm',{id:ticket.id,digest:ticket.digest,confirm:true});}
      catch(e){
        status=await rpc('status',{id:ticket.id}).catch(()=>null);
        if(!status||status.state==='preview')throw e;
      }
      await AC.reload(false);
      if(status.state==='succeeded'){
        AC.dismiss();AC.render();
        const result=status.result;
        AC.toast(type==='sync'?'整理完成，已核实 '+(result.changed||0)+' 项变更。':names[type]+'成功');
        if(done)done(result);
      }else{
        const reason=status.result?.code||status.result?.issues?.[0]?.code;
        decisionBox(names[type]+' · '+(states[status.state]||'请核实'),h`${note(reason?AC.message(reason):'请通过运行记录查询原操作。','warn')}${kv('操作编号',ticket.id)}
         <div class="dialog-foot">${button('cancel','返回') }${button('nav','查看运行记录','activity','activity','primary')}</div>`);
        s.pendingDraw=true;
      }
    }catch(e){
      decisionBox('需要核实操作结果',h`${note(AC.message(e),'warn') }${kv('操作编号',ticket.id)}<p class="hint">只查询原操作，避免重复执行。</p>
       <div class="dialog-foot">${button('cancel','关闭')}${button('status','查询结果','history',ticket.id,'primary')}</div>`);
    }finally{s.writing=false;}
  }
  function runList(items){
    return items.map(r=>h`<div class="line" tabindex="-1" data-cursor="${r.cursor}"><div class="round">${icon(r.trigger==='scheduled'?'clock':'sync')}</div>
      <div class="grow"><strong>${r.trigger==='scheduled'?'定时整理':r.preview?'整理预演':'手动整理'}${r.current?'':' · AC01'}</strong>
        <small>${stamp(r.started)} · ${r.changes??0} 项变更</small>
        ${r.code&&r.code!=='none'&&h`<small class="caution">${explain(r.code)}</small>`}
        ${r.counts&&h`<small>${r.counts.indexed||0} 集索引 · ${r.counts.rules||0} 条规则</small>`}
      </div>${stateTag(r.state)}</div>`);
  }
  function mergeHistory(previous,current){
    // The overview is a moving 60-row window. Keep the rows pushed off its
    // end after loading older pages, but never bridge two disjoint pages.
    if(!s.older||!previous?.length)return;
    const boundary=current.at(-1)?.cursor;
    if(!previous.some(row=>row.cursor===boundary)){
      s.older=null;s.historyEnd=false;return;
    }
    const newest=previous.filter(row=>row.cursor<boundary);
    if(!newest.length)return;
    s.older=[...newest,...s.older];
  }
  function activity(){
    const {health,review,operations,runs,alerts,history}=s.data;
    const [state,tone]=AC.badge(),tab=s.runTab||'runs';
    const list=s.older?.length?[...runs,...s.older]:runs;
    return h`${title('运行记录','定时整理在桌面关闭后仍可独立运行。',button('plan','整理预演','sync','sync','primary'))}
      <div class="pane health"><div class="row"><i class="light ${tone}"></i><strong>${state}</strong><small>${health.lastSuccess?'上次成功 · '+stamp(health.lastSuccess):'本版尚无定时成功记录'}</small></div>
        ${metrics([['待复核',health.review],['异常',health.alerts],['待索引',health.indexPending],['待补资料',health.metadataPending]])}</div>
      ${alerts.length>0&&h`<div class="stack">${alerts.map(a=>note(h`${show(a.showId)?.title} ${a.number?ep(a.number):''} · ${AC.message(a.code)}`,'warn'))}</div>`}
      ${review.length>0&&h`<h2>需要复核</h2><div class="pane">${review.map(v=>h`<div class="line"><div class="grow"><strong>${names[v.kind]||v.kind} · ${show(v.showId)?.title||'本机'}</strong><small>${stamp(v.updated)} ${explain(v.code)}</small></div>
        ${v.state==='review'?button('review','核实结果','eye',v.id,'outline'):stateTag(v.state)}</div>`)}</div>`}
      <div class="tabs details" role="group" aria-label="记录分类">${[['runs','同步记录'],['operations','操作记录']].map(([key,label])=>h`<button data-go="runTab" data-id="${key}" aria-pressed="${String(tab===key)}">${label}</button>`)}</div>
      ${tab==='runs'?h`<div class="pane" id="runs">${list.length?runList(list):empty('暂无同步记录','完成首次整理后，这里会显示执行时间和结果。','','history')}</div>
        ${list.length>=60&&!s.historyEnd&&h`<div class="center">${button('earlier','加载更早记录','history',list.at(-1).cursor,'outline')}</div>`}`:
       h`<div class="pane">${operations.length?operations.map(op=>h`<div class="line"><div class="grow"><strong>${names[op.type]||'本机操作'}</strong>
         <small>${stamp(op.updated)} · ${op.id.slice(0,8)}</small></div>${stateTag(op.state)}${button('status','查看结果','next',op.id,'icon-only')}</div>`):empty('还没有操作','确认过的操作及故障将保存在这里。','','history')}</div>`}
      <p class="hint">AC01 历史中保留 ${history.partial} 次部分完成和 ${history.pendingSteps} 个未结步骤。旧计划不会重放。</p>`;
  }
  async function status(id){
    $('#confirm').close();
    const box=AC.dialog('操作结果',wait());
    try{
      const v=await rpc('status',{id});if(!box.isConnected)return;
      const data=v.result;
      put(box,h`<div class="row"><h3>${names[v.kind]}</h3>${stateTag(v.state)}</div>
       ${kv('操作编号',v.id)}${kv('更新时间',stamp(v.updated))}${data?.code&&note(AC.message(data.code),'warn')}
       ${data?.counts&&syncReport(data)}${v.kind==='backup'&&data?.verified&&kv('已验证副本',bytes(data.size))}
       <div class="dialog-foot">${button('status','再次查询','sync',id)}${button('close','完成','','','primary')}</div>`);
    }catch(e){if(box.isConnected)put(box,AC.failure(e,button('status','再次查询','sync',id)));}
  }
  async function review(id){
    const box=AC.dialog('复核外部变更',wait('只读检查文件和服务…'));
    try{
      const p=await rpc('review',{id});if(!box.isConnected)return;
      put(box,h`<div class="row"><h3>${p.title}</h3>${stateTag(p.state)}</div>
        ${kv('操作',names[p.kind])}${p.number&&kv('分集',ep(p.number))}${p.name&&kv('规则',p.name)}
        ${p.remaining!=null&&kv('仍需恢复',p.remaining+' 个文件')}
        ${p.actual&&['before','after','actual'].map((key,i)=>h`<details><summary>${['原始资料','预期资料','当前资料'][i]}</summary>
          ${kv('标题',p[key].title)}${kv('首播时间',p[key].date)}${kv('来源',p[key].providers?.join('、'))}
          <p class="overview">${p[key].overview||'暂无简介'}</p></details>`)}
        ${!p.accept&&!p.restore&&note('当前结果无法安全确认或撤回。请保留现场，等待服务完成处理后重新核实。','warn')}
        <div class="dialog-foot">${button('review','重新核实','sync',id)}
         ${p.restore&&button('reconcile','预览撤回','history',id,'outline','reviewRestore')}
         ${p.accept&&button('reconcile','核对并登记','check',id,'primary','reviewAccept')}</div>`);
    }catch(e){if(box.isConnected)put(box,AC.failure(e,button('review','重新核实','sync',id,'outline')));}
  }
  function settings(){
    const {health,version,migrated,backups}=s.data;
    const [state,tone]=AC.badge();
    return h`${title('设置','本机配置与数据保护',button('audit','检查服务','shield','','primary'))}
      <h2>后台与写入</h2><div class="pane">
        ${setting('定时整理',health.active?'由 Windows 计划任务运行，关闭桌面窗口不影响调度。':'正在核验只读副本，本窗口不能修改数据。',tag(state,tone))}
        ${setting('外部写入','仅补缺失资料，保留下载源、既有文件与历史版本。',button('plan',health.paused?'恢复写入':'暂停写入',health.paused?'play':'pause',health.paused?'resume':'pause','outline'))}
      </div>
      <h2>显示与交互</h2><div class="pane">
        ${setting('界面缩放','Ctrl + 加减号缩放，Ctrl + 0 还原。',select('缩放','scale',[...new Set([75,90,100,110,125,150,175,200,s.zoom])].sort((a,b)=>a-b).map(n=>[n,n+'%']),s.zoom,'inline'))}
        ${setting('快速搜索','按 Ctrl + K 搜索本地书架，通过回车查找在线条目。',button('quick','打开搜索','search','','outline'))}
      </div>
      <h2>备份与恢复</h2><div class="pane">
        ${setting('本机备份','校验数据库与配置副本。恢复流程会先核实期间发生的文件和订阅变化。',button('plan','创建备份','archive','backup','outline'))}
        ${backups.map(b=>setting(stamp(b.created),bytes(b.size)+' · '+b.id.slice(0,8),button('backupCheck','校验副本','shield',b.id,'outline')))}
      </div>
      <h2>关于</h2><div class="pane">${setting('番剧控制台 AC02 · '+version,'海岸版 · 数据迁入于 '+stamp(migrated),button('quit','退出桌面端','exit','','outline'))}</div>`;
  }
  async function audit(){
    const box=AC.dialog('服务与文件核验',wait('正在只读核对下载器、媒体库和索引…'));
    try{
      const [r,feeds]=await Promise.all([rpc('audit'),rpc('feeds').catch(()=>null)]);if(!box.isConnected)return;
      const i=r.inventory;
      put(box,h`${note(r.verified?'服务可读取，已核对媒体文件与规则。':'部分记录无法核实，请检查下方数据。',r.verified?'':'warn')}
       ${kv('书架',r.shows+' 部 / '+i.placements+' 集') }${kv('qBittorrent', (i.rule_verified||0)+' 条规则 · '+(i.feed_verified||0)+' 个订阅源')}
       ${feeds?kv('订阅自动下载',(feeds.automatic&&feeds.processing?'已开启':'未开启')+' · '+feeds.noError+' / '+feeds.enabledSources+' 个源无报错'):note('订阅源状态未确认。','warn')}
       ${kv('Jellyfin',(i.indexed||0)+' 集已索引') }${kv('文件身份',(i.link_verified||0)+' 个下载链接 · '+(i.local_verified||0)+' 个独立存档')}
       ${kv('单集资料',(i.nfo_present||0)+' 份现有 · '+(i.nfo_missing||0)+' 份缺失') }${kv('受管摘要',(i.managed_verified||0)+' 份通过')}
       ${kv('检查时间',stamp(r.at))}${!r.verified&&note('索引、文件或规则存在差异，请先运行整理预演。','warn')}
       <div class="dialog-foot">${button('close','完成','','','primary')}</div>`);
    }catch(e){if(box.isConnected)put(box,AC.failure(e,button('audit','重试','sync')));}
  }
  async function backupCheck(id){
    const box=AC.dialog('校验本机备份',wait('检查摘要、数据结构和外键…'));
    try{
      const report=await rpc('backupCheck',{id});if(!box.isConnected)return;
      put(box,h`${note('副本摘要、完整性与外键通过核验。') }${kv('备份时间',stamp(report.at))}${kv('书架',report.shows+' 部 · '+report.episodes+' 集')}
       ${kv('备份编号',id)}${kv('SHA-256',report.sha256)}
       ${!report.sameRevision&&note('备份创建后已有新变化。恢复前需要核对这些变化，防止覆盖新记录。','warn')}`);
    }catch(e){if(box.isConnected)put(box,AC.failure(e,button('backupCheck','重新校验','sync',id)));}
  }
  Object.assign(AC,{plan,setting,proposal,mergeHistory});
  Object.assign(pages,{activity,settings});
  Object.assign(actions,{
    plan:(type,id)=>plan(type,id?{id}:{}),confirm,cancel,status,review,audit,backupCheck,
    reconcile:(id,type)=>plan(type,{step:id}),
    runTab:key=>{s.runTab=key;AC.render();},
    earlier:async (before,_,trigger)=>{
      const previous=s.data.runs;
      const r=await rpc('history',{before:Number(before)});
      if(!s.older){s.older=[];mergeHistory(previous,s.data.runs);}
      if((s.older?.at(-1)||s.data.runs.at(-1))?.cursor!==Number(before))return;
      s.older=[...s.older||[],...r.items];s.historyEnd=r.items.length<60;
      if(s.page==='activity'){
        const focused=trigger&&document.activeElement===trigger;
        AC.render();
        if(focused){
          const first=r.items[0]||previous.at(-1);
          const row=$('#runs [data-cursor="'+CSS.escape(String(r.items.length?first.cursor:before))+'"]');
          row?.focus();
        }
      }
    }
  });
  AC.changes.scale=value=>AC.scale(value);
})();
