//! The embedded UI, held against the directory it was built from.
//!
//! This is the one test that has to read `share/` from disk: the claim is that
//! the bytes in the binary *are* the files, and nothing that only looks at the
//! binary can tell you that.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn share_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("share")
}

// Names relative to share/, with `/` between directories, as the embedded
// table keys them: share/desktop/work.js is "desktop/work.js".
fn files_on_disk() -> Vec<String> {
    fn walk(dir: &std::path::Path, prefix: &str, names: &mut Vec<String>) {
        for entry in fs::read_dir(dir).expect("share/ should be readable from the workspace") {
            let entry = entry.expect("a readable directory entry");
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.path().is_dir() {
                walk(&entry.path(), &format!("{name}/"), names);
            } else if entry.path().is_file() {
                names.push(name);
            }
        }
    }
    let mut names = Vec::new();
    walk(&share_dir(), "", &mut names);
    names.sort();
    names
}

// AYEAYE-42 — "the web UI and its icons are compiled into the binary, not read
// from disk beside it". Every file in share/ has to be in there, byte for
// byte, or an icon added to the directory ships as a 404 nobody notices.
#[test]
fn every_file_in_share_is_embedded_byte_for_byte() {
    let on_disk = files_on_disk();
    assert!(
        on_disk.len() >= 10,
        "share/ holds {} files, fewer than the two pages, the manifest and the \
         seven icons that are there today — either this test is looking in the \
         wrong place, or a file was removed and this floor is the deliberate act",
        on_disk.len()
    );

    for name in &on_disk {
        let embedded = ayeaye::assets::bytes(name)
            .unwrap_or_else(|| panic!("{name} is in share/ but not compiled into the binary"));
        let from_disk = fs::read(share_dir().join(name)).expect("the file should be readable");
        assert_eq!(
            embedded.len(),
            from_disk.len(),
            "{name} is embedded at a different length than the file on disk"
        );
        assert!(
            embedded == from_disk.as_slice(),
            "{name} is embedded with different bytes than the file on disk"
        );
    }
}

// AYEAYE-42 — and the other direction: an embedded name that no longer exists
// on disk is a stale `include_bytes!` that will fail to compile on the next
// clean checkout, or worse, keep serving a file somebody deleted.
#[test]
fn nothing_is_embedded_that_share_does_not_hold() {
    let on_disk = files_on_disk();
    for name in ayeaye::assets::files() {
        assert!(
            on_disk.iter().any(|found| found == name),
            "{name} is compiled into the binary but is not in share/"
        );
    }
}

// AYEAYE-42 — the route table names files; this is what says those names
// resolve. A path the daemon answers on whose file is not embedded is a 500 in
// production and nothing at all in the pure tests, which cannot see the bytes.
#[test]
fn every_file_the_route_table_names_is_embedded() {
    for (path, asset) in ayeaye_core::http::route::ASSET_ROUTES {
        assert!(
            ayeaye::assets::bytes(asset.file).is_some(),
            "{path} is served from {}, which is not compiled into the binary",
            asset.file
        );
    }
}

// AYEAYE-85 — the worker does exactly push and click, with no cache/fetch scope.
#[test]
fn the_service_worker_always_notifies_and_clicks_back_into_the_app() {
    let worker = String::from_utf8_lossy(
        ayeaye::assets::bytes("service-worker.js").expect("the worker is embedded"),
    );
    for required in [
        "addEventListener('push'",
        "showNotification",
        "addEventListener('notificationclick'",
        ".focus()",
        "clients.openWindow(url)",
    ] {
        assert!(worker.contains(required), "worker is missing {required:?}");
    }
    assert!(!worker.contains("addEventListener('fetch'"));
    assert!(!worker.contains("caches."));
}

// AYEAYE-85 — the shipped page owns the complete native opt-in state machine.
#[test]
fn the_app_exposes_one_native_notification_control_and_explicit_fallbacks() {
    let page =
        String::from_utf8_lossy(ayeaye::assets::bytes("app.html").expect("the app is embedded"));
    for required in [
        "id=\"notifications\"",
        "aria-live=\"polite\"",
        "serviceWorker.register('/service-worker.js')",
        "Notification.requestPermission()",
        "pushManager.subscribe",
        "'/api/push/public-key'",
        "'/api/push/subscribe'",
        "'/api/push/unsubscribe'",
        ".unsubscribe()",
        "notifications are not supported",
        "notification permission is denied",
        "Share → Add to Home Screen",
        "notifications need HTTPS",
    ] {
        assert!(page.contains(required), "app is missing {required:?}");
    }

    let daemon_unsubscribe = page
        .find("const response = await fetch('/api/push/unsubscribe'")
        .unwrap();
    let reject_unsubscribe = page[daemon_unsubscribe..]
        .find("if(!response.ok) throw new Error('the server refused to unsubscribe')")
        .map(|at| daemon_unsubscribe + at)
        .unwrap();
    let browser_unsubscribe = page[reject_unsubscribe..]
        .find("await current.unsubscribe()")
        .map(|at| reject_unsubscribe + at)
        .unwrap();
    assert!(daemon_unsubscribe < reject_unsubscribe && reject_unsubscribe < browser_unsubscribe);

    let register = page
        .find("const response = await fetch('/api/push/subscribe'")
        .unwrap();
    let reject_register = page[register..]
        .find("if(!response.ok) throw new Error('the server refused the subscription')")
        .map(|at| register + at)
        .unwrap();
    let rollback = page[reject_register..]
        .find("await subscription.unsubscribe()")
        .map(|at| reject_register + at)
        .unwrap();
    assert!(register < reject_register && reject_register < rollback);
    assert!(page.contains("notification permission was not granted"));
}

// AYEAYE-87 — the insecure fallback names the README heading that really ships.
#[test]
fn the_notification_https_link_matches_the_readme_heading() {
    let readme = fs::read_to_string(share_dir().parent().unwrap().join("README.md"))
        .expect("README.md should be readable");
    let heading = readme
        .lines()
        .filter_map(|line| line.strip_prefix("## "))
        .find(|heading| *heading == "HTTPS for notifications")
        .expect("the established HTTPS for notifications heading exists");
    let slug: String = heading
        .to_lowercase()
        .chars()
        .filter_map(|character| match character {
            'a'..='z' | '0'..='9' | '-' => Some(character),
            ' ' => Some('-'),
            _ => None,
        })
        .collect();
    let page =
        String::from_utf8_lossy(ayeaye::assets::bytes("app.html").expect("the app is embedded"));
    assert!(
        page.contains(&format!(
            "href=\"https://github.com/LioraLabs/ayeaye#{slug}\""
        )),
        "the notification fallback does not link to README.md's #{slug}"
    );
}

fn notification_case(mode: &str) {
    let page =
        String::from_utf8_lossy(ayeaye::assets::bytes("app.html").expect("the app is embedded"));
    let source = page
        .split_once(
            "// ---- notifications -------------------------------------------------------\n",
        )
        .and_then(|(_, rest)| {
            // The ticket-link helpers that followed moved to common.js (AYEAYE-210).
            rest.split_once("// A failure has to own the canvas")
        })
        .map(|(source, _)| source)
        .expect("the notification block is bounded");
    let harness = r#"
const mode = __MODE__;
let localUnsubscribes = 0;
const subscription = {endpoint:'https://push.example/device', unsubscribe:async()=>{localUnsubscribes++}};
const button = {dataset:{}, hidden:false, disabled:false};
const status = {};
const document = {querySelector:s=>s==='#notifications'?button:status};
const $ = s => document.querySelector(s);
const registration = {pushManager:{
  getSubscription:async()=>mode==='unregister-fails'?subscription:null,
  subscribe:async()=>subscription
}};
const navigator = {userAgent:'Firefox',platform:'Linux',maxTouchPoints:0,
  serviceWorker:{register:async()=>registration}};
const window = {PushManager:{},Notification:{}};
const location = {protocol:'https:'};
const matchMedia = () => ({matches:false});
const Notification = {permission:'default',requestPermission:async()=>'granted'};
const atob = value => Buffer.from(value, 'base64').toString('binary');
const fetch = async path => {
  if(path==='/api/push/public-key') return {json:async()=>({publicKey:'AA'})};
  if(path==='/api/push/subscribe') return {ok:mode!=='register-fails'};
  if(path==='/api/push/unsubscribe') return {ok:mode!=='unregister-fails'};
  throw new Error('unexpected fetch '+path);
};
eval(__SOURCE__);
(async()=>{
  await new Promise(resolve=>setImmediate(resolve));
  await button.onclick();
  const expected = mode==='register-fails' ? 1 : 0;
  if(localUnsubscribes!==expected) throw new Error(`${mode}: local unsubscribes ${localUnsubscribes}, expected ${expected}`);
})().catch(error=>{console.error(error);process.exitCode=1});
"#
    .replace("__MODE__", &serde_json::to_string(mode).unwrap())
    .replace("__SOURCE__", &serde_json::to_string(source).unwrap());
    let status = Command::new("node")
        .args(["-e", &harness])
        .status()
        .expect("Node runs the shipped notification state machine");
    assert!(status.success(), "notification case {mode} failed");
}

// AYEAYE-85 — failed daemon writes cannot split browser and daemon state.
#[test]
fn notification_failures_keep_browser_and_daemon_state_synchronized() {
    notification_case("register-fails");
    notification_case("unregister-fails");
}

// Exercise the shipped composer, including failures where losing a draft is costly.
#[test]
fn composer_keeps_exact_text_until_a_successful_send() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let source = page
        .split_once("async function doSend(withEnter){")
        .unwrap()
        .1
        .split_once("$('#talk').onclick")
        .unwrap()
        .0;
    let script = format!(
        r#"
const assert = require('node:assert/strict');
const elements = new Map();
const $ = id => {{ if(!elements.has(id)) elements.set(id, {{value:'',style:{{}},classList:{{add(){{}},remove(){{}}}},addEventListener(){{}}}}); return elements.get(id); }};
let sel='one', mode='term';
const drafts = new Map();
function draftFor(pane){{ if(!drafts.has(pane)) drafts.set(pane, {{text:'',revision:0,sending:false,error:''}}); return drafts.get(pane); }}
function rememberDraft(){{ const d=draftFor(sel); if(d.text!==$('#draft').value){{d.text=$('#draft').value;d.revision++;}} return d; }}
function renderComposer(){{ $('#draft').value=draftFor(sel).text; }}
function resizeDraft(){{}}
function msg(){{}}
function loadOut(){{}}
function setTimeout(){{}}
let response={{ok:false,json:async()=>({{error:'offline'}})}}, request;
const fetch=async(path,options)=>{{request=JSON.parse(options.body);return typeof response==='function'?response():response;}};
async function doSend(withEnter){{{source}
(async()=>{{
 const text='  first line\n\nsecond line  \n'; $('#draft').value=text;
 await doSend(true);
 assert.equal(request.text,text,'send must preserve paragraphs and edge whitespace');
 assert.equal($('#draft').value,text,'HTTP failure must retain the draft');
 response={{ok:true,json:async()=>({{}})}};
 await doSend(true); assert.equal($('#draft').value,'','success clears captured draft');
 $('#draft').value='original'; let finish;
 response=()=>new Promise(resolve=>finish=resolve);
 const pending=doSend(true); $('#draft').value='edited while sending'; rememberDraft();
 finish({{ok:true,json:async()=>({{}})}}); await pending;
 assert.equal($('#draft').value,'edited while sending','async completion must preserve newer edits');
 $('#draft').value='pane one'; const switching=doSend(true);
 sel='two'; $('#draft').value='pane two'; rememberDraft();
 finish({{ok:true,json:async()=>({{}})}}); await switching;
 assert.equal($('#draft').value,'pane two','completion must not clear another pane');
 response=()=>{{throw new Error('network down')}};
 await doSend(true); assert.equal($('#draft').value,'pane two','network failure keeps draft');
}})().catch(e=>{{console.error(e);process.exitCode=1;}});
"#
    );
    let result = Command::new("node").args(["-e", &script]).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn run_ui_behavior(source: &str, checks: &str) {
    const COMPLETED: &str = "UI behavior checks completed";
    let harness = r#"
const assert = require('node:assert/strict');
const elements = new Map();
function $(id){
 if(!elements.has(id)) elements.set(id, {value:'',textContent:'',style:{},dataset:{},scrollHeight:60,
  handlers:{},hidden:false,disabled:false,classList:{toggle(){},add(){},remove(){}},
  addEventListener(name,handler){this.handlers[name]=handler},replaceChildren(){},append(){},setAttribute(){},focus(){},showModal(){},close(){}});
 return elements.get(id);
}
const document={addEventListener(){},querySelectorAll(){return []},createElement(tag){return {textContent:'',append(){}}}};
const window={innerHeight:812,addEventListener(){}};
Object.assign(globalThis,{rec:null,busy:false});
let sel='one', mode='term', panes=[{id:'one',session:'agent'},{id:'two',session:'other'},{id:'butler',session:'ayeaye-butler'}];
function paneLabel(p){return p.session;}
function paneHost(){return "fixture";}
function renderKeyboard(){}
function renderRecordingDock(){}
let speechStops=0;function stopSpeech(){speechStops++;}
function renderDropsPage(){}
function msg(){}
function loadOut(){}
"#;
    let script = format!(
        "{harness}\n{source}\n(async()=>{{{checks}}})().then(()=>console.log({COMPLETED:?})).catch(e=>{{console.error(e);process.exitCode=1;}});"
    );
    let result = Command::new("node").args(["-e", &script]).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        String::from_utf8_lossy(&result.stdout)
            .lines()
            .any(|line| line == COMPLETED),
        "UI behavior checks did not complete before Node exited"
    );
}

#[test]
fn composer_shortcuts_and_dictation_follow_the_captured_pane() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let source = page
        .split_once("// Drafts stay with their target")
        .unwrap()
        .1
        .split_once("// There used to be")
        .unwrap()
        .0;
    // The first line completes the source comment used as the extraction boundary.
    run_ui_behavior(
        &format!("// Drafts stay with their target{source}"),
        r#"
let sends=0, prevented=0;
globalThis.doSend=()=>sends++;
renderComposer(); $('#draft').value='keep\nparagraphs'; $('#draft').handlers.input();
const key=$('#draft').handlers.keydown;
key({key:'Enter',preventDefault(){prevented++}});
assert.equal(sends,0); assert.equal(prevented,0,'plain Enter belongs to the textarea');
key({key:'Enter',ctrlKey:true,isComposing:true,preventDefault(){prevented++}});
assert.equal(sends,0,'IME confirmation must not send');
key({key:'Enter',ctrlKey:true,preventDefault(){prevented++}});
key({key:'Enter',metaKey:true,preventDefault(){prevented++}});
assert.equal(sends,2); assert.equal(prevented,2);
sel='two'; renderComposer(); $('#draft').value='other draft'; $('#draft').handlers.input();
appendToDraft('one','spoken addition');
assert.equal($('#draft').value,'other draft','dictation must not steal current composer');
sel='one'; renderComposer(); assert.equal($('#draft').value,'keep\nparagraphs\nspoken addition');
$('#draft').value+=' typing during transcription'; $('#draft').handlers.input();
appendToDraft('one','more speech');
assert.ok($('#draft').value.endsWith('typing during transcription\nmore speech'));
"#,
    );
}

#[test]
fn ramble_retry_keeps_the_recorded_audio_until_save_confirmation() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let source = page
        .split_once("// Ramble keeps the captured blob")
        .unwrap()
        .1
        .split_once("// Poll the overview only while")
        .unwrap()
        .0;
    run_ui_behavior(
        &format!("// Ramble keeps the captured blob{source}"),
        r#"
globalThis.rec=null; globalThis.busy=false; let stopped=0,attempts=[],fail=true;
const track={stop(){stopped++}};
Object.defineProperty(globalThis,'navigator',{value:{mediaDevices:{getUserMedia:async()=>({getTracks:()=>[track]})}},configurable:true});
globalThis.MediaRecorder=class{
 constructor(){this.mimeType='audio/webm';this.state='inactive'}
 start(){this.state='recording'}
 async stop(){this.state='inactive';this.ondataavailable({data:new Blob(['actual audio'])});await this.onstop()}
};
globalThis.fetch=async(path,options)=>{attempts.push(options.body);return {ok:!fail,json:async()=>fail?{error:'disk full'}:{saved:'ramble.md'}}};
await startRamble(); assert.ok(rambling); assert.equal($('#rambleClose').disabled,true);
let cancelled=false; $('#rambleDialog').handlers.cancel({preventDefault(){cancelled=true}}); assert.ok(cancelled);
await rambling.stop(); assert.equal(stopped,1); assert.ok(rambleBlob,'failed save keeps audio');
assert.equal($('#rambleRetry').hidden,false);
assert.ok($('#rambleStatus').textContent.includes('disk full'));
fail=false; await saveRamble();
assert.equal(attempts.length,2); assert.equal(attempts[0],attempts[1],'retry sends the original blob');
assert.equal(rambleBlob,null); assert.equal($('#rambleRetry').hidden,true);
assert.ok($('#rambleStatus').textContent.includes('ramble.md'));
"#,
    );
}

#[test]
fn microphone_start_is_exclusive_and_releases_stream_on_recorder_failure() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let source = page
        .split_once("async function startRec(destination=sel){")
        .unwrap()
        .1
        .split_once("async function sendClip(")
        .unwrap()
        .0;
    run_ui_behavior(
        &format!("async function startRec(destination=sel){{{source}"),
        r#"
Object.assign(globalThis,{busy:false,rec:null,rambling:null,rambleOpening:false,voiceOK:true});
globalThis.updateFooter=()=>{};
let permission,requests=0,stopped=0;
Object.defineProperty(globalThis,'navigator',{value:{mediaDevices:{getUserMedia:()=>{requests++;return new Promise(resolve=>permission=resolve)}}},configurable:true});
globalThis.MediaRecorder=class{constructor(){throw new Error('unsupported recording')}};
const first=startRec(); assert.equal(speechStops,1,'microphone invalidates speech before permission'); assert.equal(busy,true,'permission wait reserves the microphone');
await startRec(); assert.equal(requests,1,'double tap cannot open a second recorder');
permission({getTracks:()=>[{stop(){stopped++}}]});await first;
assert.equal(stopped,1);assert.equal(busy,false);assert.equal(rec,null);
rambleOpening=true;await startRec();assert.equal(requests,1,'pending ramble blocks dictation');
"#,
    );
}

#[test]
fn drop_uploads_keep_the_captured_draft_and_allow_retry() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let source = page
        .split_once("// Drafts stay with their target")
        .unwrap()
        .1
        .split_once("// There used to be")
        .unwrap()
        .0;
    // dropFilename lives in common.js (AYEAYE-222); the page uses that global.
    let common = fs::read_to_string(share_dir().join("common.js")).unwrap();
    let drop_filename = common
        .split_once("// ---- drops")
        .unwrap()
        .1
        .split_once("// ---- overview")
        .unwrap()
        .0;
    run_ui_behavior(
        &format!("// Drafts stay with their target{source}\n// ---- drops{drop_filename}"),
        r#"
renderComposer(); $('#draft').value='original'; rememberDraft();
let finish, calls=0, sent;
globalThis.fetch=async(path,options)=>{calls++;sent={path,body:await options.body.text()};return new Promise(resolve=>finish=resolve)};
assert.equal(dropFilename('résumé (final).pdf'),'resume _final_.pdf');
assert.ok(dropFilename('long'.repeat(80)+'.png').endsWith('.png'));
assert.equal(dropFilename('long'.repeat(80)+'.png').length,200);
const file={kind:'attach',name:'photo.png',bytes:new Blob(['photo'])};
const pending=uploadDrop('one',file); await new Promise(resolve=>setImmediate(resolve));
await uploadDrop('one',file); assert.equal(calls,1,'double tap cannot duplicate upload');
$('#draft').value='edited during upload'; rememberDraft();
sel='two'; renderComposer(); $('#draft').value='other pane'; rememberDraft();
finish({ok:true,json:async()=>({url:'https://paste.gilbert.haus/photo.png'})}); await pending;
assert.equal($('#draft').value,'other pane');
sel='one'; renderComposer(); assert.equal($('#draft').value,'edited during upload\nhttps://paste.gilbert.haus/photo.png');
$('#draft').value='share this\n\nparagraph'; rememberDraft();
const sharing=uploadDrop('one',{kind:'share',name:'ayeaye-draft.txt',bytes:new Blob([rememberDraft().text])}); await new Promise(resolve=>setImmediate(resolve));
assert.equal(sent.body,'share this\n\nparagraph');
$('#draft').value+=' and continue'; rememberDraft();
finish({ok:true,json:async()=>({url:'https://paste.gilbert.haus/draft.txt'})}); await new Promise(resolve=>setImmediate(resolve));
assert.equal($('#draft').value,'share this\n\nparagraph and continue');
globalThis.fetch=async()=>({ok:false,json:async()=>({error:'offline'})});
const retry={kind:'attach',name:'retry.txt',bytes:new Blob(['retry'])}; await uploadDrop('one',retry);
assert.equal(drops.get('one').error,'offline'); assert.equal(await retry.bytes.text(),'retry');
globalThis.fetch=async()=>({ok:true,json:async()=>({url:'https://paste.gilbert.haus/retry.txt'})}); await uploadDrop('one',retry);
assert.ok($('#draft').value.endsWith('\nhttps://paste.gilbert.haus/retry.txt')); assert.equal(retry.bytes,null);
"#,
    );
}

#[test]
fn dictation_controls_survive_view_target_and_voice_changes() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let composer = page
        .split_once("function updateFooter(){")
        .unwrap()
        .1
        .split_once("// There used to be")
        .unwrap()
        .0;
    let recording = page
        .split_once("async function startRec(destination=sel){")
        .unwrap()
        .1
        .split_once("async function sendClip(")
        .unwrap()
        .0;
    run_ui_behavior(
        &format!(
            "function updateFooter(){{{composer}\nasync function startRec(destination=sel){{{recording}"
        ),
        r#"
Object.assign(globalThis,{rambling:null,rambleOpening:false,voiceOK:true});
let permission, stopped=0, captured;
Object.defineProperty(globalThis,'navigator',{value:{mediaDevices:{getUserMedia:()=>new Promise(resolve=>permission=resolve)}},configurable:true});
globalThis.MediaRecorder=class{
 constructor(){this.mimeType='audio/webm';this.state='inactive'}
 start(){this.state='recording'}
 stop(){this.state='inactive';this.ondataavailable({data:new Blob(['speech'])});return this.onstop()}
};
globalThis.sendClip=async(blob,pane)=>{captured=pane};
updateFooter();
const opening=startRec();
mode='ov'; sel=null; panes=[]; voiceOK=false; updateFooter();
assert.equal($('footer').hidden,false,'opening mic remains visible after Sessions/target deletion');
assert.equal($('#draft').disabled,true,'no target must disable draft editing');
permission({getTracks:()=>[{stop(){stopped++}}]});await opening;
assert.equal($('footer').hidden,false,'recording controls remain visible without a pane');
assert.equal($('#talk').disabled,false,'voice-off and deleted pane cannot disable Stop');
assert.equal($('#talklbl').textContent,'Stop dictation');
sel='two'; updateFooter();
assert.equal($('#draft').disabled,false,'choosing a target restores draft editing');
assert.equal($('#talk').disabled,false,'changing targets must leave Stop enabled');
stopRec(); await new Promise(resolve=>setImmediate(resolve));
assert.equal(stopped,1); assert.equal(captured,'one','capture keeps its original target');
assert.equal($('footer').hidden,true,'idle Sessions hides the composer again');
assert.equal($('#talk').disabled,true,'idle voice-off still disables new recordings');
"#,
    );
}

#[test]
fn a_text_answer_opens_and_focuses_the_target_conversation() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let answer = page
        .split_once("async function answer(pane, opt){")
        .unwrap()
        .1
        .split_once("// ---- new agent")
        .unwrap()
        .0;
    let modes = page
        .split_once("function setMode(m){")
        .unwrap()
        .1
        .split_once("// The poll refetches")
        .unwrap()
        .0;
    run_ui_behavior(
        &format!("async function answer(pane, opt){{{answer}\nfunction setMode(m){{{modes}"),
        r#"
let lastPick, session=null, focused=false;
function syncTarget(){} function loadSession(){return new Promise(()=>{})}
function renderComposer(){$('footer').hidden=mode==='ov'}
function startStream(){} function stopStream(){} function pollPrompt(){}
function renderTxAsk(){} function loadOverview(){} function loadCrew(){} function enterFrom(){} function autoFit(){} function releaseFit(){}
$('#draft').focus=()=>{assert.equal($('footer').hidden,false);focused=true};
globalThis.press=async()=>true;
// Use globals because the shipped functions live outside this async check.
Object.assign(globalThis,{session,syncTarget,loadSession,renderComposer,startStream,stopStream,pollPrompt,renderTxAsk,loadOverview,loadCrew,enterFrom,autoFit,releaseFit});
mode='ov'; sel='one'; $('footer').hidden=true;
await answer({id:'two'},{key:'3',label:'Tell it what to do differently'});
assert.equal(sel,'two');assert.equal(mode,'term');assert.equal(focused,true,'focus must not wait on session fetch');
"#,
    );
}

#[test]
fn direct_keyboard_serializes_captured_targets_and_cancels_uncertain_input() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let source = page
        .split_once("// Direct keys never read or write")
        .unwrap()
        .1
        .split_once("$('#send').onclick")
        .unwrap()
        .0;
    run_ui_behavior(
        &format!("// Direct keys never read or write{source}"),
        r#"
$('#keyLetters').dataset={};
const classes = new Set();
$('#navpad').classList.contains=name=>classes.has(name);
$('#navpad').classList.toggle=(name,on)=>on?classes.add(name):classes.delete(name);
const statusClasses = new Set();
$('#keyState').classList.contains=name=>statusClasses.has(name);
$('#keyState').classList.toggle=(name,on)=>on?statusClasses.add(name):statusClasses.delete(name);
$('#draft').blur=()=>{};
document.createElement=()=>({dataset:{},children:[],append(child){this.children.push(child)},setAttribute(){}});
$('#keyLetters').children=[];
$('#keyLetters').append=function(child){this.children.push(child)};
$('#keyLetters').replaceChildren=function(){this.children=[]};
const buttons=()=>$('#keyLetters').children.flatMap(row=>row.children);
document.querySelectorAll=selector=>selector==='#keyLetters button'||selector==='#navpad [data-k]'?buttons():[];
const sent=[]; let resolve;
// Printable characters are typed through /api/send; named keys and chords go to /api/answer.
globalThis.fetch=(url,options)=>{const body=JSON.parse(options.body);assert.equal(url,'text' in body?'/api/send':'/api/answer');sent.push(body);return new Promise(r=>resolve=r)};
const settle=()=>new Promise(r=>setImmediate(r));
const ok=()=>({ok:true,json:async()=>({ok:true})});
$('#draft').value='keep my draft\nwith paragraphs';
renderKeyboard(); $('#keysFull').onclick(); $('#keyShift').onclick();
assert.equal(keyShift,true); buttons().find(b=>b.dataset.k==='A').onclick();
assert.equal(keyShift,false); assert.deepEqual(sent,[{pane:'one',text:'A',enter:false}]);
const focusedButton=buttons()[0];renderKeyboard();assert.equal(buttons()[0],focusedButton,'polls preserve key focus');
$('#keyCtrl').onclick(); $('#keyAlt').onclick(); tapKey('c');
sendKey('0'); sel='two'; renderKeyboard(); sendKey('-');
assert.equal(sent.length,1,'only one request in flight');
for(let i=0;i<4;i++){resolve(ok());await settle();}
assert.deepEqual(sent,[{pane:'one',text:'A',enter:false},{pane:'one',key:'ctrl-alt-c'},{pane:'one',text:'0',enter:false},{pane:'two',text:'-',enter:false}]);
assert.equal($('#draft').value,'keep my draft\nwith paragraphs');
$('#keyCtrl').onclick(); sel='one';renderKeyboard();assert.equal(keyCtrl,false);
$('#keyAlt').onclick(); $('#keysCompact').onclick();assert.equal(keyAlt,false);
$('#keyShift').onclick(); mode='tx';renderKeyboard();assert.equal(keyShift,false);
const failed=sendKey('a');sendKey('b');sendKey('enter');
resolve({ok:false,json:async()=>({error:'offline'})});await failed;
assert.equal(sent.length,5);assert.equal(keyQueue.length,0);
assert.match($('#keyState').textContent,/Pending keys cancelled/);
assert.equal($('#draft').value,'keep my draft\nwith paragraphs');
// No silent replay when a later deliberate tap restarts the queue.
const resumed=sendKey('x');resolve(ok());await resumed;
assert.equal(sent.length,6);assert.equal(sent.at(-1).text,'x');
const uncertain=sendKey('z');sendKey('enter');resolve({ok:true,json:async()=>({})});await uncertain;
assert.equal(keyQueue.length,0);assert.match($('#keyState').textContent,/did not confirm/);
// Every US printable character is reachable through the actual button labels.
keyMode='full';renderKeyboard();const chars=new Set([' ']);
for(const symbols of [false,true])for(const shift of [false,true]){
 keySymbols=symbols;keyShift=shift;renderKeyboard();buttons().forEach(b=>chars.add(b.dataset.k));
}
assert.equal(chars.size,95);for(let code=32;code<=126;code++)assert.ok(chars.has(String.fromCharCode(code)));
keyCtrl=true;renderKeyboard();assert.ok(buttons().every(b=>b.disabled),'Ctrl symbols are explicitly unavailable');
// A draft still focused under the keys would reopen the phone keyboard on every tap.
let blurred=false;$('#draft').blur=()=>{blurred=true};document.activeElement=$('#draft');
keyMode='compact';classes.add('show');renderKeyboard();assert.ok(blurred,'keys take focus off the hidden draft');

"#,
    );
}

#[test]
fn the_microphone_stops_speech_without_cancelling_a_pending_answer() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    assert!(page.contains("[['Cancel',false],['Confirm',true]]"));
    assert!(!page.contains("bargeIn"));
    let rec = page.split_once("async function startRec(").unwrap().1;
    let rec = rec.split_once("\n}\n").unwrap().0;
    let stop = page.split_once("$('#speechStop').onclick").unwrap().1;
    let stop = stop.split_once('\n').unwrap().0;
    assert!(rec.contains("stopSpeech()") && stop.contains("stopSpeech()"));
    assert!(!rec.contains("interrupt") && !stop.contains("interrupt"));
}

// State is drawn by shape before colour: one shape per meaning, each labelled.
#[test]
fn every_state_draws_a_labelled_shape() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let common = fs::read_to_string(share_dir().join("common.js")).unwrap();
    let esc = common
        .lines()
        .find(|line| line.starts_with("const esc = "))
        .unwrap();
    let source = page
        .split_once("const STATE_LABEL = ")
        .unwrap()
        .1
        .split_once("// Registry host identity")
        .unwrap()
        .0;
    run_ui_behavior(
        &format!("{esc}\nconst STATE_LABEL = {source}"),
        r#"
const shape = s => stateGlyph(s).replace(/^<svg[^>]*>|<\/svg>$/g,'');
for(const s of ['working','waiting','done','blocked','gone']){
  const svg = stateGlyph(s);
  assert.match(svg, new RegExp(`role="img" aria-label="${STATE_LABEL[s]}"`), s);
  assert.ok(shape(s).length, s+' has a shape');
}
const meanings = ['blocked','working','waiting','done','gone'].map(shape);
assert.equal(new Set(meanings).size, meanings.length, 'each meaning has its own shape');
assert.equal(shape('done'), '<circle cx="6" cy="6" r="5" fill="currentColor"/>', 'done is the filled disc');
assert.ok(!shape('gone').includes('<circle'), 'gone is not a disc or ring');
assert.equal(stateGlyph(undefined), '', 'no state, no glyph');
assert.match(stateGlyph('mystery'), /aria-label="mystery"/, 'an unknown state still gets a label');
"#,
    );
    // Every place outside the helper that shows a state word draws its glyph
    // too: a visible word is aria-hidden beside a glyph, or is an accessible name.
    for line in page.lines().filter(|l| l.contains("STATE_LABEL[")) {
        let ok = line.contains("stateGlyph(")
            || line.contains("aria-label")
            || line.contains("aria-hidden");
        assert!(ok, "state shown without its shape: {}", line.trim());
    }
}

#[test]
fn on_android_a_gitea_pr_opens_in_gitnex_and_a_github_pr_stays_https() {
    let page = fs::read_to_string(share_dir().join("app.html")).unwrap();
    let start = page.find("const prHref = ").unwrap();
    let pr_href = &page[start..start + page[start..].find(";\n").unwrap() + 1];
    let script = format!(
        r#"const assert = require('node:assert/strict');
const navigator = {{userAgent: 'Mozilla/5.0 (Linux; Android 15)'}};
{pr_href}
assert.equal(prHref('https://github.com/acme/api/pull/7'), 'https://github.com/acme/api/pull/7');
assert.equal(prHref('https://git.gilbert.haus/o/r/pulls/3'),
  'intent://git.gilbert.haus/o/r/pulls/3#Intent;scheme=gitnex;S.browser_fallback_url=https%3A%2F%2Fgit.gilbert.haus%2Fo%2Fr%2Fpulls%2F3;end');
"#
    );
    let result = Command::new("node").args(["-e", &script]).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn notification_taps_open_the_target_conversation() {
    let status = std::process::Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/notification-navigation.mjs"
        ))
        .status()
        .expect("Node runs the shipped notification navigation");
    assert!(status.success());
}

// AYEAYE-210, generalised in AYEAYE-211 — every page that loads the shared
// script runs it first and then its own scripts in one global scope, as the
// browser does. A duplicate top-level `const`/`let` across two classic
// scripts is a SyntaxError that kills the page; a duplicate `function` is
// worse, because it silently replaces the earlier one for every script.
#[test]
fn every_page_runs_its_scripts_after_the_shared_one_without_clashing() {
    let mut checked = Vec::new();
    for page_name in ["app.html", "board.html", "desktop.html"] {
        let page = fs::read_to_string(share_dir().join(page_name)).unwrap();
        if !page.contains("<script src=\"/common.js\"></script>") {
            continue;
        }
        checked.push(page_name);
        // Every <script> in document order: a src'd one read from share/, an
        // inline one as written.
        let mut scripts: Vec<(String, String)> = Vec::new();
        let mut rest = page.as_str();
        while let Some(at) = rest.find("<script") {
            let tag_end = at + rest[at..].find('>').unwrap() + 1;
            let body_end = tag_end + rest[tag_end..].find("</script>").unwrap();
            let tag = &rest[at..tag_end];
            if let Some(src) = tag.split("src=\"/").nth(1) {
                let file = &src[..src.find('"').unwrap()];
                let code = fs::read_to_string(share_dir().join(file))
                    .unwrap_or_else(|_| panic!("{page_name} loads /{file}, which share/ lacks"));
                scripts.push((file.to_string(), code));
            } else {
                scripts.push((
                    format!("{page_name} inline #{}", scripts.len()),
                    rest[tag_end..body_end].to_string(),
                ));
            }
            rest = &rest[body_end..];
        }
        assert_eq!(
            scripts.first().map(|(name, _)| name.as_str()),
            Some("common.js"),
            "{page_name} must load the shared script before any of its own"
        );
        if let Err(clash) = scripts_clash(&scripts) {
            panic!("{page_name}'s scripts clash: {clash}");
        }
    }
    assert_eq!(
        checked,
        ["app.html", "desktop.html"],
        "the pages that load common.js changed; keep this list honest"
    );
}

// The guard itself, on stub scripts: it must catch a top-level redeclaration
// of any earlier script's name and let a nested helper of the same name pass.
#[test]
fn the_clash_guard_catches_top_level_redeclarations_only() {
    let stubs = |view: &str| {
        vec![
            (
                "common.js".to_string(),
                "function esc(s){ return s; }\nconst KEYS = 1;\n".to_string(),
            ),
            (
                "registry".to_string(),
                "function registerView(name, view){}\n".to_string(),
            ),
            ("view".to_string(), view.to_string()),
        ]
    };
    let nested = "registerView('work', {mount(){ function esc(){} function registerView(){} }});\n";
    assert_eq!(
        scripts_clash(&stubs(nested)),
        Ok(()),
        "a nested helper is not a clash"
    );
    for top in [
        "function esc(){}\n",
        "async function registerView(){}\n",
        "var KEYS = 2;\n",
    ] {
        let err = scripts_clash(&stubs(top)).expect_err(top);
        assert!(err.contains("view redeclares"), "{top}: {err}");
    }
}

// Runs `scripts` in order in one node vm context. Err names the first script
// that redeclares, at top level, a name an earlier script declared, or that
// does not parse.
fn scripts_clash(scripts: &[(String, String)]) -> Result<(), String> {
    let script = format!(
        r#"const vm = require('vm');
const scripts = {};
const context = vm.createContext({{}});
// Top level is line start, so a nested helper indented inside a function is not counted.
const declared = code => [...code.matchAll(/^(?:async\s+)?function\s*\*?\s*(\w+)|^(?:const|let|var|class)\s+(\w+)/gm)].map(m => m[1] || m[2]);
const earlier = new Set();
for (const [name, code] of scripts) {{
  const clash = declared(code).filter(n => earlier.has(n));
  if (clash.length) throw new Error(name + ' redeclares ' + clash.join(', ') + ' from an earlier script');
  declared(code).forEach(n => earlier.add(n));
  // Missing DOM fails at the first touch, which is fine: a redeclaration is
  // a SyntaxError raised before any of the script runs.
  try {{ vm.runInContext(code, context, {{filename: name}}); }}
  catch (e) {{ if (e.name === 'SyntaxError') throw new Error(name + ': ' + e.message); }}
}}"#,
        serde_json::to_string(scripts).unwrap()
    );
    // Too big for one argv entry, so node reads it from stdin.
    let mut node = Command::new("node")
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut node.stdin.take().unwrap(), script.as_bytes()).unwrap();
    let result = node.wait_with_output().unwrap();
    if result.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&result.stderr).into_owned())
    }
}

#[test]
fn the_shared_script_evaluates_cleanly_and_defines_its_globals() {
    let common = fs::read_to_string(share_dir().join("common.js")).unwrap();
    let script = format!(
        r#"const vm = require('vm');
const context = vm.createContext({{}});
vm.runInContext({}, context);
const names = ['KEYS_RE','loadKeys','esc','linkify','ansiHTML','markdownHTML','markdownInline','fileLinkify','fileReference','fileButton','FILE_EXT_RE','fetchOverview'];
const missing = names.filter(n => vm.runInContext('typeof '+n, context) === 'undefined');
if(missing.length) throw new Error('missing '+missing.join(', '));
if(vm.runInContext('KEYS_RE', context) !== null) throw new Error('KEYS_RE starts null');
if(vm.runInContext("esc('<a>')", context) !== '&lt;a&gt;') throw new Error('esc');"#,
        serde_json::to_string(&common).unwrap()
    );
    let result = Command::new("node").args(["-e", &script]).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
