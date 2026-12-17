// Run: AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/app-shell.mjs
// Real shipped DOM and HTTP requests; only network and microphone boundaries are replaced.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {createServer} from 'node:http';
import {fileURLToPath} from 'node:url';
const {chromium} = await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root = fileURLToPath(new URL('../../../', import.meta.url));
const source = fs.readFileSync(process.env.AYEAYE_APP_HTML || root+'/share/app.html', 'utf8');
const browser = await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});
const page = await browser.newPage({viewport:{width:375,height:812},isMobile:true,hasTouch:true,reducedMotion:'reduce'});
page.setDefaultTimeout(4000);
const errors=[], requests=[];
page.on('pageerror',e=>errors.push(e.message));
await page.addInitScript(()=>{
  Object.defineProperty(navigator,'mediaDevices',{value:{getUserMedia:async()=>({getTracks:()=>[{stop(){}}]})},configurable:true});
  window.MediaRecorder=class{
    constructor(){this.state='inactive';this.mimeType='audio/webm';}
    start(){this.state='recording';}
    stop(){this.state='inactive';queueMicrotask(()=>{this.ondataavailable({data:new Blob(['recorded audio'])});this.onstop();});}
  };
});
const alone={project:'ayeaye',milestone:null,ticket:null,parent:null,root:null,depth:0,ancestors:[],siblings:[],pr:null,task:null};
const panes=[
  {id:'desk/one',session:'ayeaye',name:'shell',cmd:'codex',kind:'codex',state:'waiting',age:12,last:'Choose the next step.',active:true,tree:alone},
  {id:'desk/two',session:'cook',name:'tests',cmd:'claude',kind:'claude',state:'working',age:20,last:'Running checks.',tree:alone},
  {id:'desk/butler',session:'ayeaye-butler',name:'butler',cmd:'pi',kind:'pi',state:'idle',age:10,tree:alone}
];
const U='3f2a9c1e-0000-4000-8000-00000000abcd';
const dropsFixture=[
  {id:'d1',time:Math.floor(Date.now()/1000)-60,title:'drop: tui-badge.png',message:'https://paste.example/tui-badge.png',click:'https://paste.example/tui-badge.png',host:'other-uname',tuios:U,claude:null,agent:'claude'},
  {id:'d2',time:Math.floor(Date.now()/1000)-240,title:'drop: badge-scroll.mp4',message:'https://paste.example/badge-scroll.mp4',click:'https://paste.example/badge-scroll.mp4',host:'other-uname',tuios:U,claude:null,agent:'claude'},
  {id:'d3',time:Math.floor(Date.now()/1000)-360,title:'drop: clip',message:'41/41 forge tests pass.',click:null,host:'other-uname',tuios:'',claude:'abcd1234-aaaa-bbbb',agent:'claude'},
  {id:'d4',time:Math.floor(Date.now()/1000)-3600,title:'drop: clip',message:'git.gilbert.haus/cliban/cliban/pulls/61',click:null,host:'cachy-two',tuios:null,claude:null,agent:null},
  {id:'d5',time:Math.floor(Date.now()/1000)-7200,title:'drop: gone.png',message:'x',click:'javascript:alert(1)//gone.png',host:'laptop',tuios:'dead-window',claude:null,agent:null},
];
const oldThread='01abcdef-7777-7000-8888-000000000001', newThread='01abcdef-7777-7000-8888-000000000002';
let thread=oldThread, total=40, paneFailure, sessionFailure=false, holdHistory=false, heldHistory;
const identity=()=>({id:thread.slice(0,8),thread_id:thread});
const replies=(start,end)=>Array.from({length:end-start},(_,i)=>({cls:'assistant',label:'codex',ts:'now',text:(thread===oldThread?'Reply ':'New ')+(i+start),ref:(i+start)+':0'}));
// An open response keeps EventSource connected even after the pane changes threads.
const streams=createServer((req,res)=>{
  const event=(name,data)=>res.write('event: '+name+'\ndata: '+JSON.stringify(data)+'\n\n');
  res.writeHead(200,{'Content-Type':'text/event-stream'});
  event('init',{kind:'codex',...identity(),total,shown:20});
  for(const row of replies(total-20,total)) event('row',row);
  event('ready',{});
});
await new Promise(resolve=>streams.listen(0,'127.0.0.1',resolve));
const codexOrigin='http://127.0.0.1:'+streams.address().port;
let hub='desk', extraHosts=[], ready=[], offline=false, partial=false, transcript=false, uploadFailure=true, rambleFailure=true, holdSend=false, heldSend;
await page.route('**/*',async route=>{
  const req=route.request(), url=new URL(req.url());
  if(url.origin!=='http://ayeaye.test' && url.origin!==codexOrigin)return route.abort();
  requests.push({path:url.pathname,query:url.search,body:req.postData(),method:req.method()});
  if(url.pathname==='/')return route.fulfill({contentType:'text/html',body:source});
  if(url.pathname==='/common.js')return route.fulfill({contentType:'text/javascript',body:fs.readFileSync(root+'/share/common.js','utf8')});
  if(url.pathname==='/board')return route.fulfill({contentType:'text/html',body:fs.readFileSync(root+'/share/board.html','utf8')});
  if(transcript==='codex'){
    const json = body=>route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
    if(url.pathname==='/api/session') return json(sessionFailure?{kind:null}:{kind:'codex',...identity()});
    if(url.pathname==='/api/panes' && paneFailure) return json({panes:[],...paneFailure});
    if(url.pathname==='/api/pane') return json({more:!url.searchParams.has('history'),text:(url.searchParams.has('history')?'oldest line\n'.repeat(40):'')+'output\n'.repeat(500)});
    if(url.pathname==='/api/history'){
      const end=parseInt(url.searchParams.get('before'),10);
      const page={...identity(),rows:replies(Math.max(0,end-20),end)};
      if(holdHistory){heldHistory=()=>json(page);return;}
      return json(page);
    }
    if(url.pathname==='/api/stream') return route.continue();
  }
  if(url.pathname==='/api/stream')return route.fulfill({contentType:'text/event-stream',body:'event: row\ndata: '+JSON.stringify({cls:'assistant',label:'Claude',ts:'now',text:'Transcript from this exact conversation.'})+'\n\nevent: row\ndata: '+JSON.stringify({cls:'result',label:'result',ts:'12:00:01',fold:'1 call',text:'{"drops":["https://paste.gilbert.haus/not-a-drop.png"]}\nhttps://paste.gilbert.haus/shot.png'})+'\n\nevent: ready\ndata: {}\n\n'});
  if(url.pathname==='/api/send' && holdSend){heldSend=route;return;}
  let body={};
  if(url.pathname==='/api/overview'){
    if(offline)return route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'offline'})});
    body={host:hub,hosts:[{host:'desk'},...extraHosts,...(partial?[{host:'laptop',error:'connection refused'}]:[])],panes,voice:true};
  }else if(url.pathname==='/api/kill'){
    const id=JSON.parse(req.postData()).pane;
    const i=panes.findIndex(p=>p.id===id);
    if(i>=0) panes.splice(i,1);
    body={ok:i>=0};
  }else if(url.pathname==='/api/ready')body={tickets:ready};
  else if(url.pathname==='/api/panes')body={host:'desk',panes};
  else if(url.pathname==='/api/session')body=transcript?{kind:'claude'}:{};
  else if(url.pathname==='/api/pane')body={text:'Actual terminal output'};
  else if(url.pathname==='/api/butler/chat')body={version:1,generation:0,connected:false,phase:'closed',model:'local',provider:'llama-swap',messages:[],confirmations:[],submissions:[]};
  else if(url.pathname==='/api/drop')body=uploadFailure?{error:'upload unavailable'}:{url:'https://paste.gilbert.haus/'+(url.searchParams.get('name')==='ayeaye-draft.txt'?'draft.txt':'photo.png')};
  else if(url.pathname==='/api/ramble')body=rambleFailure?{error:'disk full'}:{saved:'ideas/ramble.md'};
  else if(url.pathname==='/api/dictate')body={raw:'spoken addition',final:'spoken addition'};
  else if(url.pathname==='/api/drops')body={drops:dropsFixture};
  else if(url.pathname==='/api/cliban/keys')body={keys:[]};
  else if(url.pathname==='/api/send')body={ok:true};
  else if(/^\/icon-\d+\.png$/.test(url.pathname))return route.fulfill({contentType:'image/png',body:fs.readFileSync(root+'/share'+url.pathname)});
  else if(url.pathname==='/api/prs')body={prs:[{number:62,url:'https://git.example/o/r/pulls/62',state:'open',title:'Verify the badge'},{number:58,url:'https://git.example/o/r/pulls/58',state:'merged',title:'First pass'}]};
  else if(!url.pathname.startsWith('/api/'))return route.fulfill({status:404,body:''});
  return route.fulfill({contentType:'application/json',body:JSON.stringify(body)});
});
try{
  await page.goto('http://ayeaye.test/');
  assert.equal(await page.getByRole('button',{name:'Sections: Inbox',exact:true}).isVisible(),true,'the sections button is present');
  await page.getByRole('heading',{name:'Inbox',exact:true}).waitFor();
  await page.locator('#homeSessions summary').filter({hasText:'desk'}).waitFor();
  assert.equal(await page.locator('#butlerHome').isVisible(),false,'Butler has its own page');
  await page.locator('#sessionCount').filter({hasText:'2'}).waitFor();
  await page.locator('#waitingCount').filter({hasText:'1'}).waitFor();
  assert.equal(await page.evaluate(()=>getComputedStyle(document.body).backgroundColor),'rgb(24, 22, 22)');
  assert.equal(await page.locator('meta[name="theme-color"]').getAttribute('content'),'#181616');
  assert.equal(JSON.parse(fs.readFileSync(root+'/share/manifest.webmanifest','utf8')).theme_color,'#181616');
  const shots=process.env.AYEAYE_SCREENSHOTS;
  if(shots){fs.mkdirSync(shots,{recursive:true});await page.screenshot({path:shots+'/butler-home.png'});}
  const report=page.getByRole('region',{name:'While you were away'});
  assert.equal(await report.isVisible(),true,'Inbox starts with a change report');
  assert.match(await report.innerText(),/Waiting/);
  const touch=await page.context().newCDPSession(page);
  const review=report.getByRole('button',{name:'Mark reviewed'});
  const archived={...panes[1],id:'desk/old',name:'archive',state:'done'};
  const remote={...panes[1],id:'laptop/two',name:'remote'};
  extraHosts=[{host:'laptop'}];
  panes.push(archived,remote);
  await page.evaluate(()=>loadOverview());
  assert.doesNotMatch(await report.innerText(),/archive|finished/i,'a newly observed done pane is not a transition');
  assert.equal(await review.isDisabled(),true,'nothing to review yet');
  panes[1].state=remote.state='done';
  panes[1].tree={...alone,ticket:'CLI-45',pr:{number:45,state:'open',url:'https://git.example/o/r/pulls/45'}};
  await page.reload();
  await report.getByText(/Turn finished/).first().waitFor();
  assert.equal(await report.getByText(/Turn finished/).count(),2);
  assert.equal(await report.getByRole('link',{name:'CLI-45'}).getAttribute('href'),'/board#CLI-45');
  assert.equal(await report.getByRole('link',{name:'pull request 45, open'}).getAttribute('href'),'https://git.example/o/r/pulls/45');
  assert.doesNotMatch(await page.evaluate(()=>JSON.stringify(localStorage)),/Choose the next step|Running checks|git.example|archive/);
  assert.equal(requests.some(r=>r.path.startsWith('/api/butler') || r.path==='/api/work/context'),false);
  if(shots)await page.screenshot({path:shots+'/changes.png'});
  await tapAcrossRefresh(review,()=>{panes[1].tree.pr.state='merged';});
  await page.reload();
  await page.locator('#homeSessions summary').first().waitFor();
  assert.match(await report.innerText(),/PR merged/,'a review tap cannot acknowledge a merge that arrived under the finger');
  panes[1].tree.pr.state='open';
  await page.evaluate(()=>loadOverview());
  const scope=page.getByLabel('Dashboard host');
  await scope.selectOption('desk');
  await report.getByText(/remote/).waitFor({state:'hidden'});
  await review.press('Enter');
  assert.doesNotMatch(await report.innerText(),/finished/i);
  assert.match(await report.innerText(),/Waiting/,'review leaves outstanding decisions visible');
  await page.reload();
  await report.getByText(/remote/).waitFor();
  assert.equal(await report.getByText(/Turn finished/).count(),1);
  panes[1].tree.pr.state='merged';
  await page.evaluate(()=>loadOverview());
  await report.getByText(/PR merged/).waitFor();
  await report.getByRole('link',{name:/remote/}).tap();
  await page.waitForURL('**/#pane=laptop%2Ftwo');
  await page.locator('#mOv').click();
  await report.getByText(/remote/).waitFor();
  extraHosts[0].error='disconnected';
  await page.evaluate(()=>loadOverview());
  assert.doesNotMatch(await report.innerText(),/remote|finished/i,'stale rows on a failed host are not changes');
  assert.match(await report.innerText(),/laptop.*offline/i);
  await review.click();
  offline=true;
  await page.evaluate(()=>loadOverview());
  assert.equal(await review.isDisabled(),true);
  assert.equal(await report.getByRole('link').count(),0);
  offline=false;
  delete extraHosts[0].error;
  hub='another';
  await page.evaluate(()=>loadOverview());
  assert.doesNotMatch(await report.innerText(),/finished/i,'different hubs do not share history');
  hub='desk';
  await page.evaluate(()=>loadOverview());
  assert.match(await report.innerText(),/Turn finished/,'failures preserve the last successful baseline');
  remote.state='gone';
  await page.evaluate(()=>loadOverview());
  assert.doesNotMatch(await report.innerText(),/remote|finished/i);
  remote.state='done';
  remote.agent_id='another-agent';
  await page.evaluate(()=>loadOverview());
  assert.doesNotMatch(await report.innerText(),/remote|finished/i,'a changed session is not a completion');
  remote.tree={...alone,task:{blocked:true}};
  await page.evaluate(()=>loadOverview());
  assert.match(await report.innerText(),/Task blocked/);
  assert.match(await page.locator('#homeSessions [data-pane="laptop/two"]').innerText(),/Task blocked/);
  await page.evaluate(()=>{Storage.prototype.setItem=()=>{throw new Error('unavailable')};});
  panes[1].tree.pr.state='closed';
  await page.evaluate(()=>loadOverview());
  await review.click();
  assert.match(await report.innerText(),/history unavailable/);
  assert.match(await report.innerText(),/PR closed/,'a failed review keeps the change visible');
  await page.reload();
  await report.getByText('Task blocked').waitFor();
  panes.splice(-2); panes[1].tree=alone; panes[1].state='working'; extraHosts=[];
  await page.evaluate(()=>loadOverview());
  assert.doesNotMatch(await report.innerText(),/remote|finished/i,'a removed pane is not a completion');
  panes[0].state='working';
  await page.evaluate(()=>loadOverview());
  panes[0].state=panes[1].state='done';
  await page.reload();
  await report.getByText(/Turn finished/).first().waitFor();
  assert.equal(await report.getByText(/Turn finished/).count(),2,'new work after a reviewed waiting or done state is tracked');
  await review.click();
  panes[0].state='waiting';panes[1].state='working';
  await page.evaluate(()=>loadOverview());
  async function swipeLeft(target){
    await target.scrollIntoViewIfNeeded();
    const {x,y,width,height}=await target.boundingBox();
    const send=(type,dx)=>touch.send('Input.dispatchTouchEvent',{type,touchPoints:type==='touchEnd'?[]:[{x:x+width*.8-dx,y:y+height/2}]});
    await send('touchStart',0);
    await send('touchMove',25);
    await send('touchMove',88);
    await page.waitForTimeout(160); // Settle the drag before lifting so Chromium does not treat it as a fling.
    await send('touchEnd');
  }
  async function tapAcrossRefresh(target,change,refresh=()=>loadOverview()){
    await target.scrollIntoViewIfNeeded();
    const {x,y,width,height}=await target.boundingBox();
    await touch.send('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{x:x+width/2,y:y+height/2}]});
    change();
    await page.evaluate(refresh);
    await touch.send('Input.dispatchTouchEvent',{type:'touchEnd',touchPoints:[]});
    await page.evaluate(()=>loadOverview()); // Flush requests from the native click.
  }
  const home=page.locator('#homeSessions'), desk=home.locator('[data-host="desk"]');
  const permission={kind:'permission',options:[{key:'1',label:'Yes',effect:'once'}]};
  panes[0].prompt={...permission,id:'Q1'};
  panes[1].prompt={...permission,id:'Q2'};
  await page.evaluate(()=>loadOverview());
  assert.equal(await report.getByText(/Decision needed/).count(),2,'live prompts remain actionable regardless of previous activity');
  const inboxUrl=page.url();
  await tapAcrossRefresh(report.locator('.source').first(),()=>panes.reverse());
  assert.equal(page.url(),inboxUrl,'a reordered report must not open the replacement pane');
  panes.reverse();
  await page.evaluate(()=>loadOverview());
  await tapAcrossRefresh(desk.locator('.yes').first(),()=>panes.reverse());
  assert.deepEqual(requests.filter(r=>r.path==='/api/answer'),[],'a replacement Yes must not answer another pane');
  panes.reverse();
  delete panes[0].prompt; delete panes[1].prompt;
  await page.evaluate(()=>loadOverview());
  await desk.locator('.ib-actions').last().tap();
  await desk.locator('.open .ib-card').evaluate(el=>Promise.all(el.getAnimations().map(a=>a.finished)));
  await tapAcrossRefresh(desk.locator('.ib-actions').first(),()=>{panes[0].state='done';});
  assert.deepEqual(requests.filter(r=>r.path==='/api/kill'),[],'a reordered Kill must not receive the actions tap');
  panes[0].state='waiting';
  const laptop=home.locator('[data-host="laptop"]');
  extraHosts=[{host:'laptop'},{host:'spare'}];
  panes.push({...panes[0],id:'laptop/one',tree:null,state:'done',last:'Finished tests'});
  await page.evaluate(()=>loadOverview());
  assert.deepEqual(await home.locator('.swipe').evaluateAll(rows=>rows.map(r=>r.dataset.pane)),['desk/one','desk/two','laptop/one']);
  assert.equal(await home.locator('[data-host="spare"] p').textContent(),'No agents running');
  await desk.locator('summary').click();
  await swipeLeft(laptop.locator('.ib-open'));
  await laptop.locator('.swipe.open').waitFor();
  assert.equal(requests.some(r=>r.path==='/api/kill'),false);
  panes.at(-1).last='Updated while open';
  await page.evaluate(()=>loadOverview());
  assert.equal(await desk.locator('.ib-open').first().isVisible(),false,'refresh keeps a host collapsed');
  await laptop.locator('.open .kill').tap();
  await laptop.getByText('No agents running').waitFor();
  assert.deepEqual(requests.filter(r=>r.path==='/api/kill').map(r=>JSON.parse(r.body)),[{pane:'laptop/one'}]);
  await desk.locator('summary').click();
  await desk.locator('.ib-actions').first().tap();
  await desk.locator('.open .ib-open').tap();
  assert.equal(await home.locator('.open').count(),0,'tap closes reveal without opening a conversation');
  extraHosts=[];
  await page.evaluate(()=>loadOverview());
  await page.locator('#homeSessions [data-pane="desk/one"] .ib-open').click();
  await page.getByLabel('Message ayeaye:shell').waitFor();
  assert.equal(await page.locator('#spaceAgents').getAttribute('aria-current'),'page');
  await page.locator('#draft').fill('first line\n\nsecond line');
  await page.getByRole('button',{name:'Keys',exact:true}).click();
  await page.getByRole('button',{name:'Full',exact:true}).click();
  await page.locator('#keyLetters button').filter({hasText:/^q$/}).click();
  assert.ok(requests.some(r=>r.path==='/api/send' && JSON.stringify(JSON.parse(r.body))===JSON.stringify({pane:'desk/one',text:'q',enter:false})),'a letter is typed as text');
  // Digits too: /api/answer refuses a bare digit with no prompt id (409), so the keypad types it.
  await page.getByRole('button',{name:'123 / #+=',exact:true}).click();
  await page.locator('#keyLetters button').filter({hasText:/^1$/}).click();
  await page.waitForFunction(()=>/Sent 1 /.test(document.querySelector('#keyState').textContent));
  assert.ok(requests.some(r=>r.path==='/api/send' && JSON.stringify(JSON.parse(r.body))===JSON.stringify({pane:'desk/one',text:'1',enter:false})),'a digit is typed as text');
  assert.equal(requests.filter(r=>r.path==='/api/answer' && /"key":"(q|1)"/.test(r.body||'')).length,0,'printable keys never reach /api/answer');
  await page.getByRole('button',{name:'123 / #+=',exact:true}).click();
  const keySends=requests.filter(r=>r.path==='/api/send').length;
  await page.getByRole('button',{name:'Compact',exact:true}).click();
  await page.getByRole('button',{name:'hide terminal keys'}).click();
  assert.equal(await page.locator('#draft').inputValue(),'first line\n\nsecond line');
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();
  assert.match(await page.locator('#dropTargetHint').textContent(),/ayeaye:shell/);
  await page.locator('#dropsAttach').click();
  await page.locator('#dropFile').setInputFiles({name:'photo.png',mimeType:'image/png',buffer:Buffer.from('photo')});
  await page.locator('#dropsList').getByText('Upload failed: upload unavailable').waitFor();
  assert.equal(await page.locator('#dropsList a[href^="https://paste"]').count(),0,'failure must not invent a result link');
  uploadFailure=false;
  await page.locator('#dropsList').getByRole('button',{name:'Retry upload'}).click();
  await page.locator('#dropsList a[href="https://paste.gilbert.haus/photo.png"]').waitFor();
  assert.equal(requests.filter(r=>r.path==='/api/send').length,keySends,'upload must not send the draft');
  await page.getByRole('button',{name:'Share draft',exact:true}).click();
  await page.locator('#dropsList a[href="https://paste.gilbert.haus/draft.txt"]').waitFor();
  assert.ok(requests.some(r=>r.path==='/api/drop' && r.body==='first line\n\nsecond line\nhttps://paste.gilbert.haus/photo.png'),'sharing sends the exact preserved draft');
  assert.equal(requests.filter(r=>r.path==='/api/send').length,keySends,'sharing must not send the draft');
  await page.locator('#spacesOpen').click();await page.locator('#spaceAgents').click();
  // Work from another section returns to the conversation; ‹ leads back to the Inbox it was opened from.
  assert.equal(await page.locator('#mOv').textContent(),'‹ inbox');
  assert.equal(await page.locator('#draft').inputValue(),'first line\n\nsecond line\nhttps://paste.gilbert.haus/photo.png');
  await page.locator('#talk').click();
  await page.locator('#talklbl').filter({hasText:'Stop dictation'}).waitFor();
  // Work again, from inside Work, is the sessions list.
  await page.locator('#spacesOpen').click();await page.locator('#spaceAgents').click();
  await page.getByRole('button',{name:'open cook:tests, working',exact:true}).click();
  await page.getByLabel('Message cook:tests').waitFor();
  await page.locator('#draft').fill('other target stays untouched');
  await page.locator('#spacesOpen').click();await page.locator('#spaceButler').click();
  assert.equal(await page.getByRole('button',{name:'Stop dictation',exact:true}).isVisible(),true);
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();
  await page.getByRole('button',{name:'Stop dictation',exact:true}).click();
  await page.locator('#recordingDock').waitFor({state:'hidden'});
  assert.ok(requests.some(r=>r.path==='/api/dictate' && new URLSearchParams(r.query).get('pane')==='desk/one'));
  await page.locator('#spacesOpen').click();await page.locator('#spaceAgents').click();
  await page.locator('#draft').filter({visible:true}).waitFor();
  assert.equal(await page.locator('#draft').inputValue(),'other target stays untouched');
  await page.locator('#mOv').click();
  const firstPane=panes[0];
  firstPane.prompt={...permission,id:'Q1'};
  panes[1].prompt={...permission,id:'Q2'};
  await page.evaluate(()=>loadOverview());
  await tapAcrossRefresh(page.locator('#ovlist .once').first(),()=>panes.shift(),()=>reconcileOv());
  assert.deepEqual(requests.filter(r=>r.path==='/api/answer'),[],'pruning a Work row must not transfer its approval');
  panes.unshift(firstPane);
  delete panes[0].prompt; delete panes[1].prompt;
  await page.evaluate(()=>loadOverview());
  await page.getByRole('button',{name:'open ayeaye:shell, waiting on you',exact:true}).click();
  assert.match(await page.locator('#draft').inputValue(),/spoken addition$/);
  holdSend=true;
  await page.locator('#sendEnter').click();
  await page.getByRole('button',{name:'Sending…',exact:true}).waitFor();
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();
  await page.getByRole('link',{name:'Choose ↗',exact:true}).click();
  await page.getByRole('button',{name:'open cook:tests, working',exact:true}).click();
  await page.getByLabel('Message cook:tests').waitFor();
  assert.ok(heldSend,'send is in flight at the HTTP boundary');
  holdSend=false;
  await heldSend.fulfill({contentType:'application/json',body:'{"ok":true}'});
  assert.equal(JSON.parse(requests.find(r=>r.path==='/api/send').body).pane,'desk/one','section navigation cannot retarget a captured send');
  assert.equal(await page.locator('#draft').inputValue(),'other target stays untouched');
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();
  await page.getByRole('button',{name:'Ramble',exact:true}).click();
  await page.getByRole('button',{name:'Start recording',exact:true}).click();
  await page.getByRole('button',{name:'Stop & save',exact:true}).click();
  await page.getByRole('button',{name:'Retry saving'}).waitFor();
  rambleFailure=false;
  await page.getByRole('button',{name:'Retry saving'}).click();
  await page.locator('#rambleStatus').filter({hasText:'Saved: ideas/ramble.md'}).waitFor();
  await page.locator('#rambleClose').click();
  assert.match(await page.locator('#dropsRambleStatus').textContent(),/Saved: ideas\/ramble.md/);
  if(shots)await page.screenshot({path:shots+'/drops.png'});
  await page.locator('#spacesOpen').click();await page.locator('#spaceButler').click();
  await page.locator('#spacesOpen').click();await page.locator('#spaceAgents').click();
  assert.equal(await page.locator('#draft').inputValue(),'other target stays untouched');
  await page.locator('#spacesOpen').click();await page.locator('#spaceInbox').click();
  offline=true;
  await page.getByRole('button',{name:'Refresh',exact:true}).click();
  await page.locator('#homeSummary').filter({hasText:'Overview unavailable'}).waitFor();
  assert.equal(await page.locator('#homeSessions .ib-card').count(),0,'offline must not retain actionable stale facts');
  if(shots)await page.screenshot({path:shots+'/overview-unavailable.png'});
  offline=false;
  const singleHost={host:'desk',panes:[],error:'failed'};
  await page.route('**/api/overview',route=>route.fulfill({json:singleHost}));
  await page.evaluate(()=>loadOverview());
  assert.match(await page.locator('#homeAvailability').textContent(),/desk: failed/);
  assert.equal(await desk.locator('.offline').textContent(),'Offline');
  assert.equal(await page.locator('#ovlist .host-error').textContent(),'failed');
  delete singleHost.error;
  await page.evaluate(()=>loadOverview());
  assert.match(await page.locator('#homeAvailability').textContent(),/^Updated /);
  assert.equal(await desk.locator('p').textContent(),'No agents running');
  assert.equal(await page.locator('#ovlist .empty .t').textContent(),'no agents running');
  await page.unroute('**/api/overview');
  await page.getByRole('button',{name:'Refresh',exact:true}).click();
  await page.locator('#homeSessions .ib-card').first().waitFor();
  partial=true;
  await page.getByRole('button',{name:'Refresh',exact:true}).click();
  await page.locator('#homeAvailability').filter({hasText:'Partial overview · laptop: connection refused'}).waitFor();
  assert.equal(await page.locator('#sessionCount').textContent(),'2 agents');
  assert.equal(await laptop.locator('.offline').textContent(),'Offline');
  partial=false;
  for(const viewport of [{width:320,height:568},{width:375,height:812},{width:812,height:375}]){
    await page.setViewportSize(viewport);
    for(const id of ['#spaceInbox','#spaceButler','#spaceAgents','#spaceDrops']){
      await page.locator('#spacesOpen').click();await page.locator(id).click();
      const nav=await page.locator('#spacesOpen').boundingBox();
      assert.ok(nav.y>=0 && nav.y+nav.height<=viewport.height+1,'the sections button fits inside the viewport');
      assert.equal(await page.locator('#spaces').isVisible(),false,'picking a section closes the menu');
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false,'no horizontal document overflow');
      if(id==='#spaceInbox') assert.ok(await page.locator('#inboxHome').evaluate(el=>el.scrollWidth<=el.clientWidth),'no horizontal Inbox overflow');
      if(id==='#spaceAgents'){
        await page.getByRole('button',{name:'Keys',exact:true}).click();
        await page.getByRole('button',{name:'Full',exact:true}).click();
        await page.locator('#keyLetters button').filter({hasText:/^q$/}).scrollIntoViewIfNeeded();
        if(shots)await page.screenshot({path:shots+`/keyboard-${viewport.width}.png`});
        await page.locator('#fullKeys [data-k="pagedown"]').click();
        await page.getByRole('button',{name:'Compact',exact:true}).click();
        await page.locator('#compactKeys [data-k="enter"]').click();
        await page.getByRole('button',{name:'hide terminal keys'}).click();
        if(viewport.height<500){
          // Opening the keys hides the draft and drops its focus, so the phone keyboard closes.
          await page.locator('#draft').focus();await page.locator('header').waitFor({state:'hidden'});
          await page.getByRole('button',{name:'Keys',exact:true}).click();
          assert.notEqual(await page.evaluate(()=>document.activeElement.id),'draft','opening the keys takes focus off the draft');
          assert.equal(await page.locator('#draft').isVisible(),false,'the draft is hidden while the keys are open');
          await page.getByRole('button',{name:'hide terminal keys'}).click();await page.locator('#draft').blur();
        }
      }
    }
    if(shots)await page.screenshot({path:shots+`/drops-${viewport.width}.png`});
  }
  await page.goto('http://ayeaye.test/?pane=desk%2Ftwo');
  await page.getByLabel('Message cook:tests').waitFor();
  assert.equal(await page.locator('#spaceAgents').getAttribute('aria-current'),'page','pane notification link enters Work');
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();
  await page.goBack();
  await page.getByLabel('Message cook:tests').waitFor();
  transcript=true;
  await page.goto('http://ayeaye.test/?pane=desk%2Ftwo');
  await page.locator('#tx').getByText('Transcript from this exact conversation.').waitFor();
  assert.ok(requests.some(r=>r.path==='/api/stream' && new URLSearchParams(r.query).get('pane')==='desk/two'));
  // Tool traffic folds through the shared txFold: one fold line, the result as its call.
  assert.deepEqual(await page.locator('#txrows details.fold').evaluateAll(f=>f.map(x=>[x.firstElementChild.textContent, x.querySelectorAll('.calls > details.call').length])), [['1 call',1]]);
  // A drop shows under the command that printed its URL, as a picture; a URL inside other output does not.
  const txTile=page.locator('#txrows .txdrops .dtile');
  await txTile.waitFor();
  assert.equal(await txTile.count(),1,'only a line that is a paste URL is a drop');
  // The tile asks for the small thumbnail; this fake answers no image, so it falls back to the full one.
  assert.ok(requests.some(r=>r.path==='/api/thumb' && new URLSearchParams(r.query).get('url')==='https://paste.gilbert.haus/shot.png'),'the tile asks for a thumbnail');
  await page.waitForFunction(()=>document.querySelector('#txrows .txdrops img')?.getAttribute('src')==='https://paste.gilbert.haus/shot.png');
  await txTile.click();
  await page.locator('#dropViewer[open]').waitFor();
  await page.locator('#dropViewer [data-act=close]').click();
  await page.locator('#mTerm').click();
  await page.locator('#out').getByText('Actual terminal output').waitFor();
  await page.evaluate(()=>{const o=document.querySelector('#out');o.textContent='line\n'.repeat(300);o.scrollTop=o.scrollHeight;});
  await page.locator('#kNav').click();
  await page.waitForFunction(()=>{const o=document.querySelector('#out');return o.scrollTop+o.clientHeight>=o.scrollHeight-2;});
  await page.locator('#kNav').click();
  await page.locator('#mOv').click();
  await page.getByRole('link',{name:'Open board ↗'}).click();
  assert.equal(await page.locator('meta[name="theme-color"]').getAttribute('content'),'#181616');
  assert.equal(await page.evaluate(()=>getComputedStyle(document.documentElement).getPropertyValue('--panel').trim()),'#282727');
  if(shots)await page.screenshot({path:shots+'/board.png'});
  await page.getByRole('link',{name:'Work',exact:true}).click();
  await page.locator('#ovlist').waitFor();
  assert.equal(await page.locator('#spaceAgents').getAttribute('aria-current'),'page');
  // Codex history remains anchored while a page is prepended and while a
  // returning phone receives the same tail plus a new message.
  await page.setViewportSize({width:375,height:812});
  transcript='codex';
  await page.clock.install();
  await page.goto(codexOrigin+'/?pane=desk%2Fone');
  const tx = page.locator('#tx'), older = page.locator('#older'), latest = page.locator('#latest');
  await tx.getByText('Reply 39',{exact:true}).waitFor();
  await tx.evaluate(t=>t.scrollTop=0);
  const anchor = tx.getByText('Reply 20',{exact:true});
  const top = (await anchor.boundingBox()).y;
  if(shots)await page.screenshot({path:shots+'/codex-history.png'});
  await older.click();
  await tx.getByText('Reply 0',{exact:true}).waitFor();
  assert.ok(Math.abs((await anchor.boundingBox()).y-top)<2,'loading history keeps the same line under the finger');
  assert.equal(await older.isVisible(),false);
  assert.ok(requests.some(r=>r.path==='/api/history' && new URLSearchParams(r.query).get('before')==='20:0'));
  total=41;
  await page.evaluate(()=>startStream());
  await tx.getByText('Reply 40',{exact:true}).waitFor();
  assert.equal(await tx.locator('.assistant').count(),41,'replayed rows only appear once');
  assert.ok(Math.abs((await anchor.boundingBox()).y-top)<2,'reconnect keeps the reader in history');
  total=87;
  await page.evaluate(()=>startStream());
  await tx.getByText('Reply 86',{exact:true}).waitFor();
  assert.deepEqual(await tx.locator('.assistant .md').allTextContents(),replies(0,total).map(r=>r.text),'a gap larger than a page is filled exactly once');
  assert.ok(Math.abs((await anchor.boundingBox()).y-top)<2,'a nonoverlapping replay keeps the reader in history');
  await latest.click();
  await page.waitForFunction(()=>document.querySelector('#latest').hidden);
  total=108;
  holdHistory=true;
  const gapRequest=page.waitForRequest(r=>new URL(r.url()).pathname==='/api/history');
  await page.evaluate(()=>startStream());
  await gapRequest;
  await tx.evaluate(t=>t.scrollTop=200);
  holdHistory=false;
  await heldHistory();
  await tx.getByText('Reply 107',{exact:true}).waitFor();
  assert.equal(await tx.evaluate(t=>t.scrollTop),200,'scrolling up while a gap loads stops following the tail');
  total=40;
  await page.reload();
  await tx.getByText('Reply 39',{exact:true}).waitFor();
  const streamCount=()=>requests.filter(r=>r.path==='/api/stream').length;
  const connected=streamCount();
  for(paneFailure of [{host:'desk',error:'timeout'},{host:'hub',hosts:[{host:'desk',error:'timeout'}]}]){
    await page.evaluate(()=>loadPanes());
    assert.equal(await tx.isVisible(),true,'a failed pane listing cannot close the transcript');
  }
  paneFailure=null;
  sessionFailure=true;
  await page.evaluate(()=>loadSession());
  sessionFailure=false;
  await page.evaluate(()=>loadSession());
  assert.equal(streamCount(),connected,'failed and unchanged lookups keep the working stream');
  await tx.evaluate(t=>t.scrollTop=0);
  holdHistory=true;
  const loading=page.waitForRequest(r=>new URL(r.url()).pathname==='/api/history');
  await older.click();
  await loading;
  assert.equal(await page.evaluate(()=>es.readyState===EventSource.OPEN),true);
  thread=newThread;
  await page.clock.fastForward(15000);
  await tx.getByText('New 39',{exact:true}).waitFor();
  assert.equal(streamCount(),connected+1,'the session poll switches the live stream once');
  holdHistory=false;
  await heldHistory();
  thread=oldThread;
  await tx.evaluate(t=>t.scrollTop=0);
  await older.click();
  await page.locator('#txnote').filter({hasText:'Could not load earlier messages'}).waitFor();
  thread=newThread;
  assert.deepEqual(await tx.locator('.assistant .md').allTextContents(),replies(20,40).map(r=>r.text),'same prefix and cursor cannot leak delayed or mismatched history across threads');
  await older.click();
  await tx.getByText('New 0',{exact:true}).waitFor();
  await page.locator('#mTerm').click();
  const out = page.locator('#out');
  await out.getByRole('button',{name:'Load earlier output'}).waitFor();
  await out.evaluate(t=>t.scrollTop=0);
  await out.getByRole('button',{name:'Load earlier output'}).click();
  await page.waitForFunction(()=>document.querySelector('#out').textContent.startsWith('oldest line'));
  await page.evaluate(()=>loadOut());
  assert.match(await out.textContent(),/^oldest line/,'a poll cannot replace older output');
  await latest.click();
  await page.waitForFunction(()=>!document.querySelector('#out').textContent.includes('oldest line'));
  transcript=true;
  await page.goto('http://ayeaye.test/?car=1');
  await page.locator('#carLeave').scrollIntoViewIfNeeded();
  await page.locator('#carLeave').click();
  assert.equal(await page.locator('#spacesOpen').isVisible(),true);
  await page.goto('http://ayeaye.test/?talk=1');
  await page.locator('#voiceStart[data-state=listening]').waitFor();
  assert.equal(new URL(page.url()).search,'','talk=1 is dropped so a reload does not re-listen');
  assert.equal(JSON.parse(fs.readFileSync(root+'/share/manifest.webmanifest','utf8')).shortcuts[0].url,'/?talk=1#butler');
  // A TuiOS agent's place: the conversation bar, and the sheet its name opens.
  const kin=n=>({id:'desk/w'+n,session:'s'+n,gone:false});
  const place=(n,parent,extra)=>({project:'cliban',milestone:'Ship it',ticket:null,parent:parent?kin(parent):null,root:parent?kin(1):null,depth:parent?1:0,ancestors:parent?[kin(parent)]:[],siblings:[],pr:null,task:null,...extra});
  panes.push(
    {id:'desk/w1',session:'s',name:'orchestrator',cmd:'claude-code',kind:'claude',state:'working',age:5,last:'wave 1',tree:place(1,0,{pr:{number:61,url:'https://git.example/o/r/pulls/61',state:'open'}})},
    {id:'desk/w2',agent_id:'abcd1234',session:'s',name:'verifier',cmd:'claude-code',kind:'claude',state:'blocked',age:5,last:'Allow Bash',prompt:{id:'pr1',kind:'permission',tool:'Bash',summary:'open the PR',question:'Proceed?',command:'gt pr create',options:[{key:'1',label:'Yes',effect:'once'},{key:'2',label:'Yes always',effect:'always',scope:'gt pr create'},{key:'3',label:'No',effect:'deny'}]},tree:place(2,1,{ticket:'CLI-1',siblings:['desk/'+U],pr:{number:62,url:'https://git.example/o/r/pulls/62',state:'open'},task:{id:'t',session:'s',stage:'verify',blocked:false}})},
    {id:'desk/'+U,session:'s',name:'implementer',cmd:'claude-code',kind:'claude',state:'working',age:5,last:'cargo test',tree:place(3,1,{siblings:['desk/w2']})});
  // The inbox: a ready ticket starts with one POST, a TuiOS card answers its prompt, the crumb opens the ancestor sheet.
  ready=[{key:'CLI-145',title:'PR badge in the TUI',project:'cliban',milestone:'Ship it',dir:'/w/cliban'}];
  await page.goto('http://ayeaye.test/');
  await page.getByRole('button',{name:'Start CLI-145',exact:true}).click();
  await page.waitForFunction(()=>/started CLI-145/.test(document.querySelector('#msg').textContent));
  assert.deepEqual(requests.filter(r=>r.path==='/api/start').map(r=>JSON.parse(r.body)),[{key:'CLI-145',dir:'/w/cliban'}]);
  const ib=page.locator('#homeSessions .ib-card').filter({hasText:'verifier'});
  assert.equal(await home.locator('.swipe').first().getAttribute('data-pane'),'desk/one');
  assert.equal(await home.locator('.swipe').nth(1).getAttribute('data-pane'),'desk/w2','blocked worker before active sessions');
  assert.match(await desk.locator('[data-pane="desk/w1"] .ib-crumb').textContent(),/2 workers/);
  assert.match(await ib.locator('.ib-crumb').textContent(),/CLI-1 · ↳ orchestrator/);
  if(shots){await page.evaluate(()=>document.querySelector('#inboxHome').scrollTop=0);await page.screenshot({path:shots+'/workers.png'});}
  const answers=requests.filter(r=>r.path==='/api/answer').length;
  await swipeLeft(ib.getByRole('button',{name:'Always allow gt pr create'}));
  await home.locator('.open [aria-label="Always allow gt pr create"]').waitFor();
  await ib.locator('.ib-open').tap();
  assert.equal(await ib.locator('.armed').count(),0);
  assert.equal(requests.filter(r=>r.path==='/api/answer').length,answers,'swiping a prompt does not answer it');
  await ib.getByRole('button',{name:'Allow once: Yes'}).click();
  await page.waitForFunction(()=>/sent 1/.test(document.querySelector('#msg').textContent));
  const ans=requests.filter(r=>r.path==='/api/answer').map(r=>JSON.parse(r.body)).at(-1);
  assert.deepEqual([ans.pane,ans.key,ans.prompt],['desk/w2','1','pr1'],'Yes answers the prompt by id');
  // No… is the q1 card's deny: a hold opens a note (key, then text), a tap denies.
  const no=await ib.getByRole('button',{name:/^Deny: No/}).boundingBox();
  await page.mouse.move(no.x+no.width/2,no.y+no.height/2);await page.mouse.down();await page.waitForTimeout(650);await page.mouse.up();
  const sentBefore=requests.filter(r=>r.path==='/api/answer').length;
  await ib.getByPlaceholder('Tell it what to do differently…').fill('use the gt cli');
  assert.equal(requests.filter(r=>r.path==='/api/answer').length,sentBefore,'the hold sends nothing');
  await ib.getByPlaceholder('Tell it what to do differently…').press('Enter');
  await page.waitForFunction(()=>/sent 3 \+ text/.test(document.querySelector('#msg').textContent));
  const noted=requests.filter(r=>r.path==='/api/answer').map(r=>JSON.parse(r.body)).at(-1);
  assert.deepEqual([noted.key,noted.prompt],['3','pr1'],'the note denies the prompt by id');
  assert.ok(requests.some(r=>r.path==='/api/send' && JSON.parse(r.body).text==='use the gt cli'),'the note is typed');
  await ib.getByRole('button',{name:/^Deny: No/}).click();
  await page.waitForFunction(n=>document.querySelector('#msg').textContent==='sent 3', null);
  assert.equal(requests.filter(r=>r.path==='/api/answer').length,sentBefore+2,'a tap denies');
  assert.match(await ib.locator('.ib-meta').textContent(),/verify/,'inbox card shows the task stage');
  await ib.locator('.ib-crumb').click();
  await page.locator('#ancestorSheet[open]').waitFor();
  assert.match(await page.locator('#ancestorSheet').textContent(),/orchestrator[\s\S]*wave 1[\s\S]*verifier[\s\S]*sibling: implementer/);
  assert.equal(await page.locator('#ancestorSheet').getByRole('button',{name:'transcript',exact:true}).count(),1,'from the Inbox the sheet is the way in');
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#ancestorSheet').isVisible(),false,'Escape closes the sheet');
  ready=[];
  await page.goto('http://ayeaye.test/?pane=desk%2Fw2');
  // One bar for a conversation, the same in terminal and transcript: ‹, who, PR, the two views.
  const bar=page.locator('#workHeading'), sheet=page.locator('#ancestorSheet');
  await bar.getByRole('link',{name:'pull request 62, open'}).waitFor();
  assert.equal(await page.locator('#mOv').textContent(),'‹ sessions','a link came from no list, so ‹ is the sessions');
  assert.match(await page.locator('#target').textContent(),/verifier/);
  const txBar=await bar.boundingBox();
  await page.locator('#mTerm').click();
  assert.equal((await bar.boundingBox()).height,txBar.height,'the bar keeps its size across views');
  assert.equal(await bar.getByRole('link',{name:'pull request 62, open'}).isVisible(),true,'the PR stays in the bar');
  assert.equal(await page.locator('#remoteArea .ap-tree, #remoteArea .ap-drops').count(),0,'no tree or drop strip sits inline above the views');
  assert.equal(await page.locator('#mTx').isVisible(),true,'terminal / transcript stay one tap away');
  assert.deepEqual(await page.evaluate(()=>['http://a.test/','HTTPS://a.test/','javascript:x'].map(webUrl)),['','HTTPS://a.test/',''],'only https becomes a link');
  assert.equal(await page.evaluate(()=>prHref('https://g.test/o/r/pulls/1')),'https://g.test/o/r/pulls/1','off Android a PR link stays https');
  // The name opens where it sits: the chain, the whole tree, the PR.
  await page.locator('#target').click();
  await sheet.locator('.ap-tree').waitFor();
  assert.match(await sheet.textContent(),/orchestrator[\s\S]*verifier[\s\S]*sibling: implementer/);
  assert.match(await sheet.locator('.ap-tree [aria-current]').textContent(),/verifier/,'the tree marks this agent');
  assert.ok(await sheet.getByRole('link',{name:'pull request 61, open'}).count()>=1,'ancestor PR chip');
  // Every PR of the conversation, newest first; the bar already has the views.
  await sheet.locator('.ib-pr').nth(1).waitFor();
  assert.deepEqual(await sheet.locator('.ib-pr .n').allTextContents(),['#62','#58']);
  assert.equal(await sheet.locator('.ib-pr').first().getAttribute('href'),'https://git.example/o/r/pulls/62');
  assert.ok(requests.some(r=>r.path==='/api/prs' && new URLSearchParams(r.query).get('pane')==='desk/w2'));
  assert.equal(await sheet.getByRole('button',{name:'terminal',exact:true}).count(),0,'opened from the bar, no view buttons');
  // A drawer: it opens part-way, a tap on the handle opens it full.
  const peek=(await sheet.boundingBox()).height;
  await sheet.getByRole('button',{name:'drag to show more'}).click();
  await page.waitForFunction(()=>document.querySelector('#ancestorSheet').classList.contains('full'));
  await page.waitForTimeout(350);
  assert.ok((await sheet.boundingBox()).height>peek,'the full drawer is taller');
  await page.keyboard.press('Escape');
  await page.locator('#mOv').click();
  assert.equal(await page.locator('#ovlist').getByRole('link',{name:'pull request 62, open'}).getAttribute('href'),'https://git.example/o/r/pulls/62','sessions list cards carry the PR badge');
  await page.getByRole('button',{name:'open s:orchestrator, working',exact:true}).click();
  await page.locator('#target').click();
  await sheet.getByRole('button',{name:'open implementer'}).click();
  await page.getByLabel('Message s:implementer').waitFor();
  assert.equal(await sheet.isVisible(),false,'opening an agent from the tree closes the sheet');
  assert.equal(await page.locator('#mOv').textContent(),'‹ sessions','hopping agents keeps where ‹ goes');
  // Drops: tiles in the owner's sheet, the project feed, the viewer, and a reply quote. Drops name another host, so only the window id can match.
  await page.locator('#target').click();
  await sheet.locator('.dtile').first().waitFor();
  assert.equal(await sheet.locator('.dtile').count(),2,'tuios-matched drops show in the owner sheet');
  assert.match(await sheet.locator('.ap-drops .dh').textContent(),/2 · newest first/);
  await page.keyboard.press('Escape');
  await page.goto('http://ayeaye.test/?pane=desk%2Fw2');
  await page.locator('#target[aria-haspopup]').click();
  await sheet.locator('.dtile').first().waitFor();
  assert.equal(await sheet.locator('.dtile').count(),1,'a claude-session drop matches the short agent id');
  await sheet.locator('.dtile').first().click();
  await page.locator('#dropViewer[open]').waitFor();
  await page.locator('#dropViewer [data-act=reply]').click();
  assert.equal(await page.locator('#draft').inputValue(),'> drop: clip 41/41 forge tests pass.\n','a text drop is quoted by its text');
  await page.locator('#draft').fill('');
  await page.goto('http://ayeaye.test/?pane=desk%2Fw1');
  await page.locator('#target[aria-haspopup]').click();
  await sheet.locator('.ap-tree').waitFor();
  await page.waitForTimeout(300);
  assert.equal(await sheet.locator('.ap-drops').count(),0,'another agent sheet shows none');
  await page.keyboard.press('Escape');
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();
  await page.locator('#dropsFeedList .df-row').first().waitFor();
  const chip=n=>page.locator('#dropsFilters button').filter({hasText:n});
  assert.equal(await page.locator('#dropsFilters button').allTextContents().then(a=>a.join('|')),'all 5|images 1|clips 1|text 3|no agent 1');
  const groups=await page.locator('.df-group').allTextContents();
  assert.deepEqual(groups,['cliban · Ship it','no agent','laptop · agent gone'],'groups by newest drop; host never matches');
  await chip('images').click();
  assert.equal(await page.locator('#dropsFeedList .df-row').count(),1);
  assert.equal(await chip('images').getAttribute('aria-pressed'),'true');
  await chip('all').click();
  await page.locator('#dropsFeedList .df-row .hit').first().click();
  await page.locator('#dropViewer[open]').waitFor();
  assert.match(await page.locator('#dropViewer .dv-pos').textContent(),/1 \/ 5/);
  await page.keyboard.press('ArrowRight');
  assert.match(await page.locator('#dropViewer .dv-pos').textContent(),/2 \/ 5/);
  await page.keyboard.press('ArrowLeft');
  await page.evaluate(()=>{const b=document.querySelector('#dropViewer [data-act=reply]');b.click();b.click();});
  assert.equal(await page.evaluate(()=>document.querySelector('#dropViewer').open),false);
  await page.getByLabel('Message s:implementer').waitFor();
  const quoted=await page.locator('#draft').inputValue();
  assert.equal(quoted,'> drop: tui-badge.png https://paste.example/tui-badge.png\n','one reply, one quote, even on a double tap');
  assert.equal(await page.evaluate(()=>document.activeElement.id),'draft','the draft is focused');
  await page.locator('#draft').blur();
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();
  await chip('no agent').click();
  await page.locator('#dropsFeedList .df-row .hit').first().click();
  assert.equal(await page.locator('#dropViewer [data-act=reply]').isDisabled(),true,'no owner, no reply');
  await page.keyboard.press('Escape');
  assert.deepEqual(errors,[]);
  console.log('PASS: Inbox-first shell browser journeys completed.');
}finally{streams.close();await browser.close();}
