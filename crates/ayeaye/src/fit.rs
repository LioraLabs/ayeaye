//! Phone fit: hold a TuiOS pane at the phone's size while the phone watches it.
//!
//! TuiOS keeps one grid per pane, so a phone can only read a wide pane by
//! making it narrower, as tmux auto-fit did. TuiOS's `stream-pane` fit lease
//! does the holding and the putting back: the pane takes the lease's size (or,
//! with a TUI client attached, at most that size) while the connection is open
//! and returns to its own size when it closes. This module only keeps one
//! connection per watched pane and closes it when the phone stops polling,
//! so a phone that dies mid-view cannot leave the desktop at phone width:
//! ayeaye drops the lease after [`TTL`], and TuiOS drops it after 30 s anyway
//! if ayeaye itself dies.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::task::JoinHandle;

use ayeaye_core::tuios::Agent;

/// How long a fit lives without a poll of the pane renewing it.
pub const TTL: Duration = Duration::from_secs(12);
/// How often the lease is renewed with TuiOS (it wants one within 30 s) and
/// the phone's last poll checked.
const TICK: Duration = Duration::from_secs(3);
/// How long TuiOS gets to answer the `stream-pane` request.
const CONNECT_LIMIT: Duration = Duration::from_secs(5);

/// The narrowest and widest a phone may ask a pane to be, so a bad client
/// number cannot make a pane nobody can use.
pub fn clamp(cols: u64, rows: u64) -> (u16, u16) {
    (cols.clamp(20, 400) as u16, rows.clamp(5, 200) as u16)
}

/// The tuios daemon socket: `$TUIOS_SOCKET`, else its default place.
// shortcut: assumes tuios's Linux default under $XDG_RUNTIME_DIR; set TUIOS_SOCKET where it lives elsewhere.
pub fn socket() -> PathBuf {
    std::env::var_os("TUIOS_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
            PathBuf::from(runtime).join("tuios/tuios.sock")
        })
}

#[derive(Debug)]
struct Fit {
    size: (u16, u16),
    seen: Arc<Mutex<Instant>>,
    task: JoinHandle<()>,
}

/// The fits this daemon holds, keyed by the qualified pane id the phone uses.
#[derive(Debug, Default)]
pub struct Fits(Mutex<HashMap<String, Fit>>);

impl Fits {
    /// Hold `agent`'s pane at `size` until [`TTL`] passes without a
    /// [`Fits::touch`]. Asking again for the size already held only renews it.
    pub async fn hold(
        &self,
        socket: PathBuf,
        key: &str,
        agent: &Agent,
        size: (u16, u16),
    ) -> Result<(), String> {
        {
            let held = self.0.lock().unwrap();
            if let Some(fit) = held.get(key)
                && fit.size == size
                && !fit.task.is_finished()
            {
                *fit.seen.lock().unwrap() = Instant::now();
                return Ok(());
            }
        }
        let stream = tokio::time::timeout(CONNECT_LIMIT, open(socket, agent, size))
            .await
            .map_err(|_| "tuios did not answer".to_string())??;
        let seen = Arc::new(Mutex::new(Instant::now()));
        let task = tokio::spawn(keep(stream, size, Arc::clone(&seen)));
        if let Some(old) = self
            .0
            .lock()
            .unwrap()
            .insert(key.to_string(), Fit { size, seen, task })
        {
            old.task.abort();
        }
        Ok(())
    }

    /// The phone is still watching this pane.
    pub fn touch(&self, key: &str) {
        if let Some(fit) = self.0.lock().unwrap().get(key) {
            *fit.seen.lock().unwrap() = Instant::now();
        }
    }

    /// Give the pane its own size back now. Whether a fit was held.
    pub fn release(&self, key: &str) -> bool {
        // Aborting drops the connection, and TuiOS ends a lease whose stream closed.
        self.0
            .lock()
            .unwrap()
            .remove(key)
            .map(|fit| fit.task.abort())
            .is_some()
    }
}

/// Ask TuiOS to stream the pane with a fit lease, and read its answer.
async fn open(
    socket: PathBuf,
    agent: &Agent,
    (cols, rows): (u16, u16),
) -> Result<BufReader<UnixStream>, String> {
    let mut stream = UnixStream::connect(&socket)
        .await
        .map_err(|why| format!("tuios socket {}: {why}", socket.display()))?;
    let ask = serde_json::json!({"id": 1, "verb": "stream-pane", "params": {
        "session": agent.session, "window": agent.window,
        "lease_cols": cols, "lease_rows": rows, "fit": true,
    }});
    stream
        .write_all(format!("{ask}\n").as_bytes())
        .await
        .map_err(|why| why.to_string())?;
    let mut stream = BufReader::new(stream);
    let mut reply = String::new();
    stream
        .read_line(&mut reply)
        .await
        .map_err(|why| why.to_string())?;
    let reply: serde_json::Value =
        serde_json::from_str(&reply).map_err(|_| "tuios said nothing".to_string())?;
    if let Some(error) = reply.get("error") {
        return Err(format!("tuios refused the fit: {error}"));
    }
    Ok(stream)
}

/// One `L` frame: the lease's size, which also renews it.
fn lease((cols, rows): (u16, u16)) -> [u8; 9] {
    let [c0, c1] = cols.to_be_bytes();
    let [r0, r1] = rows.to_be_bytes();
    [b'L', 0, 0, 0, 4, c0, c1, r0, r1]
}

/// Renew the lease while the phone polls; end it when the polls stop or the
/// stream does. The pane's own bytes are read and dropped: the phone reads the
/// screen through `capture-pane`, and an unread stream would back up.
async fn keep(mut stream: BufReader<UnixStream>, size: (u16, u16), seen: Arc<Mutex<Instant>>) {
    let mut tick = tokio::time::interval(TICK);
    let mut sink = [0u8; 16 * 1024];
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if seen.lock().unwrap().elapsed() > TTL
                    || stream.get_mut().write_all(&lease(size)).await.is_err()
                {
                    return;
                }
            }
            read = stream.read(&mut sink) => if !matches!(read, Ok(n) if n > 0) { return },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{clamp, lease};

    #[test]
    fn a_lease_frame_is_type_length_then_big_endian_size() {
        assert_eq!(lease((300, 40)), [b'L', 0, 0, 0, 4, 1, 44, 0, 40]);
    }

    #[test]
    fn sizes_nobody_could_use_are_clamped() {
        assert_eq!(clamp(1, 1), (20, 5));
        assert_eq!(clamp(1_000_000, 1_000_000), (400, 200));
        assert_eq!(clamp(48, 30), (48, 30));
    }
}
