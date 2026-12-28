// node --test checks/console_offline.mjs with Playwright on NODE_PATH and
// Chrome installed. This fixture has no native bridge or external network.
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {test} from 'node:test';

const {chromium}=createRequire(import.meta.url)('playwright');

function fixture(){
  const stamp='2026-01-15T03:00:00Z';
  const shows=Array.from({length:18},(_,i)=>({
    id:'row-'+i,title:i?'晴空 '+i:'云海车站与旅人'.repeat(12),romaji:'Station',note:'',season:1,
    aliases:[],active:true,total:3,max:3,subject:i+1,last:stamp,
    episodes:[1,2,3].map(n=>({n,created:stamp,version:1,indexed:true,bytes:1234567}))
  }));
  const run=cursor=>({cursor,state:'succeeded',started:stamp,trigger:'scheduled',current:true});
  const data={shows,rules:[{id:'s',showId:'row-1',enabled:true,state:'enabled',name:'订阅示例',bound:true}],
    runs:Array.from({length:60},(_,i)=>run(130-i)),review:[],alerts:[],operations:[],backups:[],
    revision:0,version:'offline',history:{partial:0,pendingSteps:0},health:{ok:true,active:true,review:0}};
  // Opaque, distinct artwork allows screenshot review and catches the wrong
  // poster being reused by a candidate or a dialog. No external assets.
  const artwork=key=>{
    const canvas=document.createElement('canvas');canvas.width=200;canvas.height=280;
    const c=canvas.getContext('2d'),n=Number(key.match(/\d+$/)?.[0]||0);
    const gradient=c.createLinearGradient(0,0,0,280),hue=(n*41+196)%360;
    gradient.addColorStop(0,'hsl('+hue+' 55% 38%)');
    gradient.addColorStop(.64,'hsl('+(hue+60)+' 70% 82%)');
    gradient.addColorStop(1,'hsl('+hue+' 69% 65%)');
    c.fillStyle=gradient;c.fillRect(0,0,200,280);
    c.fillStyle='#ffefca';c.beginPath();c.arc(45+n*27%112,81+n*13%65,32,0,Math.PI*2);c.fill();
    for(let i=0;i<3;i++){
      c.fillStyle='hsl('+hue+' 40% '+(40-i*10)+'%)';c.beginPath();c.moveTo(0,280);
      for(let x=0;x<=200;x+=10)c.lineTo(x,158+i*34+24*Math.sin(x/37+i*2+n));
      c.lineTo(200,280);c.fill();
    }
    return canvas.toDataURL('image/png');
  };
  const image=artwork('shelf');
  const now=new Date(),season={year:now.getFullYear(),quarter:1+Math.floor(now.getMonth()/3)};
  const calendar=['远海来信','云海车站','星岸列车','午后三点的航线','余晖与群岛','初夏信号','纸飞机','雾中的小镇',
    '云下漫游','风过北岸','没有片源的预告','损坏图像','暂无海报','云海车站与旅人'.repeat(8)]
    .map((title,i)=>({title,day:i<6?now.getDay():(now.getDay()+1)%7,mikan:i===10?null:6000+i,
      linkable:i!==10,cover:i===11?'broken':i===12?null:'calendar-'+i}));
  const search=q=>{
    if(q==='断网')throw 'search_unavailable';
    const resources=Array.from({length:12},(_,i)=>({title:'[字幕组] '+q+' 第 '+(i+1)+' 集',
      id:(i+1).toString(16).padStart(40,'0'),published:'周六',size:'512 MB'}));
    return {resources,resourceCount:resources.length,available:{mikan:true,bangumi:true},
      mikan:q==='云海'?[{mikan:7001,title:'云海车站',cover:'mikan-1'},{mikan:7002,title:'云海外传',cover:'broken'}]:[],
      bangumi:q==='仅资源'?[]:[{subject:8001,title:'云海车站',cover:'bangumi-2',date:'2026-04-01',episodes:12},
        {subject:2,title:'已登记的云海',date:'2025-01-01',cover:'denied'}]};
  };
  const stats={calls:[],active:0,peak:0,blocked:false,confirm:0,cancel:0};
  window.mock={data,run,stats,calendar};
  window.__TAURI__={core:{invoke:async(command,args)=>{
    if(command==='mode')return {verify:false};
    if(command==='zoom')return;
    if(command!=='request')throw Error(command);
    const {method,input}=args;
    switch(method){
      case 'overview': return structuredClone(data);
      case 'seasons': return {seasons:[season]};
      case 'calendar': return {...input,items:structuredClone(calendar),at:stamp};
      case 'search': return search(input.q);
      case 'groups': return {subject:8001,groups:[{id:1,name:'示例字幕组'}]};
      case 'subject': return {subject:input.subject,original:'云海车站',summary:'离线条目简介',cover:'subject-3'};
      case 'history': return {items:Array.from({length:60},(_,i)=>run(input.before-i-1))};
      case 'episode': return {variants:[],providers:[],at:stamp};
      case 'review': return {title:'晴空 1',state:'manual',kind:'link',accept:false,restore:false};
      case 'poster': return {image};
      case 'cover': {
        stats.calls.push(input.cover);stats.active++;stats.peak=Math.max(stats.peak,stats.active);
        while(stats.blocked)await new Promise(resolve=>setTimeout(resolve,10));
        stats.active--;
        if(input.cover==='denied')throw 'missing';
        return {image:input.cover==='broken'?'data:image/jpeg;base64,AA==':artwork(input.cover)};
      }
      case 'plan': return {id:'offline-test',digest:'test',expires:(Date.now()+400)/1000,proposal:{}};
      case 'cancel': stats.cancel++;return;
      case 'confirm': stats.confirm++;throw Error('unexpected confirmation');
      default:throw Error(method);
    }
  }}};
}

test('offline console interactions, motion, posters and responsive layouts',async t=>{
  const browser=await chromium.launch({channel:process.env.AC02_BROWSER||'chrome',headless:true});
  t.after(()=>browser.close());
  const page=await browser.newPage({viewport:{width:1280,height:800},reducedMotion:'reduce'});
  await page.route(/^https?:/,route=>route.abort());
  await page.addInitScript(fixture);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  page.setDefaultTimeout(5000);
  page.setDefaultNavigationTimeout(30000);
  await page.goto(new URL('../console/ui/index.html',import.meta.url).href);
  await page.waitForSelector('.book');
  const click=selector=>page.locator(selector).first().click();
  const focused=selector=>page.evaluate(s=>document.activeElement.matches(s),selector);
  const refresh=()=>page.evaluate(()=>{mock.data.revision++;return AC.reload(true,true);});

  await t.test('running sync with an expired heartbeat warns without losing the shelf filter',async()=>{
    const status=page.locator('.health-btn');
    const input=page.locator('[data-input=shelf]');
    await input.fill('晴空');
    const prior=await page.evaluate(()=>mock.data.health);
    for(const [fresh,label] of [[true,'正在整理'],[false,'同步超时'],[true,'正在整理']]){
      await page.evaluate(async fresh=>{
        mock.data.health={...mock.data.health,ok:false,fresh,latest:{state:'running'}};
        await AC.reload(true,true);
      },fresh);
      assert.equal(await status.getAttribute('aria-label'),label);
      assert.ok(await focused('[data-input=shelf]'));
      assert.equal(await input.inputValue(),'晴空');
    }
    await input.fill('');
    await page.evaluate(async previous=>{mock.data.health=previous;await AC.reload(true,true);},prior);
    assert.equal(await status.getAttribute('aria-label'),'同步正常');
  });

  await t.test('shelf filter, background refresh, details, back and modal focus',async()=>{
    await click('[data-go=filter][data-id=following]');
    assert.equal(await page.locator('.book').count(),1);
    assert.ok(await focused('[data-go=filter][data-id=following]'));
    await click('[data-go=filter][data-id=all]');
    const search=page.locator('[data-input=shelf]');
    await search.fill('晴空');
    await search.evaluate(el=>el.setSelectionRange(1,1));
    await page.evaluate(()=>mock.data.health.paused=true);
    await refresh();
    assert.equal(await search.evaluate(el=>el.selectionStart),1);
    assert.ok(await focused('[data-input=shelf]'));
    assert.match(await page.locator('.hero-status').textContent(),/已暂停/);
    await search.fill('');
    await click('.book[data-id=row-1]');
    await page.focus('.episode[data-x="3"]');await refresh();
    assert.ok(await focused('.episode[data-x="3"]'));
    await page.keyboard.press('Enter');await page.waitForSelector('.proof');
    await refresh();
    await page.keyboard.press('Escape');
    await page.waitForFunction(()=>!AC.s.pendingDraw);
    assert.ok(await focused('.episode[data-x="3"]'));
    await page.keyboard.press('Escape');
    assert.ok(await focused('.book[data-id=row-1]'));
    await page.keyboard.press('Control+k');
    assert.ok(await focused('#panel input[name=q]'));
    assert.equal(await page.locator('#panel').evaluate(e=>getComputedStyle(e).animationName),'none');
    await page.keyboard.press('Escape');
    await click('[data-go=register]');
    await page.fill('#panel [name=title]','草稿');
    await page.evaluate(()=>window.dispatchEvent(new Event('ac02:status')));
    assert.equal(await page.inputValue('#panel [name=title]'),'草稿');
    await page.keyboard.press('Escape');
  });

  await t.test('confirmation expires, stays closed after cancellation, never submits',async()=>{
    await click('[data-go=nav][data-id=settings]');
    await click('[data-go=plan][data-id=backup]');
    await page.waitForSelector('#confirm [data-go=confirm]:disabled');
    assert.match(await page.locator('#expires').textContent(),/过期/);
    await page.evaluate(()=>AC.actions.confirm());
    await click('#confirm [data-go=cancel]');
    assert.deepEqual(await page.evaluate(()=>[mock.stats.cancel,mock.stats.confirm]),[1,0]);
  });

  await t.test('history stays contiguous across moving 60-row pages',async()=>{
    await click('[data-go=nav][data-id=activity]');
    await click('[data-go=earlier]');
    await page.waitForSelector('#runs .line:nth-child(120)');
    assert.ok(await focused('#runs .line:nth-child(61)'));
    await page.evaluate(()=>{mock.data.runs.unshift(mock.run(131));mock.data.runs.pop();});
    await refresh();await refresh();
    assert.equal(await page.locator('#runs .line').count(),121);
    assert.deepEqual(await page.evaluate(()=>[...AC.s.data.runs,...AC.s.older].map(v=>v.cursor)),Array.from({length:121},(_,i)=>131-i));
  });

  await t.test('poster concurrency, deduplication, stale jobs and corrupt images',async()=>{
    await page.evaluate(()=>{
      AC.go('settings');mock.stats.blocked=true;
      window.images=keys=>{
        const host=document.querySelector('#main');
        host.replaceChildren(...keys.map(key=>{const img=new Image();img.dataset.discoveryCover=key;return img;}));
        AC.posters(host,true);
      };
      images(['A','B','C','D','orphan']);
      images(['A','A','broken','denied','E']);
      mock.stats.blocked=false;
    });
    await page.waitForFunction(()=>document.querySelectorAll('#main .ready').length===3&&document.querySelectorAll('#main img[hidden]').length===2);
    const {calls,peak}=await page.evaluate(()=>mock.stats);
    assert.equal(peak,4);assert.equal(calls.filter(x=>x==='A').length,1);assert.ok(!calls.includes('orphan'));
    await page.evaluate(()=>images(['A','broken','denied']));
    await page.waitForFunction(()=>document.querySelectorAll('#main img[hidden]').length===2);
    assert.deepEqual(await page.evaluate(()=>mock.stats.calls.slice(-2)),['broken','denied']);
  });

  await t.test('discovery calendar, search sources, details and cover fallbacks',async()=>{
    const query=page.locator('[data-form=find] input');
    const submit=async text=>{await query.fill(text);await query.press('Enter');};
    const wholeSeason='[data-go=weekday][data-id="-1"]';
    const shot=async(name,width)=>{
      if(process.env.AC02_UI_SHOTS)await page.screenshot({path:join(process.env.AC02_UI_SHOTS,name+'-'+width+'.png'),animations:'disabled'});
    };
    const aboveFold=async(selector,width)=>{
      if(page.viewportSize().height<500)return;
      const visible=await page.locator(selector).first().evaluate(el=>{
        const rect=el.getBoundingClientRect();
        return Math.min(document.querySelector('#surface').getBoundingClientRect().bottom,rect.bottom)-
               Math.max(document.querySelector('#top').getBoundingClientRect().bottom,rect.top);
      });
      assert.ok(visible>0,selector+' above fold at '+width+'px');
    };
    const checkLayout=async(view,width)=>{
      const overflow=await page.evaluate(()=>[...document.querySelectorAll('#surface,#main,#catalog,.discovery-grid,.candidate,.querybar,.resource,.week,dialog[open]')]
        .filter(el=>el.scrollWidth>el.clientWidth+1).map(el=>[el.id||el.className,el.clientWidth,el.scrollWidth]));
      assert.deepEqual(overflow,[],view+' at '+width+'px');
    };
    for(const [width,height] of [[1280,800],[720,510],[390,844],[310,260]]){
      await page.setViewportSize({width,height});
      await click('[data-go=nav][data-id=discover]');
      await page.waitForSelector(wholeSeason);
      const today=await page.evaluate(()=>mock.calendar[0].day);
      await click('[data-go=weekday][data-id="'+today+'"]');
      assert.equal(await page.locator('.calendar-list .candidate').count(),6);
      await aboveFold('.calendar-list .candidate:first-child img.ready',width);
      await click(wholeSeason);
      assert.ok(await focused(wholeSeason));
      assert.equal(await page.getAttribute(wholeSeason,'aria-pressed'),'true');
      const count=await page.evaluate(()=>mock.calendar.length);
      assert.equal(await page.locator('.calendar-list .candidate').count(),count);
      assert.equal(await page.locator('.calendar-list .discovery-poster').count(),count);
      await checkLayout('calendar',width);
      // Observe native lazy loading before flushing the off-screen rows.
      await aboveFold('.calendar-list .candidate:first-child img.ready',width);
      await page.evaluate(()=>AC.posters(document.querySelector('#catalog'),true));
      await page.waitForFunction(()=>document.querySelectorAll('.calendar-list img.ready').length===mock.calendar.length-2);
      await page.waitForSelector('.calendar-list img[data-load=error]',{state:'attached'});
      assert.ok(await page.locator('.calendar-list img[data-load=error]').isHidden());
      assert.equal(await page.locator('.calendar-list .poster-placeholder b:visible').count(),2);
      assert.equal(await page.locator('.calendar-list .upcoming img.ready').count(),1);
      await shot('calendar',width);

      await submit('云海');
      await page.waitForSelector('.discovery-sources');
      await aboveFold('.discovery-sources [data-go=match] img.ready',width);
      await page.evaluate(()=>AC.posters(document.querySelector('#catalog'),true));
      await page.waitForFunction(()=>document.querySelectorAll('.discovery-sources img.ready').length===3);
      await page.waitForSelector('.discovery-sources img[data-load=error]',{state:'attached'});
      assert.equal(await page.locator('.discovery-sources .discovery-poster').count(),4);
      assert.equal(await page.locator('.discovery-sources .poster-placeholder b:visible').count(),1);
      assert.equal(await page.locator('.discovery-sources [data-cover="2"].ready').count(),1);
      await checkLayout('search',width);
      await shot('search',width);
      for(const [action,key] of [['match','mikan-1'],['subject','bangumi-2']]){
        const row='.discovery-sources [data-go='+action+']';
        const source=await page.getAttribute(row+' img.ready','src');
        await click(row);
        await page.waitForSelector('#panel .overview');
        await page.waitForSelector('#panel img.ready[data-discovery-cover="'+key+'"]');
        assert.equal(await page.getAttribute('#panel img.ready','src'),source);
        assert.equal(await page.locator('#panel .overview').textContent(),'离线条目简介');
        assert.equal(await page.locator('#panel .chips').count(),action==='match'?1:0);
        await checkLayout('details',width);
        if(action==='match')await shot('match',width);
        await page.keyboard.press('Escape');
        assert.ok(await focused(row));
      }

      await submit('资源与关联条目');
      await page.waitForSelector('.priority-results .resource');
      assert.equal(await page.locator('#catalog [data-go=match]').count(),0);
      assert.equal(await page.locator('#catalog [data-go=subject] .discovery-poster').count(),2);
      await aboveFold('.priority-results .resource strong',width);
      await checkLayout('resources and related titles',width);
      await shot('priority',width);
      await submit('仅资源');
      await page.waitForFunction(()=>!document.querySelector('.discovery-sources'));
      await page.waitForSelector('#catalog .resource-list');
      assert.equal(await page.locator('#catalog .candidate').count(),0);
      assert.equal(await page.locator('#catalog .resource').count(),10);
      await aboveFold('#catalog .resource strong',width);
      await checkLayout('resources',width);
      await shot('resources',width);
      await click('[data-go=moreResources]');
      assert.equal(await page.locator('#catalog .resource').count(),12);
      assert.ok(await focused('[data-go=copyResource][data-id="10"]'));
      await submit('断网');
      await page.waitForSelector('#catalog .empty');
      assert.match(await page.locator('#catalog').textContent(),/两个检索来源/);
      await click('[data-go=calendar]');
      assert.equal(await query.inputValue(),'');
      assert.equal(await page.getAttribute(wholeSeason,'aria-pressed'),'true');
    }
  });

  await t.test('failed primary artwork falls back to the linked subject, review stays read-only',async()=>{
    await page.setViewportSize({width:720,height:510});
    await page.evaluate(()=>AC.find('云海'));
    await click('[data-go=match][data-id="7002"]');
    await page.waitForSelector('#panel img.ready[data-discovery-cover="subject-3"]');
    await page.keyboard.press('Escape');
    await page.evaluate(()=>{mock.data.review=[{kind:'link',id:'rev',showId:'row-1',state:'review'}];});
    await refresh();await click('[data-go=nav][data-id=activity]');
    await click('[data-go=review]');await page.waitForSelector('#panel .note.warn');
    assert.equal(await page.locator('[data-go=reconcile]').count(),0);
    await page.keyboard.press('Escape');
    assert.ok(await focused('[data-go=review]'));
    await click('[data-go=nav][data-id=rules]');await click('[data-go=rulePlan][data-x=pauseRule]');
    await page.waitForSelector('#confirm #expires');await page.keyboard.press('Escape');
    assert.deepEqual(await page.evaluate(()=>[mock.stats.cancel,mock.stats.confirm]),[2,0]);
  });

  await t.test('responsive layout, long titles and ordinary motion',async()=>{
    await page.emulateMedia({reducedMotion:'no-preference'});
    for(const [width,height] of [[1280,800],[720,510],[540,380],[310,260]]){
      await page.setViewportSize({width,height});
      const overflow=await page.evaluate(()=>{
        const out=[];
        const check=(view,el)=>{if(el.scrollWidth>el.clientWidth+1)out.push(view);};
        for(const view of ['shelf','updates','detail','rules','activity','settings']){
          AC.go(view,'row-0');check(view,document.querySelector('#surface'));check('rail',document.querySelector('#rail'));
        }
        AC.actions.edit('row-0');const panel=document.querySelector('#panel');check('edit',panel);
        if(getComputedStyle(panel).animationName!=='dialog-enter')out.push('motion');
        AC.actions.close();return out;
      });
      assert.deepEqual(overflow,[],width+'px');
      if(process.env.AC02_UI_SHOTS){
        for(const view of ['shelf','detail','activity','settings']){
          await page.evaluate(pageName=>AC.go(pageName,'row-0'),view);
          await page.screenshot({path:join(process.env.AC02_UI_SHOTS,view+'-'+width+'.png'),animations:'disabled'});
        }
      }
    }
  });
  assert.deepEqual(errors,[]);
});
