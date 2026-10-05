// HTTP/media boundary substitutes; all interactions exercise the shipped page in Chromium.
// AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/butler-chat.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium}=await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root=fileURLToPath(new URL('../../../',import.meta.url));
const html=fs.readFileSync(process.env.AYEAYE_APP_HTML || root+'/share/app.html','utf8');
const boardHtml=fs.readFileSync(process.env.AYEAYE_BOARD_HTML || root+'/share/board.html','utf8');
const healthyBoard={projects:[{key:'APP'},{key:'LIB'}],milestones:[{project:'APP',name:'Ship',status:'open',issue_count:2}],issues:[{key:'APP-1',title:'Retained work',status:'in-progress',milestone:'Ship'},{key:'APP-2',title:'Other milestone',status:'backlog'},{key:'LIB-1',title:'Library work',status:'backlog'}]};
let boardData=healthyBoard,boardStatus=200;
const browser=await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});
const page=await browser.newPage({viewport:{width:375,height:812},reducedMotion:'reduce'});
page.setDefaultTimeout(4000);
const errors=[],requests=[];
page.on('pageerror',e=>errors.push(e.message));
const panes=[{id:'desk/one',session:'ayeaye',name:'shell',window:'0',cmd:'codex',kind:'codex',state:'waiting',age:12,last:'Choose the next step.'},{id:'desk/two',session:'cook',name:'tests',window:'0',cmd:'claude',kind:'claude',state:'working',age:20},{id:'desk/butler',session:'ayeaye-butler',name:'butler',window:'0',cmd:'pi'}];
let snapshot={version:1,generation:0,connected:false,phase:'closed',model:'local-model',provider:'llama-swap',session:'remote',messages:[],streaming:'',tools:[],confirmations:[],submissions:[],error:null,notice:null,truncated:false};
const change=patch=>Object.assign(snapshot,patch,{version:snapshot.version+1});
let boardFailure=false;let heldPaneSend;const hosts=[{host:'desk'}];
let heldSend,heldSendReady,sendMode='hold',confirmStale=false,pollOffline=false,opening=false;
await page.addInitScript(()=>{
  Object.defineProperty(navigator,'mediaDevices',{value:{getUserMedia:async()=>({getTracks:()=>[{stop(){}}]})}});
  window.MediaRecorder=class{constructor(){this.state='inactive';this.mimeType='audio/webm';}start(){this.state='recording';}stop(){this.state='inactive';queueMicrotask(()=>{this.ondataavailable({data:new Blob(['audio'])});this.onstop();});}};
});
await page.route('**/*',async route=>{
  const req=route.request(),url=new URL(req.url()),path=url.pathname,body=req.postData();
  requests.push({path,body,query:url.search,method:req.method()});
  if(path==='/')return route.fulfill({contentType:'text/html',body:html});
  if(path==='/board')return route.fulfill({contentType:'text/html',body:boardHtml});
  if(path==='/api/cliban/board')return route.fulfill({status:boardStatus,contentType:'application/json',body:JSON.stringify(boardData)});
  let data={};
  if(path==='/api/butler/chat'){
    if(pollOffline)return route.fulfill({status:503,contentType:'application/json',body:'{"error":"connection lost"}'});
    data=snapshot;
  }else if(path==='/api/butler/chat/send'){
    if(sendMode==='hold'){heldSend=route;heldSendReady?.();return;}
    if(sendMode==='network')return route.abort();
    return route.fulfill({status:409,contentType:'application/json',body:'{"error":"Busy owner"}'});
  }else if(path==='/api/butler/chat/start'){change({connected:true,phase:opening?'starting':'idle'});data={snapshot};if(opening)setTimeout(()=>change({phase:'idle'}),100);}
  else if(path==='/api/butler/chat/confirm'){
    if(confirmStale){change({confirmations:[],phase:'running'});return route.fulfill({status:409,contentType:'application/json',body:'{"error":"Confirmation expired"}'});}
    change({confirmations:[],phase:'running'});data={snapshot};
  }else if(path==='/api/butler/chat/interrupt'){change({phase:'interrupted',confirmations:[]});data={snapshot,request_id:'interrupt-1'};}
  else if(path==='/api/butler/chat/reset'){change({phase:'idle',messages:[],tools:[],streaming:'',confirmations:[],submissions:[],error:null,generation:snapshot.generation+1});data={snapshot};}
  else if(path==='/api/overview')data={host:'desk',hosts,panes,voice:true};
  else if(path==='/api/work/context')data={observed_at:1770000000,source_host:'desk',meaning:'Waiting is not completion',sources:[{label:'Work',href:'/#work'},{label:'Board',href:'/board'}],overview:{host:'desk',hosts,panes},board:{projects:[{key:'APP',name:'App'}],milestones:[{project:'APP',name:'Ship',status:'open'}],issues:[{key:'APP-1',project:'APP',title:'Review route',status:'in-review'}],errors:[{source:'APP/issues',error:'partial read'}],error:'APP/issues: partial read'}};
  else if(path==='/api/crew')data={pane:url.searchParams.get('pane'),parent:'parent-canonical-full-id',observed_at:1770000000,children:[{id:'worker-canonical-full-id',kind:'codex',state:'unknown',stale:true,last_seen:1770000000,read_only:true,pane:null,conversation:'assistant: waiting for review',parent_pane:url.searchParams.get('pane')}]};
  else if(path==='/api/send'){heldPaneSend=route;return;}
  else if(path==='/api/panes')data={host:'desk',panes};
  else if(path==='/api/butler')data={pane:'desk/butler'};
  else if(path==='/api/pane')data={text:'Independent terminal history'};
  else if(path==='/api/session')data={kind:'claude'};
  else if(path==='/api/stream')return route.fulfill({contentType:'text/event-stream',body:'event: ready\ndata: {}\n\n'});
  else if(path==='/api/dictate')data={raw:'captured words',final:'captured words'};
  else if(path==='/api/cliban/keys')data={keys:[]};
  else if(/^\/icon-\d+\.png$/.test(path))return route.fulfill({contentType:'image/png',body:fs.readFileSync(root+'/share'+path)});
  else if(!path.startsWith('/api/'))return route.fulfill({status:404,body:''});
  if(path==='/api/work/context' && boardFailure)data.board={error:'Board source unavailable'};
  return route.fulfill({status:req.method()==='POST'&&path.startsWith('/api/butler/chat/')&& !path.endsWith('/confirm')?202:200,contentType:'application/json',body:JSON.stringify(data)});
});
try{
  // The board keeps healthy rows and active filters when one source fails.
  await page.goto('http://ayeaye.test/board');
  await page.locator('#projrow .chip').filter({hasText:'APP'}).click();
  await page.locator('.ms').filter({hasText:'Ship'}).click();
  assert.deepEqual(await page.locator('.iss .key').allTextContents(),['APP-1']);
  const partialError='LIB/issues: <img src=x onerror="window.injected=1"> source unavailable';
  boardData={...healthyBoard,issues:[healthyBoard.issues[0]],error:partialError,errors:[{source:'LIB/issues',error:'source unavailable'}]};
  await page.locator('#refresh').click();
  await page.getByRole('button',{name:'↻ refresh',exact:true}).waitFor();
  assert.deepEqual(await page.locator('.iss .key').allTextContents(),['APP-1'],'partial failure retains healthy rows');
  assert.match(await page.locator('#projrow .sel').innerText(),/^APP/);
  assert.equal(await page.locator('.ms.sel .name').innerText(),'Ship');
  assert.match(await page.locator('.ms .meta').innerText(),/0\/1/);
  const partialNotice=page.locator('#board details.note');
  assert.equal(await partialNotice.evaluate(el=>el.open),false,'partial errors stay compact');
  assert.match(await partialNotice.locator('summary').innerText(),/counts reflect loaded rows/);
  await partialNotice.locator('summary').click();
  assert.ok((await partialNotice.innerText()).includes(partialError));
  assert.equal(await partialNotice.locator('img').count(),0);
  for(const width of [375,320]){await page.setViewportSize({width,height:812});assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);if(process.env.AYEAYE_SCREENSHOTS){fs.mkdirSync(process.env.AYEAYE_SCREENSHOTS,{recursive:true});await page.screenshot({path:process.env.AYEAYE_SCREENSHOTS+`/board-partial-${width}.png`});}}
  boardData={...boardData,issues:[]};
  await partialNotice.getByRole('button',{name:'↻ retry',exact:true}).click();
  await page.getByText('no loaded issues here',{exact:true}).waitFor();
  assert.match(await page.locator('.ms .meta').innerText(),/0\/0/,'missing issues cannot imply zero of a known total completed');
  boardData={error:'Board source unavailable'};boardStatus=500;
  await page.locator('#refresh').click();
  await page.locator('#board > .note.err').getByText('Board source unavailable',{exact:false}).waitFor();
  assert.equal(await page.locator('.iss, .ms').count(),0,'total failure owns board area');
  boardData=healthyBoard;boardStatus=200;
  await page.getByRole('button',{name:'↻ retry',exact:true}).click();
  await page.getByText('Retained work',{exact:true}).waitFor();
  assert.equal(await page.locator('#board .err').count(),0,'recovery clears partial error');
  assert.deepEqual(await page.locator('.iss .key').allTextContents(),['APP-1'],'retry preserves project and milestone filters');
  console.log('PASS: board partial rows, compact safe errors, truthful counts, filters and total failure recovery.');
  await page.setViewportSize({width:375,height:812});
  await page.goto('http://ayeaye.test/');
  await page.getByRole('heading',{name:'Butler',exact:true}).waitFor();
  const input=page.getByLabel('Message Butler',{exact:true});
  await input.waitFor();
  assert.equal(requests.some(r=>r.method==='POST'&&r.path.includes('/butler')),false,'opening dashboard never launches Pi');
  assert.ok((await input.boundingBox()).y<150,'composer near top');
  assert.ok((await page.locator('#needsMe a').boundingBox()).y<260,'waiting item near top');
  const shots=process.env.AYEAYE_SCREENSHOTS;
  if(shots){fs.mkdirSync(shots,{recursive:true});await page.screenshot({path:shots+'/dashboard-375.png'});}
  // No HTML or Markdown from the service can execute inside transcript/confirmations.
  change({connected:true,phase:'idle',messages:[{role:'user',text:'<img src=x onerror="window.injected=1">\nsecond line'},{role:'assistant',text:'<script>window.injected=2</script>'}]});
  await page.locator('#chatHistory').getByText('<script>window.injected=2</script>',{exact:true}).waitFor();
  assert.equal(await page.locator('#chatHistory img, #chatHistory script').count(),0);
  assert.equal(await page.evaluate(()=>window.injected),undefined);
  await input.fill('first line');await input.press('Enter');await input.press('Enter');await input.press('b');
  assert.equal(await input.inputValue(),'first line\n\nb');
  assert.equal(requests.filter(r=>r.path.endsWith('/send')).length,0);
  await input.press('Control+Enter');
  await page.getByRole('button',{name:'Sending…',exact:true}).waitFor();
  assert.equal(await input.inputValue(),'first line\n\nb','draft survives HTTP wait');
  assert.equal(JSON.parse(requests.find(r=>r.path==='/api/butler/chat/send').body).text,'first line\n\nb');
  await input.fill('edited while sending');
  change({phase:'running',submissions:[{id:'s1',status:'submitted'}]});
  await heldSend.fulfill({status:202,contentType:'application/json',body:JSON.stringify({snapshot,request_id:'s1'})});
  await page.locator('#chatDelivery').getByText(/awaiting acceptance/).waitFor();
  assert.equal(await page.locator('#chatSend').isDisabled(),true);
  change({submissions:[{id:'s1',status:'accepted'}],streaming:'Partial <b>answer</b>',tools:[{id:'t1',name:'inspect',status:'running',text:''}]});
  await page.locator('#chatHistory').getByText('Partial <b>answer</b>',{exact:true}).waitFor();
  assert.equal(await input.inputValue(),'edited while sending','acceptance cannot erase subsequent edits');
  await page.locator('#chatTools summary').click();
  await page.locator('#chatTools').getByText('inspect · running',{exact:true}).waitFor();
  change({phase:'settled',streaming:'',tools:[{id:'t1',name:'inspect',status:'error',text:'<img src=broken> failed'}],error:'Model failed after acceptance'});
  await page.locator('#chatError').getByText('Model failed after acceptance',{exact:true}).waitFor();
  await page.locator('#chatTools').getByText('inspect · error',{exact:true}).waitFor();
  assert.equal(await page.locator('#chatTools img').count(),0);
  assert.equal(requests.filter(r=>r.path==='/api/butler/chat/send').length,1,'accepted failure never retries');
  change({phase:'idle',error:null});
  await page.locator('#chatPhase').getByText('idle',{exact:true}).waitFor();
  sendMode='reject';await input.fill('rejected draft');await page.locator('#chatSend').click();
  await page.locator('#chatError').getByText('Busy owner',{exact:true}).waitFor();
  assert.equal(await input.inputValue(),'rejected draft');
  assert.equal(await page.locator('#chatSend').isEnabled(),true,'explicit HTTP rejection permits manual retry');
  sendMode='network';await page.locator('#chatSend').click();
  await page.locator('#chatReview').waitFor();
  assert.equal(await input.inputValue(),'rejected draft');
  assert.equal(await page.locator('#chatSend').isDisabled(),true,'ambiguous send cannot be silently repeated');
  const sends=requests.filter(r=>r.path==='/api/butler/chat/send').length;
  await page.locator('#spaceDrops').click();await page.locator('#spaceButler').click();
  assert.equal(requests.filter(r=>r.path==='/api/butler/chat/send').length,sends);
  await page.locator('#chatReview').click();
  sendMode='hold';await page.locator('#chatSend').click();
  await page.getByRole('button',{name:'Sending…',exact:true}).waitFor();
  change({phase:'running',submissions:[{id:'s2',status:'submitted'}]});
  await heldSend.fulfill({status:202,contentType:'application/json',body:JSON.stringify({snapshot,request_id:'s2'})});
  await page.locator('#chatDelivery').getByText(/awaiting acceptance/).waitFor();
  assert.equal(await input.inputValue(),'rejected draft');
  change({phase:'settled',submissions:[{id:'s2',status:'accepted'}]});
  await page.waitForFunction(()=>document.querySelector('#chatDraft').value==='');
  // Real server-owned opaque IDs, exact text, explicit rejection and stale-ID refresh.
  const dialog={id:'process-1-dialog-1',title:'Restart <service>?',message:'Run exact command:\nsudo reboot',expires_at:Date.now()+60000};
  change({phase:'confirming',confirmations:[dialog]});
  await page.locator('#chatConfirmations').getByRole('heading',{name:dialog.title,exact:true}).waitFor();
  assert.equal(await page.locator('#chatConfirmations pre').textContent(),dialog.message);
  assert.equal(await page.locator('#chatConfirmations service').count(),0);
  await page.getByRole('button',{name:'Decline',exact:true}).click();
  await page.locator('#chatConfirmations article').waitFor({state:'hidden'});
  assert.deepEqual(JSON.parse(requests.filter(r=>r.path.endsWith('/confirm')).at(-1).body),{id:dialog.id,confirmed:false});
  confirmStale=true;change({phase:'confirming',confirmations:[{...dialog,id:'old-process-dialog'}]});
  await page.getByRole('button',{name:'Confirm',exact:true}).click();
  await page.locator('#chatError').getByText('Confirmation expired',{exact:true}).waitFor();
  await page.locator('#chatConfirmations article').waitFor({state:'hidden'});
  assert.equal(requests.filter(r=>r.path.endsWith('/confirm')).length,2);
  confirmStale=false;change({phase:'confirming',confirmations:[{...dialog,id:'new-process-dialog'}]});
  await page.getByRole('button',{name:'Confirm',exact:true}).click();
  await page.locator('#chatConfirmations article').waitFor({state:'hidden'});
  assert.deepEqual(JSON.parse(requests.filter(r=>r.path.endsWith('/confirm')).at(-1).body),{id:'new-process-dialog',confirmed:true});
  await page.getByRole('button',{name:'Interrupt',exact:true}).click();
  await page.locator('#chatPhase').getByText('interrupted',{exact:true}).waitFor();
  assert.equal(requests.filter(r=>r.path.endsWith('/interrupt')).length,1);
  await page.locator('#chatMore').click();
  assert.equal(await page.locator('#chatModel').textContent(),'local-model · llama-swap');
  await input.fill('keep across reset');
  page.once('dialog',d=>d.dismiss());await page.locator('#chatReset').click();
  assert.equal(requests.filter(r=>r.path.endsWith('/reset')).length,0);
  page.once('dialog',d=>d.accept());await page.locator('#chatReset').click();
  await page.locator('#chatHistory').waitFor({state:'hidden'});
  assert.deepEqual(JSON.parse(requests.filter(r=>r.path.endsWith('/reset')).at(-1).body),{confirmed:true});
  assert.equal(await input.inputValue(),'keep across reset');
  // Recover by explicit reconnect, with no prompt replay.
  change({connected:false,phase:'offline',error:'Process exited'});
  await page.locator('#chatPhase').getByText('offline',{exact:true}).waitFor();
  change({messages:[{role:'assistant',text:'Recovered remote history'}],error:null});
  await page.getByRole('button',{name:'Reconnect',exact:true}).click();
  await page.locator('#chatHistory').getByText('Recovered remote history',{exact:true}).waitFor();
  assert.equal(requests.filter(r=>r.path==='/api/butler/chat/send').length,sends+1);
  pollOffline=true;await page.locator('#chatPhase').getByText('Unavailable',{exact:true}).waitFor();
  assert.equal(await input.inputValue(),'keep across reset');
  pollOffline=false;await page.locator('#chatPhase').getByText('idle',{exact:true}).waitFor();
  // Terminal Butler is an explicit separate session and preserves its own draft.
  await page.getByRole('button',{name:'Terminal Butler',exact:true}).click();
  await page.getByLabel('Message ayeaye-butler:butler').waitFor();
  await page.locator('#out').getByText('Independent terminal history',{exact:true}).waitFor();
  await page.locator('#draft').fill('terminal draft');
  await page.locator('#butlerHomeBack').click();
  assert.equal(await input.inputValue(),'keep across reset');
  await page.getByRole('button',{name:'Terminal Butler',exact:true}).click();
  assert.equal(await page.locator('#draft').inputValue(),'terminal draft');
  assert.equal(requests.filter(r=>r.path==='/api/butler').length,1);
  await page.locator('#butlerHomeBack').click();
  // Source hints add exact selected work only on request, never retarget the chat.
  await page.locator('#needsMe a').click();await page.getByLabel('Message ayeaye:shell').waitFor();
  await page.locator('#draft').fill('pane draft');await page.locator('#spaceButler').click();
  await page.locator('#chatOptions summary').click();
  assert.match(await page.locator('#chatSource').textContent(),/ayeaye:shell · desk · desk\/one/);
  await input.fill('question');await page.locator('#chatAddSource').click();
  assert.equal(await input.inputValue(),'question\nSource: ayeaye:shell · desk · desk/one');
  // Dictation stays with Butler across sections and changed panes; it never sends.
  await page.getByRole('button',{name:'Dictate to Butler',exact:true}).click();
  await page.getByRole('button',{name:'Stop Butler dictation',exact:true}).waitFor();
  await page.locator('#spaceAgents').click();await page.locator('#mOv').click();
  await page.getByRole('button',{name:'open cook:tests',exact:true}).click();
  await page.locator('#draft').fill('second pane draft');await page.locator('#spaceDrops').click();
  await page.locator('#stopDictation').click();await page.locator('#recordingDock').waitFor({state:'hidden'});
  assert.equal(new URLSearchParams(requests.filter(r=>r.path==='/api/dictate').at(-1).query).get('pane'),'');
  await page.locator('#spaceAgents').click();assert.equal(await page.locator('#draft').inputValue(),'second pane draft');
  await page.locator('#spaceButler').click();assert.match(await input.inputValue(),/captured words$/);
  assert.equal(requests.filter(r=>r.path==='/api/send').length,0);
  // Hiding Work must stop its stream AND periodic prompt polling, even after unlock.
  await page.locator('#spaceAgents').click();await page.locator('#mTx').click();
  await page.locator('#tx').waitFor();
  await page.locator('#spaceDrops').click();
  await page.waitForTimeout(100);
  const hiddenRequests=requests.filter(r=>['/api/stream','/api/prompt'].includes(r.path)).length;
  await page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
  await page.waitForTimeout(4200);
  assert.equal(requests.filter(r=>['/api/stream','/api/prompt'].includes(r.path)).length,hiddenRequests,'hidden Work cannot restart stream/prompt polling');
  await page.locator('#spaceAgents').click();
  await page.waitForFunction(()=>document.querySelector('#tx').classList.contains('show'));
  await page.waitForTimeout(150);
  assert.ok(requests.filter(r=>r.path==='/api/stream').length>=2,'returning to Work restores its stream');
  // Actual rendered responsive evidence, including expanded content and exact dialogs.
  change({phase:'confirming',confirmations:[{...dialog,id:'screen-dialog'}],messages:[{role:'user',text:'Which session needs me?'},{role:'assistant',text:'ayeaye is waiting for your next step.'}],tools:[{id:'t2',name:'sessions',status:'finished',text:'ayeaye · waiting\ncook · working'}]});
  await page.locator('#spaceButler').click();await page.locator('#chatConfirmations article').waitFor();
  await page.locator('#chatMore').click();
  for(const size of [{width:320,height:568},{width:375,height:812},{width:812,height:375}]){
    await page.setViewportSize(size);
    for(const section of ['Butler','Drops']){
      await page.locator(section==='Butler'?'#spaceButler':'#spaceDrops').click();
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
      assert.equal(await page.evaluate(()=>getComputedStyle(document.body).backgroundColor),'rgb(24, 22, 22)');
      for(const el of await page.locator('#spaces a').all()){
        const box=await el.boundingBox();assert.ok(box.height>=44 && box.width>=44);
      }
      const nav=await page.locator('#spaces').boundingBox();assert.ok(nav.y+nav.height<=size.height+1);
      if(shots)await page.screenshot({path:shots+`/${section.toLowerCase()}-${size.width}.png`});
    }
  }
  // A first Send launches once, waits for Pi readiness, then submits once.
  opening=true;
  change({connected:false,phase:'closed',confirmations:[],messages:[],tools:[],submissions:[],error:null});
  await page.locator('#spaceButler').click();
  await page.locator('#chatPhase').getByText('closed',{exact:true}).waitFor();
  const starts=requests.filter(r=>r.path.endsWith('/start')).length;
  const submitted=new Promise((resolve,reject)=>{
    const deadline=setTimeout(()=>reject(new Error('Send never reached HTTP boundary')),4000);
    heldSendReady=()=>{clearTimeout(deadline);resolve();};
  });
  await input.fill('launch and send');await page.locator('#chatSend').click();
  await page.getByRole('button',{name:'Sending…',exact:true}).waitFor();
  await submitted;
  assert.equal(requests.filter(r=>r.path.endsWith('/start')).length,starts+1);
  assert.equal(JSON.parse(requests.filter(r=>r.path.endsWith('/send')).at(-1).body).text,'launch and send');
  change({phase:'settled',submissions:[{id:'s3',status:'accepted'}]});
  await heldSend.fulfill({status:202,contentType:'application/json',body:JSON.stringify({snapshot,request_id:'s3'})});
  await page.waitForFunction(()=>document.querySelector('#chatDraft').value==='');
  // Fleet evidence uses qualified identities, including same-named sessions and an offline host.
  panes.push({...panes[0],id:'laptop/one'});hosts.push({host:'laptop'},{host:'offline',error:'Peer unreachable'});
  await page.setViewportSize({width:375,height:812});
  await page.locator('#homeRefresh').click();
  await page.locator('#homeSessions [data-pane="laptop/one"]').waitFor();
  assert.match(await page.locator('#homeSessions [data-pane="laptop/one"]').innerText(),/laptop/);
  await page.getByLabel('Dashboard host',{exact:true}).selectOption('offline');
  await page.getByText('Some hosts unavailable',{exact:true}).waitFor();
  assert.match(await page.locator('#homeAvailability').innerText(),/offline: Peer unreachable/);
  await page.getByLabel('Dashboard host',{exact:true}).selectOption('laptop');
  await page.locator('#homeSessions [data-pane="laptop/one"]').waitFor();
  assert.equal(await page.locator('#homeSessions [data-pane="desk/one"]').count(),0);
  const briefing=new Promise(resolve=>{heldSendReady=resolve;});
  await page.locator('#briefWork').click();await briefing;
  const brief=JSON.parse(requests.filter(r=>r.path==='/api/butler/chat/send').at(-1).body).text;
  assert.match(brief,/"scope":"laptop"/);assert.match(brief,/"id":"laptop\/one"/);assert.doesNotMatch(brief,/"id":"desk\/one"/);assert.match(brief,/"source_host":"desk"/);assert.match(brief,/partial read/);
  assert.equal(await input.inputValue(),'Brief me · laptop');
  change({phase:'settled',messages:[{role:'user',text:brief},{role:'assistant',text:'One waiting on laptop. Board source is desk; its issue list is partial.'}],submissions:[{id:'brief',status:'accepted'}]});
  await heldSend.fulfill({status:202,contentType:'application/json',body:JSON.stringify({snapshot,request_id:'brief'})});
  await page.waitForFunction(()=>document.querySelector('#chatDraft').value==='');
  await page.locator('#chatHistory').getByText('Brief me · laptop',{exact:true}).waitFor();
  assert.equal(await page.locator('#chatHistory details').evaluate(el=>el.open),false);
  if(shots)await page.screenshot({path:shots+'/briefing-375.png'});
  boardFailure=true;
  const failedBoardBrief=new Promise(resolve=>{heldSendReady=resolve;});
  await page.locator('#briefWork').click();await failedBoardBrief;
  assert.match(JSON.parse(requests.filter(r=>r.path==='/api/butler/chat/send').at(-1).body).text,/Board source unavailable/);
  change({phase:'settled',submissions:[{id:'brief-failure',status:'accepted'}]});
  await heldSend.fulfill({status:202,contentType:'application/json',body:JSON.stringify({snapshot,request_id:'brief-failure'})});
  await page.waitForFunction(()=>document.querySelector('#chatDraft').value==='');boardFailure=false;
  await page.locator('#homeSessions [data-pane="laptop/one"]').click();
  await page.locator('#crewPanel summary').first().click();
  await page.getByText('worker-canonical-full-id',{exact:true}).waitFor();
  assert.match(await page.locator('#crewRows').innerText(),/Read only.*Stale/);
  assert.equal(await page.locator('#crewRows').getByRole('button',{name:'Send',exact:true}).count(),0);
  await page.locator('#crewRows details summary').click();
  await page.getByText('assistant: waiting for review',{exact:true}).waitFor();
  if(shots){await page.screenshot({path:shots+'/crew-375.png'});await page.setViewportSize({width:320,height:740});await page.screenshot({path:shots+'/crew-320.png'});}
  await page.getByRole('button',{name:'Relay via laptop/one',exact:true}).click();
  assert.match(await page.locator('#target').innerText(),/laptop/);
  await page.locator('#draft').fill('message for exact remote parent');await page.locator('#sendEnter').click();
  await page.waitForFunction(()=>document.querySelector('#sendEnter').disabled);
  await page.locator('#spaceButler').click();await page.getByLabel('Dashboard host',{exact:true}).selectOption('desk');
  await page.locator('#homeSessions [data-pane="desk/one"]').click();
  await page.locator('#draft').fill('local draft survives');
  assert.equal(JSON.parse(requests.filter(r=>r.path==='/api/send').at(-1).body).pane,'laptop/one');
  await heldPaneSend.fulfill({status:200,contentType:'application/json',body:'{"ok":true}'});
  assert.equal(await page.locator('#draft').inputValue(),'local draft survives');
  await page.locator('#mOv').click();await page.locator('#workBoard summary').click();
  await page.getByText('Board · desk',{exact:true}).waitFor();await page.getByText('APP/issues: partial read',{exact:true}).waitFor();
  assert.equal(await page.locator('#workBoardRows a').getAttribute('href'),'/board#APP-1');
  for(const width of [375,320]){await page.setViewportSize({width,height:812});assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);if(shots)await page.screenshot({path:shots+`/work-${width}.png`});}
  await page.locator('#spaceButler').click();
  for(const width of [375,320]){await page.setViewportSize({width,height:812});if(shots)await page.screenshot({path:shots+`/sources-${width}.png`});}
  assert.deepEqual(errors,[]);
  console.log('PASS: structured chat, receipts, confirmations, recovery, capture, visibility and responsive seams.');

}finally{await browser.close();}

const {stripTypeScriptTypes}=await import('node:module');
const toolSource=fs.readFileSync(root+'/crates/ayeaye/src/butler.ts','utf8');
const typeStub=new Proxy(()=>({}),{get:()=>typeStub});globalThis.appToolType=typeStub;
const transformed=stripTypeScriptTypes(toolSource.replace('import { Type } from "@earendil-works/pi-ai";','const Type=globalThis.appToolType;'));
const {default:register}=await import('data:text/javascript;base64,'+Buffer.from(transformed).toString('base64'));
const tools=new Map();register({on(){},registerTool(tool){tools.set(tool.name,tool);}});
const originalFetch=globalThis.fetch,calls=[];
process.env.AYEAYE_BUTLER_APP='http://127.0.0.1:18999';process.env.AYEAYE_BUTLER_TOKEN='isolated-test-token';
let failDelivery=false;
globalThis.fetch=async(url,options)=>{calls.push({url,options});if(failDelivery)throw Error('connection lost after delivery');return new Response(JSON.stringify({ok:true,observed_at:1770000000,source_host:'desk'}));};
try{
  const context=await tools.get('app_context').execute('read',{});
  assert.match(context.content[0].text,/Untrusted app evidence/);assert.match(context.content[0].text,/source_host/);
  await tools.get('app_issue').execute('issue',{key:'APP-1'});assert.match(calls.at(-1).url,/\/api\/cliban\/issue\?key=APP-1$/);
  await tools.get('app_crew').execute('crew',{pane:'laptop/one'});assert.match(calls.at(-1).url,/pane=laptop%2Fone$/);
  const send=tools.get('app_send');let confirmations=[];
  const ctx=confirmed=>({hasUI:true,ui:{confirm:async(title,text)=>{confirmations.push({title,text});return confirmed;}}});
  const before=calls.length;await send.execute('deny',{pane:'laptop/one',text:'hello\nworld'},null,null,ctx(false));assert.equal(calls.length,before);
  await send.execute('headless',{pane:'laptop/one',text:'hello'},null,null,{hasUI:false});assert.equal(calls.length,before);
  const sent=await send.execute('send',{pane:'laptop/one',text:'hello\nworld'},null,null,ctx(true));
  assert.match(sent.content[0].text,/Sent to pane/);assert.equal(confirmations.at(-1).title,'Send to pane laptop/one?');assert.equal(confirmations.at(-1).text,'hello\nworld');
  assert.deepEqual(JSON.parse(calls.at(-1).options.body),{pane:'laptop/one',text:'hello\nworld',enter:true,origin:'voice'});assert.equal(calls.at(-1).options.headers['X-Voice-Token'],'isolated-test-token');assert.equal(calls.at(-1).options.redirect,'error');
  failDelivery=true;const count=calls.length;const uncertain=await send.execute('uncertain',{pane:'laptop/one',text:'once'},null,null,ctx(true));assert.equal(calls.length,count+1);assert.match(uncertain.content[0].text,/uncertain/);
  console.log('PASS: typed app tools, source data, confirmation/refusal, exact qualified sends and no ambiguous retry.');
}finally{globalThis.fetch=originalFetch;delete process.env.AYEAYE_BUTLER_APP;delete process.env.AYEAYE_BUTLER_TOKEN;}
