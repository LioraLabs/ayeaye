//! Bounded speech transport to one administrator-configured WAV endpoint.
use serde::Deserialize;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

pub const MAX_AUDIO: usize = 8 * 1024 * 1024;
pub const MAX_TEXT: usize = 4000;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    text: String,
    #[serde(default = "pace")]
    speed: f64,
}
fn pace() -> f64 {
    1.18
}

pub struct Speech {
    endpoint: Option<String>,
    timeout: Duration,
    slot: Semaphore,
}
impl Speech {
    pub fn new(endpoint: Option<String>, timeout: Duration) -> Self {
        Self {
            endpoint,
            timeout,
            slot: Semaphore::new(1),
        }
    }
    pub async fn synthesize(&self, body: &[u8]) -> Result<Vec<u8>, (u16, &'static str)> {
        let request: Request =
            serde_json::from_slice(body).map_err(|_| (400, "Expected text and speed"))?;
        if request.text.trim().is_empty()
            || request.text.len() > MAX_TEXT
            || !(0.8..=1.5).contains(&request.speed)
        {
            return Err((400, "Speech needs 1–4000 UTF-8 bytes and speed 0.8–1.5"));
        }
        let endpoint = self
            .endpoint
            .as_deref()
            .ok_or((503, "Speech is not configured"))?;
        let uri: axum::http::Uri = endpoint
            .parse()
            .map_err(|_| (503, "Invalid speech endpoint"))?;
        if !matches!(uri.scheme_str(), Some("http" | "https"))
            || uri.host().is_none()
            || endpoint.contains('@')
        {
            return Err((503, "Invalid speech endpoint"));
        }
        let _slot = self
            .slot
            .try_acquire()
            .map_err(|_| (429, "Speech is busy. Retry shortly."))?;
        let payload =
            serde_json::to_vec(&serde_json::json!({"text":request.text,"speed":request.speed}))
                .unwrap();
        // Existing TLS policy uses system curl. Read binary stdout with a hard cap;
        // the generic command helper decodes text and cannot carry WAV bytes.
        let mut child = Command::new("curl")
            .args([
                "--disable",
                "--silent",
                "--proto",
                "=http,https",
                "--connect-timeout",
                "3",
                "--max-time",
                &(self.timeout.as_secs_f64() + 1.0).to_string(),
                "--max-filesize",
                &MAX_AUDIO.to_string(),
                "--header",
                "Content-Type: application/json",
                "--data-binary",
                "@-",
                "--write-out",
                "\n%{http_code} %{content_type}",
                "--url",
                endpoint,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| (503, "Speech transport could not start"))?;
        let operation = async {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&payload)
                .await
                .map_err(|_| (502, "Speech service unavailable"))?;
            let mut audio = Vec::new();
            child
                .stdout
                .take()
                .unwrap()
                .take((MAX_AUDIO + 1024) as u64)
                .read_to_end(&mut audio)
                .await
                .map_err(|_| (502, "Speech download failed"))?;
            if audio.len() >= MAX_AUDIO + 1024 {
                return Err((502, "Speech audio exceeds limit"));
            }
            let status = child
                .wait()
                .await
                .map_err(|_| (502, "Speech service unavailable"))?;
            if !status.success() {
                return Err((502, "Speech service failed or exceeded its limit"));
            }
            let split = audio
                .iter()
                .rposition(|b| *b == b'\n')
                .ok_or((502, "Invalid speech response"))?;
            let trailer = std::str::from_utf8(&audio[split + 1..])
                .map_err(|_| (502, "Invalid speech response"))?;
            if trailer != "200 audio/wav" {
                return Err((502, "Speech service did not return audio/wav"));
            }
            audio.truncate(split);
            if audio.len() > MAX_AUDIO || !valid_wav(&audio) {
                return Err((502, "Invalid speech WAV"));
            }
            Ok(audio)
        };
        tokio::time::timeout(self.timeout, operation)
            .await
            .map_err(|_| (504, "Speech timed out. Retry."))?
    }
}

// Accept the service contract: complete RIFF PCM16 mono 24 kHz, not arbitrary
// bytes labelled audio. Browsers handle the actual decoding/playback failure.
fn valid_wav(bytes: &[u8]) -> bool {
    if bytes.len() < 44 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return false;
    }
    let u32_at = |n| u32::from_le_bytes(bytes[n..n + 4].try_into().unwrap()) as usize;
    if u32_at(4) + 8 != bytes.len() {
        return false;
    }
    let mut offset = 12;
    let mut format = false;
    let mut data = false;
    while offset + 8 <= bytes.len() {
        let len = u32_at(offset + 4);
        let start = offset + 8;
        let Some(end) = start.checked_add(len).filter(|end| *end <= bytes.len()) else {
            return false;
        };
        match &bytes[offset..offset + 4] {
            b"fmt " => {
                format = len == 16
                    && bytes[start..end] == [1, 0, 1, 0, 192, 93, 0, 0, 128, 187, 0, 0, 2, 0, 16, 0]
            }
            b"data" => data = len > 0 && len % 2 == 0,
            _ => (),
        }
        offset = end + len % 2;
    }
    format && data && offset == bytes.len()
}
