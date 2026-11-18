#!/usr/bin/env python3
"""Generate Kev training rows for Butler's router from utterance templates.

  butler-gen.py --lint [FILE ...]                 check templates (default: every templates/*.jsonl)
  butler-gen.py --out DIR [--per 2] [--seed 1] [--asr HEARD.jsonl]
                                                  write DIR/train.jsonl, DIR/dev.jsonl, DIR/stats.json
                                                  and DIR/asr-todo.jsonl

A template is one JSON line:
  {"goal": 111, "intent": "clean_up", "target": "project", "agent": "none",
   "text": "clean up {project}", "context": ["user: ...", "butler: ..."]}
"target" names the slot whose entity is the answer ("project", "pane2", ...) or is "none".
"agent" is "none", "claude", "codex" or "{agent}" (the agent the {agent} slot rendered).
"context" is optional: earlier lines, each starting "user: " or "butler: ", slots allowed.

Entity slots (each a different entity of its kind; "2" is a second one):
  {project} {milestone} {issue} {issue_title} {pane} {checkout} {service} {host}, and the same with 2.
  {issue_title} names the same ticket as {issue}, by a few words of its title.
  {pane} renders a whole noun phrase with its determiner: "the claude in loom".
Value slots: {agent} {task} {message} {note} {title} {idea} {duration} {when} {status}
  {priority} {date} {label} {option} {key}.

Every template is rendered --per times, each time in a freshly sampled world of projects,
tickets, panes, checkouts, services and hosts (pools in world.json), so Kev learns to bind
to the targets it is offered, not to our names. Each rendering yields the router's two
requests exactly as router.rs sends them: intent+agent over the state, then target over
the deterministic shortlist (butler-eval.py's, golden-tested against the Rust one). A
target row is dropped when the shortlist misses the answer; stats.json counts those.

Speech: --asr-share of renderings (default 0.2) are meant to be heard through speech-to-text.
Each run lists them in DIR/asr-todo.jsonl; butler-asr.py speaks and hears them into a file
that --asr reads on the next run, replacing the text with what was heard. Renderings are
seeded, so both runs render the same text.

The split is by template, so dev.jsonl holds phrasings train never saw. The hand-written
eval (utterances.jsonl) is read only to refuse templates that come too close to it.
"""
import argparse
import glob
import hashlib
import importlib.util
import json
import os
import random
import re
import sys
from collections import Counter

HERE = os.path.dirname(os.path.abspath(__file__))
FIXTURES = os.path.join(HERE, "..", "tests", "butler-eval")

spec = importlib.util.spec_from_file_location("butler_eval", os.path.join(HERE, "butler-eval.py"))
EVAL = importlib.util.module_from_spec(spec)
spec.loader.exec_module(EVAL)

KINDS = {"project": "project", "milestone": "milestone", "issue": "issue", "issue_title": "issue",
         "pane": "pane", "checkout": "checkout", "service": "service", "host": "host"}
ENTITY = {s + n for s in KINDS for n in ("", "2")}
VALUES = {"agent", "task", "message", "note", "title", "idea", "duration", "when", "status",
          "priority", "date", "label", "option", "key"}
SLOT = re.compile(r"\{([a-z_0-9]+)\}")

INLINE = {
    "duration": ["a day", "a whole day", "two days", "24 hours", "a few hours", "an hour", "since yesterday",
                 "three hours", "a week", "over a day", "half a day", "since this morning"],
    "when": ["today", "this week", "since yesterday", "in the last few hours", "this morning", "since monday",
             "overnight", "lately", "in the last day", "since friday", "this afternoon", "last night"],
    "status": ["review", "in review", "backlog", "the backlog", "in progress", "blocked", "done"],
    "priority": ["low", "medium", "high", "urgent", "top priority", "high priority", "low priority"],
    "date": ["friday", "tomorrow", "next monday", "the twentieth", "end of the month", "next week",
             "october thirtieth", "the first of november", "thursday"],
    "label": ["bug", "feature", "chore", "refactor", "docs", "ux"],
    "option": ["yes", "no", "one", "two", "three", "option two", "the first one", "the second option",
               "always allow", "number one"],
    "key": ["enter", "escape", "control c", "the up arrow", "tab", "y", "return", "ctrl c"],
    "agent": ["claude", "codex", "a claude", "a codex", "claude code", "a codex agent", "claude agent"],
}
STOP = {"a", "an", "the", "for", "to", "of", "on", "in", "and", "or", "with", "from", "by", "at", "is", "when"}
ONES = "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen " \
       "sixteen seventeen eighteen nineteen".split()
TENS = "_ _ twenty thirty forty fifty sixty seventy eighty ninety".split()


def words(n):
    """Spoken English for 0..999: 118 -> 'one hundred eighteen'."""
    if n < 20:
        return ONES[n]
    if n < 100:
        return TENS[n // 10] + ("" if n % 10 == 0 else " " + ONES[n % 10])
    rest = n % 100
    return ONES[n // 100] + " hundred" + ("" if rest == 0 else " " + words(rest))


def spoken_number(n, rng):
    """How 118 is said: 'one eighteen', 'one hundred eighteen' or 'one hundred and eighteen'."""
    forms = [words(n)]
    if n >= 100 and n % 100:
        forms.append(f"{ONES[n // 100]} hundred and {words(n % 100)}")
        if n % 100 >= 10:
            forms.append(f"{ONES[n // 100]} {words(n % 100)}")
    return rng.choice(forms)


def slug(name):
    return re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")


# --- worlds -------------------------------------------------------------------------------------

def pick(rng, pool, lo, hi):
    return rng.sample(pool, min(len(pool), rng.randint(lo, hi)))


def sample_world(pools, rng):
    """A random board, agents and homelab, as the router's targets plus what each sounds like."""
    projects = pick(rng, pools["projects"], 5, 14)
    targets, spoken = {}, {k: [] for k in KINDS if k != "issue_title"}
    issues = []
    for p in projects:
        key, name = p["key"], p["name"]
        t = {"kind": "project", "label": f"{p['display']} (project {key})"}
        targets[f"project:{key}"] = t
        spoken["project"].append((f"project:{key}", [name, p["display"], key.lower()]))
        for m in pick(rng, pools["milestones"], 0, 3):
            tid = f"milestone:{key}/{m}"
            targets[tid] = {"kind": "milestone", "label": f"{m} milestone of {p['display']}"}
            spoken["milestone"].append((tid, [m.lower()]))
        for n in rng.sample(range(1, 220), rng.randint(1, 5)):
            title = rng.choice(pools["issue_titles"])
            status = rng.choice(["backlog", "in-progress", "in-review", "blocked", "done"])
            tid = f"issue:{key}-{n}"
            targets[tid] = {"kind": "issue", "label": f"{key}-{n} ({status}): {title}"}
            issues.append((tid, key, n, title))
        dirs = [slug(name)] + [f"{slug(name)}-{slug(m)}" for m in pick(rng, pools["milestones"], 0, 2)]
        for d in dirs:
            targets[f"checkout:{d}"] = {"kind": "checkout", "label": f"checkout ~/dev/{d}"}
            spoken["checkout"].append((f"checkout:{d}", [d.replace("-", " "), d]))
    for tid, key, n, title in issues:
        spoken["issue"].append((tid, [f"{key}-{n}", str(n), f"{key.lower()} {n}", "number"]))
    hosts = pick(rng, pools["hosts"], 2, 5)
    for h in hosts:
        targets[f"host:{h}"] = {"kind": "host", "label": f"host {h}"}
        spoken["host"].append((f"host:{h}", [h.replace("-", " "), h]))
    for s in pick(rng, pools["services"], 6, 18):
        targets[f"service:{s}"] = {"kind": "service", "label": f"{s} service"}
        spoken["service"].append((f"service:{s}", [s.replace("-", " "), s]))
    for _ in range(rng.randint(4, 14)):
        p = rng.choice(projects)
        session = slug(p["name"])
        window = str(rng.randint(1, 6))
        number = rng.randint(1, 120)
        what = rng.choice(["claude agent", "claude agent", "codex agent", "shell"])
        host = rng.choice(hosts[1:]) if len(hosts) > 1 and rng.random() < 0.2 else None
        tid = f"pane:{session}:{window}.{number}" + (f"@{host}" if host else "")
        if tid in targets:
            continue
        targets[tid] = {"kind": "pane", "label": f"{what} in {session} session, window {window}"
                                                 + (f", on {host}" if host else "")}
        if what != "shell":
            spoken["pane"].append((tid, (p["name"], what.split()[0], window, host)))
    targets["none"] = {"kind": "none", "label": "no specific target named"}
    titles = {tid: title for tid, _, _, title in issues}
    return {"targets": targets}, spoken, titles


def render_entity(slot, entity, rng, titles):
    tid, forms = entity
    kind = KINDS[slot.rstrip("2")]
    if slot.rstrip("2") == "issue_title":
        ws = re.findall(r"[A-Za-z0-9']+", titles[tid].lower())
        starts = [i for i, w in enumerate(ws) if w not in STOP] or [0]
        start = rng.choice(starts)
        frag = ws[start:start + rng.randint(2, 4)]
        while len(frag) > 1 and frag[-1] in STOP:
            frag.pop()
        return " ".join(frag)
    if kind == "issue":
        n = int(tid.rsplit("-", 1)[1])
        form = rng.choice(forms)
        return spoken_number(n, rng) if form == "number" else form
    if kind == "pane":
        project, agent, window, host = forms
        where = rng.choice([project, project, f"the {project} session", f"window {window} of {project}"])
        where += f" on {host}" if host and rng.random() < 0.6 else ""
        return rng.choice([f"the {agent} in {where}", f"the {agent} agent in {where}", f"the {project} {agent}",
                           f"the agent in {where}", f"{project}'s {agent}"])
    return rng.choice(forms)


# --- templates ----------------------------------------------------------------------------------

def canonical(slot):
    """{issue_title} names the same ticket as {issue}."""
    return slot.replace("_title", "")


def lint(templates, intents, agents, held_out=()):
    """-> list of error strings. `held_out` are eval texts no template may near-copy."""
    errs = []
    held_out = [h.lower() for h in held_out]
    for where, t in templates:
        def bad(msg):
            errs.append(f"{where}: {msg}")
        for k in ("goal", "intent", "target", "text"):
            if k not in t:
                bad(f"missing {k}")
        if set(t) - {"goal", "intent", "target", "agent", "text", "context"}:
            bad(f"unknown fields {sorted(set(t) - {'goal', 'intent', 'target', 'agent', 'text', 'context'})}")
        intent = intents.get(t.get("intent"))
        if intent is None:
            bad(f"unknown intent {t.get('intent')!r}")
            continue
        ctx = t.get("context", [])
        if not isinstance(ctx, list) or any(not re.match(r"^(user|butler): \S", l) for l in ctx):
            bad("context lines must start 'user: ' or 'butler: '")
        slots = set(SLOT.findall(t.get("text", "") + " " + " ".join(ctx)))
        for s in slots - ENTITY - VALUES:
            bad(f"unknown slot {{{s}}}")
        kinds = intent["target_kinds"]
        target = t.get("target")
        if target == "none":
            if kinds and "none" not in kinds:
                bad(f"{t['intent']} needs a target, not none")
        elif target not in ENTITY:
            bad(f"target {target!r} is not an entity slot")
        else:
            if canonical(target) not in {canonical(s) for s in slots}:
                bad(f"target slot {{{target}}} appears in neither text nor context")
            if KINDS[target.rstrip("2")] not in kinds:
                bad(f"{t['intent']} cannot target a {KINDS[target.rstrip('2')]}")
        agent = t.get("agent", "none")
        if agent not in ("none", "{agent}", *agents):
            bad(f"bad agent {agent!r}")
        if agent == "{agent}" and "agent" not in slots:
            bad("agent is {agent} but no {agent} slot")
        if agent != "none" and t["intent"] != "spawn_agent":
            bad("only spawn_agent names an agent")
        bare = SLOT.sub("", t.get("text", "")).lower()
        for h in held_out:
            if EVAL.difflib.SequenceMatcher(None, bare, h).ratio() > 0.8:
                bad(f"too close to the held-out eval row {h!r}")
    return errs


def load_templates(paths):
    out = []
    for path in paths:
        with open(path) as f:
            for i, line in enumerate(f, 1):
                if line.strip():
                    try:
                        out.append((f"{os.path.basename(path)}:{i}", json.loads(line)))
                    except ValueError as e:
                        out.append((f"{os.path.basename(path)}:{i}", {"_bad": str(e)}))
    return out


def fill(t, world, spoken, titles, pools, rng):
    """-> (text, context, target id or None, agent) or None when the world lacks an entity."""
    chosen, values = {}, {}
    used = {}
    for s in sorted(set(SLOT.findall(t["text"] + " " + " ".join(t.get("context", []))))):
        if s in ENTITY:
            key = canonical(s)
            base = key.rstrip("2")
            if key not in used:
                pool = [e for e in spoken[KINDS[base]] if e[0] not in {u[0] for u in used.values()}]
                if not pool:
                    return None
                used[key] = rng.choice(pool)
            chosen[s] = render_entity(s, used[key], rng, titles)
        elif s in INLINE:
            values[s] = rng.choice(INLINE[s])
        else:
            values[s] = rng.choice(pools[s + "s"] if s + "s" in pools else pools[s])
    fillers = {**chosen, **values}
    sub = lambda text: SLOT.sub(lambda m: fillers[m.group(1)], text)
    text, context = sub(t["text"]), [sub(l) for l in t.get("context", [])]
    if rng.random() < 0.3:
        text = text.lower().rstrip(".?!")
    target = None
    if t["target"] != "none":
        target = used[canonical(t["target"])][0]
    agent = t.get("agent", "none")
    if agent == "{agent}":
        agent = "codex" if "codex" in values["agent"] else "claude"
    return text, context, target, agent


def rows_for(t, rendered, cands, intents):
    text, context, target, agent = rendered
    state = EVAL.kev_state(text, context)
    qs = EVAL.kev_questions({"intents": intents, "agents": cands["agents"], "targets": {"none": {"label": ""}}})
    first = {"state": state, "questions": {
        "intent": {**qs["intent"], "label": t["intent"]},
        "agent": {**qs["agent"], "label": agent},
    }}
    out, miss = [first], False
    kinds = intents[t["intent"]]["target_kinds"]
    if kinds:
        # The router never offers "none" as a target; the question adds it when optional.
        offered = [i for i, _ in EVAL.shortlist(text, context, cands, kinds, 5) if i != "none"]
        optional = "none" in kinds
        want = target or "none"
        if not offered:
            miss = target is not None
        elif want in offered or (want == "none" and optional):
            q = EVAL.target_question(cands, offered, optional)
            out.append({"state": state, "questions": {"target": {**q, "label": want}}})
        else:
            miss = True
    return out, miss


def generate(templates, pools, cands, per, seed, heard=None, asr_share=0.2):
    intents = cands["intents"]
    heard = heard or {}
    train, dev, todo, stats = [], [], [], Counter()
    for where, t in templates:
        group = "dev" if int(hashlib.sha1(t["text"].encode()).hexdigest(), 16) % 10 == 0 else "train"
        for k in range(per):
            rng = random.Random(f"{seed}:{where}:{k}")
            world, spoken, titles = sample_world(pools, rng)
            rendered = fill(t, world, spoken, titles, pools, rng)
            if rendered is None:
                stats["no entity in world"] += 1
                continue
            if rng.random() < asr_share:
                text = rendered[0]
                if text in heard:
                    rendered = (heard[text], *rendered[1:])
                    stats["heard through speech"] += 1
                else:
                    todo.append(text)
                    stats["waiting for speech"] += 1
            rows, miss = rows_for(t, rendered, world | {"agents": cands["agents"]}, intents)
            stats["shortlist missed the answer"] += miss
            stats[f"intent:{t['intent']}"] += 1
            (dev if group == "dev" else train).extend(rows)
    stats["train rows"], stats["dev rows"] = len(train), len(dev)
    return train, dev, todo, stats


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--lint", nargs="*")
    ap.add_argument("--out")
    ap.add_argument("--per", type=int, default=2)
    ap.add_argument("--seed", default="1")
    ap.add_argument("--world", default=os.path.join(FIXTURES, "world.json"))
    ap.add_argument("--templates", default=os.path.join(FIXTURES, "templates"))
    ap.add_argument("--asr", default=os.path.join(FIXTURES, "heard.jsonl"),
                    help="butler-asr.py output: what speech-to-text heard (missing file: nothing heard)")
    ap.add_argument("--asr-share", type=float, default=0.2)
    a = ap.parse_args(argv)
    with open(os.path.join(FIXTURES, "candidates.json")) as f:
        cands = json.load(f)
    paths = a.lint or sorted(glob.glob(os.path.join(a.templates, "*.jsonl")))
    if not paths:
        ap.error("no template files")
    templates = load_templates(paths)
    errs = [f"{w}: bad json {t['_bad']}" for w, t in templates if "_bad" in t]
    templates = [(w, t) for w, t in templates if "_bad" not in t]
    with open(os.path.join(FIXTURES, "utterances.jsonl")) as f:
        held_out = [json.loads(l)["text"] for l in f if l.strip()]
    errs += lint(templates, cands["intents"], cands["agents"], held_out)
    if errs:
        print("\n".join(errs[:200]), file=sys.stderr)
        print(f"{len(errs)} errors in {len(templates)} templates", file=sys.stderr)
        return 1
    if a.lint is not None:
        per_goal = Counter(t["goal"] for _, t in templates)
        print(f"ok: {len(templates)} templates, {len(per_goal)} goals, "
              f"fewest {min(per_goal.values()) if per_goal else 0} per goal")
        return 0
    if not a.out:
        ap.error("--lint or --out")
    with open(a.world) as f:
        pools = json.load(f)
    heard = {}
    if a.asr and os.path.exists(a.asr):
        with open(a.asr) as f:
            heard = {r["text"]: r["heard"] for r in map(json.loads, filter(str.strip, f))}
    train, dev, todo, stats = generate(templates, pools, cands, a.per, a.seed, heard, a.asr_share)
    os.makedirs(a.out, exist_ok=True)
    for name, rows in (("train", train), ("dev", dev)):
        with open(os.path.join(a.out, name + ".jsonl"), "w") as f:
            f.writelines(json.dumps(r, ensure_ascii=False) + "\n" for r in rows)
    with open(os.path.join(a.out, "asr-todo.jsonl"), "w") as f:
        f.writelines(json.dumps({"text": t}, ensure_ascii=False) + "\n" for t in todo)
    with open(os.path.join(a.out, "stats.json"), "w") as f:
        json.dump(dict(sorted(stats.items())), f, indent=1)
    print(json.dumps(dict(sorted(stats.items())), indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
