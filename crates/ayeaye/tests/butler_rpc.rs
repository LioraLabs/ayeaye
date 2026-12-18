//! Real HTTP/router/process boundary; no live model or home files.
use ayeaye::butler::Settings as ButlerSettings;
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

struct Fixture {
    root: PathBuf,
    port: u16,
    manager: Arc<Manager>,
    server: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn serve(root: PathBuf, manager: Arc<Manager>) -> Self {
        Self::serve_with(
            root,
            manager,
            ayeaye::session::Agents::under("/nonexistent/home"),
        )
        .await
    }
    async fn serve_with(
        root: PathBuf,
        manager: Arc<Manager>,
        agents: ayeaye::session::Agents,
    ) -> Self {
        let mut settings = settings();
        settings.tuios = ayeaye::tuios::Tuios::spelled(
            &["/nonexistent/tuios"],
            std::time::Duration::from_secs(1),
        );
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
        tuios: ayeaye::tuios::Tuios::spelled(
            &["/nonexistent/tuios"],
            std::time::Duration::from_secs(1),
        ),
        agents: ayeaye::session::Agents::under("/nonexistent/home"),
        cliban: ayeaye::cliban::Cliban::new("/nonexistent/cliban".into()),
        voice: Arc::new(ayeaye::dictate::Voice::new(
            ayeaye_core::model::settings::ModelSettings::resolve(|_| None, "").unwrap(),
            Default::default(),
            "/nonexistent/converter".into(),
            ayeaye::swap::Swap::at("127.0.0.1:1").unwrap(),
        )),
        store: None,
        push: None,
        ramble: Default::default(),
        drops: Default::default(),
        drops_dir: None,
        summaries: Arc::new(Mutex::new(ayeaye::overview::SummaryCache::new())),
        notify_states: ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
        pr_watch: None,
        satellite: false,
    }
}

// A fake llama-swap and a fake cliban.

const SWAP: &str = r#"
import json,sys,time,pathlib
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
root=pathlib.Path(sys.argv[1])
def conf():
 return json.loads((root/'route.json').read_text()) if (root/'route.json').exists() else {}
class H(BaseHTTPRequestHandler):
 def log_message(self,*a):pass
 def do_GET(self):
  result={'panes':[]} if self.path=='/api/overview' else conf().get('projects',{}) if self.path.startswith('/api/projects?q=') else {}
  data=json.dumps(result).encode()
  self.send_response(200);self.send_header('Content-Length',str(len(data)));self.end_headers();self.wfile.write(data)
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
  elif 'tools' in body:
   log=root/'loop.jsonl'
   n=len(log.read_text().splitlines()) if log.exists() else 0
   with open(log,'a') as f:f.write(json.dumps(body)+'\n')
   script=c.get('loop',[])
   if n>=len(script):
    self.send_response(500);self.send_header('Content-Length','0');self.end_headers();return
   reply={'choices':[{'message':dict(role='assistant',**script[n])}],'usage':{'prompt_tokens':1234}}
  else:
   with open(root/'phrase.jsonl','a') as f:f.write(json.dumps(body)+'\n')
   said=c.get('grammar_reply') if 'grammar' in body and 'grammar_reply' in c else c.get('reply','SDF Kit has 2 issues in progress.')
   if 'response_format' in body:
    fields=body['response_format']['json_schema']['schema']['properties']
    said=json.dumps(c['second' if 'target' in fields else 'first'])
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
 if '--all' in a and a[a.index('-p')+1]=='*':
  print('{"key":"PROJ-7","status":"in-progress","title":"Pan the canvas"}')
  if (root/'review-issue').exists():print('{"key":"PROJ-9","status":"in-review","title":"Launch post"}')
  print('{"key":"PROJ-8","status":"in-progress","archived":true,"title":"Shelved idea"}');print('{"key":"PROJ-40","status":"done","title":"Old crash"}');print('{"key":"PROJ-42","status":"done","title":"Old crash"}')
elif a[:1]==['activity']:
 with open(root/'activity.log','a') as f:f.write(json.dumps(a)+'\n')
 print(json.dumps({'kind':'completed','key':'PROJ-1','project':'PROJ','title':'Activity '+' '.join(a[1:])}))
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

/// A tuios that is a script: it logs each call one word per line, ended by a
/// `---` line, and answers from the fixtures. `agents` is what `list-agents`
/// prints: a fixture name, or `None` for an empty list.
fn fake_tuios(root: &std::path::Path, agents: Option<&str>) -> (ayeaye::tuios::Tuios, PathBuf) {
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tuios");
    let fx = |name: &str| fixtures.join(name).display().to_string();
    let log = root.join("tuios.log");
    let listing = match agents {
        Some(name) => format!("cat '{}'", fx(name)),
        None => "echo '{\"success\":true,\"agents\":[]}'".to_string(),
    };
    let script = root.join("tuios");
    write_executable(
        &script,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\necho --- >> '{}'\ncase \"$1\" in\n  list-agents) {listing} ;;\n  list-attention) echo '{{\"success\":true,\"items\":[]}}' ;;\n  start-agent) cat '{}' ;;\n  delegate) cat '{}' ;;\nesac\n",
            log.display(),
            log.display(),
            fx("start-agent.json"),
            fx("delegate.json"),
        ),
    );
    let tuios = ayeaye::tuios::Tuios::spelled(&[script.to_str().unwrap()], Duration::from_secs(5));
    (tuios, log)
}

/// Every call the fake tuios logged, one word per element, except the
/// overview's read-only `list-agents`, `list-attention` and `peek-prompt`.
fn tuios_calls(log: &std::path::Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.split("\n---\n")
        .map(|call| call.lines().map(str::to_string).collect::<Vec<_>>())
        .filter(|call| {
            call.first().is_some_and(|verb| {
                !["list-agents", "list-attention", "peek-prompt"].contains(&verb.as_str())
            })
        })
        .collect()
}

/// The start-agent or delegate calls: the ones that make a pane.
fn tuios_starts(log: &std::path::Path) -> Vec<Vec<String>> {
    tuios_calls(log)
        .into_iter()
        .filter(|call| call[0] == "start-agent" || call[0] == "delegate")
        .collect()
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
    /// The tool-bearing requests the fake phraser saw, in order.
    fn looped(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("loop.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    /// The logged turns, in order.
    fn logged_turns(&self) -> Vec<Value> {
        std::fs::read_to_string(self.root.join("state/butler/turns.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|t| t["event"] == "turn")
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
        confirmation: Duration::from_secs(1),
        route: Duration::from_secs(20),
        notice: Duration::from_secs(60),
        ..Limits::default()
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
    let manager = Manager::logged(pipeline, limits, root.join("state/butler/turns.jsonl"));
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
    assert_eq!(request["model"], ayeaye::butler::DEFAULT_PHRASER);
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
async fn every_turn_and_its_outcome_is_logged_for_retraining() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("review-issue"), "").unwrap();
    fakes.script(json!({"intent": {"move_issue": 0.9, "out_of_scope": 0.1}, "target": {"issue:PROJ-9": 0.9}}));
    let turns = fakes.root.join("state/butler/turns.jsonl");

    say(&f, "approve the launch post").await;
    say_again(&f, "no").await;
    let lines: Vec<Value> = std::fs::read_to_string(&turns)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    let turn = &lines[0];
    assert_eq!(turn["event"], "turn");
    assert_eq!(turn["text"], "approve the launch post");
    assert_eq!(turn["resumed"], false);
    assert_eq!(turn["proposed"], true);
    assert_eq!(turn["trace"]["intent"], "move_issue");
    assert_eq!(turn["trace"]["target"], "issue:PROJ-9");
    assert_eq!(turn["trace"]["intents"][0], json!(["move_issue", 0.9]));
    assert!(
        turn["trace"]["shortlist"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "issue:PROJ-9"),
        "{turn}"
    );
    assert!(
        turn["reply"].as_str().unwrap().starts_with("Move PROJ-9"),
        "{turn}"
    );
    assert_eq!(lines[1]["event"], "no");
    assert!(lines[1]["at"].as_u64().unwrap() >= turn["at"].as_u64().unwrap());
    f.close().await;
}

#[tokio::test]
async fn a_request_after_a_silence_starts_a_new_conversation() {
    let (f, fakes) = routed_with(
        None,
        Limits {
            confirmation: Duration::from_secs(30),
            route: Duration::from_secs(20),
            notice: Duration::from_secs(60),
            idle: Duration::from_millis(300),
        },
    )
    .await;
    say(&f, "look up the open montage repo").await;
    say_again(&f, "how is sdf kit going").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    say_again(&f, "How's SDF kit going?").await;

    let turns: Vec<Value> = std::fs::read_to_string(fakes.root.join("state/butler/turns.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(turns.len(), 3, "{turns:?}");
    assert_eq!(turns[1]["stale"], false);
    assert!(!turns[1]["history"].as_array().unwrap().is_empty());
    assert_eq!(turns[2]["stale"], true);
    assert_eq!(turns[2]["history"], json!([]));
    // Neither the router nor the phraser hears the old conversation.
    let state = fakes.kev().last().unwrap()["state"].to_string();
    assert!(!state.contains("montage"), "{state}");
    let phrased = fakes.phrased().last().unwrap()["messages"].to_string();
    assert!(!phrased.contains("montage"), "{phrased}");
    f.close().await;
}

#[tokio::test]
async fn a_ticket_is_read_back_and_made_only_after_a_yes() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"intent": {"capture_issue": 0.9, "out_of_scope": 0.1}, "target": {"project:LOOM": 0.9}, "grammar_reply": r#"{"heard":"Wants a ticket for Loom.","request":"asked","title":"Add a retry to the sender","priority":"medium","milestone":"none","label":"feature"}"#}));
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
            None,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await;
    assert_eq!(answer.reply, "SDF Kit has 2 issues in progress.");
    assert_eq!(answer.trace.intent.as_deref(), Some("status"));
    assert_eq!(answer.trace.target.as_deref(), Some("project:SDFKIT"));
    assert_eq!(answer.trace.prompt_tokens, Some(321));
    let logged = serde_json::to_value(&answer.trace).unwrap();
    assert!(logged.get("brief").is_none() && logged.get("rejected").is_none());
    assert!(answer.trace.total_ms >= answer.trace.route_ms);
    f.close().await;
}

#[tokio::test]
async fn a_ticket_number_said_aloud_is_offered_whatever_its_status() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"target": {"issue:PROJ-42": 0.9}}));
    let answer = fakes
        .pipeline(fakes.port)
        .answer(
            "where does forty two stand",
            &[],
            None,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await;
    assert_eq!(answer.trace.target.as_deref(), Some("issue:PROJ-42"));
    let offered = fakes.kev().last().unwrap()["questions"]["target"]["criteria"].clone();
    assert!(offered.get("issue:PROJ-42").is_some(), "{offered}");
    assert!(offered.get("issue:PROJ-40").is_none(), "{offered}");
    assert!(offered.get("issue:PROJ-7").is_some(), "{offered}");
    assert!(offered.get("issue:PROJ-8").is_none(), "{offered}");
    f.close().await;
}

#[tokio::test]
async fn an_unsure_optional_target_is_read_untargeted_and_asked_before_a_write() {
    let (f, fakes) = routed(None).await;
    let soon = || std::time::Instant::now() + std::time::Duration::from_secs(60);
    fakes.script(json!({
        "intent": {"what_changed": 0.99, "status": 0.01},
        "target": {"project:SDFKIT": 0.34, "none": 0.3, "project:LOOM": 0.2}
    }));
    let answer = fakes
        .pipeline(fakes.port)
        .answer("what changed on sdf kit", &[], None, soon())
        .await;
    assert_eq!(answer.trace.target, None);
    let brief = fakes.phrased().last().unwrap()["messages"][1]["content"].to_string();
    assert!(brief.contains("Activity -p *"), "{brief}");

    let homelab = fakes.root.join("homelab");
    for service in ["backup", "caddy"] {
        let dir = homelab.join("services").join(service);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ctl.sh"), "").unwrap();
    }
    fakes.script(json!({
        "intent": {"homelab_action": 0.99, "out_of_scope": 0.01},
        "target": {"service:backup": 0.58, "none": 0.41, "service:caddy": 0.01}
    }));
    let answer = fakes
        .pipeline(fakes.port)
        .with_homelab(Some(homelab))
        .answer("run the backup runbook", &[], None, soon())
        .await;
    assert_eq!(answer.reply, "Did you mean backup, or caddy?");
    assert!(answer.clarify.is_some() && answer.proposal.is_none());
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
async fn a_rejected_draft_is_traced_with_the_brief_and_the_number() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"reply": "SDF Kit has 7 blocked issues."}));
    let answer = fakes
        .pipeline(fakes.port)
        .answer(
            "how is sdf kit going",
            &[],
            None,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await;
    let t = answer.trace;
    assert_eq!(t.rejected.as_deref(), Some("7"));
    assert_eq!(t.draft.as_deref(), Some("SDF Kit has 7 blocked issues."));
    assert!(t.brief.unwrap().contains("12 issues"));
    f.close().await;
}

#[tokio::test]
async fn a_blank_draft_is_traced_with_the_brief_it_fell_back_to() {
    let (f, fakes) = routed(None).await;
    fakes.script(json!({"reply": "  "}));
    let answer = fakes
        .pipeline(fakes.port)
        .answer(
            "how is sdf kit going",
            &[],
            None,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await;
    assert!(answer.trace.brief.unwrap().contains("12 issues"));
    assert!(answer.trace.rejected.is_none());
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
    // A cancel with nothing pending, whether the yes/no words catch it or the router does.
    let v = say(&f, "Never mind.").await;
    assert_eq!(last(&v)["text"], "Okay.");
    fakes.script(json!({"intent": {"cancel": 0.9, "status": 0.1}}));
    let v = say(&f, "Hold on, don't do that.").await;
    assert_eq!(last(&v)["text"], "Okay.");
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
        confirmation: Duration::from_secs(30),
        route: Duration::from_secs(20),
        notice: Duration::from_secs(60),
        ..Limits::default()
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
async fn a_follow_up_is_answered_from_what_the_last_answer_saw() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("show-fails"), "").unwrap();
    let v = say(&f, "How's SDF kit going?").await;
    assert_eq!(
        last(&v)["text"],
        "I couldn't answer that: database is locked."
    );
    assert!(fakes.phrased().is_empty());
    let brief_of = |fakes: &Fakes| {
        fakes.phrased().last().unwrap()["messages"][1]["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    fakes.script(json!({
        "intent": {"last_answer": 0.95, "status": 0.05},
        "reply": "The second line said second line.",
    }));
    let v = say_again(&f, "what did the error say?").await;
    assert_eq!(last(&v)["text"], "The second line said second line.");
    let sent = brief_of(&fakes);
    assert!(
        sent.contains("Brief:\ndatabase is locked\nsecond line"),
        "{sent}"
    );
    assert!(
        sent.contains("Question:\nwhat did the error say?"),
        "{sent}"
    );
    say_again(&f, "and the first line?").await;
    assert!(brief_of(&fakes).contains("second line"));
    assert_eq!(f.post("reset", json!({"confirmed": true})).await.0, 202);
    say(&f, "what did the error say?").await;
    let sent = brief_of(&fakes);
    assert!(sent.contains("Nothing more was kept"), "{sent}");
    assert!(!sent.contains("second line"), "{sent}");
    f.close().await;
}

#[tokio::test]
async fn an_ask_keeps_the_material_it_asks_about() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("show-fails"), "").unwrap();
    say(&f, "How's SDF kit going?").await;
    fakes.script(json!({"intent": {"last_answer": 0.6, "needs_me": 0.4}}));
    let v = say_again(&f, "say that again in more detail").await;
    assert!(last(&v)["text"].as_str().unwrap().contains('?'), "{v}");
    fakes.script(json!({
        "intent": {"last_answer": 0.95, "status": 0.05},
        "reply": "It said second line.",
    }));
    say_again(&f, "what did the error say?").await;
    let sent = fakes.phrased().last().unwrap()["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(sent.contains("second line"), "{sent}");
    f.close().await;
}

#[tokio::test]
async fn the_chat_resets_and_refuses_confirmations() {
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
            confirmation: Duration::from_secs(1),
            route: Duration::from_secs(20),
            notice: Duration::from_millis(300),
            ..Limits::default()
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
            confirmation: Duration::from_secs(1),
            route: Duration::from_millis(300),
            notice: Duration::from_secs(60),
            ..Limits::default()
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
            None,
            std::time::Instant::now() + Duration::from_secs(5),
        )
        .await;
    assert_eq!(
        answer.reply,
        "Project SDFKIT, SDF Kit. 12 issues: 2 in progress, 1 in review, 9 done."
    );
    assert!(fakes.phrased().is_empty());
    assert!(answer.trace.brief.unwrap().contains("12 issues"));
    assert!(answer.trace.draft.is_none());
    assert!(answer.trace.phrase_error.unwrap().starts_with("skipped"));
    f.close().await;
}

#[tokio::test]
async fn an_interrupted_request_never_speaks_after_the_next_one() {
    let (f, fakes) = routed_with(
        None,
        Limits {
            confirmation: Duration::from_secs(1),
            route: Duration::from_secs(20),
            notice: Duration::from_secs(1),
            ..Limits::default()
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

// Telling an agent something.

const NOTHING_WAITING: &str = "There's nothing waiting for a yes or no, so I didn't do anything.";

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

// Handing work to an agent.

const HANDOFF_PROMPT: &str = "Frobnicate the work files.";

// Starting an agent, through a fake tuios.

fn spawn_manager(fakes: &Fakes, checkouts: PathBuf) -> Arc<Manager> {
    Manager::route(
        fakes.pipeline(fakes.port).with_checkouts(Some(checkouts)),
        Limits {
            confirmation: Duration::from_secs(30),
            route: Duration::from_secs(20),
            notice: Duration::from_secs(60),
            ..Limits::default()
        },
    )
}

#[tokio::test]
async fn a_spawn_is_read_back_and_started_only_after_a_yes() {
    let root = std::env::temp_dir().join(format!("ayeaye-spawn-{}", std::process::id()));
    let checkouts = root.join("dev");
    std::fs::create_dir_all(checkouts.join("gyroid")).unwrap();
    let (tuios, log) = fake_tuios(&root, None);
    let fakes = Fakes::new(&root);
    let prompt = "Add a gyroid primitive to the gyroid project.";
    fakes.script(json!({
        "intent": {"spawn_agent": 0.9, "out_of_scope": 0.1},
        "target": {"checkout:gyroid": 0.9},
        "reply": prompt,
    }));
    let mut settings = settings();
    settings.tuios = tuios;
    let f = Fixture::serve_settings(root.clone(), spawn_manager(&fakes, checkouts), settings).await;
    assert_eq!(f.post("start", json!({})).await.0, 202);

    let v = say(&f, "start a codex on gyroid to add a gyroid primitive").await;
    assert_eq!(
        last(&v)["text"],
        format!("Start Codex in gyroid? {prompt} Say yes to start or no to cancel.")
    );
    let held = v["confirmations"].as_array().unwrap();
    assert_eq!(held.len(), 1, "{v}");
    assert_eq!(held[0]["title"], "Start Codex in gyroid");
    assert_eq!(held[0]["message"], prompt);
    assert!(tuios_starts(&log).is_empty(), "started before the yes");

    let v = say(&f, "yes").await;
    assert!(
        last(&v)["text"]
            .as_str()
            .unwrap()
            .starts_with("Started Codex in gyroid"),
        "{v}"
    );
    // The name is one word and so is the prompt, after `--`.
    let starts = tuios_starts(&log);
    assert_eq!(starts.len(), 1, "{starts:?}");
    let start = &starts[0];
    assert_eq!(start[..3], ["start-agent", "codex", "--session=gyroid"]);
    assert!(
        start[3].starts_with("--cwd=") && start[3].ends_with("/dev/gyroid"),
        "{start:?}"
    );
    assert_eq!(
        start[4..],
        ["--ready-timeout=20000", "--json", "--", prompt]
    );
    f.close().await;
}

#[tokio::test]
async fn a_handoff_new_one_beside_a_tuios_agent_delegates_under_it() {
    let root = std::env::temp_dir().join(format!("ayeaye-delegate-{}", std::process::id()));
    let checkouts = root.join("dev");
    std::fs::create_dir_all(checkouts.join("probe")).unwrap();
    let (tuios, log) = fake_tuios(&root, Some("list-agents.json"));
    let fakes = Fakes::new(&root);
    fakes.script(json!({"intent": {"out_of_scope": 0.9, "status": 0.1}, "reply": HANDOFF_PROMPT}));
    let mut settings = settings();
    settings.tuios = tuios;
    let f = Fixture::serve_settings(root.clone(), spawn_manager(&fakes, checkouts), settings).await;
    assert_eq!(f.post("start", json!({})).await.0, 202);

    let v = say(&f, "frobnicate the probe files").await;
    let offer = last(&v)["text"].as_str().unwrap().to_string();
    assert!(offer.contains("or start a new claude in probe?"), "{offer}");
    let v = say(&f, "new one").await;
    assert!(
        last(&v)["text"]
            .as_str()
            .unwrap()
            .starts_with("Started Claude in probe"),
        "{v}"
    );
    let starts = tuios_starts(&log);
    assert_eq!(starts.len(), 1, "{starts:?}");
    let start = &starts[0];
    assert_eq!(start[..2], ["delegate", HANDOFF_PROMPT]);
    // Either listed agent in the project's session is a fair parent.
    assert!(
        [
            "--parent=9cf206ec-841c-4920-a020-a4c7305d5bd0",
            "--parent=e9eea3f1-77e6-4d38-b8ba-b7e6b31c42c9"
        ]
        .contains(&start[2].as_str()),
        "{start:?}"
    );
    assert_eq!(start[3], "--session=probe");
    assert_eq!(start[4], "--agent=claude");
    // Nothing was typed into the parent.
    assert!(
        tuios_calls(&log)
            .iter()
            .all(|call| !call[0].starts_with("send-")),
        "{:?}",
        tuios_calls(&log)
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
        confirmation: Duration::from_secs(30),
        route: Duration::from_secs(20),
        notice: Duration::from_secs(60),
        ..Limits::default()
    };
    let f = Fixture::serve(root.clone(), Manager::route(pipeline, limits)).await;

    // The sibling's whole name is said too, so the router's gyroid is asked about.
    let v = say(
        &f,
        "start a codex on gyroid spike to add a gyroid primitive",
    )
    .await;
    assert_eq!(last(&v)["text"], "Did you mean gyroid, or gyroid-spike?");
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    let asked = fakes.kev().len();

    let v = say(&f, "gyroid").await;
    assert_eq!(
        last(&v)["text"],
        format!("Start Codex in gyroid? {prompt} Say yes to start or no to cancel.")
    );
    assert_eq!(v["confirmations"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(
        fakes.kev().len(),
        asked,
        "the answer never reaches the router"
    );
    f.close().await;
}

fn call(name: &str, arguments: &str) -> Value {
    json!({"tool_calls": [{"id": "c1", "type": "function", "function": {"name": name, "arguments": arguments}}]})
}

#[tokio::test]
async fn a_fumbled_follow_up_is_answered_by_reading_through_the_tool_loop() {
    let (f, fakes) = routed(None).await;
    say(&f, "how is sdf kit going").await;
    let brief = fakes.phrased()[0]["messages"][1]["content"]
        .as_str()
        .unwrap()
        .to_string();
    let brief = brief
        .split("Brief:\n")
        .nth(1)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    fakes.script(json!({
        "intent": {"choose": 0.9, "status": 0.1},
        "loop": [
            call("what_changed", r#"{"target": "SDFKIT"}"#),
            {"content": "<think>hm</think>Something finished on SDF Kit."},
            {"content": "That was the activity row."},
        ],
    }));
    let v = say_again(&f, "and what changed on stfkit").await;
    assert_eq!(last(&v)["text"], "Something finished on SDF Kit.");
    let activity = std::fs::read_to_string(fakes.root.join("activity.log")).unwrap();
    assert!(activity.contains("SDFKIT"), "{activity}");
    let turn = &fakes.logged_turns()[1];
    assert_eq!(turn["trace"]["loop"], true, "{turn}");
    assert_eq!(
        turn["trace"]["calls"],
        json!([{"tool": "what_changed", "target": "project:SDFKIT"}])
    );
    assert!(turn["trace"]["loop_ms"].is_u64(), "{turn}");
    assert!(turn["trace"].get("fallback").is_none(), "{turn}");
    assert_eq!(turn["trace"]["loop_prompt_tokens"], 1234, "{turn}");

    // The previous answer's material is in the loop's context, and this
    // turn's tool output becomes the next one's.
    let seen = fakes.looped();
    let first = seen[0]["messages"][1]["content"].as_str().unwrap();
    assert!(
        first.contains("Material from your last answer:") && first.contains(&brief),
        "{first}"
    );
    assert!(
        seen[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "what_changed")
    );
    let tool = seen[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert!(
        tool["content"].as_str().unwrap().contains("Activity"),
        "{tool}"
    );
    assert_eq!(seen[1]["tool_choice"], Value::Null);
    say_again(&f, "and what changed on stfkit").await;
    let again = fakes.looped()[2]["messages"][1]["content"].to_string();
    assert!(again.contains("Activity"), "{again}");
    f.close().await;
}

#[tokio::test]
async fn without_history_nothing_is_handed_to_the_loop() {
    let (f, fakes) = routed(None).await;
    fakes
        .script(json!({"intent": {"choose": 0.9, "status": 0.1}, "loop": [{"content": "Hello."}]}));
    let v = say(&f, "and what changed on stfkit").await;
    assert_ne!(last(&v)["text"], "Hello.");
    assert!(fakes.looped().is_empty());
    assert!(fakes.logged_turns()[0]["trace"].get("loop").is_none());
    f.close().await;
}

#[tokio::test]
async fn a_loop_write_with_no_clear_target_asks_and_a_leaked_call_hands_the_turn_back() {
    let (f, fakes) = routed(None).await;
    say(&f, "how is sdf kit going").await;
    let leak = json!({"content": "<tool_call>{\"name\": \"status\"}</tool_call>"});
    let script = json!([
        call("move_issue", r#"{"target": "issue:PROJ-9"}"#),
        leak, {"content": "Nothing is waiting on you."},
        leak, leak,
    ]);
    fakes.script(json!({
        "intent": {"move_issue": 0.6, "out_of_scope": 0.4},
        "target": {"issue:PROJ-9": 0.9},
        "loop": script,
    }));
    let v = say_again(&f, "approve the launch post").await;
    let asked = last(&v)["text"].as_str().unwrap().to_string();
    assert!(asked.ends_with('?'), "{asked}");
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    assert!(
        !fakes.root.join("mv.log").exists(),
        "a write ran inside the loop"
    );
    let turns = fakes.logged_turns();
    assert_eq!(turns[1]["trace"]["loop"], true);
    assert!(turns[1]["trace"].get("fallback").is_none(), "{}", turns[1]);

    // Once leaked, the second ask is made with a nudge and its answer spoken.
    fakes.script(json!({"intent": {"choose": 0.9, "status": 0.1}, "loop": script}));
    let v = say_again(&f, "anything waiting on me").await;
    assert_eq!(last(&v)["text"], "Nothing is waiting on you.");
    let seen = fakes.looped();
    let nudge = seen[2]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert!(
        nudge["content"]
            .as_str()
            .unwrap()
            .contains("without calling a tool"),
        "{nudge}"
    );

    fakes.script(json!({
        "intent": {"choose": 0.9, "status": 0.1},
        "loop": vec![leak.clone(); fakes.looped().len() + 2],
    }));
    // Leaked twice, the router answers.
    let v = say_again(&f, "anything waiting on me").await;
    assert!(!last(&v)["text"].as_str().unwrap().is_empty());
    assert!(
        fakes.logged_turns()[3]["trace"]["fallback"]
            .as_str()
            .unwrap()
            .contains("leaked")
    );
    f.close().await;
}

#[tokio::test]
async fn a_loop_write_for_a_target_the_user_named_waits_for_a_yes() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("review-issue"), "").unwrap();
    say(&f, "how is sdf kit going").await;
    fakes.script(json!({
        "intent": {"choose": 0.9, "move_issue": 0.1},
        "loop": [call("move_issue", r#"{"target": "issue:PROJ-9"}"#)],
    }));
    let mvs = || std::fs::read_to_string(fakes.root.join("mv.log")).unwrap_or_default();
    let v = say_again(&f, "approve the launch post").await;
    assert_eq!(
        last(&v)["text"],
        "Move PROJ-9, \"Launch post\", from in-review to done? Say yes to move it, or no to cancel."
    );
    assert_eq!(v["confirmations"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(mvs(), "", "moved before the yes");
    let turn = &fakes.logged_turns()[1];
    assert_eq!(
        turn["trace"]["calls"],
        json!([{"tool": "move_issue", "target": "issue:PROJ-9"}])
    );
    assert!(turn["trace"].get("fallback").is_none(), "{turn}");

    let v = say_again(&f, "yes").await;
    assert_eq!(last(&v)["text"], "Moved PROJ-9 to done.");
    assert_eq!(mvs().lines().count(), 1);
    f.close().await;
}

const DEVNOTES: &str = "Spawn a Codex agent, tell it to write a note in DevNotes, and to look up the Open Montage GitHub repository. Give me a brief on whether or not it suits my video production needs, specifically for the videos like the Cook trailer and the upcoming PPU video.";

/// A conversation that asked for DevNotes and was asked which checkout, with
/// `cook`, `cook-video` and `notes` checked out.
async fn after_devnotes() -> (Fixture, Fakes) {
    let root = std::env::temp_dir().join(format!("ayeaye-devnotes-{}-{}", std::process::id(), {
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::Relaxed)
    }));
    let checkouts = root.join("dev");
    for name in ["cook", "cook-video", "notes"] {
        std::fs::create_dir_all(checkouts.join(name)).unwrap();
    }
    let fakes = Fakes::new(&root);
    fakes.script(json!({"intent": {"spawn_agent": 0.9, "choose": 0.1}, "target": {"checkout:cook": 0.45, "checkout:notes": 0.44}, "reply": "Write a note in DevNotes about the Open Montage GitHub repository."}));
    let pipeline = fakes
        .pipeline(fakes.port)
        .with_checkouts(Some(checkouts))
        .with_app(None);
    let limits = Limits {
        confirmation: Duration::from_secs(30),
        route: Duration::from_secs(20),
        notice: Duration::from_secs(60),
        ..Limits::default()
    };
    let manager = Manager::logged(pipeline, limits, root.join("state/butler/turns.jsonl"));
    let f = Fixture::serve(root, manager).await;
    say(&f, DEVNOTES).await;
    (f, fakes)
}

#[tokio::test]
async fn a_loop_spawn_in_a_checkout_the_user_did_not_choose_is_a_question() {
    let (f, fakes) = after_devnotes().await;
    fakes.script(json!({
        "intent": {"choose": 0.9, "spawn_agent": 0.1},
        "loop": [call("spawn_agent", r#"{"target": "checkout:cook"}"#)],
    }));
    let v = say_again(&f, "I meant notes.").await;
    assert!(last(&v)["text"].as_str().unwrap().ends_with('?'), "{v}");
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    let calls = fakes.logged_turns()[1]["trace"]["calls"].clone();
    assert_eq!(calls[0]["tool"], "spawn_agent");
    assert_eq!(calls[0]["target"], "checkout:cook");
    assert!(calls[0]["refused"].is_string(), "{calls}");
    f.close().await;
}

#[tokio::test]
async fn a_loop_write_for_a_pane_that_does_not_exist_is_a_question() {
    let (f, fakes) = after_devnotes().await;
    fakes.script(json!({
        "intent": {"choose": 0.9, "tell_agent": 0.1},
        "loop": [call("tell_agent", r#"{"target": "%1", "message": "go"}"#)],
    }));
    let v = say_again(&f, "tell it to carry on").await;
    assert!(last(&v)["text"].as_str().unwrap().ends_with('?'), "{v}");
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    let calls = fakes.logged_turns()[1]["trace"]["calls"].clone();
    assert_eq!(calls[0]["tool"], "tell_agent");
    assert_eq!(calls[0]["target"], "%1");
    assert!(calls[0]["refused"].is_string(), "{calls}");
    f.close().await;
}

#[tokio::test]
async fn a_loop_spawn_takes_its_task_from_the_request_and_never_from_the_model() {
    let (f, fakes) = after_devnotes().await;
    fakes.script(json!({
        "intent": {"choose": 0.9, "spawn_agent": 0.1},
        "reply": "Write a note in DevNotes about the Open Montage GitHub repository.",
        "loop": [call("spawn_agent", r#"{"target": "checkout:notes", "task": "STALE OLD TASK", "prompt": "STALE OLD TASK"}"#)],
    }));
    let v = say_again(&f, "I meant notes.").await;
    assert_eq!(v["confirmations"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(
        v["confirmations"][0]["title"], "Start Codex in notes",
        "{v}"
    );
    let trace = &fakes.logged_turns()[1]["trace"];
    assert_eq!(trace["intent"], "spawn_agent");
    assert_eq!(trace["target"], "checkout:notes");
    assert!(!v.to_string().contains("STALE OLD TASK"), "{v}");
    let composed = fakes.phrased().last().unwrap().to_string();
    assert!(!composed.contains("STALE OLD TASK"), "{composed}");
    assert!(
        fakes.looped().len() == 1,
        "the loop went on after proposing"
    );
    f.close().await;
}

#[tokio::test]
async fn a_loop_that_wants_a_writer_it_may_not_propose_hands_the_turn_back() {
    let (f, fakes) = after_devnotes().await;
    fakes.script(json!({
        "intent": {"choose": 0.9, "stop_agent": 0.1},
        "loop": [call("stop_agent", r#"{"target": "%1"}"#)],
    }));
    say_again(&f, "stop it").await;
    let trace = fakes.logged_turns()[1]["trace"].clone();
    assert_eq!(trace["fallback"], "it wanted stop_agent", "{trace}");
    f.close().await;
}

#[tokio::test]
async fn a_loop_yes_or_no_question_is_spoken_and_leaves_nothing_to_confirm() {
    let (f, fakes) = routed(None).await;
    std::fs::write(fakes.root.join("review-issue"), "").unwrap();
    say(&f, "how is sdf kit going").await;
    fakes.script(json!({
        "intent": {"choose": 0.9, "move_issue": 0.1},
        "loop": [{"content": "Should I move it to done?"}],
    }));
    let v = say_again(&f, "approve the launch post").await;
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    let v = say_again(&f, "yes").await;
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    assert!(
        !fakes.root.join("mv.log").exists(),
        "a bare yes wrote something"
    );
    f.close().await;
}

#[tokio::test]
async fn the_loop_makes_four_calls_at_most_and_runs_no_verb_for_a_target_that_is_not_live() {
    let (f, fakes) = routed(None).await;
    say(&f, "how is sdf kit going").await;
    let mut script = vec![call("agent_recap", r#"{"target": "%1"}"#)];
    script.extend((0..3).map(|_| call("what_changed", r#"{"target": "SDFKIT"}"#)));
    script.push(json!({"content": "That is all there is."}));
    fakes.script(json!({"intent": {"choose": 0.9, "status": 0.1}, "loop": script}));
    let v = say_again(&f, "and what changed on stfkit").await;
    assert_eq!(last(&v)["text"], "That is all there is.");
    let seen = fakes.looped();
    assert_eq!(seen.len(), 5, "{seen:?}");
    let invented = seen[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert!(
        invented["content"]
            .as_str()
            .unwrap()
            .contains("No live target %1"),
        "{invented}"
    );
    // The invented one ran nothing: it is traced as refused, then the three real calls.
    let calls = fakes.logged_turns()[1]["trace"]["calls"].clone();
    assert_eq!(calls.as_array().unwrap().len(), 4, "{calls}");
    assert_eq!(calls[0]["tool"], "agent_recap");
    assert_eq!(calls[0]["target"], "%1");
    assert_eq!(calls[0]["refused"], "No live target %1.");
    assert!(calls[1].get("refused").is_none());
    assert!(seen[..4].iter().all(|b| b.get("tool_choice").is_none()));
    assert_eq!(seen[4]["tool_choice"], "none");
    f.close().await;
}

#[tokio::test]
async fn a_change_answered_in_prose_falls_back_to_the_router() {
    let (f, fakes) = routed(None).await;
    say(&f, "how is sdf kit going").await;
    fakes.script(json!({
        "intent": {"move_issue": 0.6, "out_of_scope": 0.4},
        "target": {"issue:PROJ-9": 0.9},
        "loop": [{"content": "I moved it to done."}],
    }));
    let v = say_again(&f, "move that one to done").await;
    assert_ne!(last(&v)["text"], "I moved it to done.");
    assert!(!fakes.root.join("mv.log").exists());
    let turn = &fakes.logged_turns()[1];
    assert_eq!(turn["trace"]["loop"], true, "{turn}");
    assert!(
        turn["trace"]["fallback"]
            .as_str()
            .unwrap()
            .contains("without making it"),
        "{turn}"
    );
    f.close().await;
}

#[tokio::test]
async fn shared_model_routes_and_phrases_without_kev() {
    let (f, fake) = routed(None).await;
    let pipeline = shared_pipeline(&fake).with_app(None);
    fake.script(
        json!({"first":{"intent":"status","agent":"none"}, "second":{"target":"project:SDFKIT"}}),
    );
    let answer = pipeline
        .answer(
            "how's sdf kit going",
            &[],
            None,
            std::time::Instant::now() + Duration::from_secs(60),
        )
        .await;
    assert_eq!(answer.reply, "SDF Kit has 2 issues in progress.");
    assert!(fake.kev().is_empty());
    let calls = fake.phrased();
    assert_eq!(calls.len(), 3);
    for call in &calls {
        assert_eq!(call["model"], "qwen4-35b-a3b");
        assert_eq!(call["chat_template_kwargs"]["enable_thinking"], false);
    }
    let schema = &calls[1]["response_format"]["json_schema"]["schema"];
    assert_eq!(schema["additionalProperties"], false);
    let offered = schema["properties"]["target"]["enum"].as_array().unwrap();
    assert!(offered.contains(&json!("project:SDFKIT")) && offered.contains(&json!("none")));
    f.close().await;
}

#[tokio::test]
async fn shared_model_matches_reminders_with_spoken_ticket_numbers_as_digits() {
    let (f, fake) = routed(None).await;
    let pipeline = shared_pipeline(&fake).with_app(None);
    fake.script(json!({"first":{"intent":"schedule","agent":"none"}, "second":{"target":"none"}}));
    pipeline
        .answer(
            "Remind me to check SDF Kit one twenty",
            &[],
            None,
            std::time::Instant::now() + Duration::from_secs(60),
        )
        .await;
    let calls = fake.phrased();
    assert_eq!(
        calls[1]["messages"][1]["content"],
        "remind me to check sdf kit 120"
    );
    f.close().await;
}

fn shared_pipeline(fake: &Fakes) -> ayeaye::verbs::Pipeline {
    let settings = ButlerSettings::resolve(
        |name| match name {
            "BUTLER_BACKEND" => Some(format!("http://127.0.0.1:{}", fake.port)),
            "BUTLER_MODEL" => Some("qwen4-35b-a3b".into()),
            "BUTLER_PHRASER" => Some("old".into()),
            _ => None,
        },
        "",
    );
    ayeaye::verbs::Pipeline::from_settings(
        &settings,
        fake.root.join("cliban").display().to_string(),
    )
    .unwrap()
    .with_checkouts(None)
}

#[tokio::test]
async fn shared_model_asks_about_unclear_recipients_and_holds_the_exact_message() {
    let root = std::env::temp_dir().join(format!("ayeaye-shared-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (tuios, log) = fake_tuios(&root, Some("list-agents.json"));
    let fake = Fakes::new(&root);
    let mut settings = settings();
    settings.tuios = tuios;
    let manager = Manager::route(shared_pipeline(&fake), Limits::default());
    let f = Fixture::serve_settings(root, manager, settings).await;
    fake.script(json!({"first":{"intent":"tell_agent","agent":"none"}, "second":{"target":"pane:probe:9cf206ec-841c-4920-a020-a4c7305d5bd0"}}));
    say(&f, "Tell the parent in probe to check formatting").await;
    let v = say_again(&f, "Tell the parent in probe to run the other tests").await;
    assert_eq!(
        v["confirmations"][0]["title"], "Send to the claude agent parent in probe session",
        "{v}"
    );
    assert_eq!(v["confirmations"][0]["message"], "run the other tests");

    fake.script(json!({"first":{"intent":"tell_agent","agent":"none"}, "second":{"target":"pane:probe:e9eea3f1-77e6-4d38-b8ba-b7e6b31c42c9"}}));
    let v = say_again(&f, "Tell it to run tests").await;
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    assert!(last(&v)["text"].as_str().unwrap().contains("or"), "{v}");
    let v = say_again(&f, "the parent").await;
    assert_eq!(
        v["confirmations"][0]["title"], "Send to the claude agent parent in probe session",
        "{v}"
    );
    assert_eq!(v["confirmations"][0]["message"], "run tests");

    fake.script(json!({"first":{"intent":"tell_agent","agent":"none"}, "second":{"target":"pane:probe:9cf206ec-841c-4920-a020-a4c7305d5bd0"}}));
    let v = say_again(&f, "Tell the agent to run tests").await;
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    assert!(last(&v)["text"].as_str().unwrap().contains("or"), "{v}");
    let v = say_again(&f, "Tell the claude in ocean to run tests").await;
    assert!(v["confirmations"].as_array().unwrap().is_empty(), "{v}");
    let v = say_again(&f, "Tell the parent in probe to run tests for child").await;
    assert_eq!(
        v["confirmations"][0]["title"], "Send to the claude agent parent in probe session",
        "{v}"
    );
    assert_eq!(v["confirmations"][0]["message"], "run tests for child");
    assert!(
        tuios_calls(&log)
            .iter()
            .all(|call| call.starts_with(&["task".to_string(), "ls".to_string()])),
        "{:?}",
        tuios_calls(&log)
    );
    f.close().await;
}

#[tokio::test]
async fn shared_model_refuses_unlisted_choices_and_extra_fields() {
    let (f, fake) = routed(None).await;
    let pipeline = shared_pipeline(&fake).with_app(None);
    for script in [
        json!({"first":{"intent":"delete_all","agent":"none"}}),
        json!({"first":{"intent":"status","agent":"invented"}}),
        json!({"first":{"intent":"status","agent":"none","confidence":"1"}}),
        json!({"first":{"intent":"status","agent":"none"},"second":{"target":"project:unknown"}}),
    ] {
        fake.script(script);
        let answer = pipeline
            .answer(
                "how's sdf kit going",
                &[],
                None,
                std::time::Instant::now() + Duration::from_secs(60),
            )
            .await;
        assert!(
            answer.reply.contains("can't reach my router"),
            "{:?}",
            answer.reply
        );
        assert!(answer.proposal.is_none());
    }
    assert!(fake.kev().is_empty());
    f.close().await;
}

#[tokio::test]
async fn shared_model_cli_eval_keeps_the_host_and_can_decline_a_required_target() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let (f, fake) = routed(None).await;
    let path = fake.root.join("candidates.json");
    std::fs::write(
        &path,
        json!({"targets":{
            "pane:ocean:7":{"kind":"pane","label":"codex agent in ocean session"},
            "pane:ocean:7@mini":{"kind":"pane","label":"codex agent in ocean session, on mini"}
        }})
        .to_string(),
    )
    .unwrap();
    for (who, pick, expected) in [
        (
            "in ocean on mini",
            "pane:ocean:7@mini",
            json!("pane:ocean:7@mini"),
        ),
        ("in ocean on mini", "pane:ocean:7", Value::Null),
        ("in ocean on mini", "none", Value::Null),
        ("in ocean", "pane:ocean:7", Value::Null),
        ("in seahorse", "pane:ocean:7", Value::Null),
    ] {
        fake.script(
            json!({"first":{"intent":"tell_agent","agent":"none"},"second":{"target":pick}}),
        );
        let mut child = Command::new(env!("CARGO_BIN_EXE_ayeaye"))
            .args(["ask", "--eval"])
            .env("XDG_CONFIG_HOME", &fake.root)
            .env("BUTLER_EVAL_CANDIDATES", &path)
            .env("AYEAYE_BUTLER_MODEL", "qwen4-35b-a3b")
            .env("AYEAYE_BUTLER_ROUTER", "invalid://unused")
            .env(
                "AYEAYE_BUTLER_BACKEND",
                format!("http://127.0.0.1:{}", fake.port),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            child.stdin.take().unwrap(),
            "{}",
            json!({"text":format!("Tell the codex {who} to check ocean")})
        )
        .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let row: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(row["target"], expected, "{who} {pick}");
    }
    f.close().await;
}

#[tokio::test]
async fn shared_model_finds_a_spoken_directory_before_offering_unrelated_tickets() {
    let (f, fake) = routed(None).await;
    let dir = fake.root.join("toy-cart/revA");
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    let projects = json!({"projects":[
        {"dir":dir,"short":"~/toy-cart/revA","git":true},
        {"dir":fake.root.join("other/revA"),"short":"~/other/revA","git":true}
    ]});
    let app = ayeaye::verbs::App::new(
        format!("http://127.0.0.1:{}", fake.port),
        Some("test".into()),
    );
    let pipeline =
        shared_pipeline(&fake)
            .with_app(Some(app))
            .with_devices(ayeaye::verbs::Devices {
                bin: Some(fake.root.clone()),
                ..Default::default()
            });
    let task = "Spawn a codex in the Toy Cart RevA directory. The printed shell needs two notches to fit the console. Fix the model and check the dimensions.";
    for (text, turns) in [
        (task, vec![]),
        (
            "I need you to spawn a new agent. This has nothing to do with a GitHub ticket.",
            vec![
                format!("user: {task}"),
                "butler: Did you mean an issue, or a project?".into(),
            ],
        ),
    ] {
        fake.script(json!({"projects":projects,"first":{"intent":"spawn_agent","agent":"none"},"second":{"target":"issue:PROJ-7"},"reply":"Fix the printed shell by adding two notches and check its dimensions."}));
        let answer = pipeline
            .answer(
                text,
                &turns,
                None,
                std::time::Instant::now() + Duration::from_secs(30),
            )
            .await;
        assert!(answer.trace.shortlist.is_empty());
        let Some(ayeaye_core::confirm::Write::Spawn {
            dir: got,
            agent,
            place,
            prompt,
            ..
        }) = answer.proposal
        else {
            panic!("missing confirmation: {}", answer.reply);
        };
        assert_eq!(std::path::Path::new(&got), dir);
        assert!(place.ends_with("/toy-cart/revA"));
        assert_eq!(agent, "codex");
        assert!(prompt.contains("notches"));
    }
    f.close().await;
}

#[tokio::test]
async fn zoxide_matches_a_whole_directory_and_clarifies_before_spawning() {
    let (f, fake) = routed(None).await;
    let root = &fake.root;
    let cart = root.join("toy-cart/revA");
    let other = root.join("other/revA");
    for folder in [&cart, &other] {
        std::fs::create_dir_all(folder).unwrap();
    }
    write_executable(
        &root.join("zoxide"),
        r#"#!/bin/sh
[ "$*" = 'query --list --all' ] || exit 1
root=$(dirname "$0")
printf '%s\n' "$root/toy-cart" "$root/missing/revA" "$root/toy-cart/revA" "$root/other/revA"
"#,
    );
    let pipeline = shared_pipeline(&fake)
        .with_app(None)
        .with_devices(ayeaye::verbs::Devices {
            bin: Some(root.clone()),
            ..Default::default()
        });
    fake.script(json!({"first":{"intent":"spawn_agent","agent":"none"},"second":{"target":"none"},"reply":"Fix the broken hinge."}));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let task = "Start Codex in the Toy Cart Rev A folder to fix the broken hinge.";
    let answer = pipeline.answer(task, &[], None, deadline).await;
    assert!(answer.trace.shortlist.is_empty());
    assert!(
        matches!(answer.proposal, Some(ayeaye_core::confirm::Write::Spawn{dir,..}) if std::path::Path::new(&dir)==cart)
    );
    let task = "Start Codex in rev A to fix the broken hinge.";
    let answer = pipeline.answer(task, &[], None, deadline).await;
    assert!(answer.proposal.is_none());
    assert!(answer.reply.contains("toy-cart/revA") && answer.reply.contains("other/revA"));
    let chosen = pipeline
        .resume(
            answer.clarify.unwrap(),
            "the second one",
            &[],
            None,
            deadline,
        )
        .await;
    assert!(
        matches!(chosen.proposal, Some(ayeaye_core::confirm::Write::Spawn{dir,..}) if std::path::Path::new(&dir)==other)
    );
    let missing = "Start Codex in the Code directory to fix the broken hinge.";
    let answer = pipeline.answer(missing, &[], None, deadline).await;
    assert!(answer.proposal.is_none() && answer.reply.contains("Where should I start Codex"));
    let pending = answer.clarify.unwrap();
    let turns = [
        format!("user: {missing}"),
        format!("butler: {}", answer.reply),
    ];
    for correction in [
        "Toy Cart Rev A",
        "in the Toy Cart Rev A folder",
        "No, start it in the Toy Cart Rev A folder",
    ] {
        let answer = pipeline
            .resume(pending.clone(), correction, &turns, None, deadline)
            .await;
        assert!(answer.trace.shortlist.is_empty());
        assert!(
            matches!(answer.proposal, Some(ayeaye_core::confirm::Write::Spawn{dir,agent,..}) if std::path::Path::new(&dir)==cart && agent=="codex")
        );
        let calls = std::fs::read_to_string(root.join("phrase.jsonl")).unwrap();
        assert!(!calls.contains("missing/revA"));
        let composed = calls.lines().last().unwrap();
        assert!(
            composed.contains("broken hinge")
                && composed.contains("Codex in the Toy Cart Rev A directory")
        );
    }
    f.close().await;
}

#[tokio::test]
async fn spoken_folder_retries_keep_the_original_codex_assignment_until_canceled() {
    let root = std::env::temp_dir().join(format!("ayeaye-spoken-folders-{}", std::process::id()));
    let dev = root.join("dev");
    let toys = dev.join("ppu-toys");
    std::fs::create_dir_all(&toys).unwrap();
    let fake = Fakes::new(&root);
    write_executable(
        &root.join("zoxide"),
        r#"#!/bin/sh
root=$(dirname "$0")
printf '%s\n' "/dev" "$root/dev" "$root/dev/ppu-toys"
"#,
    );
    let pipeline = shared_pipeline(&fake)
        .with_app(None)
        .with_checkouts(Some(dev.clone()))
        .with_devices(ayeaye::verbs::Devices {
            bin: Some(root.clone()),
            ..Default::default()
        });
    let manager = Manager::logged(
        pipeline,
        Limits::default(),
        root.join("state/butler/turns.jsonl"),
    );
    let f = Fixture::serve(root, manager).await;
    let task = "Can we spawn a Codex agent to look at these in review tickets and maybe just clean up our Cliban in general?";
    let script = json!({"first":{"intent":"spawn_agent","agent":"codex"},"second":{"target":"none"},"reply":"Review the tickets in Cliban."});
    for (spoken, path) in [
        ("Just do it in the dev directory right on home.", &dev),
        ("Dev, dev.", &dev),
        ("Dev dev", &dev),
        ("In the folder PPU Toys", &toys),
        ("Just do it in ppu.toys, or ppu-toys.", &toys),
        ("PPU toys.", &toys),
    ] {
        fake.script(script.clone());
        let ask = say(&f, task).await;
        assert!(
            last(&ask)["text"].as_str().unwrap().contains("Codex"),
            "{ask}"
        );
        assert!(ask["confirmations"].as_array().unwrap().is_empty());
        // The original request falls outside the router's short history.
        for missing in ["in the missing folder", "missing", "in the missing folder"] {
            let miss = say_again(&f, missing).await;
            assert!(miss["confirmations"].as_array().unwrap().is_empty());
        }
        let calls = fake.phrased().len();
        let card = say_again(&f, spoken).await;
        assert_eq!(fake.phrased().len(), calls, "{spoken}");
        let title = card["confirmations"][0]["title"]
            .as_str()
            .unwrap_or_default();
        assert!(
            title.contains("Codex") && title.ends_with(path.to_str().unwrap()),
            "{card}"
        );
        assert_eq!(
            card["confirmations"][0]["message"],
            task.split_once(" to ").unwrap().1
        );
        say_again(&f, "no").await;
    }
    say(&f, task).await;
    for names in ["dev or ppu-toys", "~/dev/ppu.toys or ~/dev/ppu-toys"] {
        let two = say_again(&f, names).await;
        assert!(two["confirmations"].as_array().unwrap().is_empty());
        assert!(
            last(&two)["text"]
                .as_str()
                .unwrap()
                .contains("pick one folder")
        );
    }
    let repeat = say_again(&f, "yes").await;
    assert!(
        !last(&repeat)["text"]
            .as_str()
            .unwrap()
            .contains("Did you mean")
    );
    assert!(repeat["confirmations"].as_array().unwrap().is_empty());
    say_again(&f, "never mind").await;
    let after = say_again(&f, "PPU toys.").await;
    assert!(after["confirmations"].as_array().unwrap().is_empty());
    let fresh = say_again(&f, "Start Claude in the PPU toys folder to write a readme").await;
    assert!(
        fresh["confirmations"][0]["title"]
            .as_str()
            .unwrap()
            .contains("Claude")
    );
    for topic in ["check on the servers", "is everything green"] {
        fake.script(script.clone());
        say(&f, task).await;
        fake.script(json!({"first":{"intent":"fleet_health","agent":"none"},"second":{"target":"none"},"reply":"No hosts are available."}));
        let fleet = say_again(&f, topic).await;
        assert!(fleet["confirmations"].as_array().unwrap().is_empty());
        assert_eq!(
            fake.logged_turns().last().unwrap()["trace"]["intent"],
            "fleet_health"
        );
    }
    f.close().await;
}
