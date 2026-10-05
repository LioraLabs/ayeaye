//! Real HTTP/router/process boundary; no live Pi, model, tmux or home files.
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
                    model: "configured-qwen".into(),
                    pi: pi.display().to_string(),
                    homelab: String::new(),
                },
                root: butler,
                executable: "/isolated/ayeaye".into(),
                ntfy: None,
                ideas: None,
            },
            Limits {
                reply: Duration::from_secs(2),
                turn: Duration::from_secs(3),
                confirmation: Duration::from_millis(800),
            },
        );
        let mut settings = settings();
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
