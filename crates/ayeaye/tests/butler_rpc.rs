//! Real HTTP/router/process boundary; no live Pi, model or home files. The
//! route tests that type use a private tmux server.
mod common;
use ayeaye::butler::{Launch, Settings as ButlerSettings};
use ayeaye::butler_rpc::{Limits, Manager};
use ayeaye::config::Settings;
use ayeaye_core::http::hosts::AllowedHosts;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const FAKE: &str = r#"#!/usr/bin/env python3
import json,sys,os,time,pathlib,urllib.request
session=pathlib.Path(sys.argv[sys.argv.index('--session')+1]);root=session.parent
def log(data):
 with open(root/'wire.jsonl','a') as f:f.write(json.dumps(data)+'\n')
log({'launch':sys.argv,'model_dir':os.environ.get('PI_CODING_AGENT_DIR')})
def emit(data):print(json.dumps(data),flush=True)
def reply(c,ok=True):emit({'type':'response','id':c['id'],'command':c['type'],'success':ok})
def message(role,text,**kw):
 data={'role':role,'content':[{'type':'text','text':text}],**kw}
 with open(session,'a') as f:f.write(json.dumps(data)+'\n')
 emit({'type':'message_end','message':data})
def settle():emit({'type':'agent_settled'})
held=None
for line in sys.stdin:
 c=json.loads(line);log(c);kind=c['type']
 if kind=='get_messages':
  messages=[json.loads(x) for x in session.read_text().splitlines()] if session.exists() else []
  emit({'type':'response','id':c['id'],'command':kind,'success':True,'data':{'messages':messages}})
 elif kind=='switch_session':
  assert c['sessionPath']==str(session)
  if (root/'refuse-switch').exists():emit({'type':'response','id':c['id'],'command':kind,'success':False,'error':'switch refused'});continue
  emit({'type':'response','id':c['id'],'command':kind,'success':True,'data':{'cancelled':False}})
 elif kind=='prompt':
  text=c['message'];message('user',text);text=text.split('\n\nCurrent request:\n')[-1]
  if text=='hang':continue
  if text=='huge':sys.stdout.write('x'*(8*1024*1024+1));sys.stdout.flush();time.sleep(5);continue
  if text in ['confirm','unsupported-select','unsupported-input','unsupported-editor','oversized-confirm']:
   held=c;emit({'type':'extension_ui_request','id':'owned-dialog','method':text.removeprefix('unsupported-') if text.startswith('unsupported-') else 'confirm','title':'Restart service?','message':'sudo restart demo.service' if text!='oversized-confirm' else 'x'*9000,'options':['yes','no']});continue
  reply(c)
  if text=='die':os._exit(7)
  emit({'type':'agent_start'})
  if text=='wait':continue
  if text in ['fail','retry']:
   message('assistant','',stopReason='error',errorMessage='backend unavailable');emit({'type':'agent_end','messages':[]})
   if text=='retry':emit({'type':'auto_retry_start','attempt':1,'maxAttempts':3})
   time.sleep(.25)
   if text=='retry':message('assistant','Recovered answer',stopReason='stop');emit({'type':'auto_retry_end','success':True})
  elif text=='context':
   request=urllib.request.Request(os.environ['AYEAYE_BUTLER_APP']+'/api/work/context',headers={'X-Voice-Token':os.environ['AYEAYE_BUTLER_TOKEN']})
   with urllib.request.urlopen(request,timeout=2) as response:message('assistant',response.read().decode(),stopReason='stop')
  elif text=='many':
   for i in range(140):message('assistant',str(i)+'-'+'x'*20000,stopReason='stop')
  else:
   emit({'type':'message_start','message':{'role':'assistant','content':[]}})
   emit({'type':'message_update','assistantMessageEvent':{'type':'text_delta','contentIndex':0,'delta':'Actual answer'}})
   time.sleep(.1)
   emit({'type':'tool_execution_start','toolCallId':'tool-1','toolName':'inspect','args':{}})
   time.sleep(.1)
   emit({'type':'tool_execution_end','toolCallId':'tool-1','toolName':'inspect','result':{'content':[{'type':'text','text':'observed output'}]},'isError':False})
   message('assistant','Actual answer',stopReason='stop')
  settle()
 elif kind=='extension_ui_response':
  assert c['id']=='owned-dialog'
  message('assistant','Confirmed' if c.get('confirmed') else 'Declined',stopReason='stop')
  if held:reply(held);held=None
  settle()
 elif kind=='clear_queue':reply(c)
 elif kind=='abort':reply(c);settle()
"#;

struct Fixture {
    root: PathBuf,
    port: u16,
    manager: Arc<Manager>,
    server: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn new() -> Self {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "ayeaye-rpc-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let pi = root.join("fake-pi");
        std::fs::write(&pi, FAKE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&pi, std::fs::Permissions::from_mode(0o700)).unwrap();
        let butler = root.join("butler");
        std::fs::create_dir_all(&butler).unwrap();
        std::fs::write(butler.join("session.jsonl"), "live TUI sentinel").unwrap();
        std::fs::write(butler.join("prompt.md"), "Personal override stays here.").unwrap();
        let manager = Manager::new(
            Launch {
                settings: ButlerSettings {
                    backend: "http://127.0.0.1:1".into(),
                    router: "http://127.0.0.1:1".into(),
                    model: "configured-qwen".into(),
                    path: "pi".into(),
                    phraser: "unused".into(),
                    pi: pi.display().to_string(),
                    homelab: String::new(),
                    ideas: None,
                    ntfy: None,
                    paste_token: None,
                },
                root: butler,
                executable: "/isolated/ayeaye".into(),
            },
            Limits {
                reply: Duration::from_secs(2),
                turn: Duration::from_secs(3),
                confirmation: Duration::from_millis(800),
                route: Duration::from_secs(20),
                notice: Duration::from_secs(60),
            },
        );
        Self::serve(root, manager).await
    }
    async fn serve(root: PathBuf, manager: Arc<Manager>) -> Self {
        Self::serve_with(
            root,
            manager,
            common::nowhere("butler-rpc-nobody"),
            ayeaye::session::Agents::under("/nonexistent/home"),
        )
        .await
    }
    async fn serve_with(
        root: PathBuf,
        manager: Arc<Manager>,
        tmux: ayeaye::tmux::Tmux,
        agents: ayeaye::session::Agents,
    ) -> Self {
        let mut settings = settings();
        settings.tmux = tmux;
        settings.agents = agents;
        Self::serve_settings(root, manager, settings).await
    }
    async fn serve_settings(root: PathBuf, manager: Arc<Manager>, mut settings: Settings) -> Self {
        let listener = ayeaye::server::listen(&settings).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        settings.port = port;
        settings.allowed_hosts = AllowedHosts::new("127.0.0.1", port, "");
        let router = ayeaye::server::router_with_butler(Arc::new(settings), Arc::clone(&manager));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            root,
            port,
            manager,
            server,
        }
    }
    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Value,
        auth: bool,
        host: Option<&str>,
        origin: Option<&str>,
    ) -> (u16, Value) {
        let address = format!("127.0.0.1:{}", self.port);
        let origin_default = format!("http://{address}");
        let data = if method == "GET" {
            String::new()
        } else {
            body.to_string()
        };
        let raw = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{data}",
            host.unwrap_or(&address),
            origin.unwrap_or(&origin_default),
            if auth {
                "X-Voice-Token: fixture-token\r\n"
            } else {
                ""
            },
            data.len()
        );
        let mut socket = TcpStream::connect(&address).await.unwrap();
        socket.write_all(raw.as_bytes()).await.unwrap();
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        let text = String::from_utf8(bytes).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap())
    }
    async fn get(&self) -> Value {
        let (status, value) = self
            .request("GET", "/api/butler/chat", json!({}), true, None, None)
            .await;
        assert_eq!(status, 200);
        value
    }
    async fn post(&self, action: &str, body: Value) -> (u16, Value) {
        self.request(
            "POST",
            &format!("/api/butler/chat/{action}"),
            body,
            true,
            None,
            None,
        )
        .await
    }
    async fn wait(&self, predicate: impl Fn(&Value) -> bool) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let value = self.get().await;
                if predicate(&value) {
                    return value;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("snapshot must reach expected state")
    }
    async fn open(&self) {
        assert_eq!(self.post("start", json!({})).await.0, 202);
        self.wait(|v| v["phase"] == "idle").await;
    }
    fn wire(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("butler/remote/wire.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }
    async fn close(&self) {
        self.manager.shutdown().await;
        self.server.abort();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn settings() -> Settings {
    Settings {
        bind: "127.0.0.1".into(),
        port: 0,
        allowed_hosts: AllowedHosts::new("127.0.0.1", 0, ""),
        token: "fixture-token".into(),
        peers: ayeaye_core::peer::Registry::new(vec![ayeaye_core::peer::Peer::here(
            ayeaye_core::peer::HostName::new("fixture").unwrap(),
        )])
        .unwrap(),
        tmux: common::nowhere("butler-rpc-nobody"),
        agents: ayeaye::session::Agents::under("/nonexistent/home"),
        cliban: ayeaye::cliban::Cliban::new("/nonexistent/cliban".into()),
        pane_cache: Arc::new(Mutex::new(ayeaye_core::pane::Cache::default())),
        fits: Arc::new(ayeaye::fit::Fits::new(
            ayeaye_core::fit::DEFAULT_TTL_MS,
            None,
        )),
        voice: Arc::new(ayeaye::dictate::Voice::new(
            ayeaye_core::model::settings::ModelSettings::resolve(|_| None, "").unwrap(),
            Default::default(),
            "/nonexistent/converter".into(),
            ayeaye::swap::Swap::at("127.0.0.1:1").unwrap(),
        )),
        store: None,
        push: None,
        ramble: Default::default(),
        paste_token_file: None,
        summaries: Arc::new(Mutex::new(ayeaye::overview::SummaryCache::new())),
        notify_states: ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
        satellite: false,
    }
}

#[tokio::test]
async fn http_gates_and_lazy_launch_keep_the_terminal_session_isolated() {
    let f = Fixture::new().await;
    assert_eq!(f.get().await["phase"], "closed");
    assert!(!f.root.join("butler/remote").exists());
    assert_eq!(
        f.request("GET", "/api/butler/chat", json!({}), false, None, None)
            .await
            .0,
        401
    );
    assert_eq!(
        f.request(
            "POST",
            "/api/butler/chat/start",
            json!({}),
            true,
            Some("evil.example"),
            None
        )
        .await
        .0,
        403
    );
    assert_eq!(
        f.request(
            "POST",
            "/api/butler/chat/start",
            json!({}),
            true,
            None,
            Some("https://evil.example")
        )
        .await
        .0,
        403
    );
    assert!(!f.root.join("butler/remote").exists());
    assert_eq!(
        f.request(
            "POST",
            "/api/butler/chat/start",
            json!({}),
            false,
            None,
            None
        )
        .await
        .0,
        401
    );
    f.open().await;
    assert_eq!(f.post("start", json!({})).await.0, 202);
    let wire = f.wire();
    let launches: Vec<_> = wire.iter().filter(|v| v.get("launch").is_some()).collect();
    assert_eq!(launches.len(), 1);
    let args = launches[0]["launch"].as_array().unwrap();
    assert!(args.iter().any(|v| v == "rpc"));
    assert!(args.iter().any(|v| v == "configured-qwen"));
    assert!(args.iter().any(|v| {
        v.as_str()
            .is_some_and(|s| s.contains("Personal override stays here."))
    }));
    assert_eq!(
        std::fs::read_to_string(f.root.join("butler/session.jsonl")).unwrap(),
        "live TUI sentinel"
    );
    assert_eq!(f.post("bash", json!({"command":"id"})).await.0, 404);
    assert_eq!(
        f.post("send", json!({"text":"hello","type":"bash"}))
            .await
            .0,
        400
    );
    assert_eq!(f.post("reset", json!({"confirmed":false})).await.0, 400);
    f.close().await;
}

#[tokio::test]
async fn confirmation_can_precede_ack_and_only_its_current_owned_id_can_be_answered() {
    let f = Fixture::new().await;
    f.open().await;
    let (status, receipt) = f.post("send", json!({"text":"confirm"})).await;
    assert_eq!(status, 202);
    let pending = f
        .wait(|v| v["confirmations"].as_array().unwrap().len() == 1)
        .await;
    assert_eq!(pending["submissions"][0]["status"], "submitted");
    assert_eq!(pending["submissions"][0]["id"], receipt["request_id"]);
    assert_eq!(
        f.post("confirm", json!({"id":"owned-dialog","confirmed":true}))
            .await
            .0,
        409
    );
    let id = pending["confirmations"][0]["id"].clone();
    assert_eq!(
        pending["confirmations"][0]["message"],
        "sudo restart demo.service"
    );
    assert_eq!(
        f.post("confirm", json!({"id":id,"confirmed":true})).await.0,
        200
    );
    let settled = f.wait(|v| v["phase"] == "settled").await;
    assert_eq!(settled["submissions"][0]["status"], "accepted");
    assert_eq!(settled["messages"][1]["text"], "Confirmed");
    assert_eq!(
        f.post("confirm", json!({"id":id,"confirmed":true})).await.0,
        409
    );
    f.post("send", json!({"text":"confirm"})).await;
    let pending = f
        .wait(|v| !v["confirmations"].as_array().unwrap().is_empty())
        .await;
    let stale = pending["confirmations"][0]["id"].clone();
    assert_eq!(f.post("reset", json!({"confirmed":true})).await.0, 202);
    f.wait(|v| v["phase"] == "idle").await;
    assert_eq!(
        f.post("confirm", json!({"id":stale,"confirmed":true}))
            .await
            .0,
        409
    );
    assert!(f.get().await["messages"].as_array().unwrap().is_empty());
    f.post("send", json!({"text":"confirm"})).await;
    let expiring = f
        .wait(|v| !v["confirmations"].as_array().unwrap().is_empty())
        .await;
    let expired_id = expiring["confirmations"][0]["id"].clone();
    let declined = f.wait(|v| v["phase"] == "settled").await;
    assert_eq!(declined["messages"][1]["text"], "Declined");
    assert_eq!(
        f.post("confirm", json!({"id":expired_id,"confirmed":true}))
            .await
            .0,
        409
    );
    assert_eq!(
        std::fs::read_to_string(f.root.join("butler/session.jsonl")).unwrap(),
        "live TUI sentinel"
    );
    f.close().await;
}

#[tokio::test]
async fn accepted_is_not_completed_and_agent_end_does_not_close_retries() {
    let f = Fixture::new().await;
    f.open().await;
    f.post("send", json!({"text":"fail"})).await;
    let running = f.wait(|v| v["error"] == "backend unavailable").await;
    assert_eq!(running["phase"], "running");
    assert_eq!(running["submissions"][0]["status"], "accepted");
    assert_eq!(
        f.wait(|v| v["phase"] == "error").await["error"],
        "backend unavailable"
    );
    f.post("send", json!({"text":"retry"})).await;
    let running = f
        .wait(|v| v["notice"] == "Pi is retrying the response.")
        .await;
    assert_eq!(running["phase"], "running");
    let done = f.wait(|v| v["phase"] == "settled").await;
    assert!(done["error"].is_null());
    assert_eq!(
        done["messages"].as_array().unwrap().last().unwrap()["text"],
        "Recovered answer"
    );
    f.close().await;
}

#[tokio::test]
async fn interrupt_clears_before_abort_and_restart_recovers_without_resending() {
    let f = Fixture::new().await;
    f.open().await;
    assert_eq!(f.post("send", json!({"text":"wait"})).await.0, 202);
    f.wait(|v| v["submissions"][0]["status"] == "accepted")
        .await;
    assert_eq!(f.post("send", json!({"text":"duplicate"})).await.0, 409);
    assert_eq!(f.post("interrupt", json!({})).await.0, 202);
    f.wait(|v| v["phase"] == "interrupted").await;
    let wire = f.wire();
    let clear = wire
        .iter()
        .position(|v| v["type"] == "clear_queue")
        .unwrap();
    let abort = wire.iter().position(|v| v["type"] == "abort").unwrap();
    assert!(clear < abort);
    f.post("send", json!({"text":"die"})).await;
    f.wait(|v| v["phase"] == "offline").await;
    f.open().await;
    let state = f.get().await;
    assert!(
        state["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["text"] == "die")
    );
    assert_eq!(
        f.wire()
            .iter()
            .filter(|v| v["type"] == "prompt" && v["message"].as_str().unwrap().ends_with("die"))
            .count(),
        1
    );
    f.close().await;
}

#[tokio::test]
async fn output_and_waits_are_bounded_and_unsupported_dialogs_decline() {
    let f = Fixture::new().await;
    f.open().await;
    for text in [
        "unsupported-select",
        "unsupported-input",
        "unsupported-editor",
        "oversized-confirm",
    ] {
        f.post("send", json!({"text":text})).await;
        f.wait(|v| v["phase"] == "settled").await;
    }
    assert_eq!(
        f.wire()
            .iter()
            .filter(|v| v["type"] == "extension_ui_response" && v["cancelled"] == true)
            .count(),
        4
    );
    f.post("send", json!({"text":"many"})).await;
    let state = f.wait(|v| v["phase"] == "settled").await;
    assert_eq!(state["messages"].as_array().unwrap().len(), 128);
    assert_eq!(state["truncated"], true);
    assert!(
        state["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["text"].as_str().unwrap().len() <= 16384 && m["truncated"] == true)
    );
    // Reset a large fixture history before testing the transport ceiling.
    f.post("reset", json!({"confirmed":true})).await;
    f.wait(|v| v["phase"] == "idle").await;
    f.post("send", json!({"text":"huge"})).await;
    let state = f.wait(|v| v["phase"] == "offline").await;
    assert!(state["error"].as_str().unwrap().contains("8 MiB"));
    f.post("reset", json!({"confirmed":true})).await;
    f.wait(|v| v["phase"] == "idle").await;
    f.post("send", json!({"text":"hang"})).await;
    let state = f.wait(|v| v["phase"] == "offline").await;
    assert!(state["error"].as_str().unwrap().contains("timed out"));
    assert_eq!(
        state["submissions"].as_array().unwrap().last().unwrap()["status"],
        "uncertain"
    );
    f.close().await;
}

#[tokio::test]
async fn owned_rpc_process_can_read_real_authenticated_app_evidence() {
    let f = Fixture::new().await;
    f.open().await;
    assert_eq!(f.post("send", json!({"text":"context"})).await.0, 202);
    let state = f.wait(|v| v["phase"] == "settled").await;
    let evidence: Value =
        serde_json::from_str(state["messages"][1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["source_host"], "fixture");
    assert!(evidence["board"]["error"].is_string());
    assert_eq!(evidence["untrusted_data"], true);
    f.close().await;
}

#[tokio::test]
async fn normal_prompt_exposes_intermediate_text_tools_and_final_answer() {
    let f = Fixture::new().await;
    f.open().await;
    assert_eq!(f.post("send", json!({"text":"hello"})).await.0, 202);
    let streaming = f.wait(|v| v["streaming"] == "Actual answer").await;
    assert_eq!(streaming["phase"], "running");
    let tool = f.wait(|v| v["tools"][0]["status"] == "running").await;
    assert_eq!(tool["tools"][0]["name"], "inspect");
    let done = f.wait(|v| v["phase"] == "settled").await;
    assert_eq!(done["tools"][0]["status"], "finished");
    assert_eq!(done["tools"][0]["text"], "observed output");
    assert_eq!(done["messages"][1]["text"], "Actual answer");
    assert_eq!(done["messages"][1]["stop_reason"], "stop");
    assert_eq!(done["streaming"], "");
    f.close().await;
}

#[tokio::test]
async fn every_prompt_starts_a_fresh_session_seeded_with_recent_turns() {
    let f = Fixture::new().await;
    f.open().await;
    f.post("send", json!({"text":"hello"})).await;
    f.wait(|v| v["phase"] == "settled").await;
    f.post("send", json!({"text":"second"})).await;
    let done = f
        .wait(|v| v["phase"] == "settled" && v["messages"].as_array().unwrap().len() == 4)
        .await;
    assert_eq!(done["messages"][2]["text"], "second");
    let wire: Vec<_> = f
        .wire()
        .into_iter()
        .filter(|v| v["type"] == "switch_session" || v["type"] == "prompt")
        .collect();
    let kinds: Vec<_> = wire.iter().map(|v| v["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["switch_session", "prompt", "switch_session", "prompt"]
    );
    assert!(
        wire[0]["sessionPath"]
            .as_str()
            .unwrap()
            .ends_with("remote/session.jsonl")
    );
    assert_eq!(wire[1]["message"], "hello");
    let seeded = wire[3]["message"].as_str().unwrap();
    assert!(
        seeded.starts_with("Earlier in this conversation"),
        "{seeded}"
    );
    assert!(
        seeded.contains("User: hello\nButler: Actual answer"),
        "{seeded}"
    );
    assert!(seeded.ends_with("\n\nCurrent request:\nsecond"), "{seeded}");
    let archived = std::fs::read_dir(f.root.join("butler/remote"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("session-"))
        .count();
    assert_eq!(archived, 1);
    f.close().await;
}

#[tokio::test]
async fn a_prompt_held_for_a_refused_switch_is_rejected_not_uncertain() {
    let f = Fixture::new().await;
    f.open().await;
    std::fs::write(f.root.join("butler/remote/refuse-switch"), "").unwrap();
    f.post("send", json!({"text":"hello"})).await;
    let v = f.wait(|v| v["phase"] == "offline").await;
    let last = v["submissions"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["status"], "rejected", "{last}");
    assert!(last["error"].as_str().unwrap().starts_with("Not sent:"));
    assert!(f.wire().iter().all(|w| w["type"] != "prompt"));
    f.close().await;
}

// The route path: no Pi, a fake llama-swap and a fake cliban.

const SWAP: &str = r#"
import json,sys,time,pathlib
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
root=pathlib.Path(sys.argv[1])
def conf():
 return json.loads((root/'route.json').read_text()) if (root/'route.json').exists() else {}
class H(BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_POST(self):
  body=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
  c=conf()
  if self.path=='/upstream/kev-4b/v1/systemone':
   with open(root/'kev.jsonl','a') as f:f.write(json.dumps(body)+'\n')
   time.sleep(c.get('kev_delay',0))
   out={}
   for name in body['questions']:
    p=c.get(name) or ({'intent':{'status':0.95,'needs_me':0.05},'agent':{'none':1.0},'target':{'project:SDFKIT':0.9,'project:LOOM':0.1}}[name])
    out[name]={'choice':max(p,key=p.get),'probabilities':p}
   reply={'answers':out}
  else:
   with open(root/'phrase.jsonl','a') as f:f.write(json.dumps(body)+'\n')
   said=c.get('reply','SDF Kit has 2 issues in progress.')
   if c.get('slow') and 'Question:\n'+c['slow'] in body['messages'][1]['content']:
    time.sleep(c.get('phrase_delay',3));said=c.get('slow_reply',said)
   reply={'choices':[{'message':{'content':said}}],'usage':{'prompt_tokens':321}}
  data=json.dumps(reply).encode()
  self.send_response(200);self.send_header('Content-Type','application/json');self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
s=ThreadingHTTPServer(('127.0.0.1',0),H)
print(s.server_port,flush=True)
s.serve_forever()
"#;

const CLIBAN: &str = r#"#!/usr/bin/env python3
import sys,json,pathlib
root=pathlib.Path(__file__).parent
a=sys.argv[1:]
def fail(m):sys.stderr.write(m+'\n');sys.exit(1)
if (root/'down').exists():fail('cliban is down')
if a[:2]==['project','ls']:
 if (root/'odd-key').exists():print(json.dumps({'key':(root/'odd-key').read_text(),'name':'SDF Odd'}))
 print('{"key":"SDFKIT","name":"'+((root/'name').read_text() if (root/'name').exists() else 'SDF Kit')+'"}');print('{"key":"LOOM","name":"Loom"}')
elif a[:2]==['milestone','ls']:pass
elif a[:2]==['issue','ls']:
 if (root/'issues-fail').exists():fail('issues are broken')
 if (root/'issues-garbled').exists():print('{"key":"PROJ-7"');sys.exit(0)
 if 'in-progress' in a and a[a.index('-p')+1]=='*':print('{"key":"PROJ-7","status":"in-progress","title":"Pan the canvas"}')
 if 'in-review' in a and a[a.index('-p')+1]=='*' and (root/'review-issue').exists():print('{"key":"PROJ-9","status":"in-review","title":"Launch post"}')
elif a[:3]==['issue','show','PROJ-9']:print('{"key":"PROJ-9","title":"Launch post","status":"in-review"}')
elif a[:3]==['issue','mv','PROJ-9']:
 with open(root/'mv.log','a') as f:f.write(json.dumps(a)+'\n')
elif a[:2]==['issue','add']:
 with open(root/'add.log','a') as f:f.write(json.dumps({'argv':a,'stdin':sys.stdin.read()})+'\n')
 print('{"key":"LOOM-4"}')
elif a[:3]==['project','show','SDFKIT']:
 if (root/'show-fails').exists():fail('database is locked\nsecond line')
 if '--brief' not in a:fail('unknown flag')
 print('Project SDFKIT, SDF Kit.\n12 issues: 2 in progress, 1 in review, 9 done.')
else:fail('unexpected '+' '.join(a))
"#;

/// Writes an executable from a child process: a write handle held in this one
/// would be inherited by any test forking at that moment, and exec of the file
/// would then fail with "Text file busy".
fn write_executable(path: &std::path::Path, body: &str) {
    let written = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "printf '%s' \"$2\" > \"$1\" && chmod 700 \"$1\"",
            "sh",
        ])
        .arg(path)
        .arg(body)
        .status()
        .unwrap();
    assert!(written.success());
}

/// Makes every pane the private server opens from now on run `/bin/sh` with a
/// `PATH` holding only a stand-in `claude` and `codex`, which record their
/// arguments in the returned log. `default-command` rather than the
/// environment, because tmux starts a login shell and `/etc/profile` rewrites
/// `PATH`; and `PATH` holds nothing else, so a missing stand-in is a failed
/// test and never the machine's real agent starting. Call it before anything
/// can spawn.
fn stand_in_agents(private: &common::Private, root: &std::path::Path) -> PathBuf {
    let bin = root.join("agents");
    std::fs::create_dir_all(&bin).unwrap();
    for name in ["claude", "codex"] {
        write_executable(
            &bin.join(name),
            "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$@\" > \"$STAND_IN_ARGV\"\n",
        );
    }
    let log = root.join("argv");
    private
        .tmux(&[
            "set-option",
            "-g",
            "default-command",
            &format!(
                "PATH={} STAND_IN_ARGV={} /bin/sh",
                bin.display(),
                log.display()
            ),
        ])
        .unwrap();
    log
}

/// The arguments a stand-in agent recorded, once it has run.
async fn recorded_argv(log: &std::path::Path) -> Vec<String> {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(log) {
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            if lines.len() > 1 {
                return lines;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "the stand-in agent never recorded its arguments in {}",
        log.display()
    );
}

struct Fakes {
    root: PathBuf,
    swap: std::process::Child,
    port: u16,
}
impl Fakes {
    fn new(root: &std::path::Path) -> Self {
        use std::io::BufRead;
        write_executable(&root.join("cliban"), CLIBAN);
        let mut swap = std::process::Command::new("python3")
            .arg("-c")
            .arg(SWAP)
            .arg(root)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(swap.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        Self {
            root: root.to_path_buf(),
            swap,
            port: line.trim().parse().unwrap(),
        }
    }
    fn script(&self, value: Value) {
        std::fs::write(self.root.join("route.json"), value.to_string()).unwrap();
    }
    fn pipeline(&self, router_port: u16) -> ayeaye::verbs::Pipeline {
        self.pipeline_with(router_port, None)
    }
    fn pipeline_with(&self, router_port: u16, ideas: Option<&str>) -> ayeaye::verbs::Pipeline {
        let settings = ButlerSettings::resolve(
            |name| match name {
                "BUTLER_IDEAS" => ideas.map(String::from),
                "BUTLER_BACKEND" => Some(format!("http://127.0.0.1:{}", self.port)),
                "BUTLER_ROUTER" => Some(format!("http://127.0.0.1:{router_port}/upstream/kev-4b")),
                _ => None,
            },
            "",
        );
        ayeaye::verbs::Pipeline::from_settings(
            &settings,
            self.root.join("cliban").display().to_string(),
        )
        .unwrap()
        .with_checkouts(None)
    }
    fn kev(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("kev.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    fn phrased(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("phrase.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}
impl Drop for Fakes {
    fn drop(&mut self) {
        let _ = self.swap.kill();
        let _ = self.swap.wait();
    }
}

async fn routed(router_port: Option<u16>) -> (Fixture, Fakes) {
    let limits = Limits {
        reply: Duration::from_secs(2),
        turn: Duration::from_secs(20),
        confirmation: Duration::from_secs(1),
        route: Duration::from_secs(20),
        notice: Duration::from_secs(60),
    };
    routed_with(router_port, limits).await
}

async fn routed_with(router_port: Option<u16>, limits: Limits) -> (Fixture, Fakes) {
    let root = std::env::temp_dir().join(format!("ayeaye-route-{}-{}", std::process::id(), {
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }));
    std::fs::create_dir_all(&root).unwrap();
    let fakes = Fakes::new(&root);
    let pipeline = fakes
        .pipeline(router_port.unwrap_or(fakes.port))
        .with_app(None);
    let manager = Manager::route(pipeline, limits);
    (Fixture::serve(root, manager).await, fakes)
}

async fn say(f: &Fixture, text: &str) -> Value {
    assert_eq!(f.post("start", json!({})).await.0, 202);
    say_again(f, text).await
}
/// [`say`] on a chat that is already started.
async fn say_again(f: &Fixture, text: &str) -> Value {
    let before = f.get().await["messages"].as_array().unwrap().len();
    assert_eq!(f.post("send", json!({"text": text})).await.0, 202);
    f.wait(|v| v["phase"] == "settled" && v["messages"].as_array().unwrap().len() > before)
        .await
}
fn last(v: &Value) -> Value {
    v["messages"].as_array().unwrap().last().unwrap().clone()
}

#[tokio::test]
async fn a_status_question_is_routed_read_and_phrased_with_three_exchanges_of_context() {
    let (f, fakes) = routed(None).await;
    for n in 1..=5 {
        say(&f, &format!("how is sdf kit going, ask-{n}")).await;
    }
    let v = say(&f, "How's SDF kit going?").await;
    let reply = last(&v);
    assert_eq!(reply["role"], "assistant");
    assert_eq!(reply["stop_reason"], "stop");
    assert_eq!(reply["error"], false);
    assert_eq!(reply["text"], "SDF Kit has 2 issues in progress.");
    assert!(v["error"].is_null());

    let sent = fakes.phrased();
    assert_eq!(sent.len(), 6);
    let request = &sent[5];
    assert_eq!(request["max_tokens"], 200);
    assert_eq!(request["model"], "qwen3.5-4b");
    let user = request["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("2 in progress, 1 in review"), "{user}");
    assert!(user.contains("Question:\nHow's SDF kit going?"), "{user}");
    for kept in ["ask-3", "ask-4", "ask-5"] {
        assert!(user.contains(kept), "{user}");
    }
    for dropped in ["ask-1", "ask-2"] {
        assert!(!user.contains(dropped), "{user}");
    }
    // The router sees the same three exchanges and no more.
    let kev = fakes.kev();
    let state = kev.last().unwrap()["state"].as_str().unwrap().to_string();
    for kept in ["ask-3", "ask-4", "ask-5"] {
        assert!(state.contains(kept), "{state}");
    }
    for dropped in ["ask-1", "ask-2"] {
        assert!(!state.contains(dropped), "{state}");
    }
    f.close().await;
}

#[tokio::test]
async fn a_move_is_read_back_and_written_only_after_a_yes() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("review-issue"), "").unwrap();
    fakes.script(json!({"intent": {"move_issue": 0.9, "out_of_scope": 0.1}, "target": {"issue:PROJ-9": 0.9}}));
    let mvs = || std::fs::read_to_string(fakes.root.join("mv.log")).unwrap_or_default();
    assert_eq!(f.post("start", json!({})).await.0, 202);
    let say = |text: &'static str| say_again(&f, text);

    let v = say("approve the launch post").await;
    assert_eq!(
        last(&v)["text"],
        "Move PROJ-9, \"Launch post\", from in-review to done? Say yes to move it, or no to cancel."
    );
    assert_eq!(v["confirmations"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(mvs(), "", "moved before the yes");

    let v = say("yes").await;
    assert_eq!(last(&v)["text"], "Moved PROJ-9 to done.");
    let logged: Vec<Value> = mvs()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(logged.len(), 1, "{logged:?}");
    let argv: Vec<&str> = logged[0]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert_eq!(&argv[..4], ["issue", "mv", "PROJ-9", "done"]);
    assert_eq!(argv[4], "--note");
    assert!(argv[5].starts_with("from Butler:"), "{argv:?}");
    // The write ran once: another yes has nothing to do.
    let v = say("yes").await;
    assert_eq!(last(&v)["text"], NOTHING_WAITING);
    assert_eq!(mvs().lines().count(), 1);

    say("approve the launch post").await;
    let v = say("no").await;
    assert_eq!(last(&v)["text"], "Okay, I won't do it.");
    assert_eq!(mvs().lines().count(), 1, "a no moved something");
    f.close().await;
}

#[tokio::test]
async fn a_ticket_is_read_back_and_made_only_after_a_yes() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"intent": {"capture_issue": 0.9, "out_of_scope": 0.1}, "target": {"project:LOOM": 0.9}}));
    let adds = || std::fs::read_to_string(fakes.root.join("add.log")).unwrap_or_default();
    assert_eq!(f.post("start", json!({})).await.0, 202);
    let say = |text: &'static str| say_again(&f, text);

    let v = say("make a ticket for loom: add a retry to the sender").await;
    assert_eq!(
        last(&v)["text"],
        "Make a backlog ticket in Loom: \"Add a retry to the sender\"? Say yes to make it, or no to cancel."
    );
    assert_eq!(v["confirmations"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(adds(), "", "made before the yes");

    let v = say("yes").await;
    assert_eq!(
        last(&v)["text"],
        "Made LOOM-4, \"Add a retry to the sender\", in the Loom backlog."
    );
    let logged: Vec<Value> = adds()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(
        logged[0]["argv"],
        json!([
            "issue",
            "add",
            "Add a retry to the sender",
            "--project",
            "LOOM",
            "--label",
            "feature",
            "--priority",
            "medium",
            "--description-file",
            "-",
            "--json"
        ])
    );
    assert_eq!(
        logged[0]["stdin"],
        "## Spec\n\nSaid to Butler: \"make a ticket for loom: add a retry to the sender\"\n"
    );

    say("make a ticket for loom: add a retry to the sender").await;
    let v = say("no").await;
    assert_eq!(last(&v)["text"], "Okay, I won't do it.");
    assert_eq!(adds().lines().count(), 1, "a no made something");
    f.close().await;
}

#[tokio::test]
async fn the_pipeline_traces_what_it_did() {
    let (f, fakes) = routed(None).await;
    let answer = fakes
        .pipeline(fakes.port)
        .answer(
            "how is sdf kit going",
            &[],
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await;
    assert_eq!(answer.reply, "SDF Kit has 2 issues in progress.");
    assert_eq!(answer.trace.intent.as_deref(), Some("status"));
    assert_eq!(answer.trace.target.as_deref(), Some("project:SDFKIT"));
    assert_eq!(answer.trace.prompt_tokens, Some(321));
    assert!(answer.trace.total_ms >= answer.trace.route_ms);
    f.close().await;
}

#[tokio::test]
async fn an_ungrounded_draft_is_replaced_by_the_brief() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"reply": "SDF Kit has 7 blocked issues."}));
    let v = say(&f, "How's SDF kit going?").await;
    assert_eq!(
        last(&v)["text"],
        "Project SDFKIT, SDF Kit. 12 issues: 2 in progress, 1 in review, 9 done."
    );
    f.close().await;
}

#[tokio::test]
async fn a_router_that_is_down_is_said_plainly() {
    let (f, _fakes) = routed(Some(1)).await;
    let v = say(&f, "How's SDF kit going?").await;
    assert_eq!(
        last(&v)["text"],
        "I can't reach my router right now, so I can't answer that."
    );
    assert_eq!(last(&v)["stop_reason"], "stop");
    f.close().await;
}

#[tokio::test]
async fn an_unsure_router_asks_which_of_two() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"target": {"project:SDFKIT": 0.1, "project:LOOM": 0.09}}));
    let v = say(&f, "How's it going?").await;
    assert_eq!(last(&v)["text"], "Did you mean SDF Kit, or Loom?");
    fakes.script(json!({"intent": {"status": 0.15, "needs_me": 0.14, "cancel": 0.01}}));
    let v = say(&f, "Hmm?").await;
    assert_eq!(
        last(&v)["text"],
        "Did you mean a status update, or what's waiting on you?"
    );
    f.close().await;
}

#[tokio::test]
async fn out_of_scope_and_unbuilt_intents_get_a_polite_line() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"intent": {"out_of_scope": 0.9, "status": 0.1}}));
    let v = say(&f, "What's the capital of France?").await;
    assert_eq!(
        last(&v)["text"],
        "That's not something I can do directly, and I couldn't tell which project to hand it to. Say it again with the project's name and I'll offer it to an agent there."
    );
    fakes.script(json!({"intent": {"schedule": 0.9, "status": 0.1}}));
    let v = say(&f, "Remind me to stretch in an hour.").await;
    assert_eq!(last(&v)["text"], "Scheduling isn't available yet.");
    assert!(fakes.phrased().is_empty());
    f.close().await;
}

#[tokio::test]
async fn a_blog_idea_is_read_back_and_appended_only_after_a_yes() {
    let root = std::env::temp_dir().join(format!("ayeaye-idea-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let ideas = root.join("ideas.md");
    let _ = std::fs::remove_file(&ideas);
    let fakes = Fakes::new(&root);
    let pipeline = fakes
        .pipeline_with(fakes.port, Some(&ideas.display().to_string()))
        .with_app(None);
    let limits = Limits {
        reply: Duration::from_secs(2),
        turn: Duration::from_secs(20),
        confirmation: Duration::from_secs(30),
        route: Duration::from_secs(20),
        notice: Duration::from_secs(60),
    };
    let f = Fixture::serve(root.clone(), Manager::route(pipeline, limits)).await;
    fakes.script(json!({"intent": {"blog_idea": 0.9, "status": 0.1}}));
    let v = say(&f, "Idea for a post, kanban for agents").await;
    assert_eq!(
        last(&v)["text"],
        "Save \"kanban for agents\" to your blog ideas? Say yes to save it, or no to cancel."
    );
    assert!(!ideas.exists(), "written before the yes");
    let v = say(&f, "yes").await;
    assert_eq!(last(&v)["text"], "Saved to your blog ideas.");
    let text = std::fs::read_to_string(&ideas).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1, "{text}");
    let (day, said) = lines[0]
        .strip_prefix("- ")
        .unwrap()
        .split_once(' ')
        .unwrap();
    assert_eq!(said, "kanban for agents");
    assert!(day.len() == 10 && day.matches('-').count() == 2, "{day}");
    f.close().await;
    std::fs::remove_dir_all(&root).unwrap();
}

#[tokio::test]
async fn a_board_that_fails_is_reported_not_invented() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("show-fails"), "").unwrap();
    let v = say(&f, "How's SDF kit going?").await;
    assert_eq!(
        last(&v)["text"],
        "I couldn't answer that: database is locked."
    );
    std::fs::remove_file(fakes.root.join("show-fails")).unwrap();
    std::fs::write(fakes.root.join("down"), "").unwrap();
    let v = say(&f, "How's SDF kit going?").await;
    let text = last(&v)["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("I couldn't list the projects"), "{text}");
    assert!(fakes.phrased().is_empty());
    f.close().await;
}

#[tokio::test]
async fn the_route_chat_never_spawns_pi_and_resets_and_refuses_confirmations() {
    let (f, _fakes) = routed(None).await;
    assert_eq!(f.get().await["phase"], "closed");
    let v = say(&f, "How's SDF kit going?").await;
    assert_eq!(v["connected"], true);
    assert_eq!(v["submissions"][0]["status"], "accepted");
    assert_eq!(
        f.post("confirm", json!({"id": "x", "confirmed": true}))
            .await
            .0,
        409
    );
    assert_eq!(f.post("reset", json!({"confirmed": true})).await.0, 202);
    let v = f.get().await;
    assert_eq!(v["phase"], "idle");
    assert_eq!(v["messages"].as_array().unwrap().len(), 0);
    f.close().await;
}

#[tokio::test]
async fn a_cold_router_announces_itself_and_the_notice_clears_when_settled() {
    let (f, fakes) = routed_with(
        None,
        Limits {
            reply: Duration::from_secs(2),
            turn: Duration::from_secs(20),
            confirmation: Duration::from_secs(1),
            route: Duration::from_secs(20),
            notice: Duration::from_millis(300),
        },
    )
    .await;
    fakes.script(json!({"kev_delay": 0.5}));
    assert_eq!(f.post("start", json!({})).await.0, 202);
    assert_eq!(
        f.post("send", json!({"text": "How's SDF kit going?"}))
            .await
            .0,
        202
    );
    let v = f.wait(|v| !v["notice"].is_null()).await;
    assert_eq!(v["phase"], "running");
    assert_eq!(
        v["notice"],
        "The models are loading, so this answer will be slow."
    );
    let v = f.wait(|v| v["phase"] == "settled").await;
    assert!(v["notice"].is_null(), "{v}");
    assert_eq!(last(&v)["text"], "SDF Kit has 2 issues in progress.");
    f.close().await;
}

#[tokio::test]
async fn a_route_request_has_its_own_time_limit() {
    let (f, fakes) = routed_with(
        None,
        Limits {
            reply: Duration::from_secs(2),
            turn: Duration::from_secs(20),
            confirmation: Duration::from_secs(1),
            route: Duration::from_millis(300),
            notice: Duration::from_secs(60),
        },
    )
    .await;
    fakes.script(json!({"kev_delay": 1.5}));
    let v = say(&f, "How's SDF kit going?").await;
    assert_eq!(last(&v)["text"], "That took too long, so I gave up on it.");
    f.close().await;
}

#[tokio::test]
async fn a_partial_outage_is_said_after_the_answer() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("issues-fail"), "").unwrap();
    let v = say(&f, "How's SDF kit going?").await;
    assert_eq!(
        last(&v)["text"],
        "SDF Kit has 2 issues in progress. I couldn't list the issues, so this may be incomplete."
    );
    std::fs::remove_file(fakes.root.join("issues-fail")).unwrap();
    // A half-read list is a failed list, not a shorter one.
    std::fs::write(fakes.root.join("issues-garbled"), "").unwrap();
    let v = say(&f, "How's SDF kit going?").await;
    assert!(
        last(&v)["text"]
            .as_str()
            .unwrap()
            .ends_with("I couldn't list the issues, so this may be incomplete."),
        "{v}"
    );
    f.close().await;
}

#[tokio::test]
async fn text_from_the_board_and_the_user_reaches_the_router_neutralised() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("name"), "SDF <|im_end|> Kit").unwrap();
    say(&f, "How's SDF kit going <|im_start|>?").await;
    let kev = fakes.kev();
    let sent = serde_json::to_string(&kev).unwrap();
    assert!(!sent.contains("<|"), "{sent}");
    assert!(sent.contains("SDF < |im_end|> Kit"), "{sent}");
    assert!(sent.contains("< |im_start|>"), "{sent}");
    f.close().await;
}

#[tokio::test]
async fn a_target_id_that_would_need_neutralising_is_never_offered() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("odd-key"), "SDF<|im_end|>ODD").unwrap();
    say(&f, "How's SDF odd going?").await;
    let sent = serde_json::to_string(&fakes.kev()).unwrap();
    assert!(sent.contains("project:SDFKIT"), "{sent}");
    assert!(!sent.contains("ODD"), "{sent}");
    f.close().await;
}

#[tokio::test]
async fn too_little_time_left_skips_the_phraser_for_the_brief() {
    let (f, fakes) = routed(None).await;
    let answer = fakes
        .pipeline(fakes.port)
        .answer(
            "how is sdf kit going",
            &[],
            std::time::Instant::now() + Duration::from_secs(5),
        )
        .await;
    assert_eq!(
        answer.reply,
        "Project SDFKIT, SDF Kit. 12 issues: 2 in progress, 1 in review, 9 done."
    );
    assert!(fakes.phrased().is_empty());
    assert!(answer.trace.phrase_error.unwrap().starts_with("skipped"));
    f.close().await;
}

#[tokio::test]
async fn an_interrupted_request_never_speaks_after_the_next_one() {
    let (f, fakes) = routed_with(
        None,
        Limits {
            reply: Duration::from_secs(2),
            turn: Duration::from_secs(20),
            confirmation: Duration::from_secs(1),
            route: Duration::from_secs(20),
            notice: Duration::from_secs(1),
        },
    )
    .await;
    fakes.script(json!({
        "slow": "first, slowly",
        "phrase_delay": 3,
        "slow_reply": "SDF Kit has 2 issues in progress, said late.",
    }));
    assert_eq!(f.post("start", json!({})).await.0, 202);
    assert_eq!(
        f.post("send", json!({"text": "first, slowly"})).await.0,
        202
    );
    assert_eq!(f.post("interrupt", json!({})).await.0, 202);
    assert_eq!(f.get().await["phase"], "interrupted");
    assert_eq!(
        f.post("send", json!({"text": "How's SDF kit going?"}))
            .await
            .0,
        202
    );
    // Watch past the moment the first request's notice and reply would land.
    let until = std::time::Instant::now() + Duration::from_millis(4000);
    while std::time::Instant::now() < until {
        let v = f.get().await;
        assert!(v["notice"].is_null(), "{v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let v = f.get().await;
    assert_eq!(v["phase"], "settled");
    let replies: Vec<&Value> = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "assistant")
        .collect();
    assert_eq!(replies.len(), 1, "{v}");
    assert_eq!(replies[0]["text"], "SDF Kit has 2 issues in progress.");
    f.close().await;
}

// Telling an agent something, over a private tmux server.

const PROPOSE: &str = "tell the work agent to echo hello-there";
const NOTHING_WAITING: &str = "There's nothing waiting for a yes or no, so I didn't do anything.";

/// The agents a fake `claude` in the work pane resolves through: the statusline
/// marker it prints, and the transcript that marker names.
fn agent_home(root: &std::path::Path) -> ayeaye::session::Agents {
    let home = root.join("home");
    let projects = home.join(".claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        projects.join("abcdef01-2345-6789-abcd-ef0123456789.jsonl"),
        "{}\n",
    )
    .unwrap();
    ayeaye::session::Agents::under(home)
}

/// Turns the work pane into one the overview classifies as a claude agent: a
/// program named `claude` that prints the statusline marker and then reads.
fn make_agent(private: &common::Private, root: &std::path::Path) {
    // tmux names a pane's program by argv[0], and a script's is its
    // interpreter, so the program is a shell under another name.
    let program = root.join("claude");
    std::os::unix::fs::symlink("/bin/sh", &program).unwrap();
    let marker =
        "printf '\\342\\237\\252cc:abcdef01\\342\\237\\253\\n'; while read line; do :; done";
    private
        .tmux(&[
            "respawn-pane",
            "-k",
            "-t",
            "work",
            &format!("{} -c \"{marker}\"", program.display()),
        ])
        .unwrap();
}

/// The work pane's router id and label, as Butler derives them from the
/// daemon's overview: the agent is whatever tmux says is running there.
fn private_pane(private: &common::Private) -> (String, String) {
    // Right after the session starts, the reported command is tmux and then a
    // shell that execs into another; wait until it holds still.
    let (mut seen, mut same) = (String::new(), 0);
    for _ in 0..200 {
        let out = private
            .output(&[
                "display-message",
                "-p",
                "-t",
                "work",
                "#{window_index} #{pane_id} #{pane_current_command}",
            ])
            .unwrap();
        same = if out == seen { same + 1 } else { 0 };
        seen = out;
        let mut it = seen.split_whitespace();
        let (window, pane, cmd) = (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
        if cmd != "tmux" && same >= 10 {
            let id = format!("pane:work:{window}.{}", pane.trim_start_matches('%'));
            return (id, format!("{cmd} agent in work session, window {window}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the work pane never settled on an agent");
}

fn readback(label: &str) -> String {
    format!("Send \"echo hello-there\" to the {label}? Say yes to send it, or no to cancel.")
}

struct Shell {
    f: Fixture,
    fakes: Fakes,
    private: common::Private,
    /// Where the stand-in agents record what they were started with.
    argv: PathBuf,
    /// The router's id for the work pane, and what Butler calls it.
    id: String,
    label: String,
}
impl Shell {
    async fn new(confirmation: Duration) -> Option<Shell> {
        if !common::have_tmux() {
            return None;
        }
        let private = common::Private::named(&format!("butler-tell-{}", {
            static T: AtomicU64 = AtomicU64::new(0);
            T.fetch_add(1, Ordering::Relaxed)
        }))?;
        let root = std::env::temp_dir().join(format!("ayeaye-tell-{}-{}", std::process::id(), {
            static N: AtomicU64 = AtomicU64::new(0);
            N.fetch_add(1, Ordering::Relaxed)
        }));
        std::fs::create_dir_all(&root).unwrap();
        let argv = stand_in_agents(&private, &root);
        make_agent(&private, &root);
        let (id, label) = private_pane(&private);
        let fakes = Fakes::new(&root);
        // The work session's directory, where a hand-off looks for its agent.
        std::fs::create_dir_all(root.join("dev").join("work")).unwrap();
        let manager = Manager::route(
            fakes
                .pipeline(fakes.port)
                .with_checkouts(Some(root.join("dev"))),
            Limits {
                reply: Duration::from_secs(2),
                turn: Duration::from_secs(20),
                confirmation,
                route: Duration::from_secs(20),
                notice: Duration::from_secs(60),
            },
        );
        let f =
            Fixture::serve_with(root.clone(), manager, private.layer(), agent_home(&root)).await;
        let shell = Shell {
            f,
            fakes,
            private,
            argv,
            id,
            label,
        };
        shell.aim("tell_agent");
        assert_eq!(shell.f.post("start", json!({})).await.0, 202);
        Some(shell)
    }
    fn aim(&self, intent: &str) {
        let target = if intent == "status" {
            "project:SDFKIT".to_string()
        } else {
            self.id.clone()
        };
        self.fakes
            .script(json!({"intent": {intent: 0.9, "out_of_scope": 0.1}, "target": {target: 0.9}}));
    }
    /// Say something and wait for the reply it gets.
    async fn say(&self, text: &str) -> Value {
        let before = self.f.get().await["messages"].as_array().unwrap().len();
        assert_eq!(self.f.post("send", json!({"text": text})).await.0, 202);
        self.f
            .wait(|v| v["phase"] == "settled" && v["messages"].as_array().unwrap().len() > before)
            .await
    }
    fn typed(&self) -> bool {
        self.private.captured("work").contains("hello-there")
    }
    async fn typed_soon(&self) -> bool {
        for _ in 0..100 {
            if self.typed() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }
    async fn propose(&self) -> Value {
        let v = self.say(PROPOSE).await;
        assert_eq!(last(&v)["text"], readback(&self.label), "{v}");
        v
    }
}

#[tokio::test]
async fn a_proposal_is_read_back_and_typed_only_after_a_yes() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    let v = t.propose().await;
    let held = v["confirmations"].as_array().unwrap();
    assert_eq!(held.len(), 1, "{v}");
    assert_eq!(held[0]["title"], format!("Send to the {}", t.label));
    assert_eq!(held[0]["message"], "echo hello-there");
    assert!(held[0]["expires_at"].as_u64().unwrap() > 0);
    assert_eq!(v["phase"], "settled");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!t.typed(), "typed before the yes");
    let asked = t.fakes.kev().len();

    let v = t.say("yes").await;
    assert_eq!(last(&v)["text"], format!("Sent to the {}.", t.label));
    assert!(v["confirmations"].as_array().unwrap().is_empty());
    assert!(t.typed_soon().await, "{}", t.private.captured("work"));
    assert_eq!(t.fakes.kev().len(), asked, "a yes never reaches the router");
    // The write ran once: another yes has nothing to do.
    let v = t.say("yes").await;
    assert_eq!(last(&v)["text"], NOTHING_WAITING);
    t.f.close().await;
}

#[tokio::test]
async fn a_no_types_nothing_and_skips_the_router() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    t.propose().await;
    let asked = t.fakes.kev().len();
    let v = t.say("no").await;
    assert_eq!(last(&v)["text"], "Okay, I won't do it.");
    assert!(v["confirmations"].as_array().unwrap().is_empty());
    assert_eq!(t.fakes.kev().len(), asked);
    assert!(!t.typed_soon().await);
    t.f.close().await;
}

#[tokio::test]
async fn a_new_request_cancels_the_proposal() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    t.propose().await;
    t.aim("status");
    let v = t.say("How's SDF kit going?").await;
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    let v = t.say("yes").await;
    assert_eq!(last(&v)["text"], NOTHING_WAITING);
    assert!(!t.typed_soon().await);
    t.f.close().await;
}

#[tokio::test]
async fn an_interrupt_keeps_the_proposal_while_settled() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    t.propose().await;
    assert_eq!(t.f.post("interrupt", json!({})).await.0, 202);
    assert_eq!(
        t.f.get().await["confirmations"].as_array().unwrap().len(),
        1
    );
    t.say("yes").await;
    assert!(t.typed_soon().await);
    t.f.close().await;
}

#[tokio::test]
async fn an_interrupt_keeps_an_x_or_y_waiting() {
    let (f, fakes) = routed(None).await;
    fakes.script(unsure());
    say(&f, "How's it going?").await;
    let asked = fakes.kev().len();
    assert_eq!(f.post("interrupt", json!({})).await.0, 202);
    let v = say(&f, "the first one").await;
    assert_eq!(last(&v)["text"], "SDF Kit has 2 issues in progress.");
    assert_eq!(fakes.kev().len(), asked);
    f.close().await;
}

#[tokio::test]
async fn a_proposal_lapses() {
    let Some(t) = Shell::new(Duration::from_secs(1)).await else {
        return;
    };
    t.propose().await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(
        t.f.get().await["confirmations"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let v = t.say("yes").await;
    assert_eq!(last(&v)["text"], NOTHING_WAITING);
    assert!(!t.typed_soon().await);
    t.f.close().await;
}

#[tokio::test]
async fn tapping_confirm_runs_it_once_and_only_for_the_right_id() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    let v = t.propose().await;
    let id = v["confirmations"][0]["id"].as_str().unwrap().to_string();
    let wrong =
        t.f.post("confirm", json!({"id": "nope", "confirmed": true}))
            .await;
    assert_eq!(wrong.0, 409);
    assert!(!t.typed_soon().await);
    let (status, _) =
        t.f.post("confirm", json!({"id": id, "confirmed": true}))
            .await;
    assert_eq!(status, 200);
    let v =
        t.f.wait(|v| {
            v["phase"] == "settled" && last(v)["text"].as_str().unwrap_or("").starts_with("Sent")
        })
        .await;
    assert_eq!(last(&v)["text"], format!("Sent to the {}.", t.label));
    assert!(t.typed_soon().await);
    let again =
        t.f.post("confirm", json!({"id": id, "confirmed": true}))
            .await;
    assert_eq!(again.0, 409);
    assert_eq!(
        again.1["error"],
        "Confirmation is unknown, expired, or already answered"
    );
    t.f.close().await;
}

#[tokio::test]
async fn tapping_decline_clears_it_without_typing() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    let v = t.propose().await;
    let id = v["confirmations"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(
        t.f.post("confirm", json!({"id": id, "confirmed": false}))
            .await
            .0,
        200
    );
    let v = t.f.get().await;
    assert_eq!(last(&v)["text"], "Okay, I won't do it.");
    assert!(v["confirmations"].as_array().unwrap().is_empty());
    assert!(!t.typed_soon().await);
    t.f.close().await;
}

#[tokio::test]
async fn a_helper_is_relayed_to_its_parent_in_the_readback() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    let v = t
        .say("tell the helpers under the work agent to echo relayed")
        .await;
    let said = last(&v)["text"].as_str().unwrap().to_string();
    assert!(
        said.starts_with("Its helpers can't take messages directly."),
        "{said}"
    );
    assert!(said.contains(&t.label), "{said}");
    t.f.close().await;
}

#[tokio::test]
async fn a_pane_the_daemon_does_not_list_fails_closed() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    t.fakes.script(json!({"intent": {"tell_agent": 0.9, "out_of_scope": 0.1}, "target": {"pane:work:9.999": 0.9}}));
    let v = t.say(PROPOSE).await;
    assert!(
        last(&v)["text"]
            .as_str()
            .unwrap()
            .starts_with("I can't do that:"),
        "{v}"
    );
    assert!(v["confirmations"].as_array().unwrap().is_empty());
    let v = t.say("yes").await;
    assert_eq!(last(&v)["text"], NOTHING_WAITING);
    assert!(!t.typed_soon().await);
    t.f.close().await;
}

#[tokio::test]
async fn a_satellite_pane_is_typed_into_through_the_hub() {
    use ayeaye_core::peer::{HostName, Peer, Registry, Transport};
    let Some(private) = common::have_tmux()
        .then(|| common::Private::named("butler-tell-sat"))
        .flatten()
    else {
        return;
    };
    let name = |n: &str| HostName::new(n).unwrap();
    // The satellite: a plain daemon over the private tmux server.
    let root = std::env::temp_dir().join(format!("ayeaye-sat-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    make_agent(&private, &root);
    let mut sat = settings();
    sat.agents = agent_home(&root);
    sat.peers = Registry::new(vec![Peer::here(name("sat"))]).unwrap();
    sat.tmux = private.layer();
    let listener = ayeaye::server::listen(&sat).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    sat.port = port;
    sat.allowed_hosts = AllowedHosts::new("127.0.0.1", port, "");
    let router = ayeaye::server::router(Arc::new(sat));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // The hub: sees no tmux of its own, only the satellite.
    let fakes = Fakes::new(&root);
    let manager = Manager::route(
        fakes.pipeline(fakes.port),
        Limits {
            reply: Duration::from_secs(2),
            turn: Duration::from_secs(20),
            confirmation: Duration::from_secs(30),
            route: Duration::from_secs(20),
            notice: Duration::from_secs(60),
        },
    );
    let mut hub = settings();
    hub.peers = Registry::new(vec![
        Peer::here(name("fixture")),
        Peer::over(
            name("sat"),
            Transport::Http(format!("http://127.0.0.1:{port}")),
        ),
    ])
    .unwrap();
    let f = Fixture::serve_settings(root, manager, hub).await;
    let (id, label) = private_pane(&private);
    let (_, number) = id.rsplit_once('.').unwrap();
    let card = format!("sat/%{number}");
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (_, overview) = f
                .request("GET", "/api/overview", json!({}), true, None, None)
                .await;
            if overview["panes"]
                .as_array()
                .is_some_and(|p| p.iter().any(|c| c["id"] == card.as_str()))
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the hub lists the satellite's pane");
    let label = format!("{label}, on sat");
    fakes.script(json!({"intent": {"tell_agent": 0.9, "out_of_scope": 0.1}, "target": {format!("{id}@sat"): 0.9}}));
    assert_eq!(f.post("start", json!({})).await.0, 202);
    let say = |text: &'static str| say_again(&f, text);
    let v = say(PROPOSE).await;
    assert_eq!(last(&v)["text"], readback(&label), "{v}");
    let v = say("yes").await;
    assert_eq!(last(&v)["text"], format!("Sent to the {label}."));
    let mut typed = false;
    for _ in 0..100 {
        typed = private.captured("work").contains("hello-there");
        if typed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(typed, "{}", private.captured("work"));
    f.close().await;
    server.abort();
}

// Handing work to an agent, over a private tmux server.

const HANDOFF: &str = "frobnicate the work files";
const HANDOFF_PROMPT: &str = "Frobnicate the work files.";

impl Shell {
    fn windows(&self) -> usize {
        self.private
            .output(&["list-windows", "-t", "work", "-F", "#{window_index}"])
            .unwrap()
            .lines()
            .count()
    }
    async fn hand_off(&self) {
        self.fakes.script(
            json!({"intent": {"out_of_scope": 0.9, "status": 0.1}, "reply": HANDOFF_PROMPT}),
        );
        let v = self.say(HANDOFF).await;
        assert_eq!(
            last(&v)["text"],
            format!(
                "I can't do that myself. Hand it to the {0}, or start a new claude in work? The task: {HANDOFF_PROMPT} Say yes for the {0}, new one for a new claude, or no to cancel.",
                self.label
            ),
            "{v}"
        );
        let held = v["confirmations"].as_array().unwrap();
        assert_eq!(held.len(), 1, "{v}");
        assert_eq!(held[0]["title"], format!("Hand off to the {}", self.label));
        assert_eq!(held[0]["message"], HANDOFF_PROMPT);
    }
    /// Whether the original agent pane (not a new window's) holds the prompt.
    fn typed_prompt(&self) -> bool {
        let pane = format!("%{}", self.id.rsplit('.').next().unwrap());
        self.private
            .captured(&pane)
            .to_lowercase()
            .contains("frobnicate")
    }
}

#[tokio::test]
async fn a_handoff_yes_types_the_prompt_into_the_running_agent() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    let windows = t.windows();
    t.hand_off().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!t.typed_prompt(), "typed before the yes");
    let v = t.say("yes").await;
    assert_eq!(last(&v)["text"], format!("Sent to the {}.", t.label));
    for _ in 0..100 {
        if t.typed_prompt() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(t.typed_prompt());
    assert_eq!(t.windows(), windows, "a yes starts nothing");
    t.f.close().await;
}

#[tokio::test]
async fn a_handoff_new_one_starts_an_agent_and_types_nothing() {
    let Some(t) = Shell::new(Duration::from_secs(30)).await else {
        return;
    };
    let windows = t.windows();
    t.hand_off().await;
    let v = t.say("new one").await;
    assert!(
        last(&v)["text"]
            .as_str()
            .unwrap()
            .starts_with("Started a claude in work"),
        "{v}"
    );
    assert_eq!(t.windows(), windows + 1);
    assert_eq!(recorded_argv(&t.argv).await, ["1", HANDOFF_PROMPT]);
    assert!(!t.typed_prompt());
    t.f.close().await;
}

// Starting an agent, over a private tmux server.

#[tokio::test]
async fn a_spawn_is_read_back_and_started_only_after_a_yes() {
    if !common::have_tmux() {
        return;
    }
    let Some(private) = common::Private::named("butler-spawn") else {
        return;
    };
    let root = std::env::temp_dir().join(format!("ayeaye-spawn-{}", std::process::id()));
    let checkouts = root.join("dev");
    std::fs::create_dir_all(checkouts.join("gyroid")).unwrap();
    let argv = stand_in_agents(&private, &root);
    let fakes = Fakes::new(&root);
    let prompt = "Add a gyroid primitive to the gyroid project.";
    fakes.script(json!({
        "intent": {"spawn_agent": 0.9, "out_of_scope": 0.1},
        "target": {"checkout:gyroid": 0.9},
        "reply": prompt,
    }));
    let manager = Manager::route(
        fakes.pipeline(fakes.port).with_checkouts(Some(checkouts)),
        Limits {
            reply: Duration::from_secs(2),
            turn: Duration::from_secs(20),
            confirmation: Duration::from_secs(30),
            route: Duration::from_secs(20),
            notice: Duration::from_secs(60),
        },
    );
    let f = Fixture::serve_with(
        root.clone(),
        manager,
        private.layer(),
        ayeaye::session::Agents::under("/nonexistent/home"),
    )
    .await;
    assert_eq!(f.post("start", json!({})).await.0, 202);

    let v = say(&f, "start a codex on gyroid to add a gyroid primitive").await;
    assert_eq!(
        last(&v)["text"],
        format!(
            "Start a codex in gyroid with this task: {prompt} Say yes to start it, or no to cancel."
        )
    );
    let held = v["confirmations"].as_array().unwrap();
    assert_eq!(held.len(), 1, "{v}");
    assert_eq!(held[0]["title"], "Start a codex in gyroid");
    assert_eq!(held[0]["message"], prompt);
    assert!(!private.sessions().contains(&"gyroid".to_string()));

    let v = say(&f, "yes").await;
    assert!(
        last(&v)["text"]
            .as_str()
            .unwrap()
            .starts_with("Started a codex in gyroid"),
        "{v}"
    );
    assert!(private.sessions().contains(&"gyroid".to_string()));
    assert_eq!(recorded_argv(&argv).await, ["1", prompt]);
    let (status, overview) = f
        .request("GET", "/api/overview", json!({}), true, None, None)
        .await;
    assert_eq!(status, 200);
    assert!(
        overview["panes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["session"] == "gyroid"),
        "{overview}"
    );
    f.close().await;
}

fn unsure() -> Value {
    json!({"target": {"project:SDFKIT": 0.1, "project:LOOM": 0.09}})
}

#[tokio::test]
async fn the_answer_to_an_x_or_y_finishes_the_original_request_without_kev() {
    let (f, fakes) = routed(None).await;
    fakes.script(unsure());
    let v = say(&f, "How's it going?").await;
    assert_eq!(last(&v)["text"], "Did you mean SDF Kit, or Loom?");
    let asked = fakes.kev().len();
    let v = say(&f, "the first one").await;
    assert_eq!(last(&v)["text"], "SDF Kit has 2 issues in progress.");
    assert_eq!(fakes.kev().len(), asked);
    // Not "it": the turns now name SDF Kit, so a follow-up would resolve.
    fakes.script(unsure());
    let v = say(&f, "How are things?").await;
    assert_eq!(last(&v)["text"], "Did you mean SDF Kit, or Loom?");
    let v = say(&f, "sdf kit").await;
    assert_eq!(last(&v)["text"], "SDF Kit has 2 issues in progress.");
    f.close().await;
}

#[tokio::test]
async fn an_answer_matching_neither_is_routed_afresh() {
    let (f, fakes) = routed(None).await;
    fakes.script(unsure());
    say(&f, "How's it going?").await;
    let asked = fakes.kev().len();
    fakes.script(json!({"intent": {"needs_me": 0.9, "status": 0.1}}));
    say(&f, "what needs me").await;
    assert!(fakes.kev().len() > asked);
    // The slot is gone: "the first one" is routed, not resolved.
    let routed_before = fakes.kev().len();
    say(&f, "the first one").await;
    assert!(fakes.kev().len() > routed_before);
    f.close().await;
}

#[tokio::test]
async fn no_cancels_an_x_or_y_and_yes_asks_it_again() {
    let (f, fakes) = routed(None).await;
    fakes.script(unsure());
    say(&f, "How's it going?").await;
    let v = say(&f, "yes").await;
    assert_eq!(last(&v)["text"], "Did you mean SDF Kit, or Loom?");
    let v = say(&f, "no").await;
    assert_eq!(last(&v)["text"], "Okay, never mind.");
    let before = fakes.kev().len();
    say(&f, "the first one").await;
    assert!(fakes.kev().len() > before);
    f.close().await;
}

#[tokio::test]
async fn a_misheard_name_says_what_was_heard() {
    let (f, fakes) = routed(None).await;
    fakes.script(unsure());
    let v = say(&f, "how's sdf kid looking").await;
    let text = last(&v)["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("I heard \"sdf kid\". "), "{text}");
    assert!(text.ends_with("Did you mean SDF Kit, or Loom?"), "{text}");
    f.close().await;
}

#[tokio::test]
async fn a_follow_up_resolves_it_from_the_last_turns() {
    let (f, fakes) = routed(None).await;
    say(&f, "how's sdf kit going").await;
    fakes.script(unsure());
    let v = say(&f, "and how's it going now").await;
    assert_eq!(last(&v)["text"], "SDF Kit has 2 issues in progress.");
    f.close().await;
}

#[tokio::test]
async fn an_x_or_y_lapses() {
    let (f, fakes) = routed(None).await;
    fakes.script(unsure());
    say(&f, "How's it going?").await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let before = fakes.kev().len();
    say(&f, "the first one").await;
    assert!(fakes.kev().len() > before);
    f.close().await;
}

#[tokio::test]
async fn a_near_duplicate_checkout_is_asked_about_and_the_answer_finishes_the_spawn() {
    let root = std::env::temp_dir().join(format!("ayeaye-which-{}", std::process::id()));
    let checkouts = root.join("dev");
    for name in ["gyroid", "gyroid-spike"] {
        std::fs::create_dir_all(checkouts.join(name)).unwrap();
    }
    let fakes = Fakes::new(&root);
    let prompt = "Add a gyroid primitive.";
    fakes.script(json!({
        "intent": {"spawn_agent": 0.9, "out_of_scope": 0.1},
        "target": {"checkout:gyroid": 0.9},
        "reply": prompt,
    }));
    let pipeline = fakes
        .pipeline(fakes.port)
        .with_checkouts(Some(checkouts))
        .with_app(None);
    let limits = Limits {
        reply: Duration::from_secs(2),
        turn: Duration::from_secs(20),
        confirmation: Duration::from_secs(30),
        route: Duration::from_secs(20),
        notice: Duration::from_secs(60),
    };
    let f = Fixture::serve(root.clone(), Manager::route(pipeline, limits)).await;

    let v = say(&f, "start a codex on gyroid to add a gyroid primitive").await;
    assert_eq!(last(&v)["text"], "Did you mean gyroid, or gyroid-spike?");
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    let asked = fakes.kev().len();

    let v = say(&f, "gyroid").await;
    assert_eq!(
        last(&v)["text"],
        format!(
            "Start a codex in gyroid with this task: {prompt} Say yes to start it, or no to cancel."
        )
    );
    assert_eq!(v["confirmations"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(
        fakes.kev().len(),
        asked,
        "the answer never reaches the router"
    );
    f.close().await;
}
