//! The server, observed the way a browser observes it: over a socket.
//!
//! Every test here binds port 0, so the suite never collides with a running
//! daemon or with itself, and speaks raw HTTP/1.1 with `Connection: close` so
//! the body ends at EOF and no HTTP client crate is needed to read it. That
//! keeps the seam the highest one that can see the behaviour — a route table
//! that resolves correctly and a server that never binds would pass a unit
//! test and fail a phone.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ayeaye::config::Settings;
use ayeaye_core::http::hosts::AllowedHosts;
use ayeaye_core::peer::{HostName, Peer, Registry};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The token every test logs in with.
const TOKEN: &str = "test-token-not-a-real-secret";

/// A response, split into the parts a test wants to assert on.
struct Answer {
    status: u16,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_lowercase()).map(String::as_str)
    }

    fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A running server on a port the kernel picked.
struct Server {
    port: u16,
}

impl Server {
    /// Start one with the given settings, bound to port 0.
    async fn start(settings: Settings) -> Server {
        // Deliberately the server's own bind, not the test's: a harness that
        // binds for itself proves only that the harness can bind.
        let listener = ayeaye::server::listen(&settings)
            .await
            .expect("the settings should describe a bindable address");
        Server::serving(listener, settings)
    }

    /// Serve on a listener the caller has already had the server bind.
    ///
    /// Split out for the one test that has to know the port *before* the server
    /// starts: it cannot ask afterwards, and it cannot bind for itself without
    /// racing every other test in this binary for the port it borrowed.
    fn serving(listener: TcpListener, settings: Settings) -> Server {
        let port = listener.local_addr().expect("a bound address").port();
        let settings = Arc::new(settings);
        tokio::spawn(async move {
            let _ = ayeaye::server::serve(listener, settings).await;
        });
        Server { port }
    }

    /// Start one with the defaults every test wants: loopback, this port,
    /// the shared test token.
    async fn started() -> Server {
        Server::start(settings_on_port(0)).await
    }

    /// Send a raw request and read the whole answer.
    ///
    /// `Connection: close` means the server hangs up when it is done, so
    /// "read to EOF" is the whole body and no `Content-Length` parsing is
    /// needed to know where to stop.
    async fn request(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> Answer {
        let raw: Vec<(&str, &[u8])> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_bytes()))
            .collect();
        self.request_raw(method, path, &raw).await
    }

    /// A POST carrying a JSON body, from this server's own origin.
    ///
    /// The `Origin` is not decoration. AYEAYE-69's CSRF gate refuses a write
    /// that a browser labelled cross-site, and it sits above route resolution —
    /// so a write test that presents no acceptable origin is refused with a 403
    /// that looks exactly like a bug in the endpoint under test.
    async fn post(&self, path: &str, body: &str, headers: &[(&str, &str)]) -> Answer {
        let origin = format!("http://127.0.0.1:{}", self.port);
        let length = body.len().to_string();
        let mut all: Vec<(&str, &str)> = vec![
            ("Origin", origin.as_str()),
            ("Content-Type", "application/json"),
            ("Content-Length", length.as_str()),
        ];
        all.extend_from_slice(headers);
        let raw: Vec<(&str, &[u8])> = all
            .iter()
            .map(|(name, value)| (*name, value.as_bytes()))
            .collect();
        self.request_with_body("POST", path, &raw, body.as_bytes())
            .await
    }

    /// The same, already carrying the token every gated call needs.
    async fn post_as_us(&self, path: &str, body: &str) -> Answer {
        self.post(path, body, &[("X-Voice-Token", TOKEN)]).await
    }

    /// The same, with header *values* as bytes rather than text.
    ///
    /// A header value is bytes on the wire and only sometimes text, and the
    /// difference is load-bearing for the origin gate: a value a Rust `String`
    /// cannot hold is exactly the one that must not read as "no header sent".
    /// A test that could only send `&str` could never send that request.
    async fn request_raw(&self, method: &str, path: &str, headers: &[(&str, &[u8])]) -> Answer {
        self.request_with_body(method, path, headers, b"").await
    }

    /// The same again, with a body after the headers.
    async fn request_with_body(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &[u8])],
        body: &[u8],
    ) -> Answer {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))
            .await
            .expect("the server should be listening");

        let mut request = format!("{method} {path} HTTP/1.1\r\n").into_bytes();
        let mut has_host = false;
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("host") {
                has_host = true;
            }
            request.extend_from_slice(name.as_bytes());
            request.extend_from_slice(b": ");
            request.extend_from_slice(value);
            request.extend_from_slice(b"\r\n");
        }
        if !has_host {
            request.extend_from_slice(format!("Host: 127.0.0.1:{}\r\n", self.port).as_bytes());
        }
        request.extend_from_slice(b"Connection: close\r\n\r\n");
        request.extend_from_slice(body);

        stream
            .write_all(&request)
            .await
            .expect("the request should be writable");
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .expect("the response should be readable");
        parse(&raw)
    }

    async fn get(&self, path: &str) -> Answer {
        self.request("GET", path, &[]).await
    }

    /// A GET carrying the token, which is what every `/api/` call needs.
    async fn api(&self, path: &str) -> Answer {
        self.request("GET", path, &[("X-Voice-Token", TOKEN)]).await
    }

    /// A clip of audio, posted the way the page posts one.
    ///
    /// Not JSON: `/api/dictate` is the one endpoint whose body is the data
    /// itself, with the pane and the container in the query.
    async fn clip(&self, path: &str, body: &str) -> Answer {
        let origin = format!("http://127.0.0.1:{}", self.port);
        let length = body.len().to_string();
        self.request_with_body(
            "POST",
            path,
            &[
                ("Origin", origin.as_bytes()),
                ("X-Voice-Token", TOKEN.as_bytes()),
                ("Content-Type", b"application/octet-stream"),
                ("Content-Length", length.as_bytes()),
            ],
            body.as_bytes(),
        )
        .await
    }

    /// A write, presented the way the panel presents one.
    ///
    /// The `Origin` is this server's own and the token is the test token,
    /// because AYEAYE-69's CSRF gate judges every non-GET before anything reads
    /// a body: a write test that sent neither would be refused at that gate and
    /// would look exactly like the endpoint being broken.
    async fn write(&self, path: &str, body: &str) -> Answer {
        self.post_as_us(path, body).await
    }
}

/// One value, percent-encoded the way `encodeURIComponent` encodes it.
///
/// A qualified id carries `/` and `:`, so an id in a query string is always
/// encoded on the way here — and a server that compared the raw text would be
/// looking at different text than the panel sent.
fn encoded(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn settings_on_port(port: u16) -> Settings {
    // A cliban that is not there by default: no test gets to reach a real
    // board by forgetting to say which one it meant.
    settings_with(port, "/nonexistent/cliban")
}

fn settings_with(port: u16, cliban: &str) -> Settings {
    Settings {
        bind: "127.0.0.1".to_string(),
        port,
        allowed_hosts: AllowedHosts::new("127.0.0.1", port, ""),
        token: TOKEN.to_string(),
        peers: registry("desktop"),
        // Pointed at a socket no server is on, so a test that does not care
        // about panes still cannot read the panes of whoever is running the
        // suite. The cases that do care point it at a server of their own.
        tuios: ayeaye::tuios::Tuios::spelled(
            &["/nonexistent/tuios"],
            std::time::Duration::from_secs(1),
        ),
        // Pointed at a home nobody has, for the same reason the tuios above
        // points at a path nobody has: a test that does not care about
        // sessions must not read the ones belonging to whoever is running the
        // suite.
        agents: ayeaye::session::Agents::under("/nonexistent/home"),
        cliban: ayeaye::cliban::Cliban::new(cliban.to_string()),
        // No models and a converter that is not there, so nothing here can load
        // a model or start a process by accident. The cases that care about
        // voice say so.
        voice: Arc::new(ayeaye::dictate::Voice::new(
            ayeaye_core::model::settings::ModelSettings::resolve(|_| None, "")
                .expect("the defaults resolve"),
            ayeaye_core::cleanup::Policy::default(),
            "ayeaye-58-no-such-converter".to_string(),
            ayeaye::swap::Swap::at("127.0.0.1:1").expect("an address nothing listens on"),
        )),
        // No path: a test must never write
        // into the pick history of whoever is running the suite. The case
        // that proves spawn teaches the picker points this at its own file.
        store: None,
        push: None,
        ramble: Default::default(),
        drops: Default::default(),
        drops_dir: None,
        summaries: Arc::new(Mutex::new(ayeaye::overview::SummaryCache::new())),
        // The default a fresh sweep fires on with nothing configured — the
        // same default `ayeaye::notify::Config::resolve` falls back to, so
        // the overview's own assertion of it stays hermetic no matter what
        // is set in the environment the suite happens to run under.
        notify_states: ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
        pr_watch: None,
        satellite: false,
    }
}

// AYEAYE-83 — native PushSubscription JSON is persisted through the gated API.
#[tokio::test]
async fn push_subscriptions_and_vapid_key_use_the_gated_browser_api() {
    let state = scratch().join(format!("push-api-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut settings = settings_on_port(0);
    settings.push = Some(Arc::new(Mutex::new(ayeaye::push::Store::load(&state))));
    let server = Server::start(settings).await;

    assert_eq!(server.get("/api/push/public-key").await.status, 401);
    let key = server.api("/api/push/public-key").await;
    assert_eq!(key.status, 200);
    assert!(key.body_text().contains("\"publicKey\":"));

    let cross_site = server
        .post(
            "/api/push/subscribe",
            r#"{"endpoint":"https://push.example/one","keys":{"p256dh":"key-one","auth":"auth-one"}}"#,
            &[("X-Voice-Token", TOKEN), ("Sec-Fetch-Site", "cross-site")],
        )
        .await;
    assert_eq!(cross_site.status, 403);

    for endpoint in ["one", "two"] {
        let answer = server
            .post_as_us(
                "/api/push/subscribe",
                &format!(r#"{{"endpoint":"https://push.example/{endpoint}","keys":{{"p256dh":"key-{endpoint}","auth":"auth-{endpoint}"}}}}"#),
            )
            .await;
        assert_eq!(answer.status, 200, "{}", answer.body_text());
    }
    server
        .post_as_us(
            "/api/push/unsubscribe",
            r#"{"endpoint":"https://push.example/one"}"#,
        )
        .await;
    let stored = ayeaye::push::Store::load(&state);
    assert_eq!(stored.subscriptions().len(), 1);
    assert_eq!(
        stored.subscriptions()[0].endpoint,
        "https://push.example/two"
    );
}

#[tokio::test]
async fn settled_keys_are_gated_validated_and_survive_a_restart() {
    let state = scratch().join(format!("settled-api-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut settings = settings_on_port(0);
    settings.drops_dir = Some(state.clone());
    let server = Server::start(settings).await;

    assert_eq!(server.get("/api/settled").await.status, 401);
    let body = r#"{"key":"inbox:7:p1","settled":true}"#;
    assert_eq!(server.post("/api/settled", body, &[]).await.status, 401);
    let cross_site = server
        .request(
            "POST",
            "/api/settled",
            &[("Origin", "https://evil.example"), ("X-Voice-Token", TOKEN)],
        )
        .await;
    assert_eq!(cross_site.status, 403);

    for (bad, why) in [
        ("nope", "bad json"),
        (r#"{"settled":true}"#, "key must be a non-empty string"),
        (
            r#"{"key":"a","settled":1}"#,
            "settled must be true or false",
        ),
    ] {
        let refused = server.post_as_us("/api/settled", bad).await;
        assert_eq!(refused.status, 400, "{bad}");
        assert!(refused.body_text().contains(why), "{}", refused.body_text());
    }

    let added = server.post_as_us("/api/settled", body).await;
    assert_eq!(added.status, 200, "{}", added.body_text());
    assert_eq!(added.body_text(), r#"{"settled":["inbox:7:p1"]}"#);

    let mut restarted = settings_on_port(0);
    restarted.drops_dir = Some(state.clone());
    let restarted = Server::start(restarted).await;
    assert_eq!(
        restarted.api("/api/settled").await.body_text(),
        r#"{"settled":["inbox:7:p1"]}"#
    );
    let removed = restarted
        .post_as_us("/api/settled", r#"{"key":"inbox:7:p1","settled":false}"#)
        .await;
    assert_eq!(removed.body_text(), r#"{"settled":[]}"#);
}

#[tokio::test]
async fn pins_are_gated_validated_ordered_separate_and_survive_a_restart() {
    let state = scratch().join(format!("pins-api-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&state);
    let mut settings = settings_on_port(0);
    settings.drops_dir = Some(state.clone());
    let server = Server::start(settings).await;

    assert_eq!(server.get("/api/pins").await.status, 401);
    let pin = |key: &str, pinned: bool| format!(r#"{{"key":"{key}","pinned":{pinned}}}"#);
    assert_eq!(
        server.post("/api/pins", &pin("p1", true), &[]).await.status,
        401
    );

    for (bad, why) in [
        ("nope", "bad json"),
        (r#"{"pinned":true}"#, "key must be a non-empty string"),
        (r#"{"key":"a","pinned":1}"#, "pinned must be true or false"),
        (
            r#"{"key":"a","settled":true}"#,
            "pinned must be true or false",
        ),
    ] {
        let refused = server.post_as_us("/api/pins", bad).await;
        assert_eq!(refused.status, 400, "{bad}");
        assert!(refused.body_text().contains(why), "{}", refused.body_text());
    }

    for key in ["p2", "p1", "p3"] {
        let added = server.post_as_us("/api/pins", &pin(key, true)).await;
        assert_eq!(added.status, 200, "{}", added.body_text());
    }
    let removed = server.post_as_us("/api/pins", &pin("p1", false)).await;
    assert_eq!(removed.body_text(), r#"{"pins":["p2","p3"]}"#);
    let settled = server
        .post_as_us("/api/settled", r#"{"key":"inbox:1","settled":true}"#)
        .await;
    assert_eq!(settled.body_text(), r#"{"settled":["inbox:1"]}"#);

    let mut restarted = settings_on_port(0);
    restarted.drops_dir = Some(state.clone());
    let restarted = Server::start(restarted).await;
    assert_eq!(
        restarted.api("/api/pins").await.body_text(),
        r#"{"pins":["p2","p3"]}"#
    );
    assert_eq!(
        restarted.api("/api/settled").await.body_text(),
        r#"{"settled":["inbox:1"]}"#
    );
}

/// A deployment of one machine, under the name a test wants to see.
fn registry(name: &str) -> Registry {
    Registry::new(vec![Peer::here(HostName::new(name).expect("a host name"))])
        .expect("one peer, and it is this machine")
}

/// Where the cliban stand-ins and their argv logs live.
fn scratch() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("serve-stand-ins")
}

/// Where one stand-in records what it was asked.
///
/// One log per stand-in, and one stand-in per test: a single shared log would
/// be appended to by every test running beside this one, and "these are the
/// three questions asked" would be a claim about the whole suite.
fn argv_log(stand_in: &str) -> std::path::PathBuf {
    scratch().join(format!("{stand_in}.argv"))
}

/// The command lines a stand-in was run with, in order.
///
/// Empty when it was never started at all, which is how a test proves that
/// something was refused before any process existed.
fn asked(stand_in: &str) -> Vec<String> {
    std::fs::read_to_string(argv_log(stand_in))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Every cliban stand-in, written once before any of them is ever run.
///
/// Never the real cliban: this project is tracked on the board the real one
/// would answer about. Written up front rather than per test because these
/// tests run in parallel threads in one process, and a `fork` in one thread
/// while another still holds the file open for writing is an intermittent
/// `ETXTBSY` on the exec.
///
/// Every one of them records its argv first, so "cliban was never started" is
/// a thing a test can observe rather than infer from a status code.
fn stand_ins() -> &'static std::path::PathBuf {
    static WRITTEN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    WRITTEN.get_or_init(|| {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;

        let directory = scratch();
        std::fs::create_dir_all(&directory).expect("a writable temporary directory");

        // What a board looks like: one project, one milestone, one issue, plus
        // a blank line and a truncated one, which a real pipe can produce and
        // which must cost their own row and nothing else.
        const ANSWERS: &str = concat!(
            "case \"$1 $2 $3\" in\n",
            "  'project ls --json')   printf '%s\\n' ",
            "'{\"key\":\"AYEAYE\",\"name\":\"AyeAye\"}' '' '{\"key\":\"CLI\"' ",
            "'{\"key\":\"CLI\",\"name\":\"Cliban\"}' ;;\n",
            "  'milestone ls --json') printf '%s\\n' ",
            "'{\"name\":\"One binary\",\"project\":\"AYEAYE\",\"status\":\"open\"}' ;;\n",
            "  'issue ls --json')     printf '%s\\n' ",
            "'{\"key\":\"AYEAYE-53\",\"status\":\"in-progress\"}' ;;\n",
            "  'issue show '*)        printf '%s\\n' ",
            "'{\"key\":\"AYEAYE-53\",\"title\":\"Board integration\"}' ;;\n",
            // Anything else is a question this stand-in was not expecting, and
            // saying so is what makes a dropped `--json` visible rather than
            // silently answered.
            "  *) echo \"unexpected: $*\" >&2; exit 64 ;;\n",
            "esac\n",
        );

        // Answers `project ls` and fails everything after it: the board's
        // "only the first call is a failure" decision has no other witness.
        const HALF: &str = concat!(
            "case \"$1 $2 $3\" in\n",
            "  'project ls --json') printf '%s\\n' ",
            "'{\"key\":\"AYEAYE\",\"name\":\"AyeAye\"}' ;;\n",
            "  *) echo 'cliban: no such view' >&2; exit 1 ;;\n",
            "esac\n",
        );

        for (name, body) in [
            ("board-answers", ANSWERS),
            ("projects-answers", ANSWERS),
            ("issue-answers", ANSWERS),
            ("gated-answers", ANSWERS),
            ("must-not-run", ANSWERS),
            ("half-answers", HALF),
            (
                "fails",
                "echo 'cliban: unable to open database file' >&2\nexit 1",
            ),
            ("garbles", "echo 'not json at all'"),
        ] {
            let path = directory.join(name);
            let log = argv_log(name);
            let _ = std::fs::remove_file(&log);
            let mut file = std::fs::File::create(&path).expect("a written stand-in");
            write!(
                file,
                "#!/bin/sh\necho \"$*\" >> {}\n{body}\n",
                log.to_string_lossy()
            )
            .expect("a written stand-in");
            drop(file);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                .expect("a runnable stand-in");
        }
        directory
    })
}

/// A server whose cliban is the named stand-in.
async fn served_by(stand_in: &str) -> Server {
    let program = stand_ins().join(stand_in);
    Server::start(settings_with(0, &program.to_string_lossy())).await
}

fn parse(raw: &[u8]) -> Answer {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("a response should have a header block");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let body = raw[split + 4..].to_vec();

    let mut lines = head.lines();
    let status_line = lines.next().expect("a status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status code in {status_line:?}"));

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_lowercase(), value.trim().to_string());
        }
    }
    Answer {
        status,
        headers,
        body,
    }
}

// AYEAYE-42 — "a browser can load the panel from the Rust binary". Not the
// route table resolving correctly: an actual socket, an actual GET, and the
// bytes of app.html coming back.
#[tokio::test]
async fn a_browser_gets_the_panel_from_a_real_socket() {
    let server = Server::started().await;
    let answer = server.get("/").await;

    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        answer.body,
        ayeaye::assets::bytes("app.html").expect("app.html is embedded"),
        "the panel served is not the panel compiled in"
    );
    assert!(
        answer.body_text().contains("<!doctype html")
            || answer.body_text().contains("<!DOCTYPE html"),
        "the body does not look like the panel"
    );
}

// AYEAYE-42 — "the port is configurable so both daemons can run side by side".
// The unit test proves which port wins the argument; this proves the server
// actually listens on the one that won, which is the half a browser cares
// about.
#[tokio::test]
async fn the_server_listens_on_the_port_it_was_configured_with() {
    // Borrow a port from the kernel and hand it back, so the number below is
    // one that was free a moment ago rather than one that was hoped for.
    //
    // Between handing it back and the server taking it, any other test in this
    // binary asking for port 0 can be given the same number — so this is tried
    // a few times rather than once. The claim is about which port the server
    // binds; losing a race for a port is not that claim failing, and a test
    // that cannot tell the two apart goes red for reasons nobody can act on.
    let mut refusals = Vec::new();
    for _ in 0..8 {
        let scout = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("port 0 should always bind");
        let chosen = scout.local_addr().expect("a bound address").port();
        drop(scout);

        let settings = settings_on_port(chosen);
        // The server's own bind, as `Server::start` uses — the port has to be
        // known before it starts, and this is the only way to know it.
        let listener = match ayeaye::server::listen(&settings).await {
            Ok(listener) => listener,
            Err(why) => {
                refusals.push(format!("{chosen}: {why}"));
                continue;
            }
        };
        let server = Server::serving(listener, settings);
        assert_eq!(server.port, chosen, "the server moved to a different port");
        assert_eq!(server.get("/").await.status, 200);
        return;
    }
    panic!("no borrowed port was still free when the server reached for it: {refusals:?}");
}

// AYEAYE-42 — the board, the manifest and the icons are what turn the panel
// from a page into an installed app; each has to arrive with the type the
// daemon sends, and with the bytes that were compiled in.
#[tokio::test]
async fn every_page_manifest_and_icon_is_served_with_its_type() {
    let server = Server::started().await;
    let expected = [
        ("/board", "board.html", "text/html; charset=utf-8"),
        ("/board.html", "board.html", "text/html; charset=utf-8"),
        ("/index.html", "app.html", "text/html; charset=utf-8"),
        ("/message", "app.html", "text/html; charset=utf-8"),
        (
            "/manifest.webmanifest",
            "manifest.webmanifest",
            "application/manifest+json",
        ),
        ("/favicon.ico", "favicon.ico", "image/x-icon"),
        ("/icon-192.png", "icon-192.png", "image/png"),
        (
            "/icon-maskable-512.png",
            "icon-maskable-512.png",
            "image/png",
        ),
    ];

    for (path, file, content_type) in expected {
        let answer = server.get(path).await;
        assert_eq!(answer.status, 200, "status for {path}");
        assert_eq!(
            answer.header("content-type"),
            Some(content_type),
            "type for {path}"
        );
        assert_eq!(
            answer.body,
            ayeaye::assets::bytes(file).expect("the file is embedded"),
            "bytes for {path}"
        );
        // Every response the daemon sends is uncacheable, and these describe
        // live state as much as the API does.
        assert_eq!(
            answer.header("cache-control"),
            Some("no-store"),
            "cache for {path}"
        );
    }
}

// AYEAYE-85 — the browser can register the embedded worker for the whole app.
#[tokio::test]
async fn the_service_worker_is_served_as_javascript_with_root_scope() {
    let answer = Server::started().await.get("/service-worker.js").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("content-type"), Some("text/javascript"));
    assert_eq!(answer.header("service-worker-allowed"), Some("/"));
    assert_eq!(
        answer.body,
        ayeaye::assets::bytes("service-worker.js").expect("the worker is embedded")
    );
}

// AYEAYE-210 — the helpers the daemon's pages share are one embedded script,
// served as JavaScript so a page's plain <script src> runs it.
#[tokio::test]
async fn the_shared_script_is_served_as_javascript() {
    let answer = Server::started().await.get("/common.js").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("content-type"), Some("text/javascript"));
    assert_eq!(
        answer.body,
        ayeaye::assets::bytes("common.js").expect("the shared script is embedded")
    );
}

// AYEAYE-211 — the desktop page and every view script it loads are open like
// the phone's pages: the Tauri window loads them before it has a cookie, and
// each later view ticket fills only its own file.
#[tokio::test]
async fn the_desktop_page_and_its_view_scripts_are_served_without_a_token() {
    let server = Server::started().await;
    let page = server.get("/desktop").await;
    assert_eq!(page.status, 200);
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(page.body, ayeaye::assets::bytes("desktop.html").unwrap());
    for view in ["work", "inbox", "drops", "board", "palette", "machines"] {
        let answer = server.get(&format!("/desktop/{view}.js")).await;
        assert_eq!(answer.status, 200, "status for {view}");
        assert_eq!(
            answer.header("content-type"),
            Some("text/javascript"),
            "type for {view}"
        );
        assert_eq!(
            answer.body,
            ayeaye::assets::bytes(&format!("desktop/{view}.js")).unwrap(),
            "bytes for {view}"
        );
    }
}

// AYEAYE-42 — the Host gate applies to everything, pages included. A page on
// an attacker's origin that resolves their name to this address still sends
// their Host, and that is what has to be refused — before any route is even
// looked up.
#[tokio::test]
async fn a_foreign_host_is_refused_even_for_the_panel() {
    let server = Server::started().await;
    for path in ["/", "/board", "/favicon.ico", "/api/overview"] {
        let answer = server
            .request("GET", path, &[("Host", "evil.example")])
            .await;
        assert_eq!(answer.status, 403, "status for {path}");
        assert_eq!(
            answer.body_text(),
            r#"{"error":"forbidden"}"#,
            "body for {path}"
        );
    }
    // And the same request with the right Host is not refused, or the test
    // above would pass on a server that refused everything.
    assert_eq!(server.get("/").await.status, 200);
}

// AYEAYE-42 — the token gate: an /api/ path is refused before it is answered,
// then accepted by header or by the login cookie.
#[tokio::test]
async fn the_api_needs_a_token_by_header_or_by_cookie() {
    let server = Server::started().await;

    let anonymous = server.get("/api/overview").await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(anonymous.body_text(), r#"{"error":"unauthorized"}"#);

    let wrong = server
        .request(
            "GET",
            "/api/overview",
            &[("X-Voice-Token", "not-the-token")],
        )
        .await;
    assert_eq!(wrong.status, 401, "a wrong token is not a token");

    let by_header = server
        .request("GET", "/api/overview", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(by_header.status, 200);

    let by_cookie = server
        .request(
            "GET",
            "/api/overview",
            &[("Cookie", &format!("theme=dark; voice_token={TOKEN}"))],
        )
        .await;
    assert_eq!(
        by_cookie.status, 200,
        "the login cookie should authenticate"
    );
}

// AYEAYE-42 — anything that could write is gated whatever it names, which is
// what the daemon's do_POST does before it looks at the path.
#[tokio::test]
async fn a_post_needs_a_token_even_for_a_page() {
    let server = Server::started().await;
    for path in ["/", "/board", "/nope"] {
        let answer = server.request("POST", path, &[]).await;
        assert_eq!(answer.status, 401, "POST {path} must need a token");
    }
}

// AYEAYE-69 — the CSRF gate, over the wire. A browser labels a request from
// somebody else's page `Sec-Fetch-Site: cross-site`, and that is refused at
// every path and by every method that is not a read — before the token is
// looked at, so a stolen or guessed token buys nothing, and with the same 403
// the Host gate gives so a refused write cannot be told apart from a refused
// host.
#[tokio::test]
async fn a_cross_site_write_is_refused_before_the_token_is_looked_at() {
    let server = Server::started().await;
    for path in ["/", "/board", "/api/answer", "/nope"] {
        for headers in [
            vec![("Sec-Fetch-Site", "cross-site")],
            // With the right token, which must not buy past this gate.
            vec![("Sec-Fetch-Site", "cross-site"), ("X-Voice-Token", TOKEN)],
        ] {
            let answer = server.request("POST", path, &headers).await;
            assert_eq!(answer.status, 403, "POST {path} with {headers:?}");
            assert_eq!(answer.body_text(), r#"{"error":"forbidden"}"#);
        }
    }
    // Not only POST: the router sends every method to the one handler, so the
    // gate covers a verb nobody has mounted an endpoint on yet.
    for method in ["PUT", "PATCH", "DELETE", "OPTIONS"] {
        let answer = server
            .request(method, "/api/answer", &[("Sec-Fetch-Site", "cross-site")])
            .await;
        assert_eq!(answer.status, 403, "{method} /api/answer");
    }
}

// AYEAYE-69 — the other half of the label: an `Origin` naming a host this
// daemon does not answer to, and the opaque `null` a sandboxed frame sends.
// The same request from this server's own origin has to reach the token gate,
// or the test above would pass on a server that refused every write.
#[tokio::test]
async fn a_write_from_a_foreign_origin_is_refused_and_one_from_here_is_not() {
    let server = Server::started().await;
    let ours = format!("http://127.0.0.1:{}", server.port);

    for origin in [
        "https://evil.example",
        "null",
        "http://127.0.0.1.evil.example",
    ] {
        let answer = server
            .request("POST", "/api/answer", &[("Origin", origin)])
            .await;
        assert_eq!(answer.status, 403, "POST from {origin}");
        assert_eq!(answer.body_text(), r#"{"error":"forbidden"}"#);
    }

    // 401, not 403: this origin passed the CSRF gate and was stopped by the
    // token gate behind it, which is the order the daemon refuses in.
    let anonymous = server
        .request("POST", "/api/answer", &[("Origin", ours.as_str())])
        .await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(anonymous.body_text(), r#"{"error":"unauthorized"}"#);

    // And with the token both gates let it through and the endpoint itself
    // answers. AYEAYE-48 gave this path a handler, so what a bodiless POST gets
    // is that handler refusing an empty body — which is still the proof this
    // test was written for: neither gate stopped it.
    let authorized = server
        .request(
            "POST",
            "/api/answer",
            &[("Origin", ours.as_str()), ("X-Voice-Token", TOKEN)],
        )
        .await;
    assert_eq!(authorized.status, 400);
    assert_eq!(authorized.body_text(), r#"{"error":"bad json"}"#);
}

// AYEAYE-69 — a read is exempt, which is not a detail: a page on any origin
// may link to this one, and a link preview or a PWA install check fetches an
// icon with `Sec-Fetch-Site: cross-site` on it. Gating reads would break that
// for no gain, since a read changes nothing.
#[tokio::test]
async fn a_cross_site_read_is_still_answered() {
    let server = Server::started().await;
    let labelled: &[(&str, &str)] = &[
        ("Sec-Fetch-Site", "cross-site"),
        ("Origin", "https://evil.example"),
    ];

    for path in ["/", "/favicon.ico", "/manifest.webmanifest"] {
        assert_eq!(
            server.request("GET", path, labelled).await.status,
            200,
            "a cross-site GET of {path} is a read"
        );
    }
    assert_eq!(
        server
            .request("HEAD", "/favicon.ico", labelled)
            .await
            .status,
        200
    );
}

// AYEAYE-69 — an `Origin` whose bytes are not text, sent as bytes. `to_str()`
// cannot render these, and `to_str().ok()` would call them `None` — the same
// answer as a client that sent no `Origin`, which is allowed. Nobody is kept
// out by refusing them who could not simply omit the header instead; what this
// pins is that the server can still tell the two apart, which is the property
// the next caller of this gate will need.
//
// It is also the only test here that can send a request a Rust `String` cannot
// hold, which is why the harness grew `request_raw`.
#[tokio::test]
async fn an_origin_whose_bytes_are_not_text_is_refused() {
    let server = Server::started().await;
    // 0xFF is legal in a header value (RFC 9110 obs-text) and is not UTF-8.
    let hostile: &[u8] = b"https://\xff\xfe.example";

    let write = server
        .request_raw("POST", "/api/answer", &[("Origin", hostile)])
        .await;
    assert_eq!(
        write.status, 403,
        "an Origin the server cannot read must not read as no Origin at all"
    );
    assert_eq!(write.body_text(), r#"{"error":"forbidden"}"#);

    // A read is still a read, and the server is still answering afterwards.
    let read = server
        .request_raw("GET", "/favicon.ico", &[("Origin", hostile)])
        .await;
    assert_eq!(read.status, 200);
}

// AYEAYE-42 — the handshake a phone does once: a token in the query comes back
// as the cookie, and the browser is sent on to where it was going.
#[tokio::test]
async fn the_login_handshake_sets_the_cookie_and_redirects() {
    let server = Server::started().await;

    let answer = server
        .get(&format!("/login?token={TOKEN}&next=/board"))
        .await;
    assert_eq!(answer.status, 303);
    assert_eq!(answer.header("location"), Some("/board"));
    assert_eq!(
        answer.header("set-cookie"),
        Some(
            format!("voice_token={TOKEN}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict")
                .as_str()
        )
    );

    // The app's own URL is the same handshake, so one bookmarked link works.
    let at_root = server.get(&format!("/?token={TOKEN}")).await;
    assert_eq!(at_root.status, 303);
    assert_eq!(at_root.header("location"), Some("/"));

    let wrong = server.get("/login?token=not-the-token").await;
    assert_eq!(wrong.status, 401);
    assert_eq!(
        wrong.header("set-cookie"),
        None,
        "a refusal must set nothing"
    );
}

// AYEAYE-42 — `next` is attacker-supplied, and it arrives percent-encoded. A
// check that looked at the raw text would pass `%2F%2Fevil.example` straight
// through to a browser that reads it as a host.
#[tokio::test]
async fn a_hostile_next_cannot_bounce_the_browser_off_this_origin() {
    let server = Server::started().await;
    for hostile in [
        "//evil.example",
        "%2F%2Fevil.example",
        "https://evil.example",
        "/%5Cevil.example",
    ] {
        let answer = server
            .get(&format!("/login?token={TOKEN}&next={hostile}"))
            .await;
        assert_eq!(answer.status, 303, "status for {hostile}");
        assert_eq!(
            answer.header("location"),
            Some("/"),
            "{hostile} must not survive as a redirect target"
        );
    }
}

// AYEAYE-42 — regression, found at the final gate. `next` is percent-decoded
// before it is used, so a CRLF survived into the `Location:` header: the
// response could not be built, the worker panicked, and the client got a
// dropped connection instead of an answer. An authenticated caller could do it
// to itself, which is not a breach, but a network-reachable panic is not an
// answer either.
#[tokio::test]
async fn control_characters_in_next_do_not_kill_the_response() {
    let server = Server::started().await;
    for hostile in [
        "%2Fa%0d%0aX-Injected:%20yes",
        "%2Fa%0aX-Injected:%20yes",
        "%2Fa%00b",
    ] {
        let answer = server
            .get(&format!("/login?token={TOKEN}&next={hostile}"))
            .await;
        assert_eq!(answer.status, 303, "status for {hostile}");
        assert_eq!(
            answer.header("location"),
            Some("/"),
            "{hostile} must not reach the Location header"
        );
        assert_eq!(
            answer.header("x-injected"),
            None,
            "{hostile} spliced a header into the response"
        );
    }
    // The server is still answering afterwards, which a panicked worker that
    // took the runtime down with it would not be.
    assert_eq!(server.get("/").await.status, 200);
}

// AYEAYE-42 — HEAD is the ticket's one deliberate widening over the daemon
// (which 501s it). The pure test says the gate is open; this says the server
// actually answers, with headers and no body.
#[tokio::test]
async fn head_is_answered_where_get_is_and_gated_where_get_is() {
    let server = Server::started().await;

    let open = server.request("HEAD", "/favicon.ico", &[]).await;
    assert_eq!(open.status, 200);
    assert_eq!(open.header("content-type"), Some("image/x-icon"));
    assert!(open.body.is_empty(), "HEAD must not return a body");

    let gated = server.request("HEAD", "/api/overview", &[]).await;
    assert_eq!(gated.status, 401, "HEAD is gated exactly where GET is");
}

// AYEAYE-42 — the login handshake is a GET. The daemon's do_POST has no route
// for /login and falls through to 404; answering a POST with a Set-Cookie
// would be a divergence nobody asked for.
#[tokio::test]
async fn the_login_handshake_is_not_reachable_by_post() {
    let server = Server::started().await;
    let answer = server
        .request(
            "POST",
            &format!("/login?token={TOKEN}"),
            &[("X-Voice-Token", TOKEN)],
        )
        .await;
    assert_eq!(answer.status, 404);
    assert_eq!(answer.header("set-cookie"), None);
}

// A TuiOS that cannot be asked answers an empty list carrying the reason
// rather than an error: the panel polls this and has to keep rendering.
#[tokio::test]
async fn a_tuios_that_cannot_be_asked_answers_an_empty_list_with_the_reason() {
    let server = Server::started().await;
    let answer = server
        .request("GET", "/api/panes", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(answer.status, 200);
    let body = answer.body_text();
    assert!(
        body.starts_with(r#"{"host":"desktop","panes":[],"error":"#),
        "{body}"
    );
}

// AYEAYE-51 — the agent is an allowlist and the directory has to exist. Both
// refusals are the daemon's own words, because they are put on screen unchanged
// by a page this ticket does not touch.
#[tokio::test]
async fn a_spawn_is_refused_for_an_unknown_agent_or_a_directory_that_is_not_there() {
    let settings = settings_on_port(0);
    let server = Server::start(settings).await;

    for (body, expected) in [
        (r#"{"dir":"/tmp","agent":"bash"}"#, "unknown agent"),
        (r#"{"dir":"/tmp","agent":"sh -c id"}"#, "unknown agent"),
        (r#"{"dir":"/tmp"}"#, "unknown agent"),
        (
            r#"{"dir":"/nope/ayeaye-51","agent":"claude"}"#,
            "no such directory",
        ),
        // A file is not a directory, and neither is nothing.
        (
            r#"{"dir":"/etc/hostname","agent":"claude"}"#,
            "no such directory",
        ),
        (r#"{"agent":"claude"}"#, "no such directory"),
        (r#"{"dir":"","agent":"claude"}"#, "no such directory"),
    ] {
        let answer = server.post_as_us("/api/spawn", body).await;
        assert_eq!(answer.status, 400, "for {body}");
        assert_eq!(
            answer.body_text(),
            format!(r#"{{"error":"{expected}"}}"#),
            "for {body}"
        );
    }

    // A body that is not a request at all.
    for body in ["[1,2,3]", "{not json", r#""hello""#] {
        let answer = server.post_as_us("/api/spawn", body).await;
        assert_eq!(answer.status, 400, "for {body}");
        assert_eq!(answer.body_text(), r#"{"error":"bad json"}"#, "for {body}");
    }
}

// AYEAYE-51 — "the spawn request body carries an optional host field defaulting
// to this machine, so the shape is right for federation without implementing
// it". Optional is the half the panel depends on today; resolved through the
// registry is the half that makes it a shape rather than a decoration — this
// machine by name works, and a machine nobody registered is refused by name
// rather than quietly started here.
#[tokio::test]
async fn the_host_field_defaults_to_this_machine_and_is_resolved_rather_than_ignored() {
    let settings = settings_on_port(0);
    let server = Server::start(settings).await;

    // Naming this machine is the same request as naming nothing: both get as
    // far as the agent check rather than being refused for their host.
    for host in [r#""host":"desktop","#, r#""host":"DESKTOP","#, ""] {
        let answer = server
            .post_as_us(
                "/api/spawn",
                &format!(r#"{{{host}"dir":"/tmp","agent":"nonesuch"}}"#),
            )
            .await;
        assert_eq!(
            answer.body_text(),
            r#"{"error":"unknown agent"}"#,
            "host {host:?} is this machine and must not be refused for its host"
        );
    }

    // A machine this deployment has never heard of is refused by name, and
    // nothing is started here on its behalf.
    let elsewhere = server
        .post_as_us(
            "/api/spawn",
            r#"{"host":"gpu-box","dir":"/tmp","agent":"claude"}"#,
        )
        .await;
    assert_eq!(elsewhere.status, 400);
    assert!(
        elsewhere.body_text().contains("gpu-box"),
        "{}",
        elsewhere.body_text()
    );
}

// AYEAYE-51 — a spawn is a write, so it is behind both gates the daemon puts in
// front of one. Worth its own test rather than trusted to the route table: the
// CSRF gate lives above route resolution, so an endpoint added to the router
// instead of to the handler would pass every unit test and sit outside it.
#[tokio::test]
async fn spawning_needs_a_token_and_is_refused_from_another_site() {
    let server = Server::started().await;
    let body = r#"{"dir":"/tmp","agent":"claude"}"#;

    assert_eq!(
        server.post("/api/spawn", body, &[]).await.status,
        401,
        "a spawn with no token must be refused"
    );

    // 403 and *before* the token, so a stolen token buys nothing here.
    for headers in [
        vec![("Sec-Fetch-Site", "cross-site")],
        vec![("Sec-Fetch-Site", "cross-site"), ("X-Voice-Token", TOKEN)],
    ] {
        let answer = server.post("/api/spawn", body, &headers).await;
        assert_eq!(answer.status, 403, "with {headers:?}");
        assert_eq!(answer.body_text(), r#"{"error":"forbidden"}"#);
    }

    // And a GET of it is nothing at all: this endpoint acts, and an action
    // behind a GET would be an action outside the CSRF gate.
    assert_eq!(
        server
            .request("GET", "/api/spawn", &[("X-Voice-Token", TOKEN)])
            .await
            .status,
        404
    );
}

// AYEAYE-51 — a kill is a write, so it is behind both gates, and it is a POST
// for the same reason a spawn is: the CSRF gate exempts reads.
#[tokio::test]
async fn killing_needs_a_token_and_is_refused_from_another_site() {
    let server = Server::started().await;
    let body = r#"{"pane":"desktop/%0"}"#;

    assert_eq!(server.post("/api/kill", body, &[]).await.status, 401);
    for headers in [
        vec![("Sec-Fetch-Site", "cross-site")],
        vec![("Sec-Fetch-Site", "cross-site"), ("X-Voice-Token", TOKEN)],
    ] {
        assert_eq!(
            server.post("/api/kill", body, &headers).await.status,
            403,
            "with {headers:?}"
        );
    }
    assert_eq!(
        server
            .request("GET", "/api/kill", &[("X-Voice-Token", TOKEN)])
            .await
            .status,
        404
    );
}

// AYEAYE-43 — and it is gated like everything else under /api/, by header or by
// the login cookie. A pane list names every session on the machine.
#[tokio::test]
async fn the_pane_list_needs_a_token() {
    let server = Server::started().await;
    assert_eq!(server.get("/api/panes").await.status, 401);
    assert_eq!(
        server
            .request("GET", "/api/panes", &[("X-Voice-Token", "not-the-token")])
            .await
            .status,
        401
    );
    assert_eq!(
        server
            .request(
                "GET",
                "/api/panes",
                &[("Cookie", &format!("voice_token={TOKEN}"))]
            )
            .await
            .status,
        200,
        "the login cookie should authenticate"
    );
}

// AYEAYE-53 — "board rows are fetched and rendered". The page's `load()` reads
// `d.projects`, `d.milestones` and `d.issues`, so this asserts all three
// arrive; and it asserts the three questions asked of cliban are the daemon's
// own argv, because the sort orders are what put the board in the order the
// page renders and nothing downstream would notice them missing.
#[tokio::test]
async fn the_board_is_fetched_with_the_questions_the_daemon_asks() {
    let server = served_by("board-answers").await;

    let answer = server
        .request("GET", "/api/cliban/board", &[("X-Voice-Token", TOKEN)])
        .await;

    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("content-type"), Some("application/json"));
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    let data: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(data["projects"].as_array().unwrap().len(), 2);
    assert!(
        data["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["source"] == "projects")
    );
    assert_eq!(data["milestones"][0]["name"], "One binary");
    assert_eq!(data["issues"][0]["status"], "in-progress");
    assert_eq!(
        asked("board-answers"),
        vec![
            "project ls --json",
            "milestone ls --json --sort activity --project AYEAYE",
            "issue ls --json --sort position --project AYEAYE",
            "milestone ls --json --sort activity --project CLI",
            "issue ls --json --sort position --project CLI"
        ]
    );
}

// AYEAYE-53 — "a missing or failing board tool degrades to an empty board with
// a stated reason, never to a broken panel". Both halves: a cliban that fails
// and a cliban that is not there. `load()` in board.html reads `d.error` and
// draws it with a retry, so the body has to parse and the reason has to be in
// `error` — a 500 with an unreadable body is the broken panel.
#[tokio::test]
async fn a_failing_or_missing_cliban_is_a_stated_reason_the_page_can_draw() {
    for (stand_in, expected) in [
        ("fails", "cliban: unable to open database file"),
        ("/nonexistent/cliban", "/nonexistent/cliban"),
    ] {
        let server = if stand_in.starts_with('/') {
            Server::start(settings_with(0, stand_in)).await
        } else {
            served_by(stand_in).await
        };

        let answer = server
            .request("GET", "/api/cliban/board", &[("X-Voice-Token", TOKEN)])
            .await;

        assert_eq!(answer.status, 500, "for {stand_in}");
        let body = answer.body_text();
        assert!(
            ayeaye_core::json::is_value(&body),
            "the degraded body must still parse: {body}"
        );
        let reason = ayeaye_core::json::string_member(&body, "error")
            .unwrap_or_else(|| panic!("no stated reason in {body}"));
        assert!(reason.contains(expected), "{reason}");
    }
}

// AYEAYE-53 — only the *first* of the board's three calls is a failure, which
// is the daemon's `cliban_board` and a decision rather than an oversight: a
// board with no milestones is still a board, where a board with no projects
// has nothing to render at all. Nothing else in the suite can see this — a
// cliban that fails everything only ever exercises the first call.
#[tokio::test]
async fn a_board_whose_later_queries_fail_is_still_a_board() {
    let server = served_by("half-answers").await;

    let answer = server
        .request("GET", "/api/cliban/board", &[("X-Voice-Token", TOKEN)])
        .await;

    assert_eq!(answer.status, 200, "{}", answer.body_text());
    let data: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    assert_eq!(data["projects"][0]["name"], "AyeAye");
    assert_eq!(data["errors"].as_array().unwrap().len(), 2);
    assert!(data["error"].as_str().unwrap().contains("no such view"));
    // And it did ask, rather than skipping them once the first had answered.
    assert_eq!(asked("half-answers").len(), 3);
}

// AYEAYE-53 — the app page linkifies ticket references from this list, and its
// own fetch swallows a failure into a silent catch. So the contract is that it
// degrades to *no links*: an empty list and a 200, never an error.
#[tokio::test]
async fn the_project_keys_degrade_to_no_links_rather_than_to_an_error() {
    let answered = served_by("projects-answers").await;
    let answer = answered
        .request("GET", "/api/cliban/projects", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body_text(), r#"{"keys":["AYEAYE","CLI"]}"#);
    // The one question, with the flag that makes the answer parseable. Without
    // `--json` cliban prints a table, every line of which is dropped as a row,
    // and this endpoint degrades to no links with nothing saying why.
    assert_eq!(asked("projects-answers"), vec!["project ls --json"]);

    let absent = Server::started().await;
    let answer = absent
        .request("GET", "/api/cliban/projects", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(
        answer.status, 200,
        "a missing cliban is fewer links, not 500"
    );
    assert_eq!(answer.body_text(), r#"{"keys":[]}"#);
}

// AYEAYE-53 — the key a request names lands in a subprocess argv, so a key
// that is not shaped like one is refused before anything is started. The 400
// and the untouched argv log are the two halves of that claim.
#[tokio::test]
async fn a_key_that_is_not_a_key_is_refused_before_cliban_is_started() {
    // A stand-in that answers perfectly well and records every call: the 400
    // alone would not say whether the process was started and its answer
    // thrown away.
    let server = served_by("must-not-run").await;

    for key in ["", "--help", "AYEAYE", "AYE%20AYE-1", "AYEAYE-53%0Als"] {
        let answer = server
            .request(
                "GET",
                &format!("/api/cliban/issue?key={key}"),
                &[("X-Voice-Token", TOKEN)],
            )
            .await;
        assert_eq!(answer.status, 400, "for key {key:?}");
        assert_eq!(answer.body_text(), r#"{"error":"bad key"}"#);
    }

    // A key with no `key` parameter at all is the same refusal.
    let answer = server
        .request("GET", "/api/cliban/issue", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(answer.status, 400);

    assert!(
        asked("must-not-run").is_empty(),
        "cliban was started for a key that is not a key: {:?}",
        asked("must-not-run")
    );
}

// AYEAYE-53 — a real key gets cliban's own object back, and output that is not
// one gets the daemon's "unreadable cliban output" rather than a body the
// page's `.json()` throws on.
#[tokio::test]
async fn a_real_key_gets_the_issue_and_garbled_output_gets_a_reason() {
    let server = served_by("issue-answers").await;
    let answer = server
        .request(
            "GET",
            "/api/cliban/issue?key=AYEAYE-53",
            &[("X-Voice-Token", TOKEN)],
        )
        .await;
    assert_eq!(answer.status, 200);
    // The key reaches cliban as its own argument, and `--json` with it.
    assert_eq!(asked("issue-answers"), vec!["issue show AYEAYE-53 --json"]);
    assert_eq!(
        ayeaye_core::json::string_member(answer.body_text().trim(), "title").as_deref(),
        Some("Board integration")
    );

    let garbled = served_by("garbles").await;
    let answer = garbled
        .request(
            "GET",
            "/api/cliban/issue?key=AYEAYE-53",
            &[("X-Voice-Token", TOKEN)],
        )
        .await;
    assert_eq!(answer.status, 500);
    assert_eq!(
        answer.body_text(),
        r#"{"error":"unreadable cliban output"}"#
    );
}

// AYEAYE-53 — every one of these is under /api/, which AYEAYE-42 already gates
// as one table rather than per route. This is the assertion that says so out
// loud: the endpoints added here needed no gate of their own, and would notice
// if they had been mounted somewhere that bypassed it.
#[tokio::test]
async fn none_of_the_board_endpoints_answer_without_a_token() {
    let server = served_by("gated-answers").await;
    for path in [
        "/api/cliban/board",
        "/api/cliban/projects",
        "/api/cliban/issue?key=AYEAYE-53",
    ] {
        let answer = server.get(path).await;
        assert_eq!(answer.status, 401, "for {path}");
        assert_eq!(answer.body_text(), r#"{"error":"unauthorized"}"#);
    }
    // And nothing was asked of cliban on the way to refusing: a gate that let
    // the work happen and threw the answer away would still be a gate that ran
    // the board's three queries for an unauthenticated caller.
    assert!(
        asked("gated-answers").is_empty(),
        "cliban was run for an unauthenticated request: {:?}",
        asked("gated-answers")
    );
}

// AYEAYE-47 — the defence against a forged target is **membership, not
// syntax**. A well-formed window uuid is still refused when it is not in the
// list this machine just reported, and may not reach `capture-pane`.
#[tokio::test]
async fn only_a_pane_this_machine_actually_lists_can_be_read() {
    let settings = settings_on_port(0);
    let server = Server::start(settings).await;

    for asked in [
        // Bare: names no machine at all, and "bare means here" is the
        // conditional qualified ids exist to delete.
        "/api/pane?id=%250",
        // A machine this deployment has never heard of.
        "/api/pane?id=gpu-box%2F%250",
        // This machine, and an old-style id that is no window id.
        "/api/pane?id=desktop%2F%2599",
        // Shaped like a target and not a window id.
        "/api/pane?id=desktop%2Fwork:0.0",
    ] {
        let answer = server.api(asked).await;
        assert_eq!(
            answer.status,
            404,
            "{asked} was not refused: {}",
            answer.body_text()
        );
        assert_eq!(answer.body_text(), r#"{"error":"no such pane"}"#);
    }
    // Well-formed, on this machine, and not in the fake tuios's list: only
    // membership can refuse it.
    let (listed, log) = server_on_fake_tuios("membership").await;
    let absent = listed
        .api("/api/pane?id=desktop%2F00000000-0000-4000-8000-000000000000")
        .await;
    assert_eq!(absent.status, 404, "{}", absent.body_text());
    assert_eq!(absent.body_text(), r#"{"error":"no such pane"}"#);
    assert!(
        !tuios_ran(&log, "capture-pane"),
        "a non-member was captured"
    );
    // And no id at all is a different mistake, told apart from a wrong one.
    let empty = server.api("/api/pane").await;
    assert_eq!(empty.status, 400);
    assert_eq!(empty.body_text(), r#"{"error":"no pane"}"#);
}

// AYEAYE-47 — the terminal view is gated, and a POST of it is not the view:
// the method is half of what a route means.
#[tokio::test]
async fn the_terminal_view_needs_a_token() {
    let server = Server::started().await;
    assert_eq!(server.get("/api/pane?id=desktop%2F%250").await.status, 401);
    assert_eq!(server.post_as_us("/api/pane", "{}").await.status, 404);
    // The resize endpoint is gone: it is an unknown path now.
    assert_eq!(server.api("/api/resize").await.status, 404);
}

// AYEAYE-48 — a body off a socket is whatever somebody wrote. Every way it can
// be wrong is an answer rather than a panic, and the server is still serving
// afterwards, which a worker that took the runtime down with it would not be.
#[tokio::test]
async fn a_body_that_is_not_a_request_is_answered_rather_than_crashed_into() {
    let server = Server::started().await;
    let deep = format!("{}{}", "[".repeat(5000), "]".repeat(5000));
    for body in [
        "",
        "{",
        "not json at all",
        r#"["desktop/%0","1"]"#,
        r#"{"pane":12,"key":"1"}"#,
        r#"{"key":"1"}"#,
        deep.as_str(),
    ] {
        for path in ["/api/answer", "/api/send"] {
            let answer = server.write(path, body).await;
            assert_eq!(answer.status, 400, "{path} with {body:.40}");
            assert!(
                answer.body_text().starts_with(r#"{"error":"#),
                "{path}: {}",
                answer.body_text()
            );
        }
    }
    assert_eq!(server.get("/").await.status, 200);
}

// AYEAYE-48 — the three routes are gated like everything else under `/api/`,
// and the two that write are refused cross-site before their token is looked at.
// A POST here presses a key in somebody's terminal; nothing about it may be
// reachable from another origin's page.
#[tokio::test]
async fn the_prompt_routes_need_a_token_and_refuse_a_cross_site_write() {
    let server = Server::started().await;
    for path in ["/api/prompt?pane=desktop/%0", "/api/answer", "/api/send"] {
        assert_eq!(server.get(path).await.status, 401, "GET {path}");
        assert_eq!(
            server.request("POST", path, &[]).await.status,
            401,
            "POST {path}"
        );
    }
    for path in ["/api/answer", "/api/send"] {
        let cross = server
            .request(
                "POST",
                path,
                &[("Sec-Fetch-Site", "cross-site"), ("X-Voice-Token", TOKEN)],
            )
            .await;
        assert_eq!(cross.status, 403, "POST {path} cross-site");
        let foreign = server
            .request(
                "POST",
                path,
                &[("Origin", "https://evil.example"), ("X-Voice-Token", TOKEN)],
            )
            .await;
        assert_eq!(foreign.status, 403, "POST {path} from a foreign origin");
    }
    // And the methods nothing is mounted on are still a 404 rather than an
    // answer, which is what the daemon says too.
    assert_eq!(
        server
            .request("POST", "/api/prompt", &[("X-Voice-Token", TOKEN)])
            .await
            .status,
        404
    );
    assert_eq!(
        server
            .request("GET", "/api/answer", &[("X-Voice-Token", TOKEN)])
            .await
            .status,
        404
    );
}

// AYEAYE-45 — a request naming no pane at all. `kind` is always there and is
// null, so the page can tell "not an agent" from "something went wrong"
// without reading a status code.
#[tokio::test]
async fn the_session_endpoint_answers_a_request_that_names_no_pane() {
    let server = Server::started().await;
    let answer = server
        .request("GET", "/api/session", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body_text(), r#"{"kind":null}"#);
}

// AYEAYE-45 — an id shaped like an old pane target, or like nothing at all, is
// *answered* rather than refused: the panel asks about whatever is selected,
// and a pane that has just closed is a race rather than a caller doing
// something wrong. This says nothing about membership on its own — the server
// here has no panes at all — and the test that does is
// `a_pane_the_list_excludes_is_never_a_target` in `tests/session.rs`, which
// needs a real TuiOS to have a real pane to exclude.
#[tokio::test]
async fn an_odd_pane_id_is_answered_rather_than_refused() {
    let server = Server::started().await;
    for pane in [
        "desktop/%99",
        "desktop/%0",
        // Shaped like a target and not one. The list is what refuses these,
        // and a pattern over the id would not be a substitute.
        "desktop/work:0.0",
        "desktop/-X",
        "%0",
        "../../etc/passwd",
    ] {
        let answer = server
            .request(
                "GET",
                &format!("/api/session?pane={}", urlencode(pane)),
                &[("X-Voice-Token", TOKEN)],
            )
            .await;
        assert_eq!(answer.status, 200, "{pane}");
        assert_eq!(answer.body_text(), r#"{"kind":null}"#, "{pane}");
    }
}

// AYEAYE-45 — it is an `/api/` path, so it is gated like every other one. This
// is what an endpoint mounted on the router with `.route(…)` would skip, and
// nothing else in the suite would notice.
#[tokio::test]
async fn the_session_endpoint_is_gated_like_the_rest_of_the_api() {
    let server = Server::started().await;
    let anonymous = server.get("/api/session?pane=desktop/%250").await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(anonymous.body_text(), r#"{"error":"unauthorized"}"#);
}

/// Percent-encode the characters a pane id can carry that a query cannot.
fn urlencode(text: &str) -> String {
    form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// The same settings, with a voice of the caller's own.
///
/// Voice is the one thing on `Settings` that can start a process and load a
/// model, so it is spelled out per test rather than shared: a case that does not
/// mention it gets one that can do neither.
fn settings_with_voice(port: u16, voice: ayeaye::dictate::Voice) -> Settings {
    Settings {
        voice: Arc::new(voice),
        ..settings_on_port(port)
    }
}

/// A llama-swap that serves the names it was given and nothing else.
///
/// A real socket, answering real HTTP, because `crate::swap` reaches it through
/// `curl` — a double in front of the trait would prove the pipeline and skip the
/// only part of this that talks a protocol. It answers `/v1/models` and refuses
/// everything else, which is all the probe asks of a backend.
///
/// One connection at a time, served for as long as the test holds it. That is
/// enough: the probe makes one request, and a queue is a thing to get wrong in a
/// test harness.
struct FakeSwap {
    port: u16,
    _serving: tokio::task::JoinHandle<()>,
}

impl FakeSwap {
    async fn serving(models: &[&str]) -> FakeSwap {
        FakeSwap::start(models, None).await
    }

    /// One that refuses every request not carrying `Authorization: Bearer key`
    /// — a llama-swap behind a keyed front door.
    async fn gated(models: &[&str], key: &str) -> FakeSwap {
        FakeSwap::start(models, Some(key.to_string())).await
    }

    async fn start(models: &[&str], key: Option<String>) -> FakeSwap {
        let body = format!(
            r#"{{"object":"list","data":[{}]}}"#,
            models
                .iter()
                .map(|name| format!(r#"{{"id":"{name}","object":"model"}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a port of our own");
        let port = listener.local_addr().expect("an address").port();
        let serving = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let body = body.clone();
                let key = key.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    // Enough of the request to see the path. curl sends the
                    // request line first, so one read is enough for a test.
                    let mut buffer = [0u8; 2048];
                    let read = stream.read(&mut buffer).await.unwrap_or(0);
                    let asked = String::from_utf8_lossy(&buffer[..read]).to_string();
                    let keyed = key.as_ref().is_none_or(|key| {
                        asked.contains(&format!("Authorization: Bearer {key}\r\n"))
                    });
                    let answer = if !keyed {
                        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\
                         Connection: close\r\n\r\n"
                            .to_string()
                    } else if asked.contains("/v1/models") {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                    } else {
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\
                         Connection: close\r\n\r\n"
                            .to_string()
                    };
                    let _ = stream.write_all(answer.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        FakeSwap {
            port,
            _serving: serving,
        }
    }

    fn at(&self) -> ayeaye::swap::Swap {
        ayeaye::swap::Swap::at(&format!("http://127.0.0.1:{}", self.port))
            .expect("a well-formed address")
    }
}

/// A voice pointed at a backend, with a converter that is really there or a
/// name that is not.
fn voice(
    backend: ayeaye::swap::Swap,
    speech: Option<&str>,
    converter: &str,
) -> ayeaye::dictate::Voice {
    let file = speech
        .map(|name| format!("AYEAYE_SPEECH_MODEL={name}\n"))
        .unwrap_or_default();
    ayeaye::dictate::Voice::new(
        ayeaye_core::model::settings::ModelSettings::resolve(|_| None, &file)
            .expect("a readable configuration"),
        ayeaye_core::cleanup::Policy::default(),
        converter.to_string(),
        backend,
    )
}

// AYEAYE-120 — a backend behind a bearer key is asked with it. Without the key
// the same backend refuses, which is what proves the header was sent.
#[tokio::test]
async fn a_keyed_backend_is_asked_with_its_key() {
    let backend = FakeSwap::gated(&["whisper"], "k-friend").await;
    let refused = backend.at().models().await;
    assert!(
        matches!(
            refused,
            Err(ayeaye::swap::Unreachable::Refused { status: 401, .. })
        ),
        "without the key: {refused:?}"
    );
    let keyed = backend.at().with_key(Some("k-friend".to_string()));
    let served = keyed.models().await.expect("with the key it answers");
    assert_eq!(served, vec!["whisper".to_string()]);
    // The key never reached the command line — the fake saw it only in the
    // header, so it must have come from the file.
    let lingering: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .expect("a temp dir")
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("ayeaye-swap-{}-", std::process::id()))
        })
        .collect();
    assert!(lingering.is_empty(), "key files left behind: {lingering:?}");
}

/// A backend on a port nothing listens on.
fn nowhere() -> ayeaye::swap::Swap {
    ayeaye::swap::Swap::at("127.0.0.1:1").expect("an address nothing listens on")
}

// AYEAYE-58
//
// The capability probe, over a socket. It is what the page reads to decide
// whether the talk button is live, so it has to be honest in both directions: a
// machine with nothing says so and names the next thing to do, and a machine
// with a model and a converter says it can dictate.
#[tokio::test]
async fn the_capability_probe_says_what_is_missing_and_what_is_not() {
    let server = Server::start(settings_with_voice(
        0,
        voice(nowhere(), None, "ayeaye-58-no-such-converter"),
    ))
    .await;

    let answer = server
        .request("GET", "/api/voice", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(answer.status, 200);
    assert!(
        answer.body_text().contains(r#""voice":false"#),
        "{}",
        answer.body_text()
    );
    assert!(
        answer.body_text().contains("converter"),
        "{}",
        answer.body_text()
    );

    let backend = FakeSwap::serving(&["whisper"]).await;
    let server = Server::start(settings_with_voice(
        0,
        voice(backend.at(), Some("whisper"), "sh"),
    ))
    .await;
    let answer = server
        .request("GET", "/api/voice", &[("X-Voice-Token", TOKEN)])
        .await;
    assert!(
        answer.body_text().contains(r#""voice":true"#),
        "{}",
        answer.body_text()
    );
    assert!(
        answer.body_text().contains(r#""why":null"#),
        "{}",
        answer.body_text()
    );
}

// AYEAYE-58
//
// Both voice paths are gated. A POST here starts a model and reads a pane, and
// the probe reports what somebody has installed on their machine.
#[tokio::test]
async fn neither_voice_endpoint_answers_without_a_token() {
    let server = Server::started().await;

    for (method, path) in [("GET", "/api/voice"), ("POST", "/api/dictate")] {
        let answer = server.request(method, path, &[]).await;
        assert_eq!(answer.status, 401, "{method} {path}");
        assert!(answer.body_text().contains("unauthorized"));
    }
}

// AYEAYE-58
//
// A server with no voice refuses up front rather than failing partway down the
// pipeline. The page shows the reason, so it has to be the next thing to do
// rather than "voice not configured".
#[tokio::test]
async fn a_server_with_no_voice_refuses_a_clip_and_says_what_to_do_about_it() {
    let server = Server::start(settings_with_voice(
        0,
        voice(nowhere(), None, "ayeaye-58-no-such-converter"),
    ))
    .await;

    let answer = server.clip("/api/dictate", "not really audio").await;

    assert_eq!(answer.status, 503);
    let body = answer.body_text();
    assert!(body.contains(r#""error""#), "{body}");
    assert!(body.contains("converter"), "{body}");
}

// AYEAYE-58
//
// A model chosen and never pulled is the state a machine is in between two
// commands. It is a refusal that names the model, not a stack trace and not a
// silent empty transcription.
#[tokio::test]
async fn a_model_that_was_chosen_and_never_pulled_is_named_in_the_refusal() {
    let backend = FakeSwap::serving(&["qwen"]).await;
    let server = Server::start(settings_with_voice(
        0,
        voice(backend.at(), Some("whisper"), "sh"),
    ))
    .await;

    let answer = server.clip("/api/dictate", "not really audio").await;

    assert_eq!(answer.status, 503);
    assert!(
        answer.body_text().contains("whisper"),
        "{}",
        answer.body_text()
    );
}

// AYEAYE-58
//
// A container this build does not read is refused, and the answer says which
// one it was — the client chose it, and it is the thing to change.
#[tokio::test]
async fn a_container_this_build_does_not_read_is_refused_over_the_socket() {
    let backend = FakeSwap::serving(&["whisper"]).await;
    let server = Server::start(settings_with_voice(
        0,
        voice(backend.at(), Some("whisper"), "sh"),
    ))
    .await;

    let answer = server
        .clip("/api/dictate?ext=exe", "not really audio")
        .await;

    assert_eq!(answer.status, 400);
    assert!(answer.body_text().contains("exe"), "{}", answer.body_text());
}

// AYEAYE-58
//
// A cross-site POST is refused before a byte of the clip is read, which is the
// property the handler's ordering exists for: an attacker's thirty megabytes
// must not be buffered on the way to a 403.
#[tokio::test]
async fn a_cross_site_clip_is_refused_before_it_is_read() {
    let server = Server::started().await;

    let answer = server
        .request_with_body(
            "POST",
            "/api/dictate",
            &[
                ("X-Voice-Token", TOKEN.as_bytes()),
                ("Origin", b"https://evil.example"),
                ("Sec-Fetch-Site", b"cross-site"),
                ("Content-Length", b"16"),
            ],
            b"not really audio",
        )
        .await;

    assert_eq!(answer.status, 403);
    assert!(answer.body_text().contains("forbidden"));
}

// AYEAYE-58
//
// The names come off the TuiOS agent the request named. An agent this machine
// does not list contributes nothing rather than refusing the dictation: the
// hint is an improvement to the spelling, and losing it must not cost somebody
// their words.
#[tokio::test]
async fn the_names_are_read_off_the_agent_the_request_named() {
    let mut captured = None;
    let (_server, _) = server_on_fake_tuios_with("vocabulary", |settings| {
        captured = Some(settings.clone());
    })
    .await;
    let settings = captured.expect("the settings the server started with");

    let names =
        ayeaye::server::pane_vocabulary(&settings, &format!("desktop/{TUIOS_PARENT}")).await;
    assert!(
        names.contains("cf206ec-841c"),
        "the identifier on the screen is missing from {names:?}"
    );
    // Another machine, an agent that is not listed, and nothing at all.
    for asked in [
        "elsewhere/9cf206ec-841c-4920-a020-a4c7305d5bd0",
        "desktop/00000000-0000-4000-8000-000000000000",
        "desktop/%99",
        "",
    ] {
        assert_eq!(ayeaye::server::pane_vocabulary(&settings, asked).await, "");
    }
}

// AYEAYE-122: public route behavior, isolated with the existing Settings resolver.
#[tokio::test]
async fn drop_route_requires_auth_origin_safe_name_and_bounded_body() {
    let settings = Settings::resolve(
        &[],
        |key| match key {
            "BIND" => Some("127.0.0.1".into()),
            "PORT" => Some("0".into()),
            "PASTE_TOKEN_FILE" => Some("/nonexistent/ayeaye-test-paste-token".into()),
            _ => None,
        },
        TOKEN.into(),
        Some("test".into()),
        ayeaye::cliban::Cliban::new("/nonexistent/cliban".into()),
        settings_on_port(0).voice,
        ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
    )
    .unwrap();
    let server = Server::start(settings).await;
    assert_eq!(
        server
            .post("/api/drop?name=note.txt", "text", &[])
            .await
            .status,
        401
    );
    let origin = format!("http://127.0.0.1:{}", server.port);
    assert_eq!(
        server
            .request(
                "POST",
                "/api/drop?name=note.txt",
                &[("X-Voice-Token", TOKEN), ("Origin", "https://evil.example")]
            )
            .await
            .status,
        403
    );
    assert_eq!(
        server
            .request(
                "POST",
                "/api/drop?name=note.txt",
                &[
                    ("Host", "evil.example"),
                    ("Origin", &origin),
                    ("X-Voice-Token", TOKEN)
                ]
            )
            .await
            .status,
        403
    );
    for name in [
        "",
        "../note.txt",
        "note%0Aheader",
        "note%22.txt",
        "note;type=text/plain",
    ] {
        assert_eq!(
            server
                .post_as_us(&format!("/api/drop?name={name}"), "text")
                .await
                .status,
            400
        );
    }
    assert_eq!(
        server
            .post_as_us("/api/drop?name=note.txt", "")
            .await
            .status,
        400
    );
    assert_eq!(
        server
            .post_as_us("/api/drop?name=note.txt", &"x".repeat(10 * 1024 * 1024 + 1))
            .await
            .status,
        413
    );
    let unavailable = server
        .post_as_us("/api/drop?name=phone-photo.jpg", "photo")
        .await;
    assert_eq!(unavailable.status, 502);
    assert!(
        unavailable
            .body_text()
            .contains("The paste server is not configured")
    );
    assert!(!unavailable.body_text().contains("/nonexistent/"));
}

#[tokio::test]
async fn work_evidence_is_authenticated_timestamped_and_reports_unknown_sources() {
    let settings = settings_on_port(0);
    let server = Server::start(settings).await;
    assert_eq!(server.get("/api/work/context").await.status, 401);
    let answer = server
        .request("GET", "/api/work/context", &[("X-Voice-Token", TOKEN)])
        .await;
    assert_eq!(answer.status, 200);
    let data: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    assert!(data["observed_at"].as_u64().unwrap() > 1_700_000_000);
    assert!(data["board"]["error"].is_string());
    assert_eq!(data["overview"]["host"], "desktop");
    assert_eq!(data["source_host"], "desktop");
    assert!(data["overview"]["error"].is_string());
    assert_eq!(data["sources"][0]["href"], "/#work");
    assert_eq!(data["untrusted_data"], true);
}

#[tokio::test]
async fn crew_does_not_invent_identity_for_an_agent_without_a_session_or_an_unowned_pane() {
    let (server, _) = server_on_fake_tuios("crew").await;
    // The listed agent has no session id yet, and the other id is no window at all.
    for pane in [
        format!("desktop/{TUIOS_PARENT}"),
        "desktop/%99999".to_string(),
    ] {
        let path = format!("/api/crew?pane={}", encoded(&pane));
        assert_eq!(server.get(&path).await.status, 401);
        let answer = server
            .request("GET", &path, &[("X-Voice-Token", TOKEN)])
            .await;
        assert_eq!(answer.status, 200);
        let data: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(data["children"], serde_json::json!([]));
        assert_eq!(data["parent"], serde_json::Value::Null);
        assert_eq!(data["error"], "Session identity unknown");
    }
}

// TuiOS agents are first-class: they are on the overview, their
// screen reads, typed text arrives in the right session, and they can be
// closed. A fake `tuios` records its argv and serves the recorded fixtures.

const TUIOS_PARENT: &str = "9cf206ec-841c-4920-a020-a4c7305d5bd0";
const TUIOS_CHILD: &str = "e9eea3f1-77e6-4d38-b8ba-b7e6b31c42c9";

/// A server whose tuios is a script, and the file it logs its argv to.
async fn server_on_fake_tuios(what: &str) -> (Server, std::path::PathBuf) {
    server_on_fake_tuios_with(what, |_| {}).await
}

/// [`server_on_fake_tuios`], with the settings adjusted before it starts.
async fn server_on_fake_tuios_with(
    what: &str,
    adjust: impl FnOnce(&mut Settings),
) -> (Server, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch().join(format!("tuios-{what}"));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let log = dir.join("argv.log");
    let _ = std::fs::remove_file(&log);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/tuios/list-agents.json");
    let script = dir.join("tuios");
    let fixtures = fixture.parent().expect("the fixtures directory");
    let fx = |name: &str| fixtures.join(name).display().to_string();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\necho --- >> '{}'\ncase \"$1\" in\n  list-agents) cat '{}' ;;\n  list-attention) echo '{{\"items\":[]}}' ;;\n  capture-pane) echo \"screen of $5\" ;;\n  start-agent) case \"$*\" in *trust*) cat '{}'; exit 1 ;; esac; cat '{}' ;;\n  delegate) cat '{}' ;;\n  queue) cat '{}' ;;\nesac\n",
            log.display(),
            log.display(),
            fixture.display(),
            fx("start-agent-blocked.json"),
            fx("start-agent.json"),
            fx("delegate.json"),
            fx("queue.json"),
        ),
    )
    .expect("a fake tuios");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let mut settings = settings_on_port(0);
    settings.tuios =
        ayeaye::tuios::Tuios::spelled(&[script.to_str().expect("a path")], Duration::from_secs(5));
    adjust(&mut settings);
    (Server::start(settings).await, log)
}

/// Every call the fake tuios logged, one word per element, except the
/// `list-agents` reads that every request makes.
fn tuios_calls(log: &std::path::Path) -> Vec<Vec<String>> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.split("\n---\n")
        .map(|call| call.lines().map(str::to_string).collect::<Vec<_>>())
        .filter(|call| call.first().is_some_and(|verb| verb != "list-agents"))
        .collect()
}

/// Whether tuios was asked exactly these words, in one call.
fn tuios_was_asked(log: &std::path::Path, words: &[&str]) -> bool {
    tuios_calls(log).iter().any(|call| call == words)
}

/// Whether any call began with this verb.
fn tuios_ran(log: &std::path::Path, verb: &str) -> bool {
    tuios_calls(log).iter().any(|call| call[0] == verb)
}

#[tokio::test]
async fn tuios_agents_are_on_the_overview_and_their_screen_reads() {
    let (server, log) = server_on_fake_tuios("read").await;
    let listed = server
        .request("GET", "/api/overview", &[("X-Voice-Token", TOKEN)])
        .await
        .body_text();
    assert!(
        listed.contains(&format!(r#""id":"desktop/{TUIOS_PARENT}""#)),
        "{listed}"
    );
    let screen = server
        .request(
            "GET",
            &format!("/api/pane?id=desktop/{TUIOS_PARENT}"),
            &[("X-Voice-Token", TOKEN)],
        )
        .await
        .body_text();
    assert!(
        screen.contains(&format!("screen of {TUIOS_PARENT}")),
        "{screen}"
    );
    let full = server
        .api(&format!("/api/pane?id=desktop/{TUIOS_PARENT}&history=1"))
        .await;
    assert_eq!(full.status, 200);
    let captures = tuios_verbs(&log, &["capture-pane"]);
    assert_eq!(
        captures
            .iter()
            .map(|call| call.last().unwrap().as_str())
            .collect::<Vec<_>>(),
        ["500", "0"]
    );
}

#[tokio::test]
async fn overview_polls_share_one_task_ls() {
    let (server, log) = server_on_fake_tuios("task-ls").await;
    let poll = || server.request("GET", "/api/overview", &[("X-Voice-Token", TOKEN)]);
    // Two at once share the read; the third, after, reuses it.
    let (first, second) = tokio::join!(poll(), poll());
    for poll in [first, second, poll().await] {
        assert_eq!(poll.status, 200, "{}", poll.body_text());
    }
    let task_ls = tuios_calls(&log)
        .iter()
        .filter(|call| call.first().is_some_and(|verb| verb == "task"))
        .count();
    assert_eq!(task_ls, 1, "{:?}", tuios_calls(&log));
}

#[tokio::test]
async fn tuios_agents_are_listed_in_api_panes() {
    let (server, _) = server_on_fake_tuios("panes").await;
    let listed = server
        .request("GET", "/api/panes", &[("X-Voice-Token", TOKEN)])
        .await
        .body_text();
    assert!(
        listed.contains(&format!(r#""id":"desktop/{TUIOS_PARENT}""#)),
        "{listed}"
    );
}

#[tokio::test]
async fn codex_uses_the_panes_thread_for_messages_history_and_one_submit() {
    let id = "01abcdef-7777-7000-8888-000000000001";
    let pane = format!("desktop/{TUIOS_PARENT}");
    let (server, log) = server_on_fake_tuios_with("codex", |settings| {
        let home = scratch().join("tuios-codex");
        let day = home.join(".codex/sessions/2026/12/01");
        std::fs::create_dir_all(&day).unwrap();
        let rollout = day.join(format!("rollout-2026-12-01T00-00-00-{id}.jsonl"));
        let mut lines = String::from(
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"<environment_context>hidden</environment_context>"}]}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"first question"}]}}
{"type":"response_item","payload":{"type":"custom_tool_call","name":"patch","input":"the patch"}}
"#,
        );
        for n in 0..205 {
            lines.push_str(&format!(r#"{{"type":"response_item","payload":{{"type":"message","role":"assistant","content":[{{"type":"output_text","text":"reply {n}"}}]}}}}
"#));
        }
        std::fs::write(rollout, lines).unwrap();
        std::fs::write(day.join("rollout-2026-12-01T00-00-00-01abcdef-7777-7000-8888-000000000000.jsonl"), "{}\n").unwrap();
        settings.agents = ayeaye::session::Agents::under(&home);
        let agents = serde_json::json!({"agents":[{
            "session":"probe", "window_id": TUIOS_PARENT, "state":"idle",
            "harness_id":"codex", "agent_session_id":id
        }]});
        settings.tuios = tuios_saying(&format!(
            r#"if [ "$1" = list-agents ]; then echo '{agents}'; else exec '{}' "$@"; fi"#,
            home.join("tuios").display()
        ));
    }).await;
    let session = server.api(&format!("/api/session?pane={pane}")).await;
    assert_eq!(
        session.body_text(),
        format!(r#"{{"kind":"codex","id":"01abcdef","thread_id":"{id}"}}"#)
    );
    let message = server
        .api(&format!("/api/message?pane={pane}&ref=3:0"))
        .await;
    assert!(message.body_text().contains("reply 0"));
    let history = |before: &str| format!("/api/history?pane={pane}&before={before}");
    assert_eq!(server.get(&history("207:0")).await.status, 401);
    assert_eq!(server.api(&history("207:1")).await.status, 404);
    let page = |answer: Answer| serde_json::from_slice::<serde_json::Value>(&answer.body).unwrap();
    let recent = page(server.api(&history("207:0")).await);
    assert_eq!(recent["thread_id"], id);
    assert_eq!(recent["rows"].as_array().unwrap().len(), 200);
    assert_eq!(recent["rows"][199]["text"], "reply 203");
    let first = page(
        server
            .api(&history(recent["rows"][0]["ref"].as_str().unwrap()))
            .await,
    );
    assert_eq!(first["rows"].as_array().unwrap().len(), 6);
    assert_eq!(first["rows"][0]["text"], "first question");
    assert_eq!(first["rows"][1]["text"], "the patch");
    assert_eq!(first["rows"][5]["text"], "reply 3");

    for text in ["-one tap", "first\nsecond"] {
        let body = serde_json::json!({"pane":pane,"text":text,"enter":true});
        assert_eq!(
            server
                .post_as_us("/api/send", &body.to_string())
                .await
                .status,
            200
        );
    }
    let insert = serde_json::json!({"pane":pane,"text":"draft","enter":false});
    assert_eq!(
        server
            .post_as_us("/api/send", &insert.to_string())
            .await
            .status,
        200
    );
    let calls = tuios_verbs(&log, &["call", "send-text", "send-keys", "paste-buffer"]);
    assert_eq!(calls.len(), 3, "{calls:?}");
    for (call, text) in calls.iter().zip(["-one tap", "first\nsecond"]) {
        assert_eq!(call[..2], ["call", "send-text"]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&call[2]).unwrap(),
            serde_json::json!({"session":"probe","window":TUIOS_PARENT,"text":text,"submit":true})
        );
    }
    assert_eq!(
        calls[2],
        [
            "send-text",
            "-s",
            "probe",
            "-w",
            TUIOS_PARENT,
            "--",
            "draft"
        ]
    );
}

#[tokio::test]
async fn sending_to_a_tuios_agent_types_in_its_session_and_presses_enter_when_asked() {
    let (server, log) = server_on_fake_tuios("send").await;
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"-hello there","enter":true}}"#),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body_text());
    assert!(
        tuios_was_asked(
            &log,
            &[
                "send-text",
                "-s",
                "probe",
                "-w",
                TUIOS_PARENT,
                "--",
                "-hello there"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
    assert!(
        tuios_was_asked(
            &log,
            &[
                "send-keys",
                "-s",
                "probe",
                "-w",
                TUIOS_PARENT,
                "--",
                "Enter"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );

    // No enter asked for, none pressed.
    let _ = std::fs::remove_file(&log);
    server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"again"}}"#),
        )
        .await;
    assert!(!tuios_ran(&log, "send-keys"));
}

#[tokio::test]
async fn an_unlisted_tuios_window_is_no_such_pane_and_nothing_is_typed() {
    let (server, log) = server_on_fake_tuios("unknown").await;
    let ghost = "00000000-1111-2222-3333-444444444444";
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{ghost}","text":"hi","enter":true}}"#),
        )
        .await;
    assert_eq!(sent.status, 400);
    assert!(sent.body_text().contains("no such pane"));
    let killed = server
        .post_as_us("/api/kill", &format!(r#"{{"pane":"desktop/{ghost}"}}"#))
        .await;
    assert!(
        killed.body_text().contains("no such pane"),
        "{}",
        killed.body_text()
    );
    assert!(
        !tuios_ran(&log, "send-text") && !tuios_ran(&log, "close-window"),
        "{:?}",
        tuios_calls(&log)
    );
}

#[tokio::test]
async fn a_voice_send_to_a_tuios_agent_that_needs_input_is_desk_only() {
    let (server, log) = server_on_fake_tuios("voice").await;
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_CHILD}","text":"yes","origin":"voice"}}"#),
        )
        .await;
    assert_eq!(sent.status, 403);
    assert!(!tuios_ran(&log, "send-text"));
}

#[tokio::test]
async fn killing_a_tuios_agent_closes_its_window_in_its_session() {
    let (server, log) = server_on_fake_tuios("kill").await;
    let killed = server
        .post_as_us(
            "/api/kill",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}"}}"#),
        )
        .await;
    assert_eq!(killed.status, 200, "{}", killed.body_text());
    assert!(
        tuios_was_asked(&log, &["close-window", "-s", "probe", TUIOS_PARENT]),
        "{:?}",
        tuios_calls(&log)
    );
}

// A fake tuios whose agent is stopped on an approval: the fixtures name the
// window b8b027f5 for the approval, so the agent list is the recorded one with
// its parent moved onto that window. Files in the directory are what the
// script prints, so a test changes the world by rewriting one.

const TUIOS_ASKING: &str = "b8b027f5-3ea8-4b26-9f13-022450a9f7fc";

struct AskingTuios {
    dir: std::path::PathBuf,
}

impl AskingTuios {
    fn new(what: &str) -> AskingTuios {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch().join(format!("asking-{what}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tuios");
        let fixture = |name: &str| std::fs::read_to_string(fixtures.join(name)).expect("a fixture");
        let tuios = AskingTuios { dir };
        tuios.set(
            "agents.json",
            &fixture("list-agents.json").replace(TUIOS_PARENT, TUIOS_ASKING),
        );
        tuios.set("attention.json", &fixture("list-attention-approval.json"));
        tuios.set("peek.json", &fixture("peek-approval.json"));
        let d = tuios.dir.display();
        let script = tuios.dir.join("tuios");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  list-agents) cat '{d}/agents.json' ;;\n  list-attention) cat '{d}/attention.json' ;;\n  peek-prompt) cat '{d}/peek.json' ;;\n  respond) echo \"$@\" >> '{d}/respond.log'; echo '{{\"success\":true}}' ;;\n  send-keys) echo \"$@\" >> '{d}/keys.log' ;;\n  subscribe) echo '{{\"type\":\"subscribed\"}}'; while [ ! -e '{d}/fire' ]; do sleep 0.05; done; echo '{{\"type\":\"attention\"}}'; sleep 30 ;;\n  *) echo \"unexpected $*\" >&2; exit 2 ;;\nesac\n"
            ),
        )
        .expect("a fake tuios");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
            .expect("executable");
        tuios
    }

    fn set(&self, name: &str, text: &str) {
        std::fs::write(self.dir.join(name), text).expect("a fixture file");
    }

    fn tuios(&self) -> ayeaye::tuios::Tuios {
        let script = self.dir.join("tuios");
        ayeaye::tuios::Tuios::spelled(&[script.to_str().expect("a path")], Duration::from_secs(5))
    }

    fn responded(&self) -> String {
        std::fs::read_to_string(self.dir.join("respond.log")).unwrap_or_default()
    }

    fn pressed(&self) -> String {
        std::fs::read_to_string(self.dir.join("keys.log")).unwrap_or_default()
    }

    async fn server(&self) -> Server {
        let mut settings = settings_on_port(0);
        settings.tuios = self.tuios();
        Server::start(settings).await
    }
}

fn asking_pane() -> String {
    format!("desktop/{TUIOS_ASKING}")
}

#[tokio::test]
async fn a_tuios_prompt_is_read_by_a_fresh_peek_as_the_neutral_object() {
    let fake = AskingTuios::new("prompt");
    let server = fake.server().await;
    let answer = server
        .api(&format!("/api/prompt?pane={}", asking_pane()))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    let body: serde_json::Value = serde_json::from_str(&answer.body_text()).expect("json");
    assert_eq!(body["prompt"]["kind"], "permission");
    assert_eq!(body["prompt"]["id"], "3238f3e4bf6294dd");
    // Not asking (no attention item) is a null prompt, not a refusal.
    fake.set("attention.json", r#"{"items":[],"success":true}"#);
    let quiet = server
        .api(&format!("/api/prompt?pane={}", asking_pane()))
        .await;
    assert_eq!(quiet.body_text(), r#"{"prompt":null}"#);
}

#[tokio::test]
async fn answering_a_tuios_prompt_chooses_the_option_under_the_prompt_id() {
    let fake = AskingTuios::new("answer");
    let server = fake.server().await;
    let sent = server
        .write(
            "/api/answer",
            &format!(
                r#"{{"pane":"{}","key":"1","prompt":"3238f3e4bf6294dd"}}"#,
                asking_pane()
            ),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body_text());
    assert_eq!(sent.body_text(), r#"{"ok":true,"sent":"1"}"#);
    let said = fake.responded();
    assert!(
        said.contains("--prompt-id 3238f3e4bf6294dd choose 1"),
        "{said}"
    );
    assert!(
        said.contains(&format!("-s probe -w {TUIOS_ASKING}")),
        "{said}"
    );
}

#[tokio::test]
async fn a_changed_prompt_a_non_digit_and_a_voice_desk_prompt_are_refused_before_respond() {
    let fake = AskingTuios::new("refuse");
    let server = fake.server().await;
    let pane = asking_pane();
    let changed = server
        .write(
            "/api/answer",
            &format!(r#"{{"pane":"{pane}","key":"1","prompt":"older"}}"#),
        )
        .await;
    assert_eq!(changed.status, 409, "{}", changed.body_text());
    assert!(
        changed
            .body_text()
            .contains("the prompt changed: look again")
    );
    let word = server
        .write(
            "/api/answer",
            &format!(r#"{{"pane":"{pane}","key":"yes"}}"#),
        )
        .await;
    assert_eq!(word.status, 400, "{}", word.body_text());
    assert!(word.body_text().contains("not a key TuiOS can press"));
    let voice = server
        .write(
            "/api/answer",
            &format!(
                r#"{{"pane":"{pane}","key":"1","prompt":"3238f3e4bf6294dd","origin":"voice"}}"#
            ),
        )
        .await;
    assert_eq!(voice.status, 403, "{}", voice.body_text());
    assert!(
        voice
            .body_text()
            .contains("desk-only: this prompt cannot be answered by voice")
    );
    fake.set("attention.json", r#"{"items":[],"success":true}"#);
    let none = server
        .write("/api/answer", &format!(r#"{{"pane":"{pane}","key":"1"}}"#))
        .await;
    assert_eq!(none.status, 409, "{}", none.body_text());
    assert_eq!(fake.responded(), "", "respond was called");
}

#[tokio::test]
async fn a_named_key_is_one_send_keys_in_the_agents_window_without_a_prompt_id() {
    let fake = AskingTuios::new("keys");
    let server = fake.server().await;
    let pane = asking_pane();
    for key in ["esc", "enter", "ctrl-c", "up", "q", " "] {
        let sent = server
            .write(
                "/api/answer",
                &format!(
                    r#"{{"pane":"{pane}","key":{}}}"#,
                    serde_json::to_string(key).unwrap()
                ),
            )
            .await;
        assert_eq!(sent.status, 200, "{key}: {}", sent.body_text());
    }
    for key in ["a b", "ctrl-c,ctrl-c", "Escape", ""] {
        let sent = server
            .write(
                "/api/answer",
                &format!(
                    r#"{{"pane":"{pane}","key":{}}}"#,
                    serde_json::to_string(key).unwrap()
                ),
            )
            .await;
        assert_eq!(sent.status, 400, "{key}: {}", sent.body_text());
    }
    let window = format!("-s probe -w {TUIOS_ASKING} --");
    assert_eq!(
        fake.pressed(),
        ["Escape", "Enter", "ctrl+c", "Up", "q", "Space"]
            .map(|word| format!("send-keys {window} {word}\n"))
            .concat()
    );
    assert_eq!(fake.responded(), "", "respond was called");
}

#[tokio::test]
async fn a_voice_named_key_on_a_desk_prompt_is_refused_before_send_keys() {
    let fake = AskingTuios::new("voice-key");
    let server = fake.server().await;
    let sent = server
        .write(
            "/api/answer",
            &format!(
                r#"{{"pane":"{}","key":"enter","prompt":"3238f3e4bf6294dd","origin":"voice"}}"#,
                asking_pane()
            ),
        )
        .await;
    assert_eq!(sent.status, 403, "{}", sent.body_text());
    assert_eq!(fake.pressed(), "", "send-keys was called");
}

#[tokio::test]
async fn a_voice_named_key_to_a_blocked_agent_without_a_peekable_prompt_is_desk_only() {
    let fake = AskingTuios::new("voice-key-blind");
    // The agent is blocked, but TuiOS has no prompt for it to peek.
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tuios");
    let agents = std::fs::read_to_string(fixtures.join("list-agents.json")).expect("a fixture");
    fake.set("agents.json", &agents.replace(TUIOS_CHILD, TUIOS_ASKING));
    fake.set("attention.json", r#"{"items":[],"success":true}"#);
    let server = fake.server().await;
    let pane = asking_pane();
    for key in ["enter", "esc"] {
        let sent = server
            .write(
                "/api/answer",
                &format!(r#"{{"pane":"{pane}","key":"{key}","origin":"voice"}}"#),
            )
            .await;
        assert_eq!(sent.status, 403, "{key}: {}", sent.body_text());
        assert!(
            sent.body_text()
                .contains("desk-only: this agent is waiting for an answer"),
            "{}",
            sent.body_text()
        );
    }
    assert_eq!(fake.pressed(), "", "send-keys was called");
    // A tap at the desk is not gated.
    let tapped = server
        .write(
            "/api/answer",
            &format!(r#"{{"pane":"{pane}","key":"enter"}}"#),
        )
        .await;
    assert_eq!(tapped.status, 200, "{}", tapped.body_text());
}

#[tokio::test]
async fn a_tapped_digit_that_names_no_prompt_is_refused_before_respond() {
    let fake = AskingTuios::new("tap-unnamed");
    let server = fake.server().await;
    let tap = server
        .write(
            "/api/answer",
            &format!(r#"{{"pane":"{}","key":"1"}}"#, asking_pane()),
        )
        .await;
    assert_eq!(tap.status, 409, "{}", tap.body_text());
    assert!(
        tap.body_text()
            .contains("the prompt this answers is not named")
    );
    assert_eq!(fake.responded(), "", "respond was called");
}

#[tokio::test]
async fn a_voice_answer_that_names_no_prompt_is_refused_before_respond() {
    let fake = AskingTuios::new("voice-unnamed");
    let server = fake.server().await;
    let voice = server
        .write(
            "/api/answer",
            &format!(
                r#"{{"pane":"{}","key":"1","origin":"voice"}}"#,
                asking_pane()
            ),
        )
        .await;
    assert_eq!(voice.status, 409, "{}", voice.body_text());
    assert!(voice.body_text().contains("say the answer again"));
    assert_eq!(fake.responded(), "", "respond was called");
}

#[tokio::test]
async fn a_tuios_that_refuses_to_respond_says_why() {
    let fake = AskingTuios::new("refused");
    let script = fake.dir.join("tuios");
    let text = std::fs::read_to_string(&script).unwrap();
    std::fs::write(
        &script,
        text.replace(
            "echo '{\"success\":true}'",
            "echo '{\"error\":\"respond failed: prompt changed\",\"success\":false}'; exit 1",
        ),
    )
    .unwrap();
    let server = fake.server().await;
    let sent = server
        .write(
            "/api/answer",
            &format!(
                r#"{{"pane":"{}","key":"2","prompt":"3238f3e4bf6294dd"}}"#,
                asking_pane()
            ),
        )
        .await;
    assert_eq!(sent.status, 500, "{}", sent.body_text());
    assert!(
        sent.body_text().contains("respond failed: prompt changed"),
        "{}",
        sent.body_text()
    );
}

#[tokio::test]
async fn a_blocked_tuios_card_carries_the_neutral_prompt_in_the_overview() {
    let fake = AskingTuios::new("overview");
    let server = fake.server().await;
    let listed = server.api("/api/overview").await.body_text();
    let body: serde_json::Value = serde_json::from_str(&listed).expect("json");
    let card = body["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == asking_pane().as_str())
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(card["state"], "blocked");
    assert_eq!(card["prompt"]["kind"], "permission");
    assert_eq!(card["prompt"]["id"], "3238f3e4bf6294dd");
}

#[tokio::test]
async fn the_follower_publishes_what_the_board_reads_and_wakes_on_an_event() {
    let fake = AskingTuios::new("follow");
    let mut settings = settings_on_port(0);
    settings.tuios = fake.tuios();
    let tuios = settings.tuios.clone();
    let mut wake = tuios.changes();
    tuios.follow();
    let first = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(snapshot) = tuios.latest() {
                return snapshot;
            }
            wake.changed().await.unwrap();
        }
    })
    .await
    .expect("the follower publishes");
    assert_eq!(first.prompts.len(), 1);
    // From here the board reads the snapshot: tuios can no longer list agents.
    fake.set("agents.json", "not json");
    let server = Server::start(settings).await;
    let listed = server.api("/api/overview").await.body_text();
    assert!(listed.contains(r#""kind":"permission""#), "{listed}");
    let panes = server.api("/api/panes").await.body_text();
    assert!(panes.contains(&asking_pane()), "{panes}");
    // The subscribe line makes it read again: the approval is gone.
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tuios");
    fake.set(
        "agents.json",
        &std::fs::read_to_string(fixtures.join("list-agents.json"))
            .unwrap()
            .replace(TUIOS_PARENT, TUIOS_ASKING),
    );
    fake.set("attention.json", r#"{"items":[],"success":true}"#);
    fake.set("fire", "");
    tokio::time::timeout(Duration::from_secs(5), async {
        while tuios.latest().is_none_or(|s| !s.prompts.is_empty()) {
            wake.changed().await.unwrap();
        }
    })
    .await
    .expect("an event refreshes the snapshot");
}

const STARTED_WINDOW: &str = "6084c1fd-cdda-4cf6-a155-1a482036692b";

/// A project directory a spawn can start in.
fn project_dir(name: &str) -> String {
    let dir = scratch().join("spawn-projects").join(name);
    std::fs::create_dir_all(&dir).expect("a project directory");
    dir.to_string_lossy().into_owned()
}

fn spawn_body(dir: &str, extra: &str) -> String {
    format!(
        r#"{{"dir":{},"agent":"claude"{extra}}}"#,
        serde_json::to_string(dir).unwrap()
    )
}

#[tokio::test]
async fn spawning_starts_a_tuios_agent_with_the_prompt_after_the_dashes() {
    let (server, log) = server_on_fake_tuios("spawn").await;
    let dir = project_dir("-ayeaye-spawn");
    let answer = server
        .post_as_us(
            "/api/spawn",
            &spawn_body(&dir, r#","prompt":"  fix\n\tthe   tests  ""#),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    let said = answer.body_text();
    assert!(
        said.contains(&format!(r#""pane":"desktop/{STARTED_WINDOW}""#)),
        "{said}"
    );
    assert!(said.contains(r#""session":"ay187probe""#), "{said}");
    assert!(said.contains(r#""created":"session""#), "{said}");
    assert!(said.contains(r#""agent":"claude""#), "{said}");
    assert!(!said.contains("waits"), "{said}");
    // One `--session=` word even when the project name starts with a dash.
    assert!(
        tuios_was_asked(
            &log,
            &[
                "start-agent",
                "claude",
                "--session=-ayeaye-spawn",
                &format!("--cwd={dir}"),
                "--ready-timeout=20000",
                "--json",
                "--",
                "fix the tests"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
}

/// tuios holds a Claude's children to the mode on its command line, so a
/// started Claude names the `defaultMode` its settings give it (AYEAYE-208).
#[tokio::test]
async fn a_spawned_claude_names_its_settings_default_mode() {
    let settings = scratch().join("claude-settings-208.json");
    std::fs::write(&settings, r#"{"permissions":{"defaultMode":"auto"}}"#).expect("settings");
    let (server, log) = server_on_fake_tuios_with("spawn-mode", |s| {
        s.tuios.claude_settings = settings.clone();
    })
    .await;
    let dir = project_dir("ayeaye-spawn-mode");
    let answer = server
        .post_as_us("/api/spawn", &spawn_body(&dir, r#","prompt":"go""#))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    assert!(
        tuios_was_asked(
            &log,
            &[
                "start-agent",
                "claude",
                "--session=ayeaye-spawn-mode",
                &format!("--cwd={dir}"),
                "--permission-mode=auto",
                "--ready-timeout=20000",
                "--json",
                "--",
                "go"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
}

#[tokio::test]
async fn a_blocked_start_is_still_a_pane_and_says_what_it_waits_on() {
    let (server, _) = server_on_fake_tuios("spawn-blocked").await;
    let dir = project_dir("trust-me");
    let answer = server
        .post_as_us("/api/spawn", &spawn_body(&dir, r#","prompt":"go""#))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    let said = answer.body_text();
    assert!(
        said.contains("desktop/83959747-9242-45f4-9a0e-6c1ae2b4a18d"),
        "{said}"
    );
    assert!(said.contains(r#""waits":"#), "{said}");
}

#[tokio::test]
async fn a_prompt_with_a_control_character_starts_nothing() {
    let (server, log) = server_on_fake_tuios("spawn-control").await;
    let dir = project_dir("ayeaye-control");
    let answer = server
        .post_as_us(
            "/api/spawn",
            &spawn_body(&dir, r#","prompt":"ring \u0007 it""#),
        )
        .await;
    assert_eq!(answer.status, 400);
    assert!(
        answer.body_text().contains("control characters"),
        "{}",
        answer.body_text()
    );
    assert!(!tuios_ran(&log, "start-agent"));
}

#[tokio::test]
async fn a_spawn_records_the_pick_where_the_picker_reads_it() {
    let dir = project_dir("ayeaye-pick");
    let store = scratch().join("spawn-pick-state").join("projects.json");
    let _ = std::fs::remove_file(&store);
    let (server, _) = server_on_fake_tuios_with("spawn-pick", |settings| {
        settings.store = Some(store.clone());
    })
    .await;
    // The trailing slash is stripped by the store's own key.
    let answer = server
        .post_as_us("/api/spawn", &spawn_body(&format!("{dir}/"), ""))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    let written = std::fs::read_to_string(&store).unwrap_or_default();
    assert!(
        written.contains(&format!(r#""{dir}":{{"n":1"#)),
        "{written:?}"
    );
}

#[tokio::test]
async fn a_spawn_with_a_listed_parent_is_delegated_under_it() {
    let (server, log) = server_on_fake_tuios("spawn-parent").await;
    let dir = project_dir("ayeaye-parent");
    let answer = server
        .post_as_us(
            "/api/spawn",
            &spawn_body(
                &dir,
                &format!(r#","parent":"desktop/{TUIOS_PARENT}","prompt":"go""#),
            ),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    assert!(
        answer
            .body_text()
            .contains("47d9a0c5-1f43-428d-a964-dffb4c82c7ef")
    );
    assert!(
        tuios_was_asked(
            &log,
            &[
                "delegate",
                "go",
                &format!("--parent={TUIOS_PARENT}"),
                "--session=probe",
                "--agent=claude",
                &format!("--cwd={dir}"),
                "--ready-timeout=20000",
                "--json"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
    assert!(!tuios_ran(&log, "start-agent"), "{:?}", tuios_calls(&log));
}

#[tokio::test]
async fn a_parent_that_is_not_listed_or_not_a_tuios_window_is_refused() {
    let (server, log) = server_on_fake_tuios("spawn-noparent").await;
    let dir = project_dir("ayeaye-noparent");
    for parent in [
        "desktop/11111111-2222-3333-4444-555555555555".to_string(),
        "desktop/%3".to_string(),
        format!("gpu-box/{TUIOS_PARENT}"),
    ] {
        let answer = server
            .post_as_us(
                "/api/spawn",
                &spawn_body(&dir, &format!(r#","parent":"{parent}","prompt":"go""#)),
            )
            .await;
        assert_eq!(answer.status, 400, "{parent}");
    }
    let answer = server
        .post_as_us(
            "/api/spawn",
            &spawn_body(
                &dir,
                r#","parent":"desktop/11111111-2222-3333-4444-555555555555","prompt":"go""#,
            ),
        )
        .await;
    assert!(
        answer.body_text().contains("no such pane"),
        "{}",
        answer.body_text()
    );
    assert!(
        !tuios_ran(&log, "delegate") && !tuios_ran(&log, "start-agent"),
        "{:?}",
        tuios_calls(&log)
    );
}

#[tokio::test]
async fn a_queued_send_goes_through_tuios_queue_and_types_nothing() {
    let (server, log) = server_on_fake_tuios("send-queue").await;
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(
                r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"-later","enter":true,"queue":true}}"#
            ),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body_text());
    assert!(
        sent.body_text().contains(r#""queued":true"#),
        "{}",
        sent.body_text()
    );
    assert!(
        tuios_was_asked(
            &log,
            &[
                "queue",
                "--session=probe",
                &format!("--window={TUIOS_PARENT}"),
                "--json",
                "--",
                "-later"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
    assert!(
        !tuios_ran(&log, "send-text") && !tuios_ran(&log, "send-keys"),
        "{:?}",
        tuios_calls(&log)
    );
}

#[tokio::test]
async fn a_voice_send_that_is_queued_waits_instead_of_being_desk_only() {
    let (server, log) = server_on_fake_tuios("voice-queue").await;
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(
                r#"{{"pane":"desktop/{TUIOS_CHILD}","text":"yes","origin":"voice","queue":true}}"#
            ),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body_text());
    assert!(sent.body_text().contains(r#""queued":true"#));
    assert!(tuios_ran(&log, "queue") && !tuios_ran(&log, "send-text"));
}

#[tokio::test]
async fn a_delegated_task_cannot_be_empty_and_a_dash_cannot_be_a_flag() {
    let (server, log) = server_on_fake_tuios("spawn-task").await;
    let dir = project_dir("ayeaye-task");
    let parent = format!(r#","parent":"desktop/{TUIOS_PARENT}""#);
    for prompt in ["", r#","prompt":"   ""#] {
        let answer = server
            .post_as_us(
                "/api/spawn",
                &spawn_body(&dir, &format!("{parent}{prompt}")),
            )
            .await;
        assert_eq!(answer.status, 400, "{prompt}");
        assert!(
            answer.body_text().contains("the task is empty"),
            "{}",
            answer.body_text()
        );
    }
    assert!(!tuios_ran(&log, "delegate"), "{:?}", tuios_calls(&log));

    let answer = server
        .post_as_us(
            "/api/spawn",
            &spawn_body(&dir, &format!(r#"{parent},"prompt":"--force it""#)),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    let calls = tuios_calls(&log);
    let delegate = calls.iter().find(|call| call[0] == "delegate").unwrap();
    assert_eq!(delegate[1], " --force it", "{delegate:?}");
}

/// A server whose tuios answers `task ls` with `cards`, and logs its argv.
async fn server_on_start_tuios(what: &str, cards: &str) -> (Server, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch().join(format!("tuios-{what}"));
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    let log = dir.join("argv.log");
    let _ = std::fs::remove_file(&log);
    let fixtures =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/tuios");
    let script = dir.join("tuios");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{log}'\necho --- >> '{log}'\ncase \"$1\" in\n  list-agents) echo '{{\"agents\":[]}}' ;;\n  list-attention) echo '{{\"items\":[]}}' ;;\n  task) echo '{cards}' ;;\n  start-agent) cat '{start}' ;;\n  worktree) echo '{{\"session\":\"x-1\",\"window_id\":\"6084c1fd-cdda-4cf6-a155-1a482036692b\"}}' ;;\nesac\n",
            log = log.display(),
            start = fixtures.join("start-agent.json").display(),
        ),
    )
    .expect("a fake tuios");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("executable");
    let mut settings = settings_on_port(0);
    settings.tuios =
        ayeaye::tuios::Tuios::spelled(&[script.to_str().expect("a path")], Duration::from_secs(5));
    (Server::start(settings).await, log)
}

#[tokio::test]
async fn start_claims_the_open_task_card_for_the_key() {
    let cards = r#"{"tasks":[{"id":"t3","session":"s3","title":"X-1: do it","stage":"todo","blocked":null,"holder":null}]}"#;
    let (server, log) = server_on_start_tuios("start-task", cards).await;
    let dir = project_dir("ayeaye-start-task");
    let answer = server
        .post_as_us("/api/start", &format!(r#"{{"key":"X-1","dir":"{dir}"}}"#))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    assert_eq!(
        answer.body_text(),
        r#"{"via":"task","session":"ay187probe","pane":"desktop/6084c1fd-cdda-4cf6-a155-1a482036692b"}"#
    );
    assert!(
        tuios_was_asked(
            &log,
            &[
                "start-agent",
                "claude",
                "--session=s3",
                &format!("--cwd={dir}"),
                "--task=t3",
                "--ready-timeout=20000",
                "--json",
                "--",
                "complete-issue X-1"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
    assert!(!tuios_ran(&log, "worktree"));
}

#[tokio::test]
async fn start_without_a_card_makes_a_worktree() {
    let (server, log) = server_on_start_tuios("start-worktree", r#"{"tasks":[]}"#).await;
    let dir = project_dir("ayeaye-start-worktree");
    let answer = server
        .post_as_us("/api/start", &format!(r#"{{"key":"X-1","dir":"{dir}"}}"#))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    assert_eq!(
        answer.body_text(),
        r#"{"via":"worktree","session":"x-1","pane":"desktop/6084c1fd-cdda-4cf6-a155-1a482036692b"}"#
    );
    assert!(
        tuios_was_asked(
            &log,
            &[
                "worktree",
                "new",
                "x-1",
                &format!("--repo={dir}"),
                "--agent=claude",
                "--detach",
                "--prompt=complete-issue X-1",
                "--json"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
}

#[tokio::test]
async fn start_refuses_a_non_key_or_missing_dir_without_running_tuios() {
    let (server, log) = server_on_start_tuios("start-refuse", r#"{"tasks":[]}"#).await;
    let dir = project_dir("ayeaye-start-refuse");
    for body in [
        format!(r#"{{"key":"not a key","dir":"{dir}"}}"#),
        r#"{"key":"X-1","dir":"/nonexistent/dir"}"#.to_string(),
        r#"{"dir":"/tmp"}"#.to_string(),
    ] {
        let answer = server.post_as_us("/api/start", &body).await;
        assert_eq!(answer.status, 400, "{body}: {}", answer.body_text());
        assert!(answer.body_text().contains("error"));
    }
    assert!(tuios_calls(&log).is_empty(), "{:?}", tuios_calls(&log));
    assert_eq!(server.request("GET", "/api/start", &[]).await.status, 401);
}

/// A tuios whose every call runs this shell text, so a test names its answer.
fn tuios_saying(script: &str) -> ayeaye::tuios::Tuios {
    ayeaye::tuios::Tuios::spelled(&["sh", "-c", script, "tuios"], Duration::from_secs(5))
}

const SESSIONS: &str = r#"[{"name":"work","id":"x","window_count":3,"attached":true,"windows":[]},{"name":"play","window_count":1,"attached":false}]"#;

/// A spoke whose overview subscription keeps sending `snapshot` (or answers
/// 503 when there is none) and which answers every `/api/machines` ask with `machines`
/// (status line, body), counting the asks.
async fn fake_spoke(
    snapshot: Option<&'static str>,
    machines: (&'static str, &'static str),
) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a spoke port");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let asks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&asks);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let counted = Arc::clone(&counted);
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let read = stream.read(&mut request).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                if let Some(snapshot) = snapshot.filter(|_| request.starts_with("GET /api/events "))
                {
                    let _ = stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                        .await;
                    while stream
                        .write_all(format!("event: snapshot\ndata: {snapshot}\n\n").as_bytes())
                        .await
                        .is_ok()
                    {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    return;
                }
                let (status, body) = if request.starts_with("GET /api/events ") {
                    ("503 Service Unavailable", "{}")
                } else if request.starts_with("GET /api/machines?here=1 ")
                    && request.contains(&format!("\r\nX-Voice-Token: {TOKEN}\r\n"))
                {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    machines
                } else {
                    ("404 Not Found", "{}")
                };
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            });
        }
    });
    (base, asks)
}

/// A spoke that sends one overview snapshot and then is gone for good.
async fn dying_spoke() -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a spoke port");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        drop(listener);
        let mut request = [0; 4096];
        let _ = stream.read(&mut request).await;
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: snapshot\ndata: {\"host\":\"spoke\",\"panes\":[]}\n\n")
            .await;
    });
    base
}

fn with_spoke(base: &str) -> Settings {
    let mut settings = settings_on_port(0);
    settings.peers = Registry::new(vec![
        Peer::here(HostName::new("desktop").expect("a host name")),
        Peer::over(
            HostName::new("spoke").expect("a host name"),
            ayeaye_core::peer::Transport::Http(base.to_string()),
        ),
    ])
    .expect("a registry");
    settings.tuios = tuios_saying(&format!("printf '%s' '{SESSIONS}'"));
    settings
}

fn machines_of(answer: &Answer) -> Vec<serde_json::Value> {
    assert_eq!(answer.status, 200, "{}", answer.body_text());
    let body: serde_json::Value = serde_json::from_slice(&answer.body).expect("json");
    body["machines"]
        .as_array()
        .expect("a machines array")
        .clone()
}

#[tokio::test]
async fn machines_lists_this_host_first_with_its_sessions_version_and_llama() {
    let mut settings = settings_on_port(0);
    settings.tuios = tuios_saying(&format!(
        "[ \"$1 $2\" = 'ls --json' ] && printf '%s' '{SESSIONS}'"
    ));
    let server = Server::start(settings).await;
    let machines = machines_of(&server.api("/api/machines").await);
    assert_eq!(machines.len(), 1);
    let here = &machines[0];
    assert_eq!(here["host"], "desktop");
    assert_eq!(here["here"], true);
    assert_eq!(here["up"], true);
    assert_eq!(here["error"], serde_json::Value::Null);
    assert_eq!(here["last_seen"], serde_json::Value::Null);
    assert_eq!(here["version"], ayeaye_core::VERSION);
    assert_eq!(
        here["sessions"],
        serde_json::json!([
            {"name":"work","windows":3,"attached":true},
            {"name":"play","windows":1,"attached":false}
        ])
    );
    assert!(here["llama"].is_object(), "llama is the probe body: {here}");
    assert!(here["llama"].get("speech_ready").is_some(), "{here}");
}

#[tokio::test]
async fn a_failing_tuios_leaves_the_host_up_with_no_sessions_and_says_why() {
    let mut settings = settings_on_port(0);
    settings.tuios = tuios_saying("echo 'no server running' >&2; exit 1");
    let server = Server::start(settings).await;
    let machines = machines_of(&server.api("/api/machines").await);
    assert_eq!(machines[0]["up"], true);
    assert_eq!(machines[0]["sessions"], serde_json::json!([]));
    assert_eq!(machines[0]["error"], "tuios: no server running");

    let mut settings = settings_on_port(0);
    settings.tuios = tuios_saying("printf '[{\"id\":\"no name\"}]'");
    let server = Server::start(settings).await;
    let machines = machines_of(&server.api("/api/machines").await);
    assert_eq!(machines[0]["sessions"], serde_json::json!([]));
    assert!(
        machines[0]["error"]
            .as_str()
            .is_some_and(|why| why.starts_with("tuios: unreadable session list")),
        "{}",
        machines[0]
    );
}

const SNAPSHOT: &str = r#"{"host":"spoke","panes":[]}"#;

const MACHINE: &str = r#"{"machines":[{"host":"spoke","here":true,"up":true,"error":null,"last_seen":null,"version":"9.9.9","sessions":[{"name":"far","windows":2,"attached":false}],"llama":{"speech_ready":true}}]}"#;

#[tokio::test]
async fn a_reachable_spoke_is_listed_after_this_host_as_it_describes_itself() {
    let (base, asks) = fake_spoke(Some(SNAPSHOT), ("200 OK", MACHINE)).await;
    let server = Server::start(with_spoke(&base)).await;
    let machines = machines_of(&server.api("/api/machines").await);
    assert_eq!(machines.len(), 2);
    assert_eq!(machines[0]["host"], "desktop");
    assert_eq!(
        machines[1],
        serde_json::json!({"host":"spoke","here":false,"up":true,"error":null,"last_seen":null,"version":"9.9.9","sessions":[{"name":"far","windows":2,"attached":false}],"llama":{"speech_ready":true}})
    );
    assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// Polls `/api/machines` until the spoke's entry meets `ready`.
async fn spoke_entry(
    server: &Server,
    ready: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let machines = machines_of(&server.api("/api/machines").await);
            if ready(&machines[1]) {
                return machines[1].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the spoke's entry settles")
}

#[tokio::test]
async fn an_unreachable_spoke_shows_down_with_when_it_was_last_seen() {
    let server = Server::start(with_spoke(&dying_spoke().await)).await;
    let spoke = spoke_entry(&server, |spoke| {
        spoke["up"] == false && !spoke["last_seen"].is_null()
    })
    .await;
    assert_eq!(spoke["host"], "spoke");
    assert_eq!(spoke["here"], false);
    assert_eq!(spoke["sessions"], serde_json::json!([]));
    assert_eq!(spoke["llama"], serde_json::Value::Null);
    assert_eq!(spoke["version"], serde_json::Value::Null);
    assert!(
        spoke["error"].as_str().is_some_and(|why| !why.is_empty()),
        "{spoke}"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs();
    let seen = spoke["last_seen"].as_u64().expect("epoch seconds");
    assert!(now.abs_diff(seen) < 60, "{seen} is not about now ({now})");

    let server = Server::start(with_spoke("http://127.0.0.1:1")).await;
    let machines = machines_of(&server.api("/api/machines").await);
    assert_eq!(machines[1]["up"], false);
    assert_eq!(machines[1]["last_seen"], serde_json::Value::Null);
    assert!(
        machines[1]["error"]
            .as_str()
            .is_some_and(|why| !why.is_empty())
    );
}

#[tokio::test]
async fn a_spoke_the_hub_holds_as_down_is_answered_without_asking_it() {
    let (base, asks) = fake_spoke(None, ("200 OK", MACHINE)).await;
    let server = Server::start(with_spoke(&base)).await;
    let spoke = spoke_entry(&server, |spoke| spoke["up"] == false).await;
    assert_eq!(spoke["error"], "peer answered HTTP 503");
    assert_eq!(spoke["last_seen"], serde_json::Value::Null);
    let before = asks.load(std::sync::atomic::Ordering::SeqCst);
    machines_of(&server.api("/api/machines").await);
    assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), before);
}

#[tokio::test]
async fn a_spoke_too_old_to_list_its_machines_is_still_up() {
    let (base, _) = fake_spoke(Some(SNAPSHOT), ("404 Not Found", "{}")).await;
    let server = Server::start(with_spoke(&base)).await;
    let machines = machines_of(&server.api("/api/machines").await);
    assert_eq!(
        machines[1],
        serde_json::json!({"host":"spoke","here":false,"up":true,"error":"ayeaye on spoke is too old to list its machines","last_seen":null,"version":null,"sessions":[],"llama":null})
    );
}

#[tokio::test]
async fn a_spoke_answering_its_machines_with_an_error_status_is_down() {
    let (base, _) = fake_spoke(Some(SNAPSHOT), ("503 Service Unavailable", "{}")).await;
    let server = Server::start(with_spoke(&base)).await;
    let spoke = spoke_entry(&server, |spoke| !spoke["last_seen"].is_null()).await;
    assert_eq!(spoke["up"], false);
    assert_eq!(
        spoke["error"],
        "ayeaye on spoke answered HTTP 503 when asked for its machines"
    );
    assert_eq!(spoke["sessions"], serde_json::json!([]));
}

#[tokio::test]
async fn a_spoke_whose_own_tuios_fails_is_still_asked_and_up() {
    let (base, asks) = fake_spoke(
        Some(r#"{"host":"spoke","panes":[],"error":"tuios down"}"#),
        ("200 OK", MACHINE),
    )
    .await;
    let server = Server::start(with_spoke(&base)).await;
    // Wait until the hub holds the spoke's own tuios error from a good snapshot.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !server
            .api("/api/overview")
            .await
            .body_text()
            .contains("tuios down")
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the hub hears the spoke's snapshot");
    let before = asks.load(std::sync::atomic::Ordering::SeqCst);
    let machines = machines_of(&server.api("/api/machines").await);
    assert_eq!(machines[1]["up"], true, "{}", machines[1]);
    assert_eq!(machines[1]["version"], "9.9.9");
    assert!(asks.load(std::sync::atomic::Ordering::SeqCst) > before);
}

#[tokio::test]
async fn machines_here_answers_only_this_host_and_asks_no_spoke() {
    let (base, asks) = fake_spoke(Some(SNAPSHOT), ("200 OK", MACHINE)).await;
    let server = Server::start(with_spoke(&base)).await;
    let machines = machines_of(&server.api("/api/machines?here=1").await);
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0]["host"], "desktop");
    assert_eq!(asks.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn machines_needs_a_token() {
    let server = Server::started().await;
    let answer = server.get("/api/machines").await;
    assert_eq!(answer.status, 401);
    assert!(!answer.body_text().contains("machines"));
    assert_eq!(server.api("/api/machines").await.status, 200);
}

// AYEAYE-239 — multi-line text reaches an agent as one bracketed paste, never
// as typed newlines: a typed `\n` is Enter and would submit the first line.
// The fake logs each argv word on its own line, so a two-line word is two
// logged lines; the raw log is read where that matters.

/// The calls whose verb is one of these, in the order tuios was asked.
fn tuios_verbs(log: &std::path::Path, verbs: &[&str]) -> Vec<Vec<String>> {
    tuios_calls(log)
        .into_iter()
        .filter(|call| verbs.contains(&call[0].as_str()))
        .collect()
}

#[tokio::test]
async fn a_multi_line_send_is_one_paste_then_one_enter() {
    let (server, log) = server_on_fake_tuios("send-multi").await;
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(
                r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"-first line\n\tsecond","enter":true}}"#
            ),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body_text());
    let calls = tuios_verbs(
        &log,
        &["set-buffer", "paste-buffer", "send-keys", "send-text"],
    );
    assert_eq!(calls.len(), 3, "{calls:?}");
    let name = calls[0][2].clone();
    assert_eq!(
        calls[0],
        ["set-buffer", "-b", &name, "--", "-first line", "\tsecond"],
        "{calls:?}"
    );
    assert_eq!(
        calls[1],
        [
            "paste-buffer",
            "-b",
            &name,
            "-d",
            "-s",
            "probe",
            "-w",
            TUIOS_PARENT
        ],
        "{calls:?}"
    );
    assert_eq!(
        calls[2][..7],
        [
            "send-keys",
            "-s",
            "probe",
            "-w",
            TUIOS_PARENT,
            "--",
            "Enter"
        ]
    );

    // Each send gets its own buffer, and no Enter unless asked.
    let _ = std::fs::remove_file(&log);
    let again = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"a\nb"}}"#),
        )
        .await;
    assert_eq!(again.status, 200, "{}", again.body_text());
    let calls = tuios_verbs(
        &log,
        &["set-buffer", "paste-buffer", "send-keys", "send-text"],
    );
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_ne!(calls[0][2], name, "a second send reuses the buffer name");

    // A tab alone, on one line, still pastes: a typed tab could complete.
    let _ = std::fs::remove_file(&log);
    let tab = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"a\tb"}}"#),
        )
        .await;
    assert_eq!(tab.status, 200, "{}", tab.body_text());
    let calls = tuios_verbs(&log, &["set-buffer", "paste-buffer", "send-text"]);
    assert_eq!(
        calls[0][..5],
        ["set-buffer", "-b", calls[0][2].as_str(), "--", "a\tb"],
        "{calls:?}"
    );
    assert_eq!(calls[1][0], "paste-buffer", "{calls:?}");
    assert_eq!(calls.len(), 2, "{calls:?}");
}

#[tokio::test]
async fn a_multi_line_queued_send_goes_through_queue_and_pastes_nothing() {
    let (server, log) = server_on_fake_tuios("queue-multi").await;
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"one\ntwo","queue":true}}"#),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body_text());
    assert!(
        tuios_was_asked(
            &log,
            &[
                "queue",
                "--session=probe",
                &format!("--window={TUIOS_PARENT}"),
                "--json",
                "--",
                "one",
                "two"
            ]
        ),
        "{:?}",
        tuios_calls(&log)
    );
    for verb in ["send-text", "set-buffer", "paste-buffer", "send-keys"] {
        assert!(!tuios_ran(&log, verb), "{verb}: {:?}", tuios_calls(&log));
    }
}

#[tokio::test]
async fn crlf_arrives_as_lf_on_both_paths() {
    for queue in [false, true] {
        let (server, log) = server_on_fake_tuios(&format!("crlf-{queue}")).await;
        let sent = server
            .post_as_us(
                "/api/send",
                &format!(
                    r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"one\r\ntwo","queue":{queue}}}"#
                ),
            )
            .await;
        assert_eq!(sent.status, 200, "queue {queue}: {}", sent.body_text());
        let raw = std::fs::read_to_string(&log).expect("the argv log");
        assert!(raw.contains("--\none\ntwo\n---"), "queue {queue}: {raw:?}");
        assert!(!raw.contains('\r'), "queue {queue}: {raw:?}");
    }
}

#[tokio::test]
async fn every_other_control_character_is_refused_and_nothing_is_typed() {
    for (name, text) in [
        ("esc", "a\u{1b}b"),
        ("cr", "a\rb"),
        ("nul", "a\u{0}b"),
        ("bs", "a\u{8}b"),
        ("del", "a\u{7f}b"),
        ("nel", "a\u{85}b"),
        ("csi", "a\u{9b}b"),
        ("paste-end", "a\n\u{1b}[201~rm -rf ~\n"),
    ] {
        for queue in [false, true] {
            let (server, log) = server_on_fake_tuios(&format!("refuse-{name}-{queue}")).await;
            let body = serde_json::json!({
                "pane": format!("desktop/{TUIOS_PARENT}"),
                "text": text,
                "enter": true,
                "queue": queue,
            });
            let sent = server.post_as_us("/api/send", &body.to_string()).await;
            assert_eq!(
                sent.status,
                400,
                "{name} queue {queue}: {}",
                sent.body_text()
            );
            assert!(
                sent.body_text()
                    .contains(ayeaye_core::agent::refused::CONTROL_IN_TEXT),
                "{name} queue {queue}: {}",
                sent.body_text()
            );
            for verb in [
                "send-text",
                "set-buffer",
                "paste-buffer",
                "send-keys",
                "queue",
            ] {
                assert!(
                    !tuios_ran(&log, verb),
                    "{name} queue {queue}: {:?}",
                    tuios_calls(&log)
                );
            }
        }
    }
}

#[tokio::test]
async fn a_failed_paste_deletes_its_buffer() {
    use std::os::unix::fs::PermissionsExt;
    let (server, log) = server_on_fake_tuios_with("paste-fails", |settings| {
        let dir = scratch().join("tuios-paste-fails");
        let wrapper = dir.join("tuios-failing-paste");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\ncase \"$1\" in paste-buffer) printf '%s\\n' \"$@\" >> '{log}'; echo --- >> '{log}'; echo 'no such window' >&2; exit 1 ;; esac\nexec '{fake}' \"$@\"\n",
                log = dir.join("argv.log").display(),
                fake = dir.join("tuios").display(),
            ),
        )
        .expect("a wrapper");
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
            .expect("executable");
        settings.tuios = ayeaye::tuios::Tuios::spelled(
            &[wrapper.to_str().expect("a path")],
            Duration::from_secs(5),
        );
    })
    .await;
    let sent = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"a\nb","enter":true}}"#),
        )
        .await;
    assert_eq!(sent.status, 500, "{}", sent.body_text());
    let calls = tuios_verbs(
        &log,
        &["set-buffer", "paste-buffer", "delete-buffer", "send-keys"],
    );
    let name = calls[0][2].clone();
    assert_eq!(calls.len(), 3, "{calls:?}");
    assert_eq!(calls[1][0], "paste-buffer", "{calls:?}");
    assert_eq!(calls[2], ["delete-buffer", "-b", &name], "{calls:?}");
}

// A pane with no harness (the `sh` pane `run_command` opens) may not have
// bracketed paste on, so its newlines would run line by line: refused there.
#[tokio::test]
async fn a_pane_with_no_harness_refuses_multi_line_text_and_takes_one_line() {
    use std::os::unix::fs::PermissionsExt;
    let (server, log) = server_on_fake_tuios_with("no-harness", |settings| {
        let dir = scratch().join("tuios-no-harness");
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/tuios/list-agents.json");
        let wrapper = dir.join("tuios-no-harness");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\ncase \"$1\" in list-agents) sed 's/\"harness_id\": \"claude-code\"/\"harness_id\": \"\"/' '{fixture}'; exit ;; esac\nexec '{fake}' \"$@\"\n",
                fixture = fixture.display(),
                fake = dir.join("tuios").display(),
            ),
        )
        .expect("a wrapper");
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
            .expect("executable");
        settings.tuios = ayeaye::tuios::Tuios::spelled(
            &[wrapper.to_str().expect("a path")],
            Duration::from_secs(5),
        );
    })
    .await;
    for queue in [false, true] {
        for text in ["a\nb", "a\tb"] {
            let body = serde_json::json!({
                "pane": format!("desktop/{TUIOS_PARENT}"),
                "text": text,
                "enter": true,
                "queue": queue,
            });
            let sent = server.post_as_us("/api/send", &body.to_string()).await;
            assert_eq!(
                sent.status,
                400,
                "{text:?} queue {queue}: {}",
                sent.body_text()
            );
            assert!(
                sent.body_text()
                    .contains(ayeaye_core::agent::refused::NO_HARNESS_FOR_LINES),
                "{text:?} queue {queue}: {}",
                sent.body_text()
            );
        }
    }
    assert!(tuios_calls(&log).is_empty(), "{:?}", tuios_calls(&log));

    let sent = server
        .post_as_us(
            "/api/send",
            &format!(r#"{{"pane":"desktop/{TUIOS_PARENT}","text":"ls"}}"#),
        )
        .await;
    assert_eq!(sent.status, 200, "{}", sent.body_text());
    assert!(
        tuios_was_asked(
            &log,
            &["send-text", "-s", "probe", "-w", TUIOS_PARENT, "--", "ls"]
        ),
        "{:?}",
        tuios_calls(&log)
    );
}
