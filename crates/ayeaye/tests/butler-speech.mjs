// Shipped UI at HTTP/media boundaries; real Chromium Audio decodes a WAV.
// AYEAYE_PLAYWRIGHT=/path/to/playwright/index.mjs node crates/ayeaye/tests/butler-speech.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
const {chromium}=await import(process.env.AYEAYE_PLAYWRIGHT||'playwright');
const root=fileURLToPath(new URL('../../../',import.meta.url));
const browser=await chromium.launch({executablePath:process.env.AYEAYE_CHROMIUM||'/usr/bin/chromium',args:['--no-sandbox','--autoplay-policy=no-user-gesture-required']});
const page=await browser.newPage({viewport:{width:375,height:812}});page.setDefaultTimeout(6000);
const wav=Buffer.alloc(44+24000*2*3);wav.write('RIFF');wav.writeUInt32LE(wav.length-8,4);wav.write('WAVEfmt ',8);wav.writeUInt32LE(16,16);wav.writeUInt16LE(1,20);wav.writeUInt16LE(1,22);wav.writeUInt32LE(24000,24);wav.writeUInt32LE(48000,28);wav.writeUInt16LE(2,32);wav.writeUInt16LE(16,34);wav.write('data',36);wav.writeUInt32LE(wav.length-44,40);
let snapshot={version:1,generation:0,connected:true,phase:'idle',model:'local',provider:'llama-swap',messages:[],confirmations:[],submissions:[],error:null};
let mode='ok',held=[],calls=[],requests=[],offline=false;const errors=[];
const change=patch=>Object.assign(snapshot,patch,{version:snapshot.version+1});
const reply=text=>change({phase:'settled',messages:[{role:'assistant',text,stop_reason:'stop',error:false,truncated:false}]});
await page.addInitScript(()=>{
  window.media={microphones:0,created:[],revoked:[],audios:[],deny:false,holdMic:false};
  Object.defineProperty(navigator,'mediaDevices',{value:{getUserMedia(){
    media.microphones++;
    return media.holdMic?new Promise((resolve,reject)=>media.rejectMic=reject):Promise.reject(new Error('No microphone'));
  }}});
  const make=URL.createObjectURL.bind(URL),revoke=URL.revokeObjectURL.bind(URL),NativeAudio=window.Audio;
  URL.createObjectURL=b=>{const u=make(b);media.created.push(u);return u;};URL.revokeObjectURL=u=>{media.revoked.push(u);revoke(u);};
  window.Audio=function(){const a=new NativeAudio();media.audios.push(a);const play=a.play.bind(a);a.play=()=>media.deny?Promise.reject(new DOMException('Gesture required','NotAllowedError')):play();return a;};
});
await page.route('**/*',async route=>{
  const request=route.request(),path=new URL(request.url()).pathname;requests.push(path);
  if(path==='/')return route.fulfill({contentType:'text/html',body:fs.readFileSync(root+'/share/app.html','utf8')});
  if(path==='/common.js')return route.fulfill({contentType:'text/javascript',body:fs.readFileSync(root+'/share/common.js','utf8')});
  if(/^\/icon-\d+\.png$/.test(path))return route.fulfill({contentType:'image/png',body:fs.readFileSync(root+'/share'+path)});
  if(path==='/api/butler/speech'){
    calls.push(JSON.parse(request.postData()));
    if(mode==='hold'){held.push(route);return;}
    if(mode==='error')return route.fulfill({status:503,contentType:'application/json',body:'{"error":"Speech is not configured"}'});
    return route.fulfill({contentType:'audio/wav',body:process.env.AYEAYE_REAL_WAV?fs.readFileSync(process.env.AYEAYE_REAL_WAV):wav});
  }
  if(path==='/api/butler/chat')return route.fulfill({status:offline?503:200,contentType:'application/json',body:JSON.stringify(offline?{error:'Offline'}:snapshot)});
  if(path==='/api/butler/chat/send'){change({phase:'running',submissions:[{id:'sent',status:'accepted'}]});return route.fulfill({status:202,contentType:'application/json',body:JSON.stringify({snapshot,request_id:'sent'})});}
  let data={};
  if(path==='/api/overview'||path==='/api/panes')data={host:'desk',hosts:[{host:'desk'},{host:'workmac',error:'offline'},{host:'laptop'}],voice:true,
    panes:[{id:'desk/one',name:'private',state:'waiting'},{id:'laptop/one',name:'build',state:'blocked',last:'do not read the transcript'}]};
  if(path==='/api/voice')data={ready:true};
  return route.fulfill({contentType:'application/json',body:JSON.stringify(data)});
});
page.on('pageerror',e=>errors.push(e.message));
const state=label=>page.locator('#speechState').getByText(label,{exact:true}).waitFor();
try{
  await page.goto('http://ayeaye.test/');
  await page.getByLabel('Dashboard host').selectOption('laptop');
  await page.locator('#homeSessions [data-host="desk"]').waitFor({state:'hidden'});
  assert.equal(calls.length,0);
  const read=page.getByRole('button',{name:'Read aloud'});
  assert.equal(await read.isVisible(),true,'scoped report has an explicit speech action');
  await read.click();
  await page.waitForFunction(()=>media.audios.at(-1)?.currentTime>0 && media.audios.at(-1).src.startsWith('blob:'));
  const spoken=calls.map(call=>call.text).join(' ');
  assert.match(spoken,/laptop.*build.*blocked/i);
  assert.doesNotMatch(spoken,/desk|workmac|private|transcript/);
  assert.equal(requests.some(p=>p.startsWith('/api/butler/chat')),false);
  assert.equal(await page.evaluate(()=>media.microphones),0);
  await page.getByLabel('Dashboard host').selectOption('desk');
  await page.waitForFunction(()=>media.created.length===media.revoked.length);
  calls.length=0;
  await page.goto('http://ayeaye.test/#butler');await page.locator('#chatPhase').getByText('idle',{exact:true}).waitFor();
  await page.locator('#voiceStart').click();
  change({phase:'running',messages:[{role:'user',text:'partial'}]});
  await page.locator('#chatHistory').getByText('partial',{exact:true}).waitFor();assert.equal(calls.length,0);
  reply('```sh\nrm -rf example\n```');await page.locator('#chatPhase').getByText('settled',{exact:true}).waitFor();assert.equal(calls.length,0);
  for(const text of ['{"scope":"All hosts","panes":[{"id":"desk:1.0","status":"waiting"}]}','[{"role":"tool","text":"raw output"}]']){
    reply(text);await page.locator('#chatHistory').getByText(text,{exact:true}).waitFor();
    await page.waitForTimeout(100);assert.equal(calls.length,0,'final JSON remains text-only');
    assert.equal(await page.locator('#speechReplay').isDisabled(),true,'final JSON cannot be replayed');
    await page.locator('#voiceEnd').click();await page.locator('#voiceStart').click();
    assert.equal(await page.locator('#speechReplay').isDisabled(),true,'starting voice cannot enable JSON replay');
    await page.waitForTimeout(100);assert.equal(calls.length,0,'starting voice cannot narrate final JSON');
    assert.equal(await page.locator('#chatHistory').getByText(text,{exact:true}).isVisible(),true,'JSON transcript remains visible');
  }
  reply('Ready for review. [Work](/#work)\n```sh\nrm -rf example\n```');await state('Speaking');
  assert.deepEqual(calls[0],{text:'Ready for review.',speed:1.18});assert.deepEqual(calls[1],{text:'Work',speed:1.18});
  await page.waitForFunction(()=>media.audios.at(-1).currentTime>0); // Actual browser decoding, not a fake play acknowledgement.
  await page.locator('#speechPause').click();await state('Paused');
  change({});await page.waitForTimeout(1200);assert.equal(calls.length,2,'snapshot replay cannot duplicate speech');
  if(process.env.AYEAYE_SCREENSHOTS){fs.mkdirSync(process.env.AYEAYE_SCREENSHOTS,{recursive:true});await page.screenshot({path:process.env.AYEAYE_SCREENSHOTS+'/voice-375.png'});}
  await page.locator('#speechStop').click();await state('Stopped');
  assert.equal(await page.evaluate(()=>media.created.length===media.revoked.length),true);
  assert.equal(requests.some(p=>p.endsWith('/interrupt')),false,'audio stop never cancels the request');
  await page.evaluate(()=>media.deny=true);await page.locator('#speechReplay').click();await state('Tap Play');
  assert.match(await page.locator('#chatHistory').innerText(),/Ready for review/);
  await page.evaluate(()=>media.deny=false);await page.locator('#speechPause').click();await state('Speaking');
  await page.locator('#spacesOpen').click();await page.locator('#spaceDrops').click();assert.equal(await page.evaluate(()=>media.created.length===media.revoked.length),true);
  await page.locator('#spacesOpen').click();await page.locator('#spaceButler').click();await page.locator('#voiceStart').click();
  // Two sentences: first requested alone, rest only after the first response returned; Stop cancels the rest.
  await page.locator('#speechStop').click();mode='hold';held=[];const base=calls.length;
  reply('First part. Second part here.');await state('Generating…');while(!held.length)await page.waitForTimeout(20);
  await page.waitForTimeout(300);assert.equal(calls.length,base+1,'second part not sent before first response');
  assert.deepEqual(calls[base],{text:'First part.',speed:1.18});
  await held[0].fulfill({contentType:'audio/wav',body:wav});await state('Speaking');
  while(held.length<2)await page.waitForTimeout(20);assert.deepEqual(calls[base+1],{text:'Second part here.',speed:1.18});
  await held[1].fulfill({contentType:'audio/wav',body:wav});
  await page.locator('#speechStop').click();await state('Stopped');mode='ok';const n0=calls.length;
  reply('Stop one. Stop two.');while(calls.length<n0+2)await page.waitForTimeout(20);await state('Speaking');await page.locator('#speechStop').click();await state('Stopped');
  const afterStop=calls.length;await page.waitForTimeout(500);assert.equal(calls.length,afterStop,'no request after Stop');
  assert.equal(await page.evaluate(()=>media.created.length===media.revoked.length),true);
  mode='hold';held=[];reply('Cut one. Cut two.');await state('Generating…');while(!held.length)await page.waitForTimeout(20);
  await held[0].fulfill({contentType:'audio/wav',body:wav});await state('Speaking');while(held.length<2)await page.waitForTimeout(20);
  await page.locator('#speechStop').click();await state('Stopped');await held[1].fulfill({contentType:'audio/wav',body:wav}).catch(()=>{});await page.waitForTimeout(300);
  assert.equal(await page.evaluate(()=>media.audios.at(-1).paused),true,'Stop during part one leaves nothing playing');
  assert.equal(await page.evaluate(()=>media.created.length===media.revoked.length),true);mode='ok';
  mode='hold';held=[];reply('Old reply');await state('Generating…');await page.waitForFunction(()=>document.querySelector('#chatHistory').textContent.includes('Old reply'));
  while(!held.length)await page.waitForTimeout(20);
  reply('New reply');await page.waitForTimeout(1200);assert.equal(held.length,2);
  const before=await page.evaluate(()=>media.created.length);
  await held[1].fulfill({contentType:'audio/wav',body:wav});await state('Speaking');
  await held[0].fulfill({contentType:'audio/wav',body:wav}).catch(()=>{});await page.waitForTimeout(100);
  assert.equal(await page.evaluate(()=>media.created.length),before+1,'late old response cannot create URL/play');
  await page.locator('#chatDraft').fill('next turn');await page.locator('#chatSend').click();await state('Stopped');assert.equal(await page.evaluate(()=>media.audios.at(-1).paused),true);
  mode='error';reply('Text remains available');await state('Unavailable');assert.match(await page.locator('#speechError').innerText(),/Speech is not configured/);assert.match(await page.locator('#chatHistory').innerText(),/Text remains available/);
  mode='ok';await page.locator('#speechReplay').click();await state('Speaking');
  await page.evaluate(()=>media.holdMic=true);await page.locator('#chatMic').click();await state('Stopped');
  const micCalls=calls.length;reply('Arrived while microphone opens');await page.locator('#chatHistory').getByText('Arrived while microphone opens',{exact:true}).waitFor();assert.equal(calls.length,micCalls,'new reply cannot speak into microphone');
  await page.evaluate(()=>media.rejectMic(new Error('Microphone denied')));await page.waitForTimeout(1100);assert.equal(calls.length,micCalls,'suppressed reply requires manual replay');
  offline=true;await page.locator('#voiceControls').waitFor({state:'hidden'});offline=false;
  await page.locator('#chatPhase').getByText('settled',{exact:true}).waitFor();const count=calls.length;
  await page.locator('#voiceStart').click();await page.waitForTimeout(1100);assert.equal(calls.length,count,'reconnect does not auto replay old response');
  await page.locator('#speechReplay').click();await state('Speaking');change({generation:1});await page.locator('#voiceControls').waitFor({state:'hidden'});
  await page.locator('#voiceStart').click();
  for(const viewport of [{width:320,height:640},{width:812,height:375}]){await page.setViewportSize(viewport);assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);assert.equal(await page.locator('#voiceEnd').isVisible(),true);if(process.env.AYEAYE_SCREENSHOTS)await page.screenshot({path:process.env.AYEAYE_SCREENSHOTS+`/voice-${viewport.width}.png`});}
  await page.locator('#voiceEnd').click();assert.equal(await page.evaluate(()=>media.created.length===media.revoked.length),true);
  assert.equal(await page.evaluate(()=>media.audios.length),1,'every reply plays on the one element the first tap unlocked (iOS)');
  assert.deepEqual(errors,[]);
  console.log('PASS: real WAV playback, final prose selection, pace, pause/replay/stop/end, stale response cancellation, dedup, URL cleanup, gesture retry, retained transcript, navigation/reconnect/reset and compact viewports.');
}finally{await browser.close();}
