//! File observations are evidence of parentage, never a live messaging transport.
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ayeaye_core::session::claude::SESSION_ID;
use ayeaye_core::session::codex::PARENT_THREAD_ID;
use ayeaye_core::session::{Kind, Session};
use ayeaye_core::transcript::ASSISTANT_ROLE;
use serde_json::{Value, json};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn first(path: &Path, kind: Kind) -> Option<Value> {
    let mut reader = BufReader::new(File::open(path).ok()?.take(32 * 1024));
    loop {
        let mut bytes = Vec::new();
        if reader.read_until(b'\n', &mut bytes).ok()? == 0 {
            break;
        }
        if bytes.last() != Some(&b'\n') {
            break;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        if kind == Kind::Codex && record["type"] == "session_meta"
            || kind == Kind::Claude && record[SESSION_ID].is_string()
        {
            return Some(record);
        }
    }
    None
}

fn contained(root: &Path, path: &Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn walk(dir: &Path, root: &Path, depth: usize, budget: &mut usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() && depth > 0 {
            walk(&entry.path(), root, depth - 1, budget, out);
        } else if kind.is_file()
            && entry.path().extension().is_some_and(|e| e == "jsonl")
            && let Some(path) = contained(root, &entry.path())
        {
            out.push(path);
        }
    }
}

fn identity(record: &Value, kind: Kind) -> Option<(&str, Option<&str>)> {
    match kind {
        Kind::Codex => {
            if record["type"] != "session_meta" {
                return None;
            }
            let p = &record["payload"];
            Some((
                p["id"].as_str()?,
                p[PARENT_THREAD_ID].as_str().or_else(|| {
                    p.pointer("/source/subagent/thread_spawn/parent_thread_id")
                        .and_then(Value::as_str)
                }),
            ))
        }
        Kind::Claude => Some((record[SESSION_ID].as_str()?, None)),
    }
}

fn excerpt(path: &Path, kind: Kind) -> String {
    let Ok(mut file) = File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let offset = size.saturating_sub(32 * 1024);
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.take(32 * 1024).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut messages = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if (offset > 0 && i == 0) || !line.ends_with('\n') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let message = if kind == Kind::Claude {
            &v["message"]
        } else {
            &v["payload"]
        };
        let role = message["role"].as_str().unwrap_or("");
        if !matches!(role, ASSISTANT_ROLE | "user") {
            continue;
        }
        if let Some(text) = message["content"].as_str() {
            messages.push(format!("{role}: {text}"));
        }
        if let Some(parts) = message["content"].as_array() {
            for part in parts {
                if let Some(text) = part["text"].as_str() {
                    messages.push(format!("{role}: {text}"));
                }
            }
        }
    }
    let joined = messages.join("\n");
    joined
        .chars()
        .rev()
        .take(4000)
        .collect::<String>()
        .chars()
        .rev()
        .collect()
}

/// The parent file comes exclusively from the existing live pane resolver.
/// Bounded metadata discovery cannot change which session owns that pane.
pub fn observe(root: &Path, session: &Session, pane: &str) -> Value {
    let mut result = json!({"pane":pane,"host":pane.split('/').next(),"observed_at":now(),"children":[],"parent":null,"error":null,"truncated":false});
    let Some(root) = root.canonicalize().ok() else {
        result["error"] = json!("Session storage unavailable");
        return result;
    };
    let Some(parent_path) = contained(&root, Path::new(&session.path)) else {
        result["error"] = json!("Parent source unavailable");
        return result;
    };
    let Some(record) = first(&parent_path, session.kind) else {
        result["error"] = json!("Parent metadata incomplete");
        return result;
    };
    let Some((parent, _)) = identity(&record, session.kind) else {
        result["error"] = json!("Parent identity unknown");
        return result;
    };
    if parent.is_empty() {
        result["error"] = json!("Parent identity unknown");
        return result;
    }
    result["parent"] = json!(parent);
    let mut paths = Vec::new();
    let mut budget = 4096;
    let scan = match session.kind {
        Kind::Codex => root.clone(),
        Kind::Claude => parent_path.with_extension("").join("subagents"),
    };
    walk(
        &scan,
        &root,
        if session.kind == Kind::Codex { 3 } else { 0 },
        &mut budget,
        &mut paths,
    );
    result["truncated"] = json!(budget == 0);
    let mut children = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in paths {
        let Some(record) = first(&path, session.kind) else {
            continue;
        };
        let id = match session.kind {
            Kind::Codex => {
                let Some((id, Some(ancestor))) = identity(&record, session.kind) else {
                    continue;
                };
                if ancestor != parent || id == parent {
                    continue;
                }
                id.to_string()
            }
            Kind::Claude => {
                if record[SESSION_ID].as_str() != Some(parent) || record["isSidechain"] != true {
                    continue;
                }
                let Some(id) = record["agentId"].as_str() else {
                    continue;
                };
                if path.file_stem().and_then(|s| s.to_str()) != Some(&format!("agent-{id}")) {
                    continue;
                }
                id.to_string()
            }
        };
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let last_seen = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|t| t.as_secs());
        // Where the child works, to name it by when it has said nothing.
        let meta = if session.kind == Kind::Codex {
            &record["payload"]
        } else {
            &record
        };
        let branch = meta["gitBranch"]
            .as_str()
            .or(meta["git"]["branch"].as_str());
        children.push(json!({"id":id,"cwd":meta["cwd"].as_str(),"branch":branch,"parent_id":parent,"kind":session.kind.as_str(),"state":"unknown",
            "last_seen":last_seen,"stale":last_seen.is_none_or(|t|now().saturating_sub(t)>300),
            "read_only":true,"pane":null,"parent_pane":pane,"source":format!("/api/crew?pane={}", form_urlencoded::byte_serialize(pane.as_bytes()).collect::<String>()),
            "conversation":excerpt(&path,session.kind)}));
        if children.len() == 64 {
            result["truncated"] = json!(true);
            break;
        }
    }
    children.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    result["children"] = json!(children);
    result
}
