'use strict';
(() => {
  const {s,$,$$,h,put,icon,button,tag,wait,empty,invoke,rpc,actions,pages,forms,inputs,changes,save}=AC;
  const navigation = [['shelf','我的追番'],['updates','最近上架'],['discover','发现新番'],['rules','订阅管理'],['activity','运行记录'],['settings','设置']];
  const feedback=$('#feedback'), main=$('#main'), panel=$('#panel'), decision=$('#confirm');
  let reloadCount=0, toastTimer=0;
  const messages={
    busy:'另一个操作正在处理，请稍后再试。',read_only:'此窗口只允许读取。',paused:'外部写入已暂停。可在设置中恢复。',
    stale:'数据已变化，请重新预览。',expired:'本次预览已过期，请重新生成。',changed:'资料在确认前已发生变化，请重新核对。',
    rule_changed:'下载器中的规则已变化。请检查规则的归属和内容。',rule_ownership:'规则的登记信息与下载器不符，已停止更改。',
    rule_unsafe:'近期样本没有通过启用检查。请调整规则并重新预演。',shared_rule:'规则或订阅源与现有登记重叠。',feed_missing:'下载器未返回预期的订阅源。',
    qb_unavailable:'无法连接 qBittorrent，请检查本机服务。',qb_files:'下载器未返回完整文件清单。',jellyfin_unavailable:'无法读取 Jellyfin，请检查本机服务。',
    bangumi_failed:'Bangumi 暂时没有返回可核实的资料。',mikan_unavailable:'蜜柑计划暂时无法访问。',search_unavailable:'两个检索来源都未能返回结果。',
    provider_mismatch:'资料来源与当前分集不匹配。',index_mismatch:'媒体库中的季、集或条目与本地记录不符。',index_pending:'等待媒体库完成索引。',
    index_incomplete:'媒体库的分页结果不完整。',refresh_pending:'已发送刷新，尚未核实最终结果。',review_required:'有操作需要复核，请查看运行记录。',
    service_drift:'媒体库字段与预期不一致，已停止自动改动。',nfo_identity_changed:'资料文件已被替换，已保护现场文件。',
    nfo_changed:'资料文件已被修改。',missing_or_duplicate:'没有找到唯一记录。',file_missing:'找不到所需文件。',disk_full:'磁盘空间不足，请检查可用容量。',denied:'无法访问所需的文件。',
    binding_drift:'本机绑定或配置已变更，已停止写入。',legacy_active:'旧版仍允许写入，AC02 已停止操作。',
    subscriptions_exist:'请先撤订并处理草稿，再移入归档。',duplicate_show:'已有相同目录或 Bangumi 条目，请检查书架和归档。',
    too_many:'条目数量已达上限，请检查书架或订阅数量。',
    registration:'请检查目录名、标题、季数和条目编号。',directory_occupied:'该目录已经有内容，请核实登记归属。',
    protected_mapping:'已有分集或订阅，季数、编号与集号映射受到保护。',subject_mismatch:'蜜柑条目与所选番剧不匹配。',
    unowned_task:'没有足够证据证明任务仅属于此番。',shared_download:'下载任务仍有引用或已完成，已阻止清理。',
    existing_source:'检测到来源文件，已阻止清理。',source_missing:'找不到登记过的下载来源。',source_identity:'下载来源的文件身份发生变化。',
    unsupported_spec:'请选择有效规格。',calendar_incomplete:'无法识别蜜柑日历内容，请重试或切换季度。',groups_incomplete:'暂时无法取得字幕组清单。',
    mikan_search_incomplete:'蜜柑搜索结果解析不完整。',bangumi_search_incomplete:'无法识别 Bangumi 搜索结果。',
    episode_title_pending:'该集尚未公布可用标题。',metadata_ambiguous:'旧版未能确定分集资料。',interrupted:'上一次处理被中断。',blocked:'当前条件不允许执行，请先处理提示。'
  };
  function message(error) {
    if (Object.hasOwn(messages,error)) return messages[error];
    return '暂时无法完成。'+(/^[a-z_0-9]{1,64}$/.test(String(error))?'（'+error+'）':'请刷新并查看运行记录。');
  }
  function toast(text,bad=false) {
    clearTimeout(toastTimer);
    const where=decision.open?decision:panel.open?panel:document.body;
    where.append(feedback);
    put(feedback,h`<div class="toast ${bad?'warn':''}">${icon(bad?'alert':'check',17)}${text}</div>`);
    toastTimer=setTimeout(()=>feedback.replaceChildren(),bad?6500:2800);
  }
  function failure(error,action) {return empty('读取未完成', message(error),action,'alert');}
  function dialog(label,body,wide=false) {
    put(panel,h`<div class="dialog-head"><h2 id="panel-title">${label}</h2>${button('close','关闭','close','','icon-only')}</div><div class="dialog-body">${body}</div>`);
    panel.classList.toggle('large',wide);
    if(!panel.open)panel.showModal();
    else $('[data-go=close]',panel).focus({preventScroll:true});
    panel.scrollTop=0;
    AC.posters?.(panel);
    return $('.dialog-body',panel);
  }
  function dismiss(){
    if (decision.open)decision.close();
    if (panel.open)panel.close();
  }
  function badge(){
    const a=s.data.health;
    if(!a.active)return ['只读核验','mild'];
    if(a.paused)return ['已暂停','amber'];
    if(a.review)return ['待复核 '+a.review,'amber'];
    if(a.latest?.state==='running')return a.fresh?['正在整理','mild']:['同步超时','amber'];
    if(a.ok)return ['同步正常','green'];
    if(!a.latest)return ['等待首轮','mild'];
    return [a.fresh?'需要检查':'同步超时','amber'];
  }
  function chrome(){
    const [status,tone]=badge(),current=s.page==='detail'?'shelf':s.page;
    const nav=([id,label])=>h`<button data-go="nav" data-id="${id}" aria-label="${label}" title="${label}" ${current===id&&h`aria-current="page"`}>${icon(id,20)}<span>${label}</span>${id==='activity'&&s.data.health.review>0&&h`<i class="unread"></i>`}</button>`;
    put($('#rail'),h`<div class="brand"><svg width="38" height="38" viewBox="0 0 44 44" aria-hidden="true"><path fill="currentColor" d="M2 30 19 5q3-4 6 0l5 8-7 10-2-4-6 10 14-1 5-8 8 13q1 4-3 4H5Q-2 37 2 30Z"/><path d="m33 1 2.4 6.6L42 10l-6.6 2.4L33 19l-2.4-6.6L24 10l6.6-2.4Z" fill="#ffba91"/></svg><div>AnimeConsole<small>番剧控制台 · AC02</small></div></div>
      <nav aria-label="主导航"><span class="nav-group">我的空间</span>${navigation.slice(0,4).map(nav)}<span class="nav-group">系统</span>${navigation.slice(4).map(nav)}</nav>
      <div class="rail-bottom"><button class="health-btn" data-go="nav" data-id="activity" title="${status}" aria-label="${status}"><i class="light ${tone}"></i><span>${status}</span>${icon('next',14)}</button><small>海岸版 · v${s.data.version}</small></div>`);
    put($('#top'),h`<div class="crumb">${s.page==='detail'?button('back','返回','back','','compact'):h`<span>番剧控制台</span>${icon('next',14)}<strong>${navigation.find(v=>v[0]===current)?.[1]}</strong>`}</div>
      <div class="top-actions">
       <button class="quick" data-go="quick" aria-label="搜索书架或发现新番">${icon('search',17)}<span>搜索番剧</span><kbd>Ctrl K</kbd></button>
       ${button('reload','重新读取','sync','','icon-only')}
       ${button('register','登记番剧','plus','','primary compact')}
      </div>`);
    put($('#notice'),s.stale?h`<div class="strip">读取失败，仍显示上次成功读取的记录。${message(s.stale)}${button('reload','重试')}</div>`:null);
  }
  // Restore the exact control, including episode, row and sub-action. Action
  // names alone can match a different episode or an adjacent destructive step.
  function bookmark(){
    const el=document.activeElement;
    const root=el?.closest('#rail,#top,#notice,#main');
    if(!root)return;
    const {go,id,x,input}=el.dataset;
    if(go){
      const matches=()=>$$('[data-go]',root).filter(b=>b.dataset.go===go&&b.dataset.id===id&&b.dataset.x===x);
      const i=matches().indexOf(el);
      return ()=>matches()[i];
    }
    const name=el.name;
    if(input||name)return ()=>$$('input,select',root).find(b=>b.dataset.input===input&&b.name===name);
    if(el.matches('h1'))return ()=>$('h1',root);
  }
  function restoreFocus(target){
    if(!target||panel.open||decision.open)return;
    const next=target();
    (next&&!next.disabled?next:$('h1',main)||main).focus({preventScroll:true});
  }
  function render(reset=false) {
    if (!s.data) return;
    const target=!reset&&bookmark();
    s.pendingDraw=false;
    s.epoch++;chrome();
    if(reset)$('#surface').scrollTop=0;
    put(main,pages[s.page]());
    AC.posters?.(main);
    if(reset)($('h1',main)||main).focus({preventScroll:true});
    else restoreFocus(target);
    AC.mount?.[s.page]?.();
  }
  function go(page,id='') {
    if(!Object.hasOwn(pages,page))return;
    if(page==='detail'){
      if(!AC.show(id))return toast('未找到登记条目。',true);
      if(s.page!=='detail')s.previous={page:s.page,top:$('#surface').scrollTop,focus:bookmark()};
      s.detail=id;s.detailTab='episodes';s.selected=null;
    }
    dismiss();s.page=page;render(true);
  }
  function repaintChrome(){
    const active=document.activeElement;
    const target=!main.contains(active)&&bookmark();
    chrome();restoreFocus(target);
  }
  function changedSince(previous,next){
    if(s.stale||!previous||previous.revision!==next.revision)return true;
    // Ignore heartbeat age and sample time. Compare actionable status even
    // when both the old and new snapshots are unhealthy.
    const changes=['active','paused','ok','fresh','review','alerts','indexPending','metadataPending','lastSuccess'];
    if(changes.some(key=>previous.health[key]!==next.health[key]))return true;
    if(previous.health.latest?.state!==next.health.latest?.state)return true;
    return ['runs','operations','review','alerts','backups'].some(key=>JSON.stringify(previous[key])!==JSON.stringify(next[key]));
  }
  async function reload(redraw=true,silent=false) {
    const token=++reloadCount;
    try {
      const result=await rpc('overview');
      if(token!==reloadCount)return false;
      const changed=!silent||changedSince(s.data,result);
      AC.mergeHistory(s.data?.runs,result.runs);
      s.stale='';s.data=result;
      if(redraw&&changed){
        if(panel.open||decision.open||s.page==='discover'){
          s.pendingDraw=s.page!=='discover';
          repaintChrome();
        }else if(silent&&s.page==='shelf'&&document.activeElement?.matches('[data-input=shelf],select[name=sort]')){
          repaintChrome();AC.updateShelf();
        }else render();
      }
      s.ready=true;
      return true;
    } catch(e){
      if(token!==reloadCount)return;
      s.stale=String(e);
      if(s.data)repaintChrome();
      else put(main,failure(e,button('reload','重新读取','sync')));
      if(!silent)toast(message(e),true);
      return false;
    }
  }
  async function operate(node,fn){
    if(node.dataset.running || node.disabled)return;
    node.dataset.running='1';node.setAttribute('aria-busy','true');
    try{await fn();}catch(e){toast(message(e),true);}
    finally{delete node.dataset.running;node.removeAttribute('aria-busy');}
  }
  Object.assign(actions,{
    nav:go,back:()=>{
      const dest=s.previous||{page:'shelf'};
      go(dest.page);$('#surface').scrollTop=dest.top||0;restoreFocus(dest.focus);
    },
    detail:id=>go('detail',id),reload:async()=>{
      if(s.page==='discover'&&!s.stale)return actions.refetch();
      if(await reload())toast('已更新本地记录');
    },
    close:()=>panel.close(),quit:()=>invoke('quit'),
    quick:()=>{
      const box=dialog('快速搜索',h`<form data-form="quick" class="querybar"><input name="q" type="search" aria-label="搜索本地书架" placeholder="输入番名、别名或条目编号" maxlength="60" autocomplete="off">${AC.submit('在线发现','search')}</form><div id="hits"></div>`);
      $('input',box).focus();inputs.quick('');
    }
  });
  inputs.quick=(text)=>{
    const found=AC.localSearch(s.data.shows,text);
    put($('#hits'),found.length?found.map(AC.resultRow):empty('本地没有匹配','按回车从蜜柑和 Bangumi 检索。','','search'));
    AC.posters?.($('#hits'));
  };
  forms.quick=data=>{if(data.q.trim())AC.find(data.q.trim());};
  document.addEventListener('click',e=>{
    const node=e.target.closest('button[data-go]');
    if(!node||!Object.hasOwn(actions,node.dataset.go))return;
    operate(node,()=>actions[node.dataset.go](node.dataset.id||'',node.dataset.x||'',node));
  });
  document.addEventListener('submit',e=>{
    e.preventDefault();const form=e.target;
    const key=form.dataset.form;
    if(!Object.hasOwn(forms,key))return;
    const submit=()=>forms[key](Object.fromEntries(new FormData(form)),form);
    if(key==='find')Promise.resolve().then(submit).catch(e=>toast(message(e),true));
    else operate(form,submit);
  });
  document.addEventListener('input',e=>{
    const el=e.target,key=el.dataset.input||el.form?.dataset.form;
    if(Object.hasOwn(inputs,key))inputs[key](el.value,el);
  });
  document.addEventListener('change',e=>{
    const el=e.target;
    if(Object.hasOwn(changes,el.name))operate(el,()=>changes[el.name](el.value,el));
  });
  async function scale(p) {
    const value=Math.max(75,Math.min(200,Number(p)||100));
    await invoke('zoom',{percent:value});s.zoom=value;save('zoom',value);
    if(s.page==='settings')render();
  }
  document.addEventListener('keydown',e=>{
    if(e.ctrlKey&&['+','=','-','0'].includes(e.key)){
      e.preventDefault();
      scale(e.key==='0'?100:s.zoom+(e.key==='-'?-10:10)).catch(e=>toast(message(e),true));
      return;
    }
    if(panel.open||decision.open)return;
    if(e.ctrlKey&&e.key.toLowerCase()==='k'){
      e.preventDefault();if(s.data)actions.quick();
    }else if(e.key==='Escape'&&s.page==='detail')actions.back();
  });
  window.addEventListener('ac02:status',()=>{
    if(decision.open||!s.data)return;
    if(panel.open)toast('请先完成当前窗口的操作，再查看运行记录。');
    else go('activity');
  });
  for(const d of [panel,decision])d.addEventListener('close',()=>{
    if(!d.open){
      if(d.contains(feedback))feedback.replaceChildren();
      (decision.open?decision:panel.open?panel:document.body).append(feedback);
      d.replaceChildren();AC.posters?.(d);
    }
    if(!panel.open&&!decision.open&&s.pendingDraw){s.pendingDraw=false;render();}
  });
  Object.assign(AC,{message,toast,failure,dialog,dismiss,badge,go,render,reload,scale});
  async function start(){
    s.mode=await invoke('mode');
    if(!s.mode.verify&&s.zoom!==100)await scale(s.zoom);
    await reload();
    if(s.mode.verify){await AC.verify();return;}
    setInterval(()=>{if(!document.hidden&&!s.writing)reload(true,true);},30000);
    document.addEventListener('visibilitychange',()=>{if(!document.hidden&&!s.writing)reload(true,true);});
  }
  start().catch(()=>{if(s.mode?.verify)invoke('finish',{report:{ok:false,error:'startup'}});else put(main,empty('启动未完成','请重新打开桌面端，后台整理独立运行。','','alert'));});
})();
