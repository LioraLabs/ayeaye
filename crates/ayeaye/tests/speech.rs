//! Speech through the authenticated HTTP router and a fake upstream socket.
mod common;
use ayeaye::config::Settings;
use ayeaye_core::http::hosts::AllowedHosts;
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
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
        tuios: ayeaye::tuios::Tuios::spelled(
            &["/nonexistent/tuios"],
            std::time::Duration::from_secs(1),
        ),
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
        drops_dir: None,
        summaries: Arc::new(Mutex::new(ayeaye::overview::SummaryCache::new())),
        notify_states: ayeaye_core::notify::wanted(ayeaye_core::notify::DEFAULT_STATES),
        satellite: false,
    }
}

fn wav() -> Vec<u8> {
    let mut b = b"RIFF".to_vec();
    b.extend(38u32.to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1, 0, 1, 0, 192, 93, 0, 0, 128, 187, 0, 0, 2, 0, 16, 0]);
    b.extend(b"data");
    b.extend(2u32.to_le_bytes());
    b.extend([0, 0]);
    b
}
async fn app(endpoint: Option<String>, timeout: Duration) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut settings = settings();
    settings.port = port;
    settings.allowed_hosts = AllowedHosts::new("127.0.0.1", port, "");
    let router = ayeaye::server::router_with_speech(
        Arc::new(settings),
        Arc::new(ayeaye::speech::Speech::new(endpoint, timeout)),
    );
    (
        port,
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
    )
}
async fn request(port: u16, body: String, auth: bool, host: &str, origin: &str) -> (u16, Vec<u8>) {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let raw = format!(
        "POST /api/butler/speech HTTP/1.1\r\nHost: {host}:{port}\r\nOrigin: http://{origin}:{port}\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        if auth {
            "X-Voice-Token: fixture-token\r\n"
        } else {
            ""
        },
        body.len()
    );
    socket.write_all(raw.as_bytes()).await.unwrap();
    let mut result = Vec::new();
    socket.read_to_end(&mut result).await.unwrap();
    let split = result.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = std::str::from_utf8(&result[..split])
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, result[split + 4..].to_vec())
}
async fn upstream(mode: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    (
        format!("http://127.0.0.1:{port}/tts"),
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![];
            loop {
                let mut b = [0; 4096];
                let n = socket.read(&mut b).await.unwrap();
                request.extend(&b[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let split = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let headers = String::from_utf8_lossy(&request[..split]);
            let length: usize = headers
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length: ")
                        .map(|v| v.parse().unwrap())
                })
                .unwrap();
            while request.len() < split + 4 + length {
                let mut b = [0; 4096];
                let n = socket.read(&mut b).await.unwrap();
                request.extend(&b[..n]);
            }
            let value: serde_json::Value = serde_json::from_slice(&request[split + 4..]).unwrap();
            assert_eq!(value["text"], "Hello Alex.");
            assert_eq!(value["speed"], 1.18);
            if mode == "timeout" {
                tokio::time::sleep(Duration::from_secs(1)).await;
                return;
            }
            let data = if mode == "malformed" {
                b"not a wave".to_vec()
            } else if mode == "oversize" {
                vec![0; ayeaye::speech::MAX_AUDIO + 1]
            } else {
                wav()
            };
            let status = if mode == "error" { 503 } else { 200 };
            let kind = if mode == "type" {
                "text/html"
            } else {
                "audio/wav"
            };
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                data.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(&data).await;
        }),
    )
}
#[tokio::test]
async fn authenticated_speech_contract_bounds_audio_text_and_provider_failures() {
    for (mode, expected) in [
        ("ok", 200),
        ("malformed", 502),
        ("oversize", 502),
        ("type", 502),
        ("error", 502),
        ("timeout", 504),
    ] {
        let (endpoint, up) = upstream(mode).await;
        let (port, server) = app(Some(endpoint), Duration::from_millis(150)).await;
        let (status, audio) = request(
            port,
            json!({"text":"Hello Alex."}).to_string(),
            true,
            "127.0.0.1",
            "127.0.0.1",
        )
        .await;
        assert_eq!(status, expected, "{mode}");
        if mode == "ok" {
            assert_eq!(audio, wav());
        }
        server.abort();
        up.abort();
    }
    let (port, server) = app(None, Duration::from_secs(1)).await;
    for (body, auth, host, origin, status) in [
        (
            json!({"text":"Hello Alex."}),
            false,
            "127.0.0.1",
            "127.0.0.1",
            401,
        ),
        (
            json!({"text":"Hello Alex."}),
            true,
            "evil.example",
            "127.0.0.1",
            403,
        ),
        (
            json!({"text":"Hello Alex."}),
            true,
            "127.0.0.1",
            "evil.example",
            403,
        ),
        (
            json!({"text":"Hello Alex."}),
            true,
            "127.0.0.1",
            "127.0.0.1",
            503,
        ),
        (
            json!({"text":"x".repeat(4001)}),
            true,
            "127.0.0.1",
            "127.0.0.1",
            400,
        ),
        (json!({"text":""}), true, "127.0.0.1", "127.0.0.1", 400),
        (
            json!({"text":"Hi","speed":5}),
            true,
            "127.0.0.1",
            "127.0.0.1",
            400,
        ),
        (
            json!({"text":"Hi","url":"http://elsewhere"}),
            true,
            "127.0.0.1",
            "127.0.0.1",
            400,
        ),
    ] {
        assert_eq!(
            request(port, body.to_string(), auth, host, origin).await.0,
            status
        );
    }
    server.abort();
}
