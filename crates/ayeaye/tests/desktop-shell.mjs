// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/desktop-shell.mjs
// The shipped desktop page and view scripts in Chromium; only the network and the Tauri bridge are replaced.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const share = file => fs.readFileSync(root+'share/'+file, 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});

const panes=[
  {id:'desk/one',session:'ayeaye',name:'reviewer',cmd:'claude',kind:'claude',state:'blocked',age:3},
  {id:'desk/two',session:'cook',name:'tests',cmd:'codex',kind:'codex',state:'working',age:20},
  {id:'laptop/three',session:'notes',name:'writer',cmd:'claude',kind:'claude',state:'done',age:40},
];

const projects=[{key:'AYEAYE',name:'ayeaye'},{key:'COOK',name:'cook'}];
const milestones=[
  {project:'AYEAYE',name:'Desktop',status:'open'},{project:'AYEAYE',name:'Old',status:'closed'},
  {project:'COOK',name:'Fleet',status:'open'},
];
const issues=[
  {project:'AYEAYE',key:'AYEAYE-1',title:'Plan the board',status:'backlog',milestone:'Desktop'},
  {project:'AYEAYE',key:'AYEAYE-2',title:'Build the board',status:'in-progress',milestone:'Desktop'},
  {project:'AYEAYE',key:'AYEAYE-6',title:'Wire the keys',status:'in-progress'},
  {project:'AYEAYE',key:'AYEAYE-3',title:'<img src=x onerror="window.pwned=1">',status:'blocked'},
  {project:'AYEAYE',key:'AYEAYE-4',title:'Review it',status:'in-review',milestone:'Desktop'},
  {project:'AYEAYE',key:'AYEAYE-5',title:'Ship it',status:'done'},
  {project:'AYEAYE',key:'AYEAYE-7',title:'Odd one',status:'parked'},
  {project:'COOK',key:'COOK-1',title:'Fleet list',status:'backlog',milestone:'Fleet'},
  {project:'COOK',key:'COOK-2',title:'Fleet check',status:'in-progress'},
];
const issueOf=key=>({...issues.find(x=>x.key===key), key,
  pr:key==='AYEAYE-2'?{number:12,state:'open',target:'main',url:'https://git.example/pr/12'}:null,
  description:'## Spec\n\nThe **spec** of '+key+'. Depends on AYEAYE-1. Edit share/desktop/board.js:12.\n\n## Plan\n\nnot shown\n\n## Activity Log\n\n- 2026-11-01 — first entry\n- 2026-11-02 — latest entry for '+key+'\n'});

// views: {name: source} replaces that /desktop/<name>.js, standing in for a later ticket's view.
// An SSE body: init, rows, ready. retry keeps a finished body from reconnecting mid-test.
const sse = (rows, init={shown:rows.length,total:rows.length}) => 'retry: 600000\n\nevent: init\ndata: '+JSON.stringify(init)+'\n\n'+
  rows.map(r=>'event: row\ndata: '+JSON.stringify(r)+'\n\n').join('')+'event: ready\ndata: {}\n\n';

// stream: pane id -> SSE body, or a function returning the body for each connection; api: path -> (request) => {status?, body} for anything else under /api.
// board: {status, body} replaces the /api/cliban/board answer; slow: {key: ms} delays that issue's answer.
// list: () => the panes each /api/overview answer lists.
async function open({init, status=200, tauri=false, views={}, stream={}, api={}, board=null, slow={}, list=()=>panes}={}){
  const page = await browser.newPage({viewport:{width:1280,height:800}});
  page.setDefaultTimeout(4000);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  if(init) await init(page);
  // Every EventSource the page opens and closes, by URL.
  await page.addInitScript(()=>{
    window.esLog=[];
    const Real=window.EventSource;
    window.EventSource=class extends Real{
      constructor(url){ super(url); window.esLog.push('open '+url); }
      close(){ window.esLog.push('close '+this.url.replace(location.origin,'')); super.close(); }
    };
    // Every text the live marker shows: a mocked body ends, so the marker moves on from live.
    window.liveLog=[];
    new MutationObserver(()=>{ const t=document.querySelector('.work-live')?.textContent;
      if(t && t!==window.liveLog.at(-1)) window.liveLog.push(t); }).observe(document,{subtree:true,childList:true,characterData:true});
  });
  if(tauri) await page.addInitScript(()=>{
    window.invoked=[];
    window.listeners={};
    window.__TAURI__={core:{invoke:async(cmd,args)=>{window.invoked.push([cmd,args]);}},
      event:{listen:async(name,fn)=>{(window.listeners[name] ||= []).push(fn); return ()=>{};}}};
  });
  await page.route('**/*',async route=>{
    const url=new URL(route.request().url());
    if(url.origin!=='http://ayeaye.test')return route.abort();
    if(url.pathname==='/desktop')return route.fulfill({contentType:'text/html',body:share('desktop.html')});
    const view=url.pathname.match(/^\/desktop\/(\w+)\.js$/)?.[1];
    if(view in views)return route.fulfill({contentType:'text/javascript',body:views[view]});
    if(url.pathname==='/common.js' || view)
      return route.fulfill({contentType:'text/javascript',body:share(url.pathname.slice(1))});
    if(url.pathname==='/api/overview')
      return status===200
        ? route.fulfill({contentType:'application/json',body:JSON.stringify({host:'desk',hosts:[{host:'desk'},{host:'laptop'}],panes:list()})})
        : route.fulfill({status,contentType:'application/json',body:'{"error":"unauthorized"}'});
    if(url.pathname==='/api/stream')
      return route.fulfill({contentType:'text/event-stream',body:(s=>typeof s==='function'?s():s)(stream[url.searchParams.get('pane')]) ?? sse([])});
    if(url.pathname==='/api/drops' && !(url.pathname in api)) return route.fulfill({contentType:'application/json',body:JSON.stringify({paste:'https://paste.example.com/',drops:[]})});
    if(url.pathname in api){ const r=api[url.pathname](route.request()); return route.fulfill({status:r.status||200,contentType:'application/json',body:JSON.stringify(r.body)}); }
    if(url.pathname==='/api/cliban/projects')return route.fulfill({contentType:'application/json',body:JSON.stringify({keys:['AYEAYE','COOK']})});
    if(url.pathname==='/api/cliban/board')
      return route.fulfill({status:board?.status||200,contentType:'application/json',
        body:board ? JSON.stringify(board.body) : JSON.stringify({projects,milestones,issues,errors:[]})});
    if(url.pathname==='/api/cliban/issue'){
      const key=url.searchParams.get('key');
      await new Promise(r=>setTimeout(r, slow[key]||0));
      return issues.some(x=>x.key===key)
        ? route.fulfill({contentType:'application/json',body:JSON.stringify(issueOf(key))})
        : route.fulfill({status:500,contentType:'application/json',body:JSON.stringify({error:'no such issue '+key})});
    }
    return route.fulfill({status:404,body:''});
  });
  await page.goto('http://ayeaye.test/desktop');
  return {page, errors};
}

try{
  {
    const {page, errors} = await open();
    await page.locator('button.agent').nth(2).waitFor();
    const groups = await page.locator('#agents .host').evaluateAll(sections=>sections.map(s=>[
      s.querySelector('h2').textContent,
      [...s.querySelectorAll('button.agent .name')].map(n=>n.textContent)]));
    assert.deepEqual(groups, [['desk (daemon)',['reviewer','tests']],['laptop',['writer']]], 'agents grouped by host in overview order');
    assert.equal(await page.locator('[data-pane="desk/one"] .state').textContent(), 'blocked');
    assert.equal(await page.locator('#focusName').textContent(), 'No agent focused');
    await page.locator('[data-pane="laptop/three"]').click();
    assert.equal(await page.locator('#focusName').textContent(), 'writer', 'clicking an agent focuses it');
    assert.equal(await page.locator('[data-pane="laptop/three"]').getAttribute('aria-pressed'), 'true');
    assert.equal(await page.locator('[data-pane="desk/one"]').getAttribute('aria-pressed'), 'false');
    assert.deepEqual(await page.evaluate(()=>[...views.keys()]), ['work','inbox','drops','board','keymap','palette','machines','hints'], 'every view script registered');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok agents grouped by host, click focuses, eight views registered');
  }
  {
    // The real views, each mounted with a ctx whose action() records the id first: no id is published twice.
    const {page: real, errors} = await open({init:page => page.addInitScript(()=>{
      window.actionIds=[];
      new MutationObserver((_, obs)=>{
        if(typeof window.registerView!=='function') return;
        obs.disconnect();
        // registerView is declared by the page's registry script; wrap it before the first view script runs.
        const reg=window.registerView;
        window.registerView=(name, view)=>reg(name, !view.mount ? view : {...view, mount:(slot, ctx)=>
          view.mount(slot, {...ctx, action:a=>{ window.actionIds.push(a?.id); return ctx.action(a); }})});
      }).observe(document, {childList:true, subtree:true});
    })});
    await real.locator('button.agent').nth(2).waitFor();
    const ids = await real.evaluate(()=>window.actionIds);
    for(const id of ['work.compose','work.spawn','inbox.open','inbox.settle','drops.focus','board.open','board.close','board.refresh'])
      assert.ok(ids.includes(id), id+' is published by its real view: '+ids);
    assert.deepEqual(ids.filter((id, i)=>ids.indexOf(id)!==i), [], 'no id is published twice');
    assert.deepEqual(errors, [], 'no page errors');
    await real.close();
    console.log('ok the real views publish every action id once');
  }
  {
    const {page, errors} = await open({status:401, tauri:true});
    await page.waitForFunction(()=>window.invoked.length>0);
    assert.deepEqual(await page.evaluate(()=>window.invoked), [['disconnect',{reason:'wrong or expired token'}]]);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a 401 in the Tauri window asks the shell to disconnect');
  }
  {
    const {page, errors} = await open({tauri:true});
    await page.locator('button.agent').nth(2).waitFor();
    assert.equal(await page.evaluate(()=>window.listeners['focus-agent']?.length), 1, 'one focus-agent listener');
    await page.evaluate(()=>window.listeners['focus-agent'][0]({event:'focus-agent', payload:'laptop/three'}));
    assert.equal(await page.locator('#focusName').textContent(), 'writer', 'the shell event focuses that agent');
    await page.evaluate(()=>window.listeners['focus-agent'][0]({event:'focus-agent', payload:7}));
    assert.equal(await page.locator('#focusName').textContent(), 'writer', 'a payload that is not a pane id changes nothing');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a focus-agent event from the shell focuses that agent');
  }
  {
    // A click on an agent the hidden page has not polled yet focuses it once an overview
    // lists it; a later click replaces the one still waiting.
    let listed=panes;
    const {page, errors} = await open({tauri:true, list:()=>listed});
    await page.locator('button.agent').nth(2).waitFor();
    const fire = id => page.evaluate(id=>window.listeners['focus-agent'][0]({event:'focus-agent', payload:id}), id);
    await fire('laptop/old');
    await fire('laptop/new');
    listed=[...panes, {id:'laptop/old',session:'notes',name:'older',cmd:'claude',kind:'claude',state:'waiting',age:1}];
    await page.locator('[data-pane="laptop/old"]').waitFor({timeout:8000});
    assert.equal(await page.locator('#focusName').textContent(), 'No agent focused', 'the replaced click focuses nothing');
    listed=[...listed, {id:'laptop/new',session:'notes',name:'newest',cmd:'claude',kind:'claude',state:'waiting',age:0}];
    await page.locator('#focusName').filter({hasText:'newest'}).waitFor({timeout:8000});
    assert.equal(await page.locator('[data-pane="laptop/new"]').getAttribute('aria-pressed'), 'true');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a focus-agent event for an agent not yet listed focuses it when it arrives; a newer click replaces it');
  }
  {
    const {page, errors} = await open({status:401});
    await page.locator('#status').filter({hasText:'wrong or expired token'}).waitFor();
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a 401 in a plain browser says wrong or expired token');
  }
  {
    const {page, errors} = await open({status:503});
    await page.locator('#status').filter({hasText:'Server returned 503. Retrying automatically.'}).waitFor();
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok another error shows its message and keeps polling');
  }
  {
    // A view's own top-level render/load must stay its own: the page publishes none.
    const {page, errors} = await open({views:{work:`
      function render(slot){ slot.textContent = 'own render'; }
      function load(){ window.ownLoad = true; }
      registerView('work', {mount(slot){ render(slot); load(); }});`}});
    await page.locator('button.agent').nth(2).waitFor();
    assert.equal(await page.locator('[data-view="work"]').textContent(), 'own render');
    assert.equal(await page.evaluate(()=>window.ownLoad), true);
    assert.equal(await page.locator('#status').textContent(), '');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a view keeps its own top-level render and load');
  }
  {
    // A filled palette overlays the page instead of taking a grid row.
    const {page, errors} = await open({views:{palette:`
      registerView('palette', {mount(slot){ const d = document.createElement('div'); d.textContent = 'palette'; slot.append(d); }});`}});
    await page.locator('button.agent').nth(2).waitFor();
    assert.equal(await page.locator('[data-view="palette"]').textContent(), 'palette');
    const heights = await page.evaluate(()=>['agents','focus','context'].map(id=>document.getElementById(id).getBoundingClientRect().height));
    assert.deepEqual(heights, [800, 800, 800], 'columns keep the full height');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a filled palette leaves the three columns full height');
  }
  {
    // ctx: focus by id, the overview feed, and the work view's right-rail slot.
    const {page, errors} = await open({views:{work:`
      registerView('work', {mount(slot, ctx){
        window.ctx = ctx; window.seen = []; window.focusedTo = [];
        ctx.focus('nowhere/none');
        ctx.onFocus(p => window.focusedTo.push(p.id));
        ctx.onOverview(d => { window.seen.push(d.panes.length); if(window.seen.length === 1) ctx.focus('desk/two'); });
        ctx.slot('work-context').textContent = 'rail';
      }});`}});
    await page.waitForFunction(()=>window.seen?.length > 0);
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'ctx.focus focuses like a click');
    assert.equal(await page.locator('[data-pane="desk/two"]').getAttribute('aria-pressed'), 'true');
    assert.deepEqual(await page.evaluate(()=>window.focusedTo), ['desk/two']);
    assert.deepEqual(await page.evaluate(()=>window.seen), [3]);
    assert.equal(await page.evaluate(()=>window.ctx.overview().host), 'desk');
    assert.equal(await page.evaluate(()=>window.ctx.focused().id), 'desk/two');
    assert.equal(await page.evaluate(()=>{ let got; window.ctx.onOverview(d => got = d.panes.length); return got; }), 3, 'a late subscriber gets the current overview at once');
    assert.equal(await page.evaluate(()=>document.querySelector('#context').firstElementChild.dataset.view), 'work-context');
    assert.equal(await page.locator('[data-view="work-context"]').textContent(), 'rail');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok ctx focuses by id, feeds the overview, and gives work its right rail');
  }
  {
    const {page, errors} = await open({views:{work:`
      registerView('work', {mount(slot, ctx){ window.ctx = ctx; }});`}});
    await page.locator('button.agent').nth(2).waitFor();
    assert.equal(await page.evaluate(()=>window.ctx.focus('nowhere/none')), undefined, 'no throw');
    assert.equal(await page.locator('#status').textContent(), 'No agent nowhere/none in the overview.');
    assert.equal(await page.locator('#focusName').textContent(), 'No agent focused');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok ctx.focus of an unknown id says so and changes nothing');
  }
  {
    // ctx.action/actions: the registry the palette lists and views publish into (the board's own actions stubbed out).
    const {page, errors} = await open({views:{board:`registerView('board', {});`, work:`
      registerView('work', {mount(slot, ctx){
        window.ctx = ctx; window.ran = []; window.showB = true;
        ctx.action({id:'a', label:'Alpha', keys:'g a', run: () => window.ran.push('a')});
        ctx.action({id:'b', label:'Beta', run: () => window.ran.push('b'), when: () => window.showB});
      }});`,
      // Only the registry is under test here, so the real views' actions stay out.
      inbox:`registerView('inbox', {});`, drops:`registerView('drops', {});`, machines:`registerView('machines', {});`}});
    await page.locator('button.agent').nth(2).waitFor();
    // The page's own actions (pane.*, view.*, the tree's) have dotted ids; this registry test's are single letters.
    const listed = () => page.evaluate(()=>window.ctx.actions().filter(a=>!a.id.includes('.')).map(a=>a.id+':'+a.label));
    assert.deepEqual(await listed(), ['a:Alpha','b:Beta'], 'listed in registration order');
    await page.evaluate(()=>window.ctx.action({id:'a', label:'Alpha 2', run: () => window.ran.push('a2')}));
    assert.deepEqual(await listed(), ['a:Alpha 2','b:Beta'], 'same id replaces');
    await page.evaluate(()=>{ window.showB = false; });
    assert.deepEqual(await listed(), ['a:Alpha 2'], 'when false leaves it out');
    await page.evaluate(()=>{ window.showB = true; });
    assert.deepEqual(await listed(), ['a:Alpha 2','b:Beta'], 'when true brings it back');
    await page.evaluate(()=>window.ctx.actions().filter(a=>!a.id.includes('.')).forEach(a=>a.run()));
    assert.deepEqual(await page.evaluate(()=>window.ran), ['a2','b'], 'run runs the registered function');
    assert.deepEqual(await page.evaluate(()=>[{label:'x', run(){}}, {id:'x', run(){}}, {id:'x', label:'x'}, {id:'x', label:'x', run(){}, when:true}, null]
      .map(a=>{ try{ window.ctx.action(a); return 'kept'; }catch(e){ return e.constructor.name+' '+e.message; } })), [
      'TypeError ctx.action: missing or bad id (wants a string)', 'TypeError ctx.action: missing or bad label (wants a string)',
      'TypeError ctx.action: missing or bad run (wants a function)', 'TypeError ctx.action x: when must be a function',
      'TypeError ctx.action: missing or bad id (wants a string)'], 'bad actions refused by name');
    await page.evaluate(()=>window.ctx.action({id:'c', label:'Gamma', run(){}, when(){ throw new Error('boom'); }}));
    assert.deepEqual(await listed(), ['a:Alpha 2','b:Beta'], 'a throwing when leaves only its action out');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok ctx publishes actions, replaces by id, filters by when, and refuses bad ones');
  }
  {
    // The work view: markdown, a folded tool run, images, escaping, and Enter on a call.
    const rows=[
      {cls:'user',label:'You',ts:'12:00',text:'please **fix** it <script>window.pwned=1</script>'},
      {cls:'tool',label:'tool',ts:'12:01',fold:'2 calls',call:'Read src/a.rs',text:'{"file":"src/a.rs"}'},
      {cls:'result',label:'result',ts:'12:01',fold:'2 calls',text:'fn main(){}'},
      {cls:'assistant',label:'Claude',ts:'12:02',text:'Done, see `src/a.rs` and\nhttps://img.example/shot.png\nhttps://paste.example.com/abc'},
      {cls:'assistant',label:'Claude',ts:'12:03',text:'a long report, clipped',clipped:true,ref:'r 7'},
    ];
    const {page, errors} = await open({stream:{'desk/one':sse(rows,{shown:4,total:9})}});
    await page.locator('[data-pane="desk/one"]').click();
    await page.locator('#transcript .m').nth(1).waitFor();
    await page.waitForFunction(()=>window.liveLog.includes('○ reconnecting'));
    assert.deepEqual(await page.evaluate(()=>window.liveLog), ['● live', '○ reconnecting'], 'live, then reconnecting when the stream drops');
    assert.equal(await page.locator('.work-note').textContent(), 'showing the last 4 of 9 entries');
    const t = page.locator('#transcript');
    assert.equal(await t.locator('.m.user .h').textContent(), 'You · 12:00');
    assert.equal(await t.locator('.m.user .md strong').textContent(), 'fix', 'markdown renders');
    assert.ok((await t.locator('.m.user .md').textContent()).includes('<script>window.pwned=1</script>'), 'agent HTML stays text');
    assert.equal(await t.locator('script').count(), 0);
    assert.equal(await page.evaluate(()=>window.pwned), undefined);
    assert.equal(await t.locator('details.fold').count(), 1, 'one fold per run');
    assert.equal(await t.locator('details.fold > summary').textContent(), '2 calls');
    assert.equal(await t.locator('.fold .call').count(), 1, 'the result joins its call');
    assert.equal(await t.locator('.fold .call > summary').textContent(), 'Read src/a.rs');
    assert.deepEqual(await t.locator('.tx-images img').evaluateAll(i=>i.map(x=>[x.getAttribute('src'),x.loading])),
      [['https://img.example/shot.png','lazy'],['https://paste.example.com/abc','lazy']], 'image URLs render as images');
    assert.deepEqual(await t.locator('button.full-message').allTextContents(), ['view full message'], 'a clipped row offers its full message');
    await t.locator('details.fold > summary').click();
    const call = t.locator('.fold .call');
    await call.locator('summary').focus();
    await page.keyboard.press('Enter');
    assert.equal(await call.evaluate(d=>d.open), true, 'Enter expands a call');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the work view renders markdown, folds tools, shows images, keeps agent HTML as text');
  }
  {
    const {page, errors} = await open({stream:{'desk/one':sse([{cls:'user',label:'You',ts:'1',text:'one'}]), 'desk/two':sse([])}});
    await page.locator('[data-pane="desk/one"]').click();
    await page.locator('#transcript .m').waitFor();
    await page.locator('[data-pane="desk/two"]').click();
    await page.locator('.work-note').filter({hasText:'No transcript yet'}).waitFor();
    assert.equal(await page.locator('#transcript .m').count(), 0, 'the first agent\'s rows are gone');
    assert.deepEqual(await page.evaluate(()=>window.esLog), [
      'open /api/stream?pane=desk%2Fone', 'close /api/stream?pane=desk%2Fone', 'open /api/stream?pane=desk%2Ftwo']);
    await page.evaluate(()=>{ Object.defineProperty(document,'hidden',{value:true,configurable:true}); document.dispatchEvent(new Event('visibilitychange')); });
    await page.evaluate(()=>{ Object.defineProperty(document,'hidden',{value:false,configurable:true}); document.dispatchEvent(new Event('visibilitychange')); });
    await page.locator('.work-note').filter({hasText:'No transcript yet'}).waitFor();
    assert.deepEqual((await page.evaluate(()=>window.esLog)).slice(3), [
      'close /api/stream?pane=desk%2Ftwo', 'open /api/stream?pane=desk%2Ftwo'], 'hidden closes, visible reopens');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok refocus closes the old stream; hiding the window closes it and showing reopens');
  }
  {
    // Focusing while the window is hidden opens no stream; showing it does.
    const {page, errors} = await open({stream:{'desk/one':sse([{cls:'user',label:'You',ts:'1',text:'one'}])}});
    await page.locator('button.agent').nth(2).waitFor();
    await page.evaluate(()=>{ Object.defineProperty(document,'hidden',{value:true,configurable:true}); document.dispatchEvent(new Event('visibilitychange')); });
    await page.locator('[data-pane="desk/one"]').click();
    assert.equal(await page.locator('#focusName').textContent(), 'reviewer');
    assert.deepEqual(await page.evaluate(()=>window.esLog), [], 'no stream while hidden');
    await page.evaluate(()=>{ Object.defineProperty(document,'hidden',{value:false,configurable:true}); document.dispatchEvent(new Event('visibilitychange')); });
    await page.locator('#transcript .m').waitFor();
    assert.deepEqual(await page.evaluate(()=>window.esLog), ['open /api/stream?pane=desk%2Fone']);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok focusing while hidden opens no stream until the window shows');
  }
  {
    // Reconnects: a reader scrolled up keeps their place; one at the bottom stays there.
    const rows = Array.from({length:80}, (_, i) => ({cls:'user',label:'x',ts:'t',text:'row '+i}));
    let n = 0;
    const {page, errors} = await open({stream:{'desk/one':() => sse(rows).replace('retry: 600000', ++n < 3 ? 'retry: 800' : 'retry: 600000')}});
    await page.locator('button.agent').nth(2).waitFor();
    // Act on each fresh connection inside the page, before the next one can land.
    await page.evaluate(()=>{ window.at = []; let lives = 0;
      new MutationObserver(()=>{ const l = document.querySelector('.work-live'); if(l?.textContent !== '● live' || l.dataset.seen) return;
        l.dataset.seen = 1; const t = document.querySelector('#transcript'); lives++;
        window.at.push(t.scrollTop === 100 ? 'kept' : t.scrollTop + t.clientHeight >= t.scrollHeight - 2 ? 'bottom' : t.scrollTop);
        if(lives === 1) t.scrollTop = 100; else if(lives === 2) t.scrollTop = t.scrollHeight;
      }).observe(document, {subtree:true, childList:true, characterData:true}); });
    // .work-live's text resets to reconnecting between connections; dataset.seen must too.
    await page.evaluate(()=>new MutationObserver(()=>{ const l = document.querySelector('.work-live'); if(l && l.textContent !== '● live') delete l.dataset.seen; })
      .observe(document, {subtree:true, childList:true, characterData:true}));
    await page.locator('[data-pane="desk/one"]').click();
    await page.waitForFunction(()=>window.at.length === 3, null, {timeout:6000});
    assert.ok(await page.locator('#transcript').evaluate(t=>t.scrollHeight - t.clientHeight > 200), 'the transcript scrolls');
    assert.deepEqual(await page.evaluate(()=>window.at), ['bottom', 'kept', 'bottom'], 'first load at the bottom, scrolled-up place kept, pinned stays pinned');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a reconnect keeps a scrolled-up reader\'s place and keeps a pinned one at the bottom');
  }
  {
    // Rows of real heights far from content-visibility's 60px estimate still land, and stay, at the true bottom.
    const tall = i => ({cls:'user',label:'x',ts:'t',text:Array.from({length:1 + (i * 7) % 30}, (_, l) => 'line '+l).join('\n\n')});
    const {page, errors} = await open({stream:{'desk/one':sse(Array.from({length:80}, (_, i) => tall(i)))}});
    await page.locator('button.agent').nth(2).waitFor();
    await page.evaluate(()=>{ const Prev = window.EventSource; window.EventSource = class extends Prev { constructor(u){ super(u); window.es = this; } }; });
    await page.locator('[data-pane="desk/one"]').click();
    await page.waitForFunction(()=>window.liveLog.includes('● live'));
    const settled = () => page.evaluate(()=>new Promise(done=>{ let n = 10; const f = () => --n ? requestAnimationFrame(f) : done(); f(); }));
    const bottom = () => page.locator('#transcript').evaluate(t=>[t.scrollTop + t.clientHeight >= t.scrollHeight - 2, t.scrollHeight - t.clientHeight - t.scrollTop]);
    await settled();
    assert.deepEqual((await bottom())[0], true, `the backlog lands at the true bottom (short by ${(await bottom())[1]} px)`);
    await page.evaluate(r=>window.es.dispatchEvent(new MessageEvent('row', {data:JSON.stringify(r)})), tall(29));
    await settled();
    assert.deepEqual((await bottom())[0], true, `a live row keeps a pinned reader at the true bottom (short by ${(await bottom())[1]} px)`);
    await page.locator('#transcript').evaluate(t=>{ t.scrollTop = 200; });
    await settled();
    await page.evaluate(r=>window.es.dispatchEvent(new MessageEvent('row', {data:JSON.stringify(r)})), tall(3));
    await settled();
    assert.equal(await page.locator('#transcript').evaluate(t=>t.scrollTop), 200, 'a scrolled-up reader stays put');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok varied row heights land and stay at the true bottom');
  }
  {
    const rows = Array.from({length:2000}, (_, i) => i % 4 === 1
      ? {cls:'tool',label:'tool',ts:'t',fold:'calls',call:'Bash ls '+i,text:'ls '+i}
      : {cls:i % 2 ? 'assistant' : 'user',label:'x',ts:'t',text:'row **'+i+'** with `code` and a [link](src/a.rs)'});
    const {page, errors} = await open({stream:{'desk/one':sse(rows)}});
    await page.locator('button.agent').nth(2).waitFor();
    const ms = await page.evaluate(()=>new Promise(done=>{
      const t0 = performance.now();
      document.querySelector('[data-pane="desk/one"]').click();
      const poll = () => document.querySelector('#transcript .m') ? requestAnimationFrame(()=>done(performance.now()-t0)) : setTimeout(poll, 5);
      poll();
    }));
    assert.equal(await page.locator('#transcript .m').count(), 1500);
    assert.ok(ms < 1500, `2000 rows rendered in ${Math.round(ms)} ms (budget 1500)`);
    assert.equal(await page.locator('#transcript').evaluate(t=>t.scrollTop + t.clientHeight >= t.scrollHeight - 2), true, 'lands at the bottom');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log(`ok a 2000-row backlog renders in ${Math.round(ms)} ms`);
  }
  {
    const resolved=[];
    const {page, errors} = await open({
      stream:{'desk/one':sse([{cls:'assistant',label:'Claude',ts:'1',text:'look at `src/a.rs:2`'}])},
      api:{
        '/api/files/resolve': req => { resolved.push(req.postDataJSON()); return {body:{candidates:[{path:'src/a.rs',kind:'text'}],line:2}}; },
        '/api/files/preview': () => ({body:{line:2,lines:[{number:1,text:'fn a(){}'},{number:2,text:'fn <b>(){}'}]}}),
      }});
    await page.locator('[data-pane="desk/one"]').click();
    await page.locator('#transcript .file-ref').click();
    await page.locator('.work-file .file-line.focus').waitFor();
    assert.deepEqual(resolved, [{pane:'desk/one', reference:'src/a.rs:2'}]);
    assert.equal(await page.locator('.work-file-title').textContent(), 'src/a.rs');
    assert.equal(await page.locator('#status').textContent(), '', 'the work view opened it; the page did not copy it too');
    assert.equal(await page.locator('.work-file .file-line.focus').textContent(), '    2  fn <b>(){}\n');
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('.work-file').isHidden(), true, 'Escape closes the file');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a file reference resolves on the agent\'s host and opens above the transcript');
  }
  {
    // The full text of a clipped row opens in the work view, not on the phone's /message page.
    const asked=[];
    const {page, errors} = await open({
      stream:{'desk/one':sse([{cls:'assistant',label:'Claude',ts:'1',text:'clipped',clipped:true,ref:'r 7'},
                              {cls:'assistant',label:'Claude',ts:'2',text:'also clipped',clipped:true,ref:'gone'}])},
      api:{'/api/message': req => { const u=new URL(req.url()); asked.push([u.searchParams.get('pane'),u.searchParams.get('ref')]);
        return u.searchParams.get('ref')==='gone' ? {status:404, body:{error:'message not found'}}
          : {body:{label:'Claude',ts:'12:03',text:'the **whole** report <img src=x onerror="window.pwned=1">'}}; }}});
    await page.locator('[data-pane="desk/one"]').click();
    await page.locator('#transcript button.full-message').first().click();
    await page.locator('.work-file-body .md strong').waitFor();
    assert.equal(page.url(), 'http://ayeaye.test/desktop', 'the desktop stays put');
    assert.deepEqual(asked, [['desk/one','r 7']]);
    assert.equal(await page.locator('.work-file-title').textContent(), 'Claude · 12:03');
    assert.equal(await page.locator('.work-file-body .md strong').textContent(), 'whole');
    assert.equal(await page.evaluate(()=>window.pwned), undefined, 'message HTML stays text');
    await page.locator('#transcript button.full-message').nth(1).click();
    await page.locator('.work-file-msg').filter({hasText:'full message unavailable: message not found'}).waitFor();
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a clipped row\'s full message opens in the work view; a missing one says so');
  }
  {
    // The right rail: ticket, PRs and crew for the focused agent; a refocus redraws; a stale answer loses.
    const withTree = panes.map(p=>p.id==='desk/one' ? {...p, tree:{ticket:'AYEAYE-212', task:{title:'Desktop work view'}}} : p);
    const prsAsked=[];
    let slowCrew = null;
    const {page, errors} = await open({list:()=>withTree, api:{
      '/api/prs': req => { const pane=new URL(req.url()).searchParams.get('pane'); prsAsked.push(pane);
        return pane==='desk/two' ? {status:500, body:{error:'tea: not logged in'}}
          : {body:{prs:[{number:12,title:'Work view',state:'open',url:'https://git.example/pr/12'},
                        {number:3,title:'<b>gh</b>',state:'merged',url:'https://github.com/x/y/pull/3'}]}}; },
      '/api/crew': req => { const pane=new URL(req.url()).searchParams.get('pane');
        return pane==='desk/one' ? {body:{parent:'laptop/three', children:[{id:'desk/two',kind:'codex'},{id:'desk/gone',kind:'claude',stale:true}]}}
          : {status:502, body:{error:'laptop: unreachable'}}; },
    }});
    await page.locator('button.agent').nth(2).waitFor();
    assert.equal(await page.locator('[data-view="work-context"]').isHidden(), true, 'no rail without a focus');
    await page.locator('[data-pane="desk/one"]').click();
    const rail = page.locator('[data-view="work-context"]');
    await rail.locator('a.work-pr').nth(1).waitFor();
    await rail.locator('button.work-crew').nth(1).waitFor();
    assert.deepEqual(await rail.locator('.work-section').evaluateAll(s=>s.map(x=>x.dataset.section+':'+x.querySelector('h2').textContent)),
      ['ticket:Ticket','prs:Pull requests','crew:Crew','terminal:Terminal']);
    assert.deepEqual(await rail.locator('[data-section="ticket"] a.tick').evaluateAll(a=>a.map(x=>[x.textContent,x.getAttribute('href'),x.target])), [['AYEAYE-212','/board#AYEAYE-212','']]);
    assert.equal(await rail.locator('.work-task').textContent(), 'Desktop work view');
    assert.deepEqual(await rail.locator('a.work-pr').evaluateAll(a=>a.map(x=>[x.textContent,x.href])),
      [['#12 Work view · open','https://git.example/pr/12'],['#3 <b>gh</b> · merged','https://github.com/x/y/pull/3']], 'Gitea and GitHub PRs with state');
    assert.deepEqual(await rail.locator('[data-section="crew"] .work-crew').evaluateAll(a=>a.map(x=>x.tagName+' '+x.textContent)),
      ['BUTTON parent · laptop/three','BUTTON codex · desk/two','DIV claude · desk/gone (stale)'], 'listed crew are buttons');
    await rail.locator('button.work-crew', {hasText:'desk/two'}).click();
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'a crew click focuses that agent');
    await rail.locator('.work-error').filter({hasText:'PRs unavailable: tea: not logged in'}).waitFor();
    await rail.locator('.work-error').filter({hasText:'crew unavailable: laptop: unreachable'}).waitFor();
    assert.equal(await rail.locator('[data-section="ticket"]').textContent(), 'Ticketno ticket', 'a refocus redraws the rail');
    // A slow answer for an earlier focus must not draw over the current one.
    let crewAsked = 0;
    await page.route('**/api/crew*', async r=>{ crewAsked++; const stale = r.request().url().includes('one');
      if(stale) await new Promise(res=>slowCrew=res);
      return r.fulfill({contentType:'application/json',body:JSON.stringify({parent:stale ? 'laptop/three' : 'desk/one',children:[]})}); });
    await page.locator('[data-pane="desk/one"]').click();
    await page.waitForFunction(()=>true);
    await page.locator('[data-pane="laptop/three"]').click();
    await rail.locator('[data-section="crew"] button.work-crew').waitFor();
    assert.ok(slowCrew, 'the earlier focus is still waiting');
    slowCrew();
    await page.waitForTimeout(150);
    assert.deepEqual(await rail.locator('[data-section="crew"] .work-crew').allTextContents(), ['parent · desk/one'], 'only the current focus draws');
    // A section a later ticket appends renders after the built-ins; a throwing one says so.
    await page.evaluate(()=>{ views.get('work').sections.push({id:'extra', title:'Extra', render(p, e){ e.textContent = 'for '+p.id; }},
      {id:'bad', title:'Bad', render(){ throw new Error('boom'); }}); });
    await page.locator('[data-pane="desk/two"]').click();
    assert.equal(await rail.locator('[data-section="extra"] div').textContent(), 'for desk/two');
    assert.equal(await rail.locator('[data-section="bad"] .work-error').textContent(), 'Bad failed: boom');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the rail shows ticket, PRs and crew; crew focuses; refocus redraws; stale answers lose; sections append');
  }
  {
    // Ticket links open the desktop's board, never the phone's /board; other links carry no target, so the shell's guard sends them out.
    const withTree = panes.map(p=>p.id==='desk/one' ? {...p, tree:{ticket:'AYEAYE-212'}} : p);
    const row = {cls:'assistant',label:'Claude',ts:'1',text:'see AYEAYE-7\n\nhttps://ayeaye.test/shot.png'};
    const opts = {list:()=>withTree, stream:{'desk/one':sse([row])},
      api:{'/api/prs': () => ({body:{prs:[{number:12,title:'Work view',state:'open',url:'https://git.example/pr/12'}]}}),
           '/api/crew': () => ({body:{children:[]}})}};
    const {page, errors} = await open({...opts, views:{board:`window.shown = []; registerView('board', {show: key => window.shown.push(key)});`}});
    await page.locator('[data-pane="desk/one"]').click();
    const rail = page.locator('[data-view="work-context"]');
    await rail.locator('a.work-pr').waitFor();
    assert.equal(await rail.locator('a.work-pr').getAttribute('target'), null, 'the PR link has no target');
    await rail.locator('a.tick').click();
    await page.locator('#transcript a.tick').click();
    assert.deepEqual(await page.evaluate(()=>window.shown), ['AYEAYE-212', 'AYEAYE-7'], 'the rail and transcript ticket links each showed their issue once');
    assert.equal(page.url(), 'http://ayeaye.test/desktop', 'the window stayed on /desktop');
    assert.equal(await page.locator('#transcript .tx-images a').getAttribute('target'), null, 'the image link has no target');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    // No board to open: the work view says so and still stays.
    const bare = await open({...opts, views:{board:`registerView('board', {});`}});
    await bare.page.locator('[data-pane="desk/one"]').click();
    await bare.page.locator('[data-view="work-context"] a.tick').click();
    assert.equal(await bare.page.locator('.work-note').textContent(), 'cannot open the board for AYEAYE-212');
    assert.equal(bare.page.url(), 'http://ayeaye.test/desktop');
    assert.deepEqual(bare.errors, [], 'no page errors');
    await bare.page.close();
    console.log('ok ticket links open the desktop board; external links carry no target');
  }
  {
    // The composer: Ctrl+Enter and Send post one /api/send each; a failure keeps the text and shows why.
    const sent=[]; let fail=false;
    const {page, errors} = await open({api:{'/api/send': req => { sent.push(req.postDataJSON());
      return fail ? {status:500, body:{error:'tuios: pane is gone'}} : {body:{ok:true}}; }}});
    await page.locator('button.agent').nth(2).waitFor();
    assert.equal(await page.locator('.work-compose').isHidden(), true, 'no composer without a focus');
    await page.locator('[data-pane="desk/one"]').click();
    const box = page.locator('.work-compose textarea');
    await box.fill('please run the tests');
    await box.press('Control+Enter');
    await page.locator('.work-compose-msg').filter({hasText:'sent'}).waitFor();
    assert.deepEqual(sent, [{pane:'desk/one', text:'please run the tests', enter:true}], 'the exact body');
    assert.equal(await box.inputValue(), '', 'cleared on success');
    fail = true;
    await box.fill('second try');
    await page.locator('.work-compose button[type=submit]').click();
    await page.locator('.work-compose-msg').filter({hasText:'not sent: tuios: pane is gone'}).waitFor();
    assert.equal(await box.inputValue(), 'second try', 'a failure keeps the text');
    assert.equal(sent.length, 2, 'one request per gesture');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the composer sends the exact body, clears on success, keeps text and shows a 500');
  }
  {
    // views.get('work').send: the one way a view messages its agent.
    const sent=[]; let fail=false;
    const {page, errors} = await open({api:{'/api/send': req => { sent.push(req.postDataJSON());
      return fail ? {status:500, body:{error:'tuios: pane is gone'}} : {body:{ok:true}}; }}});
    await page.locator('button.agent').nth(2).waitFor();
    assert.deepEqual(await page.evaluate(()=>views.get('work').send('desk/two', 'look at line 3')), {ok:true}, 'resolves to the answer');
    assert.deepEqual(sent, [{pane:'desk/two', text:'look at line 3', enter:true}], 'one POST with the exact body');
    fail = true;
    assert.equal(await page.evaluate(()=>views.get('work').send('desk/two', 'again').then(()=>'resolved', e=>e.message)),
      'tuios: pane is gone', 'rejects with the server\'s message');
    assert.deepEqual(await page.evaluate(()=>Promise.all([views.get('work').send('', 'x'), views.get('work').send('desk/two', '  ')]
      .map(p=>p.then(()=>'resolved', e=>e.message)))), ['send wants a pane id, got ""', 'send wants text to send'], 'bad input is refused');
    assert.equal(sent.length, 2, 'refused input posts nothing');
    fail = false;
    // A panel's fire-and-forget note queues; text the daemon would refuse never leaves the page.
    await page.evaluate(()=>views.get('work').send('desk/two', 'note', {queue:true}));
    assert.deepEqual(sent[2], {pane:'desk/two', text:'note', enter:true, queue:true}, 'queue: true reaches /api/send');
    assert.equal('queue' in sent[0], false, 'a plain send posts no queue');
    // Multi-line text goes as given (the daemon folds CRLF); any other control character never leaves the page.
    for(const text of ['a\nb', 'a\tb', 'a\r\nb']){
      assert.deepEqual(await page.evaluate(t=>views.get('work').send('desk/two', t), text), {ok:true}, 'multi-line text is sent');
      assert.deepEqual(sent.at(-1), {pane:'desk/two', text, enter:true}, 'multi-line text posts the exact body');
    }
    const CONTROL='TypeError: send refuses control characters other than newlines and tabs';
    assert.deepEqual(await page.evaluate(()=>Promise.all([views.get('work').send('desk/two', 'a\u001bb'), views.get('work').send('desk/two', 'a\rb'), views.get('work').send('desk/two', 'a\u0085b'),
      views.get('work').send('desk/two', 'x', {queue:'yes'})].map(p=>p.then(()=>'resolved', e=>e.name+': '+e.message)))),
      [CONTROL, CONTROL, CONTROL, 'TypeError: send wants queue to be true or false, got "yes"'], 'other control characters and a bad queue are refused');
    assert.equal(sent.length, 6, 'refused text posts nothing');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok views.get(work).send posts /api/send, queues on request, sends multi-line text, refuses other control characters, rejects with the server message');
  }
  {
    // New agent: host, project search (a superseded answer re-asks), agent; the new pane is focused once listed.
    const searched=[], spawned=[]; let listed=panes, spawnFails=false;
    const {page, errors} = await open({list:()=>listed, api:{
      '/api/projects': req => { const u=new URL(req.url()); searched.push([u.searchParams.get('q'),u.searchParams.get('host')]);
        return searched.length===1 ? {body:{superseded:true, projects:[]}}
          : {body:{projects:[{dir:'/home/a/dev/ayeaye',short:'ayeaye',session:'ayeaye',exists:true}]}}; },
      '/api/spawn': req => { spawned.push(req.postDataJSON());
        if(spawnFails) return {status:400, body:{error:'no such directory'}};
        listed = [...panes, {id:'laptop/new',session:'ayeaye',name:'fresh',cmd:'pi',kind:'pi',state:'working',age:0}];
        return {body:{pane:'laptop/new',session:'ayeaye',created:false,agent:'pi'}}; },
    }});
    await page.locator('button.agent').nth(2).waitFor();
    assert.deepEqual(await page.evaluate(()=>[...document.querySelectorAll('.work-spawn-agent option')].map(o=>o.value)), ['claude','codex','pi']);
    await page.locator('button.work-new').click();
    assert.deepEqual(await page.locator('.work-spawn-host option').allTextContents(), ['desk','laptop']);
    await page.locator('.work-spawn-project').waitFor();
    assert.deepEqual(searched, [['','desk'],['','desk']], 'a superseded search asks again');
    await page.locator('.work-spawn-host').selectOption('laptop');
    await page.locator('.work-spawn-agent').selectOption('pi');
    await page.waitForFunction(()=>true);
    await page.locator('.work-spawn-project').click();
    await page.locator('.work-spawn-msg').filter({hasText:'waiting for the overview'}).waitFor();
    assert.deepEqual(spawned, [{dir:'/home/a/dev/ayeaye', agent:'pi', host:'laptop'}]);
    await page.locator('#focusName').filter({hasText:'fresh'}).waitFor({timeout:8000});
    assert.equal(await page.locator('[data-pane="laptop/new"]').getAttribute('aria-pressed'), 'true', 'the new pane is focused once listed');
    assert.equal(await page.locator('.work-spawn').isHidden(), true);
    spawnFails = true;
    await page.locator('button.work-new').click();
    await page.locator('.work-spawn-project').click();
    await page.locator('.work-spawn-msg').filter({hasText:'spawn failed: no such directory'}).waitFor();
    assert.equal(await page.locator('.work-spawn-project').isEnabled(), true, 'a refusal re-enables the projects');
    // A spawn in flight ignores further clicks.
    spawned.length = 0;
    await page.locator('.work-spawn-project').evaluate(b => { b.click(); b.click(); });
    await page.locator('.work-spawn-msg').filter({hasText:'spawn failed'}).waitFor();
    assert.equal(spawned.length, 1, 'two quick clicks post /api/spawn once');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok spawn posts dir, agent and host, then focuses the new pane; a refusal shows');
  }
  {
    // Up/Down walk the agent rows from a focused row; Enter focuses; work publishes send and spawn.
    let listed = panes;
    const {page, errors} = await open({list:()=>listed, views:{board:`registerView('board', {});`, inbox:`registerView('inbox', {});`, drops:`registerView('drops', {});`, machines:`registerView('machines', {});`, palette:`registerView('palette', {mount(s, ctx){ window.ctx = ctx; }});`}});
    await page.locator('button.agent').nth(2).waitFor();
    await page.locator('[data-pane="desk/one"]').focus();
    const at = () => page.evaluate(()=>document.activeElement.dataset.pane);
    await page.keyboard.press('ArrowDown'); assert.equal(await at(), 'desk/two');
    await page.keyboard.press('ArrowDown'); assert.equal(await at(), 'laptop/three', 'across hosts');
    await page.keyboard.press('ArrowDown'); assert.equal(await at(), 'laptop/three', 'stops at the end');
    await page.keyboard.press('ArrowUp'); assert.equal(await at(), 'desk/two');
    // An overview change re-renders the list; the focused row keeps focus.
    listed = panes.map(p => p.id==='desk/one' ? {...p, state:'working'} : p);
    await page.locator('[data-pane="desk/one"] .state.working').waitFor({timeout:8000});
    assert.equal(await at(), 'desk/two', 'focus survives an overview change');
    await page.keyboard.press('ArrowDown'); assert.equal(await at(), 'laptop/three', 'and the walk goes on');
    await page.keyboard.press('ArrowUp'); assert.equal(await at(), 'desk/two');
    await page.keyboard.press('Enter');
    assert.equal(await page.locator('#focusName').textContent(), 'tests', 'Enter focuses the row');
    // The page's own pane.*/view.* actions are left out; the row keeps DOM focus, so the tree's row actions, peek and the diff openers are listed.
    const ids = () => page.evaluate(()=>window.ctx.actions().filter(a=>!/^(pane|view)\./.test(a.id)).map(a=>a.id+':'+a.label));
    assert.deepEqual(await ids(), ['tree.down:Next agent in the list','tree.up:Previous agent in the list','tree.first:First agent in the list',
      'tree.last:Last agent in the list','tree.collapse-or-parent:Collapse, or go to the parent','tree.expand-or-child:Expand, or go to the first child',
      'agent.peek:Peek at the agent','work.compose:Message the agent','work.spawn:New agent','drop.new:Drop a file to the agent',
      'diff.uncommitted:Diff: uncommitted changes','diff.branch:Diff: the whole branch','diff.turn:Diff: this turn','hint.open:Label every clickable thing']);
    assert.equal(await page.evaluate(()=>window.ctx.actions().find(a=>a.id==='work.compose').keys), 'i / a', 'work.compose keys come from the table');
    await page.evaluate(()=>window.ctx.actions().find(a=>a.id==='work.compose').run());
    assert.equal(await page.evaluate(()=>document.activeElement.matches('.work-compose textarea')), true, 'work.compose focuses the composer');
    await page.evaluate(()=>window.ctx.actions().find(a=>a.id==='work.spawn').run());
    assert.equal(await page.locator('.work-spawn').isVisible(), true, 'work.spawn opens the form');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    const fresh = await open({views:{board:`registerView('board', {});`, inbox:`registerView('inbox', {});`, drops:`registerView('drops', {});`, machines:`registerView('machines', {});`, palette:`registerView('palette', {mount(s, ctx){ window.ctx = ctx; }});`}});
    await fresh.page.locator('button.agent').nth(2).waitFor();
    assert.deepEqual(await fresh.page.evaluate(()=>window.ctx.actions().filter(a=>!/^(pane|view)\./.test(a.id)).map(a=>a.id)), ['work.spawn','hint.open'], 'work.compose only with an agent focused');
    await fresh.page.close();
    console.log('ok Up/Down move across agent rows, Enter focuses, work.compose and work.spawn are published');
  }
  // The agent tree: tree.parent links nest panes; a parent not listed becomes a placeholder.
  const ref = (id, gone=false) => ({id, session:'ayeaye', window:id.split('/')[1], gone});
  const tree = (parent, root) => ({parent, root, depth:0, ancestors:[], siblings:[]});
  const chain = [
    {id:'desk/orch',session:'ayeaye',name:'orchestrator',cmd:'claude',kind:'claude',state:'working',tree:null},
    {id:'desk/plan',session:'ayeaye',name:'planner',cmd:'claude',kind:'claude',state:'working',tree:tree(ref('desk/orch'),ref('desk/orch'))},
    {id:'desk/impl',session:'ayeaye',name:'implementer',cmd:'claude',kind:'claude',state:'waiting',tree:tree(ref('desk/plan'),ref('desk/orch'))},
    {id:'desk/rev',session:'ayeaye',name:'reviewer',cmd:'claude',kind:'claude',state:'working',tree:tree(ref('desk/w9',true),ref('desk/orch'))},
    {id:'desk/a',session:'ayeaye',name:'loop-a',cmd:'pi',kind:'pi',state:'working',tree:tree(ref('desk/b'),null)},
    {id:'desk/b',session:'ayeaye',name:'loop-b',cmd:'pi',kind:'pi',state:'working',tree:tree(ref('desk/a'),null)},
    {id:'laptop/solo',session:'notes',name:'solo',cmd:'claude',kind:'claude',state:'done'},
  ];
  const shape = page => page.locator('#list [role="treeitem"]').evaluateAll(items => items.map(t =>
    t.getAttribute('aria-level')+' '+t.querySelector(':scope > .tree-line > button .name').textContent));
  {
    const {page, errors} = await open({list:()=>chain});
    await page.locator('[data-pane="laptop/solo"]').waitFor();
    assert.deepEqual(await shape(page), ['1 orchestrator','2 planner','3 implementer','2 closed agent','3 reviewer','1 loop-b','2 loop-a','1 solo'],
      'a three-level chain nests, a gone parent keeps its child beneath a placeholder, a parent loop keeps both');
    assert.deepEqual((await page.locator('[data-pane]').evaluateAll(r => r.map(b => b.dataset.pane))).sort(), chain.map(p => p.id).sort(), 'every pane listed exactly once');
    assert.equal(await page.locator('#list [role="tree"]').count(), 2, 'one tree per host');
    const closed = page.locator('[data-node="desk/w9"] > .tree-line > button:not(.twisty)');
    assert.deepEqual(await closed.evaluate(b => [b.className, b.dataset.pane, b.querySelector('.kind').textContent]), ['closed', undefined, 'desk/w9'], 'the placeholder is no agent row');
    assert.equal(await page.locator('[data-node="desk/orch"]').getAttribute('aria-expanded'), 'true');
    assert.equal(await page.locator('[data-node="desk/impl"]').getAttribute('aria-expanded'), null, 'a leaf has no expanded state');
    await page.locator('[data-pane="desk/impl"]').click();
    assert.equal(await page.locator('#focusName').textContent(), 'implementer', 'a nested row still focuses on click');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok agents nest under who started them, a gone parent shows as a closed agent, a loop drops nobody');
  }
  {
    let listed = chain;
    const {page, errors} = await open({list:()=>listed});
    await page.locator('[data-pane="laptop/solo"]').waitFor();
    await page.locator('[data-node="desk/orch"] > .tree-line > button.twisty').click();
    assert.equal(await page.locator('[data-node="desk/orch"]').getAttribute('aria-expanded'), 'false');
    assert.equal(await page.locator('[data-pane="desk/impl"]').count(), 0, 'collapsed descendants are not rendered');
    assert.equal(await page.locator('[data-node="desk/orch"] > .tree-count').textContent(), '3 agents · 1 need you', 'the waiting grandchild is counted');
    // An overview change re-renders; the collapse holds.
    listed = chain.map(p => p.id==='laptop/solo' ? {...p, state:'working'} : p);
    await page.locator('[data-pane="laptop/solo"] .state.working').waitFor({timeout:8000});
    assert.equal(await page.locator('[data-node="desk/orch"]').getAttribute('aria-expanded'), 'false', 'collapse survives an overview change');
    assert.equal(await page.locator('[data-pane="desk/plan"]').count(), 0);
    await page.locator('[data-node="desk/orch"] > .tree-line > button.twisty').click();
    assert.equal(await page.locator('[data-pane="desk/impl"]').count(), 1, 'expanding brings the rows back');
    // Clicking a placeholder toggles it; no one there needs you, so no needs-you part.
    await page.locator('[data-node="desk/w9"] > .tree-line > button.closed').click();
    assert.equal(await page.locator('[data-node="desk/w9"] > .tree-count').textContent(), '1 agent');
    assert.equal(await page.locator('[data-pane="desk/rev"]').count(), 0);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok a node collapses and expands, the collapse survives a refresh, and shows its agents and who needs you');
  }
  // Only the page's tree actions and keys are under test, so the real views' actions stay out.
  const treeViews = {board:`registerView('board', {});`, inbox:`registerView('inbox', {});`, drops:`registerView('drops', {});`, machines:`registerView('machines', {});`, palette:`registerView('palette', {mount(s, ctx){ window.ctx = ctx; }});`};
  const atNode = page => page.evaluate(()=>document.activeElement.closest('[role="treeitem"]')?.dataset.node);
  {
    const {page, errors} = await open({list:()=>chain, views:treeViews});
    await page.locator('[data-pane="laptop/solo"]').waitFor();
    await page.locator('[data-pane="desk/orch"]').focus();
    const press = async (key, node, msg) => { await page.keyboard.press(key); assert.equal(await atNode(page), node, msg || key+' lands on '+node); };
    const open_ = id => page.locator(`[data-node="${id}"]`).getAttribute('aria-expanded');
    await press('ArrowDown', 'desk/plan', 'one Down is one row, not two (work.js does not move it again)');
    await press('ArrowDown', 'desk/impl');
    await press('ArrowDown', 'desk/w9', 'Down reaches a placeholder');
    await press('ArrowDown', 'desk/rev');
    await press('ArrowUp', 'desk/w9', 'Up from an agent onto a placeholder');
    await press('ArrowUp', 'desk/impl', 'Up from a placeholder onto an agent');
    await press('ArrowLeft', 'desk/plan', 'Left on a leaf goes to its parent');
    await press('ArrowLeft', 'desk/plan', 'Left on an open node collapses it and stays');
    assert.equal(await open_('desk/plan'), 'false');
    assert.equal(await page.locator('[data-pane="desk/impl"]').count(), 0);
    await press('ArrowRight', 'desk/plan', 'Right on a collapsed node expands it and stays');
    assert.equal(await open_('desk/plan'), 'true');
    await press('ArrowRight', 'desk/impl', 'Right on an open node goes to its first child');
    await press('ArrowRight', 'desk/impl', 'Right on a leaf does nothing');
    await page.locator('[data-pane="desk/rev"]').focus();
    await press('ArrowLeft', 'desk/w9', 'Left from a child goes to its placeholder parent');
    await press('ArrowLeft', 'desk/w9');
    assert.equal(await open_('desk/w9'), 'false', 'Left collapses a placeholder');
    await press('ArrowDown', 'desk/b', 'Down skips the collapsed rows');
    await press('ArrowUp', 'desk/w9');
    await press('Enter', 'desk/w9', 'Enter on a placeholder toggles it');
    assert.equal(await open_('desk/w9'), 'true');
    await press('ArrowLeft', 'desk/w9'); await press('ArrowLeft', 'desk/orch', 'Left on a collapsed node goes to its parent');
    await press('ArrowLeft', 'desk/orch'); assert.equal(await open_('desk/orch'), 'false');
    await press('ArrowLeft', 'desk/orch', 'Left on a collapsed root stays');
    await page.locator('[data-pane="laptop/solo"]').focus();
    await press('ArrowDown', 'laptop/solo', 'Down stops at the last row');
    await press('ArrowUp', 'desk/a', 'Up crosses hosts');
    await press('Enter', 'desk/a');
    assert.equal(await page.locator('#focusName').textContent(), 'loop-a', 'Enter on an agent row focuses it');
    // Keys on what is not a tree row are left alone.
    await page.evaluate(()=>{ document.activeElement.blur(); window.scrolled = 0; });
    assert.equal(await page.evaluate(()=>{ const e = new KeyboardEvent('keydown', {key:'ArrowDown', bubbles:true, cancelable:true});
      document.getElementById('list').dispatchEvent(e); return e.defaultPrevented; }), false, 'an arrow off a row is not taken');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok Up/Down/Left/Right walk, collapse and expand the tree across placeholders; Enter focuses or toggles');
  }
  {
    let listed = chain.map(p => p.id==='desk/impl' ? {...p, tree:{...p.tree, ticket:'AYEAYE-9', task:{title:'<b id="bold">x</b>', stage:'doing'}}} : p);
    const {page, errors} = await open({list:()=>listed, views:treeViews});
    await page.locator('[data-pane="laptop/solo"]').waitFor();
    const run = id => page.evaluate(id=>window.ctx.actions().find(a=>a.id===id).run(), id);
    const tree = () => page.evaluate(()=>window.ctx.actions().map(a=>a.id).filter(id=>/^(list|tree|agent)\./.test(id)));
    assert.deepEqual(await tree(), [], 'no row focused and no agent focused: no tree actions');
    await page.locator('[data-pane="desk/impl"]').focus();
    assert.deepEqual(await tree(), ['tree.down','tree.up','tree.first','tree.last','tree.collapse-or-parent','tree.expand-or-child','agent.parent','agent.peek'],
      'a leaf with a parent: no agent.children');
    await run('tree.last'); assert.equal(await atNode(page), 'laptop/solo');
    await run('tree.first'); assert.equal(await atNode(page), 'desk/orch');
    await run('tree.down'); assert.equal(await atNode(page), 'desk/plan');
    await run('tree.up'); assert.equal(await atNode(page), 'desk/orch');
    await run('tree.collapse-or-parent');
    assert.equal(await page.locator('[data-node="desk/orch"]').getAttribute('aria-expanded'), 'false', 'one run, one collapse');
    await run('tree.expand-or-child');
    assert.equal(await page.locator('[data-node="desk/orch"]').getAttribute('aria-expanded'), 'true');
    await run('tree.expand-or-child'); assert.equal(await atNode(page), 'desk/plan');
    await run('tree.collapse-or-parent'); assert.equal(await page.locator('[data-node="desk/plan"]').getAttribute('aria-expanded'), 'false');
    await run('agent.children'); assert.equal(await atNode(page), 'desk/impl', 'agent.children expands and goes to the first child');
    await run('agent.parent'); assert.equal(await atNode(page), 'desk/plan');
    await page.locator('[data-pane="desk/rev"]').focus();
    await run('agent.parent'); assert.equal(await atNode(page), 'desk/w9', 'agent.parent reaches a placeholder');
    assert.deepEqual(await tree(), ['tree.down','tree.up','tree.first','tree.last','tree.collapse-or-parent','tree.expand-or-child','agent.parent','agent.children'],
      'a placeholder has no peek');
    // With no row focused, the focused agent is current, even under a collapsed node.
    await page.locator('[data-node="desk/orch"] > .tree-line > button.twisty').click();
    await page.evaluate(()=>{ window.ctx.focus('desk/impl'); document.activeElement.blur(); });
    assert.deepEqual(await tree(), ['agent.parent','agent.peek','agent.ticket'], 'agent.ticket is work.js\'s, for the focused agent');
    await run('agent.parent');
    assert.equal(await atNode(page), 'desk/plan', 'agent.parent of a hidden agent opens what hides its parent');
    assert.equal(await page.locator('[data-node="desk/orch"]').getAttribute('aria-expanded'), 'true');
    // Peek: a dialog of plain text by the row; Escape closes it back onto the row.
    await page.locator('[data-pane="desk/impl"]').focus();
    await run('agent.peek');
    const peek = page.getByRole('dialog', {name:'Peek at implementer'});
    assert.deepEqual(await peek.locator('div').allTextContents(), ['implementer','state: waiting','ticket: AYEAYE-9','task: <b id="bold">x</b> · doing']);
    assert.equal(await page.locator('#bold').count(), 0, 'agent text stays text');
    assert.equal(await peek.evaluate(b => b === document.activeElement), true);
    await page.keyboard.press('Escape');
    assert.equal(await peek.count(), 0, 'Escape closes the peek');
    assert.equal(await atNode(page), 'desk/impl', 'and returns to the row');
    await run('agent.peek'); await run('agent.peek');
    assert.equal(await page.locator('.peek').count(), 1, 'a second peek replaces the first');
    await page.locator('[data-pane="desk/orch"]').focus();
    assert.equal(await page.locator('.peek').count(), 0, 'leaving the peek closes it');
    await page.locator('[data-pane="desk/impl"]').focus();
    await run('agent.peek');
    listed = listed.map(p => p.id==='laptop/solo' ? {...p, state:'working'} : p);
    await page.locator('[data-pane="laptop/solo"] .state.working').waitFor({timeout:8000});
    assert.equal(await page.locator('.peek').count(), 0, 'the next render closes the peek');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok the tree actions move, collapse, expand, go to parent and children, and peek');
  }
  // The board view: the shipped board.js against the fixture above.
  const board = async (opts={}) => {
    const o = await open({views:{palette:`registerView('palette', {mount(slot, ctx){ window.ctx = ctx; }});`}, ...opts});
    await o.page.locator('button.agent').nth(2).waitFor();
    return o;
  };
  const columns = page => page.locator('[data-view="board"] .overlay .col').evaluateAll(cols=>cols.map(c=>[
    c.dataset.status, c.querySelector('h3 .n').textContent, [...c.querySelectorAll('button.card .key')].map(k=>k.textContent)]));
  {
    const {page, errors} = await board();
    const listed = () => page.evaluate(()=>window.ctx.actions().filter(a=>a.id.startsWith('board.')).map(a=>a.id+':'+a.label+':'+(a.keys||'')));
    assert.deepEqual(await listed(), ['board.open:Open board:Space p k','board.refresh:Refresh board:'], 'closed board offers open and refresh');
    assert.equal(await page.locator('[data-view="board"] .overlay').isVisible(), false, 'closed until opened');
    await page.evaluate(()=>window.ctx.actions().find(a=>a.id==='board.open').run());
    await page.locator('[data-view="board"] button.card').first().waitFor();
    assert.deepEqual(await listed(), ['board.close:Close board:','board.refresh:Refresh board:'], 'open board offers close');
    assert.deepEqual(await columns(page), [
      ['backlog','2',['AYEAYE-1','COOK-1']], ['in-progress','3',['AYEAYE-2','AYEAYE-6','COOK-2']],
      ['blocked','1',['AYEAYE-3']], ['in-review','1',['AYEAYE-4']], ['done','1',['AYEAYE-5']], ['parked','1',['AYEAYE-7']],
    ], 'a column per status with its count; an unknown status gets its own');
    assert.equal(await page.locator('[data-view="board"] .col[data-status="parked"] h3').textContent(), 'unknown status: parked1');
    assert.equal(await page.locator('[data-key="AYEAYE-3"] .title').textContent(), '<img src=x onerror="window.pwned=1">', 'titles are text');
    assert.equal(await page.evaluate(()=>window.pwned), undefined);
    const box = await page.locator('[data-view="board"] .overlay').boundingBox();
    assert.deepEqual([box.x, box.y, box.width, box.height], [280, 0, 1000, 800], 'overlay covers focus and context columns');
    const [boardZ, paletteZ] = await page.evaluate(()=>['[data-view="board"] .overlay','[data-view="palette"]']
      .map(s=>Number(getComputedStyle(document.querySelector(s)).zIndex)));
    assert.ok(boardZ < paletteZ, `board z-index ${boardZ} sits below the palette's ${paletteZ}`);
    assert.match(await page.locator('[data-view="board"] .summary').textContent(), /^All projects: 2 backlog · 3 in progress · 1 blocked · 1 in review$/);
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok board opens from its action into columns per status with counts');
  }
  {
    const {page, errors} = await board();
    await page.locator('[data-view="board"] button.open').click();
    await page.locator('[data-view="board"] button.card').first().waitFor();
    const keys = async () => (await columns(page)).flatMap(c=>c[2]);
    assert.deepEqual(await page.locator('[data-view="board"] select.project option').allTextContents(), ['All projects','AYEAYE','COOK']);
    assert.deepEqual(await page.locator('[data-view="board"] select.milestone option').allTextContents(), ['All milestones','AYEAYE/Desktop','COOK/Fleet'], 'only open milestones');
    await page.locator('[data-view="board"] select.project').selectOption('COOK');
    assert.deepEqual(await keys(), ['COOK-1','COOK-2'], 'project switch narrows the cards');
    assert.deepEqual(await page.locator('[data-view="board"] select.milestone option').allTextContents(), ['All milestones','Fleet']);
    await page.locator('[data-view="board"] select.project').selectOption('AYEAYE');
    await page.locator('[data-view="board"] select.milestone').selectOption('AYEAYE/Desktop');
    assert.deepEqual(await keys(), ['AYEAYE-1','AYEAYE-2','AYEAYE-4'], 'milestone filter narrows the cards');
    assert.equal(await page.locator('[data-view="board"] .summary').textContent(),
      'AYEAYE/Desktop: 1 backlog · 1 in progress · 0 blocked · 1 in review', 'the summary names the milestone it counts');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok board project switch and milestone filter change the cards');
  }
  {
    const {page, errors} = await board({slow:{'AYEAYE-1':400}});
    await page.locator('[data-view="board"] button.open').click();
    await page.locator('[data-key="AYEAYE-2"]').click();
    const detail = page.locator('[data-view="board"] .detail');
    await detail.locator('h3').filter({hasText:'Build the board'}).waitFor();
    assert.equal(await detail.locator('.status').textContent(), 'in-progress');
    assert.equal(await detail.locator('.pr a').getAttribute('href'), 'https://git.example/pr/12');
    assert.equal(await detail.locator('.pr a').textContent(), '#12 open → main');
    assert.equal(await detail.locator('.pr a').getAttribute('target'), null, 'the PR link has no target');
    // A file reference in the issue has no work view to open it, so the page copies it.
    await detail.locator('.md .file-ref').click();
    await page.waitForFunction(()=>/^(Copied )?share\/desktop\/board\.js:12$/.test(document.getElementById('status').textContent), null, {timeout:2000})
      .catch(async()=>assert.fail('a board file reference is copied, not dead; status: '+await page.locator('#status').textContent()));
    assert.equal(await detail.locator('.md strong').first().textContent(), 'spec', 'spec rendered as markdown');
    assert.equal(await detail.locator('.md').nth(1).textContent(), '2026-11-02 — latest entry for AYEAYE-2', 'only the latest log entry');
    assert.equal(await detail.textContent().then(t=>t.includes('not shown')), false, 'other sections left out');
    await page.screenshot({path:process.env.AYEAYE_BOARD_SHOT || '/dev/null'}).catch(()=>{});
    // A ticket link opens that issue here; a slow answer must not overwrite a newer selection.
    await detail.locator('a.tick').filter({hasText:'AYEAYE-1'}).click();
    assert.equal(page.url(), 'http://ayeaye.test/desktop', 'the link did not navigate');
    await page.locator('[data-key="AYEAYE-4"]').click();
    await detail.locator('h3').filter({hasText:'Review it'}).waitFor();
    await page.waitForTimeout(600);
    assert.equal(await detail.locator('h3').textContent(), 'Review it', 'the slow AYEAYE-1 answer was dropped');
    assert.equal(await detail.locator('.pr').textContent(), 'No PR');
    // The clicked link is redrawn away; keys must still reach the overlay.
    await detail.locator('a.tick').filter({hasText:'AYEAYE-1'}).click();
    await detail.locator('h3').filter({hasText:'Plan the board'}).waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await detail.isVisible(), false, 'Escape closes the detail after a ticket link');
    // The PR link navigates the window itself, which the desktop shell's guard hands to the browser.
    await page.locator('[data-key="AYEAYE-2"]').click();
    await detail.locator('.pr a').waitFor();
    const nav = page.waitForRequest(r => r.isNavigationRequest() && r.frame() === page.mainFrame());
    await detail.locator('.pr a').click();
    assert.equal((await nav).url(), 'https://git.example/pr/12', 'a top-level navigation to the PR');
    assert.equal(page.context().pages().length, 1, 'and no new window');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok selecting a card shows spec, status, PR and latest log; a slow answer loses to a newer pick');
  }
  {
    const {page, errors} = await board();
    await page.evaluate(()=>window.ctx.actions().find(a=>a.id==='board.open').run());
    await page.locator('[data-view="board"] button.card').first().waitFor();
    const focused = () => page.evaluate(()=>document.activeElement.dataset.key || document.activeElement.className);
    await page.keyboard.press('ArrowRight');
    assert.equal(await focused(), 'AYEAYE-1', 'first key lands on the first card');
    await page.keyboard.press('ArrowDown');
    assert.equal(await focused(), 'COOK-1');
    await page.keyboard.press('l');
    assert.equal(await focused(), 'AYEAYE-6', 'right keeps the row');
    await page.keyboard.press('j'); await page.keyboard.press('j');
    assert.equal(await focused(), 'COOK-2', 'down stops at the last card');
    await page.keyboard.press('ArrowRight');
    assert.equal(await focused(), 'AYEAYE-3', 'row clamps to a shorter column');
    await page.keyboard.press('h'); await page.keyboard.press('j');
    assert.equal(await focused(), 'AYEAYE-6');
    await page.keyboard.press('Enter');
    await page.locator('[data-view="board"] .detail h3').filter({hasText:'Wire the keys'}).waitFor();
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('[data-view="board"] .detail').isVisible(), false, 'Escape closes the detail first');
    assert.equal(await focused(), 'AYEAYE-6', 'focus back on the card');
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('[data-view="board"] .overlay').isVisible(), false, 'then the board');
    // Closed, the board takes no keys.
    await page.keyboard.press('ArrowRight');
    assert.equal(await focused(), 'open');
    assert.deepEqual(errors, [], 'no page errors');
    await page.close();
    console.log('ok arrow and hjkl keys move across columns and cards, Enter opens, Escape closes');
  }
  {
    const {page, errors} = await board({board:{status:500, body:{error:'cliban: not found'}}});
    await page.locator('[data-view="board"] button.open').click();
    await page.locator('[data-view="board"] .error').filter({hasText:'The board did not load: cliban: not found'}).waitFor();
    await page.close();
    const partial = await board({board:{body:{projects, milestones, issues:issues.slice(0,1), errors:[{source:'COOK/issues',error:'boom'}], error:'COOK/issues: boom'}}});
    await partial.page.locator('[data-view="board"] button.open').click();
    await partial.page.locator('[data-view="board"] .error').filter({hasText:'Part of the board did not load: COOK/issues: boom'}).waitFor();
    assert.equal(await partial.page.locator('[data-view="board"] button.card').count(), 1, 'what did load is shown');
    await partial.page.locator('[data-view="board"] button.card').click();
    await partial.page.locator('[data-view="board"] .detail h3').waitFor();
    // An issue the endpoint refuses says so.
    await partial.page.evaluate(()=>{ const a = document.createElement('a'); a.className = 'tick'; a.textContent = 'AYEAYE-99';
      document.querySelector('[data-view="board"] .detail .md').append(a); a.click(); });
    await partial.page.locator('[data-view="board"] .detail .error').filter({hasText:'AYEAYE-99 did not load: no such issue AYEAYE-99'}).waitFor();
    assert.deepEqual([...errors, ...partial.errors], [], 'no page errors');
    await partial.page.close();
    console.log('ok board and issue errors show their message');
  }
}finally{
  await browser.close();
}
