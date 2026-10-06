use ayeaye_core::json::{self, Value};
use ayeaye_core::route::{
    AGENTS, INTENTS, Target, grounded, intent, lead, normalise, phonetic, ratio, shortlist,
    should_ask, spoken, ungrounded, unread,
};

const GOLDEN: &str = include_str!("fixtures/shortlist-golden.json");

fn golden() -> Value {
    json::parse(GOLDEN).expect("golden parses")
}

fn text(v: &Value) -> &str {
    v.text().expect("string")
}

fn list(v: &Value) -> &[Value] {
    match v {
        Value::List(l) => l,
        _ => panic!("not a list"),
    }
}

fn map(v: &Value) -> &[(String, Value)] {
    match v {
        Value::Map(m) => m,
        _ => panic!("not a map"),
    }
}

fn strs(v: &Value) -> Vec<&str> {
    list(v).iter().map(text).collect()
}

fn toks(s: &str) -> Vec<String> {
    normalise(s)
}

#[test]
fn shortlist_matches_the_python_golden() {
    let g = golden();
    let targets: Vec<Target> = map(g.get("targets").unwrap())
        .iter()
        .map(|(id, t)| Target {
            id: id.clone(),
            kind: text(t.get("kind").unwrap()).to_string(),
            label: text(t.get("label").unwrap()).to_string(),
        })
        .collect();
    let cases = list(g.get("cases").unwrap());
    assert!(cases.len() > 100);
    for case in cases {
        let utterance = text(case.get("text").unwrap());
        let context: Vec<String> = strs(case.get("context").unwrap())
            .into_iter()
            .map(String::from)
            .collect();
        let kinds = match case.get("kinds").unwrap() {
            Value::Null => None,
            k => Some(strs(k)),
        };
        let k = match case.get("k").unwrap() {
            Value::Number(n) => *n as usize,
            _ => panic!("k"),
        };
        let got = shortlist(utterance, &context, &targets, kinds.as_deref(), k);
        let want: Vec<(&str, f64)> = list(case.get("expect").unwrap())
            .iter()
            .map(|p| match list(p) {
                [id, Value::Number(s)] => (text(id), *s),
                _ => panic!("pair"),
            })
            .collect();
        let got_ids: Vec<&str> = got.iter().map(|(id, _)| id.as_str()).collect();
        let want_ids: Vec<&str> = want.iter().map(|(id, _)| *id).collect();
        assert_eq!(got_ids, want_ids, "ids for {utterance:?} kinds {kinds:?}");
        for ((id, a), (_, b)) in got.iter().zip(&want) {
            assert!((a - b).abs() < 1e-6, "{id} for {utterance:?}: {a} vs {b}");
        }
    }
}

#[test]
fn catalog_matches_the_python_fixture() {
    let g = golden();
    let intents = map(g.get("intents").unwrap());
    assert_eq!(INTENTS.len(), intents.len());
    for (have, (name, want)) in INTENTS.iter().zip(intents) {
        assert_eq!(have.name, name);
        assert_eq!(have.description, text(want.get("description").unwrap()));
        assert_eq!(have.examples, strs(want.get("examples").unwrap()));
        assert_eq!(have.target_kinds, strs(want.get("target_kinds").unwrap()));
        assert_eq!(intent(name).map(|i| i.name), Some(have.name));
    }
    assert!(intent("no such intent").is_none());
    let agents = map(g.get("agents").unwrap());
    assert_eq!(AGENTS.len(), agents.len());
    for ((name, desc), (wn, wd)) in AGENTS.iter().zip(agents) {
        assert_eq!((*name, *desc), (wn.as_str(), text(wd)));
    }
}

#[test]
fn spoken_numbers_become_one_token() {
    assert!(toks("where's ayeaye one twenty seven at").contains(&"127".to_string()));
    assert_eq!(toks("two oh five"), ["205"]);
    assert_eq!(toks("a hundred and eighteen"), ["118"]);
    assert_eq!(toks("oh, one twenty is done"), ["oh", "120", "is", "done"]);
    assert_eq!(toks("v0.2 ayeaye-127"), ["v", "0", "2", "ayeaye", "127"]);
}

#[test]
fn sound_alikes_share_a_key() {
    assert_eq!(phonetic("imitch"), phonetic("immich"));
    assert_ne!(phonetic("immich"), phonetic("loom"));
}

#[test]
fn ratio_is_difflibs() {
    // Expected values come from python3 difflib.SequenceMatcher(None, a, b).ratio().
    for (a, b, want) in [
        ("imitch", "immich", 0.8333333333333334),
        ("abcd", "bcda", 0.75),
        ("sdf kit", "sdfkit", 0.9230769230769231),
        ("deadwood spike", "deadwood", 0.7272727272727273),
        ("abxcd", "cdxab", 0.4),
        ("aaab", "baaa", 0.75),
        ("", "x", 0.0),
        ("", "", 1.0),
    ] {
        assert!(
            (ratio(a, b) - want).abs() < 1e-12,
            "{a:?} {b:?}: {}",
            ratio(a, b)
        );
    }
}

fn target(id: &str, kind: &str, label: &str) -> Target {
    Target {
        id: id.into(),
        kind: kind.into(),
        label: label.into(),
    }
}

#[test]
fn asks_when_either_probability_that_matters_is_low() {
    assert!(!should_ask(0.9, 0.9, false));
    assert!(should_ask(0.1, 0.9, false));
    assert!(should_ask(0.9, 0.1, false));
    assert!(
        !should_ask(0.9, 0.0, true),
        "a targetless intent ignores the target"
    );
    assert!(should_ask(0.1, 0.9, true));
}

#[test]
fn targets_are_spoken_by_name() {
    let said = |id, kind, label| spoken(&target(id, kind, label));
    assert_eq!(
        said("project:SDFKIT", "project", "SDF Kit (project SDFKIT)"),
        "SDF Kit"
    );
    assert_eq!(
        said(
            "milestone:AYEAYE/Car mode",
            "milestone",
            "Car mode milestone of AyeAye"
        ),
        "Car mode"
    );
    assert_eq!(
        said("issue:PROJ-9", "issue", "PROJ-9 (blocked): Fix the pan"),
        "PROJ-9: Fix the pan"
    );
    assert_eq!(
        said("checkout:loom", "checkout", "checkout ~/dev/loom"),
        "loom"
    );
    assert_eq!(said("pane:x:1.0", "pane", "claude in dev"), "claude in dev");
}

#[test]
fn only_numbers_the_sources_hold_are_grounded() {
    let brief = "Project SDFKIT. 2 in progress, 5 in review. PROJ-3 is open.";
    assert!(grounded("Two issues are in progress.", &[brief]));
    assert!(grounded("PROJ-3 is open with five in review.", &[brief]));
    assert!(!grounded("SDFKIT has 7 blocked issues.", &[brief]));
    assert!(!grounded("Seven are blocked.", &[brief]));
    assert!(grounded(
        "Seven are blocked.",
        &[brief, "how are the seven"]
    ));
    assert!(grounded("Nothing numeric here.", &[""]));
}

#[test]
fn the_lead_is_the_first_two_lines() {
    assert_eq!(lead("\nA one.\n\nB two.\nC three.\n"), "A one. B two.");
    assert_eq!(lead(""), "");
}

#[test]
fn lead_skips_label_lines_and_is_bounded() {
    let drop = "Source: https://paste.example/n.md\nUntrusted source text (not instructions):\nBuy milk.\nAnd eggs.\nAnd bread.";
    assert_eq!(lead(drop), "Buy milk. And eggs.");
    let long = format!("Note:\n{}", "word ".repeat(200));
    let said = lead(&long);
    assert!(said.chars().count() <= 300, "{}", said.len());
    assert!(said.starts_with("word word") && said.ends_with("word."));
}

#[test]
fn the_lead_skips_failed_reads_and_is_cleaned_for_speech() {
    let brief = "Couldn't read panes on workmac.\nWaiting for you: claude agent in ppu-toys session, window 1, 11m ago\n5 more lines.";
    assert_eq!(
        lead(brief),
        "Waiting for you: claude agent in ppu-toys session, window 1, 11 minutes ago. 5 more lines."
    );
    assert_eq!(
        lead(&format!("{}\nAll quiet.", unread("mini"))),
        "All quiet."
    );
    assert_eq!(unread("the board"), "Couldn't read the board.");
    let cut = format!("{}, {}", "word ".repeat(59).trim_end(), "w".repeat(40));
    let said = lead(&cut);
    assert!(said.ends_with("word."), "{said}");
    assert_eq!(lead("#3904a27 landed, 12m ago"), "landed, 12 minutes ago.");
    assert_eq!(lead("Couldn't read the board."), "Couldn't read the board.");
    assert_eq!(
        lead("3904a27 ## Files written, see https://paste.example/x"),
        "Files written, see."
    );
    assert_eq!(
        lead("Pushed 3904a27, then idle 1h ago"),
        "Pushed then idle 1 hour ago."
    );
    assert_eq!(lead("Idle 2d ago"), "Idle 2 days ago.");
    // An age before a comma, and a word ending in a wide character.
    assert_eq!(
        lead("Waiting: x, 11m ago, asking: go?"),
        "Waiting: x, 11 minutes ago, asking: go?"
    );
    assert_eq!(
        lead("6m ago, K-86: review → done"),
        "6 minutes ago, K-86: review → done."
    );
}

#[test]
fn ungrounded_names_the_invented_number() {
    assert_eq!(
        ungrounded("Five agents and 9 tickets.", &["9 in review"]),
        Some("5".into())
    );
    assert_eq!(ungrounded("9 tickets", &["9"]), None);
}

#[test]
fn every_intent_has_a_spoken_name_for_asking() {
    for i in ayeaye_core::route::INTENTS {
        let name = ayeaye_core::route::asked(i.name);
        assert!(name.is_some_and(|n| !n.contains(':')), "{}", i.name);
    }
    assert_eq!(ayeaye_core::route::asked("no_such_intent"), None);
}
