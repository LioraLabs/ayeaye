use ayeaye::crew::observe;
use ayeaye_core::session::{Kind, Session};
use serde_json::json;
use std::fs;

#[test]
fn canonical_parentage_partial_records_and_containment() {
    let root = std::env::temp_dir().join(format!("ayeaye-crew-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let parent = "12345678-parent-full";
    let write = |name: &str, id: &str, ancestor: &str| {
        fs::write(root.join(name),format!("{}\n{}\n",json!({"type":"session_meta","payload":{"id":id,"parent_thread_id":ancestor,"cwd":"/w/thing","git":{"branch":"fix-it"}}}),json!({"type":"response_item","payload":{"role":"assistant","content":[{"text":"Source transcript"}]}}))).unwrap();
    };
    write("parent.jsonl", parent, "");
    write("one.jsonl", "12345678-child-one", parent);
    write("two.jsonl", "12345678-child-two", parent);
    write("other.jsonl", "secret-unrelated", "12345678-other-parent");
    fs::write(
        root.join("partial.jsonl"),
        json!({"type":"session_meta","payload":{"id":"unfinished","parent_thread_id":parent}})
            .to_string(),
    )
    .unwrap();
    let outside = root.with_extension("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(
        outside.join("escaped.jsonl"),
        format!(
            "{}\n",
            json!({"type":"session_meta","payload":{"id":"escape","parent_thread_id":parent}})
        ),
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.join("escaped.jsonl"), root.join("symlink.jsonl")).unwrap();
    let session = Session::new(
        Kind::Codex,
        parent,
        root.join("parent.jsonl").to_str().unwrap(),
    );
    let data = observe(&root, &session, "desk/%1");
    assert_eq!(data["parent"], parent);
    let children = data["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0]["id"], "12345678-child-one");
    assert_eq!(children[1]["id"], "12345678-child-two");
    for child in children {
        assert_eq!(child["read_only"], true);
        assert_eq!(child["pane"], serde_json::Value::Null);
        assert_eq!(child["state"], "unknown");
        assert_eq!(child["cwd"], "/w/thing");
        assert_eq!(child["branch"], "fix-it");
        assert!(
            child["conversation"]
                .as_str()
                .unwrap()
                .contains("Source transcript")
        );
    }
    let escaped = Session::new(
        Kind::Codex,
        parent,
        outside.join("escaped.jsonl").to_str().unwrap(),
    );
    assert!(observe(&root, &escaped, "desk/%1")["error"].is_string());
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(outside).unwrap();
}

#[test]
fn claude_children_need_parent_directory_and_metadata() {
    let root = std::env::temp_dir().join(format!("ayeaye-claude-crew-{}", std::process::id()));
    let dir = root.join("project/parent/subagents");
    fs::create_dir_all(&dir).unwrap();
    let parent = root.join("project/parent.jsonl");
    fs::write(
        &parent,
        "{\"type\":\"file-history-snapshot\"}\n{\"sessionId\":\"parent-full\"}\n",
    )
    .unwrap();
    fs::write(
        dir.join("agent-worker-full.jsonl"),
        "{\"sessionId\":\"parent-full\",\"agentId\":\"worker-full\",\"isSidechain\":true,\"cwd\":\"/w/thing\",\"gitBranch\":\"fix-it\"}\n",
    )
    .unwrap();
    fs::write(
        dir.join("agent-unrelated.jsonl"),
        "{\"sessionId\":\"another-parent\",\"agentId\":\"unrelated\",\"isSidechain\":true}\n",
    )
    .unwrap();
    let data = observe(
        &root,
        &Session::new(Kind::Claude, "parent-full", parent.to_str().unwrap()),
        "desk/%1",
    );
    assert_eq!(data["children"].as_array().unwrap().len(), 1);
    assert_eq!(data["children"][0]["id"], "worker-full");
    assert_eq!(data["children"][0]["cwd"], "/w/thing");
    assert_eq!(data["children"][0]["branch"], "fix-it");
    fs::remove_dir_all(root).unwrap();
}
