//! The router against a fake Kev: a small local HTTP server that records what
//! it is asked and answers with the first choice offered. No model, no GPU.
use ayeaye::router::Router;
use ayeaye::swap::Swap;
use ayeaye_core::route::{Target, shortlist};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const FAKE: &str = r#"
import json, os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
log = os.environ['FAKE_LOG']
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        with open(log, 'a') as f: f.write(json.dumps({'path': self.path, 'body': body}) + '\n')
        if self.path.endswith('/chat/completions'):
            msg = {'role': 'assistant', 'content': 'Nothing to add.'}
            if os.environ.get('FAKE_CHAT') == 'yesno':
                msg['content'] = 'Shall I restart it, yes or no?'
            if os.environ.get('FAKE_CHAT') == 'tool':
                msg = {'role': 'assistant', 'content': None, 'tool_calls': [{'id': 'c1', 'type': 'function',
                       'function': {'name': 'what_changed', 'arguments': json.dumps({'target': 'SDFKIT'})}}]}
            out = json.dumps({'choices': [{'message': msg}]}).encode()
            self.send_response(200); self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(out))); self.end_headers(); self.wfile.write(out)
            return
        answers = {}
        for name, q in body['questions'].items():
            keys = list(q['criteria'])
            choice = os.environ['FAKE_INTENT'] if name == 'intent' else 'none' if name == 'agent' else keys[0]
            answers[name] = {'choice': choice, 'probabilities': {k: (0.7 if k == choice else 0.3 / max(1, len(keys) - 1)) for k in keys}}
        out = json.dumps({'answers': {} if os.environ.get('FAKE_BAD') else answers}).encode()
        self.send_response(200); self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(out))); self.end_headers(); self.wfile.write(out)
s = HTTPServer(('127.0.0.1', 0), H)
print(s.server_port, flush=True)
s.serve_forever()
"#;

struct Kev {
    child: Child,
    url: String,
    log: PathBuf,
}

impl Kev {
    fn start(name: &str, intent: &str) -> Kev {
        Kev::start_chat(name, intent, "")
    }

    /// `chat` is what the phraser endpoint answers: "tool" calls what_changed, else plain text.
    fn start_chat(name: &str, intent: &str, chat: &str) -> Kev {
        let log =
            std::env::temp_dir().join(format!("ayeaye-router-{name}-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let mut child = Command::new("python3")
            .args(["-c", FAKE])
            .env("FAKE_LOG", &log)
            .env("FAKE_INTENT", intent)
            .env("FAKE_CHAT", chat)
            .env("FAKE_BAD", if intent == "garbled" { "1" } else { "" })
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3");
        let mut port = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut port)
            .unwrap();
        Kev {
            child,
            url: format!("http://127.0.0.1:{}", port.trim()),
            log,
        }
    }

    fn requests(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

impl Drop for Kev {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = std::fs::remove_file(&self.log);
    }
}

fn targets() -> Vec<Target> {
    let t = |id: &str, kind: &str, label: &str| Target {
        id: id.into(),
        kind: kind.into(),
        label: label.into(),
    };
    vec![
        t("project:SDFKIT", "project", "SDF Kit (project SDFKIT)"),
        t("project:AYEAYE", "project", "AyeAye (project AYEAYE)"),
        t("issue:AYEAYE-119", "issue", "AYEAYE-119 mark done"),
        t("service:immich", "service", "Immich"),
        t("none", "none", "no specific target named"),
    ]
}

fn keys(question: &Value) -> Vec<String> {
    question["criteria"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

async fn route(kev: &Kev, text: &str) -> ayeaye::router::Routed {
    let router = Router::new(Swap::at(&kev.url).unwrap());
    router
        .route(
            text,
            &[],
            &targets(),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn a_status_question_offers_the_shortlist_and_no_none() {
    let kev = Kev::start("status", "status");
    let text = "how's sdf kit going";
    let got = route(&kev, text).await;
    let asked = kev.requests();
    assert_eq!(asked.len(), 2);
    let first = asked[0]["body"]["questions"].as_object().unwrap();
    assert_eq!(first.keys().collect::<Vec<_>>(), ["intent", "agent"]);
    assert_eq!(asked[0]["body"]["state"], text);
    assert!(asked[0]["body"].get("model").is_none());
    let kinds = ["project", "milestone", "issue", "checkout"];
    let expect: Vec<String> = shortlist(text, &[], &targets(), Some(&kinds), 5)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let second = &asked[1]["body"]["questions"];
    assert_eq!(
        second.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["target"]
    );
    assert_eq!(keys(&second["target"]), expect);
    assert!(expect.contains(&"project:SDFKIT".to_string()));
    assert!(!keys(&second["target"]).contains(&"none".to_string()));
    assert_eq!(got.shortlist, expect);
    assert_eq!(got.target.as_deref(), Some(expect[0].as_str()));
    assert_eq!(got.intent, "status");
    assert_eq!(got.agent, None);
    assert!((got.intent_p - 0.7).abs() < 1e-9);
    assert_eq!(got.intents[0].0, "status");
}

#[tokio::test]
async fn what_changed_may_pick_none() {
    let kev = Kev::start("changed", "what_changed");
    route(&kev, "what changed lately").await;
    let asked = kev.requests();
    assert_eq!(asked.len(), 2);
    let offered = keys(&asked[1]["body"]["questions"]["target"]);
    assert_eq!(offered.last().map(String::as_str), Some("none"));
    let instructions = asked[1]["body"]["questions"]["target"]["instructions"]
        .as_str()
        .unwrap();
    assert!(instructions.ends_with("implied."));
}

#[tokio::test]
async fn a_targetless_intent_makes_no_second_call() {
    let kev = Kev::start("needs", "needs_me");
    let got = route(&kev, "what needs me").await;
    assert_eq!(kev.requests().len(), 1);
    assert_eq!(
        (got.target, got.target_p, got.shortlist),
        (None, 0.0, vec![])
    );
}

#[tokio::test]
async fn brief_me_is_the_briefing_without_asking_kev() {
    let kev = Kev::start("brief", "status");
    let got = route(&kev, "Brief me on everything").await;
    assert_eq!(kev.requests().len(), 0);
    assert_eq!((got.intent.as_str(), got.intent_p), ("needs_me", 1.0));
    route(&kev, "can you brief the team").await;
    assert!(
        !kev.requests().is_empty(),
        "only a leading \"brief me\" skips Kev"
    );
}

#[tokio::test]
async fn context_is_folded_into_the_state() {
    let kev = Kev::start("context", "needs_me");
    let router = Router::new(Swap::at(&kev.url).unwrap());
    router
        .route(
            "and that one",
            &["one".to_string(), "two".to_string()],
            &targets(),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await
        .unwrap();
    assert_eq!(
        kev.requests()[0]["body"]["state"],
        "Earlier in this conversation:\none\ntwo\nNow the user says: and that one"
    );
}

#[tokio::test]
async fn an_answer_without_the_fields_is_garbled() {
    let kev = Kev::start("garbled", "garbled");
    let router = Router::new(Swap::at(&kev.url).unwrap());
    let got = router
        .route(
            "hi",
            &[],
            &targets(),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .await;
    assert!(
        matches!(got, Err(ayeaye::swap::Unreachable::Garbled(_))),
        "{got:?}"
    );
}

#[test]
fn ask_eval_speaks_the_exec_protocol() {
    let kev = Kev::start("exec", "status");
    let dir = std::env::temp_dir().join(format!("ayeaye-router-cands-{}.json", std::process::id()));
    let all: serde_json::Map<String, Value> = targets()
        .iter()
        .map(|t| (t.id.clone(), json!({"kind": t.kind, "label": t.label})))
        .collect();
    std::fs::write(&dir, json!({"targets": all}).to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ayeaye"))
        .args(["ask", "--eval"])
        .env("BUTLER_EVAL_CANDIDATES", &dir)
        .env("AYEAYE_BUTLER_ROUTER", &kev.url)
        .env(
            "XDG_CONFIG_HOME",
            std::env::temp_dir().join("ayeaye-router-no-config"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    for text in ["how's sdf kit going", "what needs me"] {
        writeln!(stdin, "{}", json!({"text": text, "context": []})).unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["intent"], "status");
        assert!(
            reply["shortlist"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id == "project:SDFKIT")
        );
        assert_eq!(reply["agent"], Value::Null);
    }
    // An answer to "A, or B?" is chosen without Kev; one that names neither is routed.
    let before = kev.requests().len();
    let mut ask = |stdin: &mut std::process::ChildStdin, text: &str, asked: [&str; 2]| {
        writeln!(
            stdin,
            "{}",
            json!({"text": text, "context": [], "asked": asked})
        )
        .unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let reply = ask(
        &mut stdin,
        "the immich one",
        ["project:SDFKIT", "service:immich"],
    );
    assert_eq!(
        (reply["intent"].clone(), reply["target"].clone()),
        (json!("choose"), json!("service:immich"))
    );
    assert_eq!(kev.requests().len(), before, "choose must not reach Kev");
    let reply = ask(
        &mut stdin,
        "what needs me",
        ["project:SDFKIT", "service:immich"],
    );
    assert_eq!(reply["intent"], "status");
    assert!(
        kev.requests().len() > before,
        "no match falls through to Kev"
    );
    drop(stdin);
    assert!(child.wait().unwrap().success());
    let _ = std::fs::remove_file(&dir);
}

#[test]
fn ask_eval_hands_fumbled_turns_with_history_to_the_loop() {
    let run = |name: &str, chat: &str, context: Value| {
        let kev = Kev::start_chat(&format!("loop-{name}"), "choose", chat);
        let cands = std::env::temp_dir().join(format!(
            "ayeaye-loop-cands-{name}-{}.json",
            std::process::id()
        ));
        let all: serde_json::Map<String, Value> = targets()
            .iter()
            .map(|t| (t.id.clone(), json!({"kind": t.kind, "label": t.label})))
            .collect();
        std::fs::write(&cands, json!({"targets": all}).to_string()).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_ayeaye"))
            .args(["ask", "--eval"])
            .env("BUTLER_EVAL_CANDIDATES", &cands)
            .env("AYEAYE_BUTLER_ROUTER", &kev.url)
            .env("AYEAYE_BUTLER_BACKEND", &kev.url)
            .env("AYEAYE_BUTLER_PHRASER", "any")
            .env(
                "XDG_CONFIG_HOME",
                std::env::temp_dir().join("ayeaye-router-no-config"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"text": "and what changed there", "context": context, "material": "SDFKIT shipped build 41"})
        )
        .unwrap();
        drop(stdin);
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(child.wait().unwrap().success());
        let _ = std::fs::remove_file(&cands);
        let chats: Vec<Value> = kev
            .requests()
            .into_iter()
            .filter(|r| r["path"].as_str().unwrap().ends_with("/chat/completions"))
            .collect();
        (serde_json::from_str::<Value>(&line).unwrap(), chats)
    };
    let (reply, chats) = run("tool", "tool", json!(["how's sdf kit going", "Fine."]));
    assert_eq!(reply["intent"], "what_changed");
    assert_eq!(reply["target"], "project:SDFKIT");
    assert_eq!(reply["loop"], true);
    assert!(
        chats[0]["body"]
            .to_string()
            .contains("SDFKIT shipped build 41")
    );
    let (reply, chats) = run("cold", "tool", json!([]));
    assert_eq!(reply["intent"], "choose");
    assert!(reply.get("loop").is_none());
    assert!(chats.is_empty());
    let (reply, _) = run("yesno", "yesno", json!(["how's sdf kit going", "Fine."]));
    assert_eq!(reply["intent"], "choose");
    assert_eq!(reply["fallback"], "it asked yes or no");
    let (reply, _) = run("text", "text", json!(["how's sdf kit going", "Fine."]));
    assert_eq!(
        (reply["intent"].clone(), reply["target"].clone()),
        (json!("last_answer"), Value::Null)
    );
}
