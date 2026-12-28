'use strict';
/* Only the native --verify startup path calls this. The IPC handler refuses
   writes independently, including if a stale UI tries to submit a plan. */
AC.verify=async()=>{
  const {s,$,$$,h,put,invoke,rpc,go,actions,forms}=AC;
  const report={ok:false,version:s.mode.version,layouts:[],checks:[],shots:[]};
  const tick=ms=>new Promise(done=>setTimeout(done,ms));
  let stage='bootstrap';
  const assert=(ok,key)=>{if(!ok)throw new Error(key);report.checks.push(key);};
  const capture=async name=>{
    stage='capture_'+name;
    await tick(300);await invoke('capture',{name});report.shots.push(name);
  };
  const interval=async test=>{for(let i=0;i<100&&!test();i++)await tick(60);};
  async function checkPosters(expected,scope){
    stage=scope+'_posters';
    const root=$('#catalog');
    const cards=$$('.candidate',root);
    assert(cards.length===expected&&cards.every(card=>$$('.discovery-poster',card).length===1&&$('.poster-placeholder b',card)?.textContent),scope+'_cards');
    const images=$$('.discovery-poster img',root);
    const ready=img=>img?.dataset.load==='ready'&&img.complete&&img.naturalWidth>0&&img.naturalHeight>0;
    const settled=()=>images.every(img=>ready(img)||img.dataset.load==='error');
    AC.posters(root,true);
    for(let i=0;i<750&&!settled();i++)await tick(100);
    const retry=images.filter(img=>img.dataset.load==='error');
    if(retry.length){
      await tick(800);
      for(const img of retry){img.removeAttribute('src');img.hidden=false;delete img.dataset.load;}
      AC.posters(root,true);
      for(let i=0;i<200&&!settled();i++)await tick(100);
    }
    const missing=cards.filter(card=>!ready($('img',card)));
    const result={cards:cards.length,keys:images.filter(img=>img.dataset.discoveryCover).length,
      decoded:images.filter(ready).length,retried:retry.length,fallback:missing.length,
      missing:missing.map(card=>card.dataset.id||$('strong',card).textContent.slice(0,32))};
    report.artwork[scope]=result;
    assert(settled()&&result.decoded>0&&missing.every(card=>getComputedStyle($('.poster-placeholder',card)).visibility==='visible'),scope+'_images');
  }
  try{
    assert(s.ready&&s.data.version===s.mode.version,'version');
    report.shows=s.data.shows.length;report.episodes=s.data.shows.reduce((n,t)=>n+t.episodes.length,0);report.rules=s.data.rules.length;
    const t=AC.visible().find(t=>t.total>0);
    assert(t&&s.data.shows.length>=1,'catalog');
    for(const method of ['confirm','plan','cancel','set_credentials','delete','execute']){
      const code=await rpc(method,{}).then(()=>'',String);
      assert(['read_only','unknown_method'].includes(code),'deny_'+method);
    }
    stage='calendar';
    await AC.actions.refetch();
    report.calendar=AC.discovery.result?.items.length||0;report.calendarFailed=!!AC.discovery.error;
    const d=AC.discovery;
    assert(report.calendar>0&&!d.result.partial&&d.index.length>0,'live_calendar');
    report.artwork={year:d.year,quarter:d.quarter};
    actions.weekday(-1);
    await checkPosters(report.calendar,'calendar');
    await capture('posters');
    const first=d.index[0];
    stage='season_switch';
    const year=$('#catalog [name=year]');
    year.focus();year.value=String(first.year);year.dispatchEvent(new Event('change',{bubbles:true}));
    for(let i=0;i<300&&d.loading;i++)await tick(80);
    assert(d.year===first.year&&d.index.some(v=>v.year===d.year&&v.quarter===d.quarter)&&d.day===-1,'valid_year_transition');
    if(d.quarter!==first.quarter)await AC.changes.quarter(first.quarter);
    assert(d.result?.year===first.year&&d.result.quarter===first.quarter&&$('.calendar-list .candidate'),'listed_season');
    report.latestSeason={year:d.year,quarter:d.quarter,count:d.result.items.length,shown:$$('.calendar-list .candidate').length,
      days:[...new Set(d.result.items.map(r=>r.day))],focus:document.activeElement.name};
    await checkPosters(report.latestSeason.count,'latest');
    await capture('season');
    const selected=d.result.items[0].day;
    actions.weekday(selected);
    stage='live_search';
    const form=$('[data-form=find]'),query=$('input',form);
    query.value='魂环';form.requestSubmit();await tick(1);
    for(let i=0;i<500&&d.loading;i++)await tick(80);
    assert(d.result?.resources.length>0&&$('.resource')&&$('.resource').textContent.includes('魂环'),'live_resource');
    assert(d.result.mikan.length||$('.resource').getBoundingClientRect().top<innerHeight,'resource_visible');
    const searchResult=d.result;
    report.search={resources:d.result.resourceCount,shows:d.result.mikan.length,subjects:d.result.bangumi.map(r=>r.subject),
      bundle:d.result.resources.some(r=>r.title.includes('01~07')),partial:d.result.partial};
    if(d.result.mikan.length+d.result.bangumi.length)await checkPosters(d.result.mikan.length+d.result.bangumi.length,'search');
    await capture('search');
    await actions.calendar();
    assert(d.day===selected&&d.year===first.year&&d.quarter===first.quarter&&$('.calendar-list'),'restore_selection');
    stage='catalog_recovery';
    try{
      const pending=[];
      AC.rpc=(method,input)=>new Promise((resolve,reject)=>pending.push({method,input,resolve,reject}));
      const loading=AC.changes.quarter(d.quarter);
      assert($('#catalog [name=year]')&&$('#catalog [name=quarter]')&&$('.waiting'),'loading_controls');
      pending.pop().reject('calendar_incomplete');await loading;
      assert(d.error&&$('#catalog [name=year]')&&$('#catalog [data-go=calendar]'),'failed_controls');
      await actions.calendar();
      assert(!d.error&&d.day===selected&&$('.calendar-list'),'offline_return');
      const older=AC.changes.quarter(d.quarter),newer=AC.changes.quarter(d.quarter);
      pending.pop().resolve({year:d.year,quarter:d.quarter,items:[]});await newer;
      pending.pop().reject('mikan_unavailable');await older;
      assert(!d.error&&$('.empty')&&$('#catalog [name=quarter]'),'stale_request_ignored');
      await actions.calendar();
      const failed=AC.find('fixture');pending.pop().reject('search_unavailable');await failed;
      assert(d.error&&$('#catalog [data-go=calendar]'),'search_recovery');
      await actions.calendar();
      assert(d.day===selected&&$('.calendar-list'),'failed_search_return');
      query.value='first';form.requestSubmit();await tick(1);
      query.value='second';form.requestSubmit();await tick(1);
      assert(pending.length===2,'quick_resubmit');
      query.value='typing';query.focus();
      pending.pop().resolve(searchResult);await tick(1);
      pending.pop().reject('search_unavailable');await tick(1);
      assert(d.q==='second'&&d.result===searchResult&&document.activeElement===query&&query.value==='typing','preserve_input');
      await actions.calendar();
      const reload=actions.refetch();pending.pop().reject('mikan_unavailable');await tick(1);
      assert($('#catalog [name=quarter]').options.length===4&&d.indexFailed,'manual_fallback');
      pending.pop().resolve({...d.last.result,partial:true});await reload;
      assert(d.result.partial&&$('#catalog').textContent.includes('部分排期'),'partial_calendar');
      await actions.calendar();
      stage='delayed_directory';
      const otherYear=new Date().getFullYear()-3,onlyQuarter=d.quarter===1?2:1;
      d.index=[];d.indexAt=0;
      const initial=actions.refetch(),switching=AC.changes.year(String(otherYear));
      assert(pending.length===2&&pending.every(r=>r.method==='seasons'),'pending_directories');
      pending.pop().resolve({seasons:[{year:otherYear,quarter:onlyQuarter}]});
      await tick(1);
      const request=pending.pop();
      assert(request.method==='calendar'&&request.input.year===otherYear&&request.input.quarter===onlyQuarter,'year_after_directory');
      request.resolve({...request.input,items:[]});await switching;
      pending.pop().resolve({seasons:[first]});await initial;
      assert(d.year===otherYear&&d.index[0].year===otherYear&&$('#catalog [name=quarter]').value===String(onlyQuarter),'late_directory_ignored');
      await actions.calendar();
      assert(d.year===first.year&&d.day===selected&&$('.calendar-list'),'delayed_directory_return');
    }finally{AC.rpc=rpc;}
    await actions.refetch();
    await actions.currentSeason();
    for(const percent of [100,150,200,100]){
      stage='zoom_'+percent;
      const outer=await invoke('zoom',{percent});
      await tick(330);
      const measurement={percent,outer,width:innerWidth,height:innerHeight,dpr:devicePixelRatio,pages:[]};
      report.layouts.push(measurement);
      for(const page of ['shelf','detail','updates','discover','rules','activity','settings']){
        stage=page;go(page,t.id);
        const surface=$('#surface');
        const overflow=Math.max(0,surface.scrollWidth-surface.clientWidth,$('#rail').scrollWidth-$('#rail').clientWidth);
        const focus=document.activeElement.tagName;
        measurement.pages.push({page,overflow,focus});
        if(report.layouts.length===1){
          if(page==='shelf'){
            await interval(()=>$$('.book .cover img.ready').length===AC.visible().length);
            report.loaded=$$('.book .cover img.ready').length;
          }
          await capture(page==='discover'?'discovery':page);
        }else if(percent===200&&page==='shelf')await capture('narrow');
      }
    }
    stage='interactions';go('shelf');
    const search=$('[data-input=shelf]');search.value='zz_unmatched_32564';search.dispatchEvent(new Event('input',{bubbles:true}));
    assert($('.empty')&&!$('.book'),'filter_empty');
    search.value='';search.dispatchEvent(new Event('input',{bubbles:true}));
    assert($$('.book').length===AC.visible().length,'filter_restore');
    await actions.layout();assert($('.results'),'list');await actions.layout();
    await actions.quick();assert($('#panel').open&&document.activeElement.name==='q','quick_focus');actions.close();
    await tick(30);await actions.edit(t.id);
    assert($('#panel input[name=title]').readOnly,'fixed_folder');await capture('dialog');actions.close();
    await tick(30);await actions.register();assert(!$('#panel form').checkValidity(),'required_fields');actions.close();
    await tick(30);go('detail',t.id);
    await actions.episode(t.id,t.max);
    assert($$('.proof .line').length===6,'episode_proof');actions.close();await tick(30);
    await actions.plan('sync',t.id);
    assert($('#confirm').open&&!$('#confirm [data-go=confirm]')&&$('#confirm .metrics'),'preview_only');
    await actions.cancel();await tick(30);
    go('activity');await actions.earlier(s.data.runs.at(-1).cursor);assert(s.older?.length>0,'history');
    const box=document.createElement('div');put(box,h`<p>${'<img src=x onerror=alert(1)>'}</p>`);
    assert(!box.querySelector('img')&&box.textContent.includes('<img'),'escape');
    assert(report.layouts.every(l=>l.pages.every(p=>p.overflow<=1&&p.focus==='H1')),'layout');
    stage='compact';await invoke('compact');await tick(260);await invoke('zoom',{percent:200});await tick(330);
    report.compact={width:innerWidth,height:innerHeight,overflow:[]};
    go('discover');
    try{
      AC.rpc=async()=>searchResult;
      await AC.find('long'.repeat(15));
      const el=$('#surface');
      assert($('.resource')&&el.scrollWidth-el.clientWidth<=1,'compact_resource');
      actions.calendar();
    }finally{AC.rpc=rpc;}
    for(const page of ['shelf','detail','updates','discover','rules','activity','settings']){
      go(page,t.id);
      const el=$('#surface');
      report.compact.overflow.push([page,Math.max(0,el.scrollWidth-el.clientWidth)]);
      if(page==='detail')await capture('compact');
    }
    await actions.edit(t.id);const panel=$('#panel');
    report.compact.overflow.push(['form',panel.scrollWidth-panel.clientWidth]);
    assert(report.compact.width<330&&report.compact.overflow.every(([k,n])=>n<=1),'compact');
    report.ok=true;
  }catch(e){
    report.stage=stage;report.error=/^[a-z_0-9]{1,64}$/.test(e?.message||'')?e.message:'check_failed';
  }
  await invoke('finish',{report});
};
