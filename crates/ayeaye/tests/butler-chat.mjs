// HTTP/media boundary substitutes; all interactions exercise the shipped page in Chromium.
// AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/butler-chat.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium}=await import(process.env.AYEAYE_PLAYWRIGHT || 'playwright');
const root=fileURLToPath(new URL('../../../',import.meta.url));
const html=fs.readFileSync(process.env.AYEAYE_APP_HTML || root+'/share/app.html','utf8');
const browser=await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM || '/usr/bin/chromium',headless:true,args:['--no-sandbox']});
const page=await browser.newPage({viewport:{width:375,height:812},reducedMotion:'reduce'});
page.setDefaultTimeout(4000);
const errors=[],requests=[];
page.on('pageerror',e=>errors.push(e.message));
const panes=[{id:'desk/one',session:'ayeaye',name:'shell',window:'0',cmd:'codex',kind:'codex',state:'waiting',age:12,last:'Choose the next step.'},{id:'desk/two',session:'cook',name:'tests',window:'0',cmd:'claude',kind:'claude',state:'working',age:20},{id:'desk/butler',session:'ayeaye-butler',name:'butler',window:'0',cmd:'pi'}];
let snapshot={version:1,generation:0,connected:false,phase:'closed',model:'local-model',provider:'llama-swap',session:'remote',messages:[],streaming:'',tools:[],confirmations:[],submissions:[],error:null,notice:null,truncated:false};
const change=patch=>Object.assign(snapshot,patch,{version:snapshot.version+1});
let heldSend,heldSendReady,sendMode='hold',confirmStale=false,pollOffline=false,opening=false;
await page.addInitScript(()=>{
  Object.defineProperty(navigator,'mediaDevices',{value:{getUserMedia:async()=>({getTracks:()=>[{stop(){}}]})}});
  window.MediaRecorder=class{constructor(){this.state='inactive';this.mimeType='audio/webm';}start(){this.state='recording';}stop(){this.state='inactive';queueMicrotask(()=>{this.ondataavailable({data:new Blob(['audio'])});this.onstop();});}};
});
await page.route('**/*',async route=>{
  const req=route.request(),url=new URL(req.url()),path=url.pathname,body=req.postData();
  requests.push({path,body,query:url.search,method:req.method()});
  if(path==='/')return route.fulfill({contentType:'text/html',body:html});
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
  else if(path==='/api/overview')data={host:'desk',hosts:[{host:'desk'}],panes,voice:true};
  else if(path==='/api/panes')data={host:'desk',panes};
  else if(path==='/api/butler')data={pane:'desk/butler'};
  else if(path==='/api/pane')data={text:'Independent terminal history'};
  else if(path==='/api/session')data={kind:'claude'};
  else if(path==='/api/stream')return route.fulfill({contentType:'text/event-stream',body:'event: ready\ndata: {}\n\n'});
  else if(path==='/api/dictate')data={raw:'captured words',final:'captured words'};
  else if(path==='/api/cliban/keys')data={keys:[]};
  else if(/^\/icon-\d+\.png$/.test(path))return route.fulfill({contentType:'image/png',body:fs.readFileSync(root+'/share'+path)});
  else if(!path.startsWith('/api/'))return route.fulfill({status:404,body:''});
  return route.fulfill({status:req.method()==='POST'&&path.startsWith('/api/butler/chat/')&& !path.endsWith('/confirm')?202:200,contentType:'application/json',body:JSON.stringify(data)});
});
try{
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
  assert.deepEqual(errors,[]);
  console.log('PASS: structured chat, receipts, confirmations, recovery, capture, visibility and responsive seams.');

}finally{await browser.close();}
