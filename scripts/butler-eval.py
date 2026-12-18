#!/usr/bin/env python3
"""Score a Butler router (utterance -> intent + target) against tests/butler-eval.

  butler-eval.py --router kev|kev-shortlist|embed|exec|shortlist [--calls 1|2] [--k 5]
                 [--url U] [--model M] [--cmd C] [--warmup 3] [--exec-timeout 30]
                 [--json OUT] [--min-intent F] [--min-target F] [--min-action F]
                 [--set utterances|conversations] [--max-p50-ms 300]
  (--min-intent and --min-target default to 0.84 on utterances only; conversations has no default bar)
  butler-eval.py --check          (offline: fixture validation + scorer self-test + golden freshness)
  butler-eval.py --golden OUT     (write the shortlist golden the Rust port is tested against)

Exit: 0 all given bars pass, 1 a bar failed, 2 usage / fixture / router error.

exec protocol (the hook a Rust client plugs into): --cmd is started once with
shell=True and env BUTLER_EVAL_CANDIDATES=<abs path to candidates.json>. Per
utterance the harness writes one JSON line {"text": str, "context": [str, ...]}
to its stdin (plus "asked": [id, id] on a row answering Butler's "A, or B?", which Butler resolves
itself with route::choose; and "material": str, the last tool output Butler read, on a row that has one) and reads one JSON line from its stdout:
  {"intent": str, "target": id|null, "agent": str|null, "intent_p": float, "target_p": float,
   "shortlist": [id, ...]}                      (shortlist optional)
A reply not arriving within --exec-timeout seconds (whole line, not first byte) is a router error
(exit 2). When replies carry "shortlist" it is scored as the router's own recall and compared with
this script's shortlist for the predicted intent's kinds ("shortlist parity"); a router that skips
its second call reports [].

Conversations rows (--set conversations) add fields to an utterance row: "conv" (the conversation
it came from), "material" (the tool output Butler had just read), "accept_intents" (other intents
that also count as right) and "keep" (true on a row the router already gets right: missing it is a
FAIL on any bar, with no flag). accept_intents and keep are refused on utterances. A loop adapter
replies with its first action as {intent, target} using candidate ids (answering from material with
no tool call is last_answer); reads made during the turn are the adapter's to stub, never the live board.

Scoring: intents with "target_kinds": [] in candidates.json have their predicted
target forced to None (Butler's act layer ignores it). Target accuracy is over ALL
rows: expected null is right iff predicted None (or in accept); expected non-null is
right iff predicted is the target or in accept. Latency is the HTTP round trip (or
the exec write+readline) only.

--router shortlist is an ORACLE-INTENT DIAGNOSTIC of the deterministic shortlist (true intent,
top-1 as target); never a candidate. kev-shortlist: shortlist, then Kev picks among the top --k
(--calls 2: intent first, shortlist filtered by its target_kinds; --calls 1: unfiltered shortlist,
one request).
kev is the full-candidate baseline: one request, intent + target over every target + agent.
embed ranks intent examples and target labels by embedding similarity; exec runs any command.

Default URLs: env BUTLER_EVAL_KEV_URL / BUTLER_EVAL_EMBED_URL.
"""
import argparse
import contextlib
import difflib
import io
import json
import math
import os
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

# The llama-swap the eval routers ask by default (the daemon's own setting and default).
SWAP = os.environ.get("AYEAYE_LLAMA_SWAP", "http://127.0.0.1:8080").rstrip("/")
KINDS = {"none", "project", "milestone", "issue", "pane", "checkout", "service", "host"}
EXAMPLES = False  # --intent-examples: ask with each intent's examples, as the zero-shot router did
KEYS = ("intent", "target", "agent", "intent_p", "target_p", "shortlist")
EMBED_TASK = "Given a spoken request to a voice assistant, retrieve the matching intent or target"


class RouterError(Exception):
    pass


def die(msg):
    print(msg, file=sys.stderr)
    sys.exit(2)


def load(fixtures, name="utterances"):
    try:
        with open(os.path.join(fixtures, "candidates.json")) as f:
            cands = json.load(f)
        with open(os.path.join(fixtures, name + ".jsonl")) as f:
            rows = [json.loads(l) for l in f if l.strip()]
    except (OSError, ValueError) as e:
        die(f"fixture error: {e}")
    return cands, rows


def post(url, body, timeout=120):
    """-> (parsed json, round-trip ms)"""
    req = urllib.request.Request(url, json.dumps(body).encode(), {"Content-Type": "application/json"})
    try:
        t = time.perf_counter()
        with urllib.request.urlopen(req, timeout=timeout) as r:
            raw = r.read()
        ms = (time.perf_counter() - t) * 1000
        return json.loads(raw), ms
    except (urllib.error.URLError, OSError, ValueError) as e:
        raise RouterError(f"{url}: {getattr(e, 'reason', e)}")


# ---------------------------------------------------------------- shortlist (pure; port to Rust)

SHORTLIST_RULES = """Deterministic shortlist: utterance + prior turns -> top-k candidate target ids.
Inputs are only what the enumerator supplies: id, kind, label. No aliases, no state.

normalise(text) -> tokens
 1. Lowercase; tokens are maximal runs of [a-z] or [0-9] (so "proj-127" -> proj 127,
    "v0.2" -> v 0 2, "where's" -> where s).
 2. Spoken numbers: a run of number words becomes ONE digit-string token. Words (the NUM_WORDS table): zero=0, oh=0 only inside an already-open run,
    one..nineteen, twenty..ninety, hundred. Within a run, build groups: tens+unit combine
    ("twenty seven" = 27); "<n> hundred" = n*100 and a following tens/unit/teen adds to it
    ("one hundred twenty seven" = 127); "a" before hundred = 1; "and" right after a hundred is
    absorbed ("a hundred and eighteen" = 118). Any other number word starts a new group, and
    groups are concatenated as digits ("one twenty seven" = 127, "one two seven" = 127,
    "two oh five" = 205, "one nineteen" = 119; "oh, one twenty is done" = 120, not 0120).
    Candidate names go through the same rules.
phonetic(word) -> key
 3. Drop non-alphanumerics; rewrite "tch" as "ch"; keep the first char; map later chars b,p->p d,t->t c,g,k,q->k f,v->f
    s,z,x->s m,n->n; drop a,e,i,o,u,y,h,w after the first char; collapse repeated chars.
candidate_names(id, target) -> names (each is matched spaced and de-spaced: "dead wood" ~ "deadwood")
 4. project: key + label before " (project". milestone: text after "/" in the id. issue: key and
    title (label after "): "). pane: session (id before ":"), cwd basename (label after "~/").
    checkout/service/host: text after ":" in the id.
score(utt, ctx, id, target) -> [0,1]  (utt, ctx = token lists)
 5. n-grams of 1-4 tokens; n-grams made only of STOP words (the STOP table) and 1-token n-grams under 3 chars are ignored.
    A name's similarity = max over n-grams of the Ratcliff/Obershelp ratio, i.e.
    difflib.SequenceMatcher(None, a, b).ratio() (spaced vs spaced, de-spaced vs
    de-spaced), or 0.9 if the phonetic keys of the de-spaced forms are equal (name length >= 3),
    times 0.9 + 0.1 * min(len(de-spaced name), 12) / 12 so that "deadwood spike" beats "deadwood".
 6. Milestone/issue titles with 2+ content words (alpha, >= 3 chars, not stopwords) also score
    0.9 * matched / min(count, 3), a content word matching an utterance token at ratio >= 0.75;
    for issues, if anything matched, add 0.1 * similarity of the key's project prefix.
 7. Issue number: a number token equal to the key's number scores 0.85 + 0.15 * similarity of the
    key's project prefix, so "proj one nineteen" ranks PROJ-119 first.
 8. Pane: 0.8 * best name similarity + 0.1 if the label's first word (agent / shell) is an
    utterance token + 0.1 if a token equals the window index and the session similarity > 0.8.
 9. Everything is capped at 1. The context tokens (prior turns) score the same way x0.8; the
    final score is the max of the two.
shortlist(text, context, cands, kinds, k) -> top k (id, score) of the allowed kinds (all when
None), "none" excluded, sorted by (-score, id)."""

NUM_WORDS = {w: i for i, w in enumerate(
    "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen "
    "sixteen seventeen eighteen nineteen".split())}
NUM_WORDS.update({"oh": 0, **{w: 20 + 10 * i for i, w in enumerate(
    "twenty thirty forty fifty sixty seventy eighty ninety".split())}})
STOP = set("a an and the of to in on at for is it its my me i we you that this these those what whats how "
           "hows where wheres who when which do does did can could would should will please just now "
           "with about up out back from by be are was any some there then than so as or but not no s".split())
PH = {c: m for cs, m in (("bp", "p"), ("dt", "t"), ("cgkq", "k"), ("fv", "f"), ("szx", "s"), ("mn", "n")) for c in cs}


def normalise(text):
    toks = re.findall(r"[a-z]+|[0-9]+", text.lower())
    out, i = [], 0
    while i < len(toks):
        if (toks[i] not in NUM_WORDS or toks[i] == "oh") and toks[i:i + 2] != ["a", "hundred"]:
            out.append(toks[i])
            i += 1
            continue
        groups = []
        while i < len(toks):
            t, nxt = toks[i], toks[i + 1] if i + 1 < len(toks) else ""
            if t == "a" and nxt == "hundred":
                groups.append(1)
            elif t == "hundred" and groups:
                groups[-1] *= 100
            elif t == "and" and groups and groups[-1] >= 100 and groups[-1] % 100 == 0 and nxt in NUM_WORDS:
                pass
            elif t in NUM_WORDS:
                v = NUM_WORDS[t]
                rest = groups[-1] % 100 if groups else -1
                hund = bool(groups) and groups[-1] >= 100
                tens = 20 <= rest and rest % 10 == 0
                if groups and ((v < 10 and v and (tens or hund and rest == 0)) or (10 <= v < 100 and hund and rest == 0)):
                    groups[-1] += v
                else:
                    groups.append(v)
            else:
                break
            i += 1
        out.append("".join(map(str, groups)))
    return out


def phonetic(word):
    w = re.sub(r"[^a-z0-9]", "", word.lower()).replace("tch", "ch")
    key = w[:1]
    for c in w[1:]:
        c = PH.get(c, "" if c in "aeiouyhw" else c)
        if c and c != key[-1]:
            key += c
    return key


def candidate_names(target_id, target):
    kind, label = target["kind"], target["label"]
    tail = target_id.split(":", 1)[1]
    if kind == "project":
        return [tail, label.split(" (project")[0]]
    if kind == "milestone":
        return [tail.split("/", 1)[-1]]
    if kind == "issue":
        return [tail, label.split("): ", 1)[-1]]
    if kind == "pane":
        return [tail.split(":")[0], label.rsplit("~/", 1)[1].split("/")[-1] if "~/" in label else ""]
    return [tail]


def _sim(a, b):
    return difflib.SequenceMatcher(None, a, b).ratio()


def _grams(toks):
    """(spaced, de-spaced) of every 1-4 token n-gram that survives rule 5."""
    return [(" ".join(g), "".join(g)) for n in range(1, 5) for i in range(len(toks) - n + 1)
            for g in [toks[i:i + n]] if not all(t in STOP for t in g) and (n > 1 or len(g[0]) >= 3)]


def _name_sim(grams, name):
    nt = normalise(name)
    sp, ds = " ".join(nt), "".join(nt)
    if not ds:
        return 0.0
    ph = phonetic(ds)
    best = max([0.0] + [max(_sim(gs, sp), _sim(gd, ds), 0.9 if len(ds) >= 3 and phonetic(gd) == ph else 0)
                        for gs, gd in grams])
    return best * (0.9 + 0.1 * min(len(ds), 12) / 12)  # longer names are more specific


def _score_one(toks, target_id, target):
    kind, label = target["kind"], target["label"]
    tail = target_id.split(":", 1)[1]
    grams = _grams(toks)
    names = candidate_names(target_id, target)
    sims = [_name_sim(grams, n) for n in names]
    best = max(sims)
    if kind == "pane":
        cmd, window = normalise(label)[0], tail.split(":")[1].split(".")[0]
        return 0.8 * best + (0.1 if cmd in toks else 0) + (0.1 if sims[0] > 0.8 and window in toks else 0)
    if kind in ("milestone", "issue"):
        words = [t for t in normalise(names[-1]) if len(t) >= 3 and t.isalpha() and t not in STOP]
        if len(words) >= 2:
            hit = sum(any(_sim(w, t) >= 0.75 for t in toks) for w in words)
            prefix = _name_sim(grams, tail.rsplit("-", 1)[0]) if kind == "issue" else 0
            best = max(best, 0.9 * hit / min(len(words), 3) + (0.1 * prefix if hit else 0))
    if kind == "issue":
        key, num = tail.rsplit("-", 1)
        if num in toks:
            best = max(best, 0.85 + 0.15 * _name_sim(grams, key))
    return min(best, 1.0)


def score(utt, ctx, target_id, target):
    return max(_score_one(utt, target_id, target), 0.8 * _score_one(ctx, target_id, target) if ctx else 0)


def shortlist(text, context, cands, kinds=None, k=5):
    utt, ctx = normalise(text), normalise(" . ".join(context))
    scored = [(tid, round(score(utt, ctx, tid, t), 6)) for tid, t in cands["targets"].items()
              if t["kind"] != "none" and (kinds is None or t["kind"] in kinds)]
    return sorted(scored, key=lambda x: (-x[1], x[0]))[:k]


# ---------------------------------------------------------------- routers

def kev_questions(cands, examples=False):
    """As router.rs asks them. examples=True is the zero-shot shape, kept to score the released Kev as it was served."""
    return {
        "intent": {"type": "choice", "instructions": "What does the user want Butler to do?",
                   "criteria": {k: v["description"] + (" For example: " + "; ".join(v["examples"]) if examples else "")
                                for k, v in cands["intents"].items()}},
        "target": target_question(cands, list(cands["targets"])),
        "agent": {"type": "choice", "instructions": "If the user wants to start a coding agent, which one?",
                  "criteria": {**cands["agents"], "none": "No agent is being started"}},
    }


def target_question(cands, ids, optional=True):
    """Choice over ids, plus none only when the verb can run without a target ("none" in its target_kinds).
    A verb that needs a target never gets none: Kev otherwise prefers it over a named entity."""
    ids = [t for t in ids if t != "none"] + (["none"] if optional else [])
    return {"type": "choice",
            "instructions": "Which one thing is the user talking about?"
                            + (" Pick none if nothing specific is named or implied." if optional else ""),
            "criteria": {t: cands["targets"][t]["label"] for t in ids}}


def kev_state(text, context):
    if not context:
        return text
    return "Earlier in this conversation:\n" + "\n".join(context) + "\nNow the user says: " + text


def kev_router(cands, url, model):
    endpoint = url.rstrip("/") + "/v1/systemone"
    questions = kev_questions(cands, EXAMPLES)

    def route(text, context, asked=None, material=None):
        state = kev_state(text, context)
        got, ms = kev_ask(endpoint, model, state, questions)
        (intent, ip), (target, tp), (agent, _) = got["intent"], got["target"], got["agent"]
        return {"intent": intent, "target": None if target == "none" else target,
                "agent": None if agent == "none" else agent, "intent_p": ip, "target_p": tp, "ms": ms}
    return route


def kev_ask(endpoint, model, state, questions):
    """-> ({name: (choice, probability)}, round-trip ms)"""
    data, ms = post(endpoint, {"state": state, "model": model, "questions": questions})
    try:
        a = data["answers"]
        return {n: (a[n]["choice"], a[n]["probabilities"][a[n]["choice"]]) for n in questions}, ms
    except (KeyError, TypeError) as e:
        raise RouterError(f"{endpoint}: unexpected response shape ({e!r})")


def kev_shortlist_router(cands, url, model, calls=2, k=5):
    endpoint = url.rstrip("/") + "/v1/systemone"
    qs = kev_questions(cands, EXAMPLES)
    ask = lambda state, questions: kev_ask(endpoint, model, state, questions)

    def route(text, context, asked=None, material=None):
        state = kev_state(text, context)
        if calls == 1:
            sl = [t for t, _ in shortlist(text, context, cands, None, k)]
            got, ms = ask(state, {**qs, "target": target_question(cands, sl)})
        else:
            got, ms = ask(state, {n: qs[n] for n in ("intent", "agent")})
            kinds = cands["intents"].get(got["intent"][0], {}).get("target_kinds", [])
            sl = [t for t, _ in shortlist(text, context, cands, kinds, k)] if kinds else []
            if sl:  # same state text: kev's prefix cache serves this call
                more, ms2 = ask(state, {"target": target_question(cands, sl, "none" in kinds)})
                got, ms = {**got, **more}, ms + ms2
            else:
                got["target"] = ("none", 0.0)
        target, tp = got["target"]
        agent = got["agent"][0]
        return {"intent": got["intent"][0], "target": None if target == "none" else target,
                "agent": None if agent == "none" else agent, "intent_p": got["intent"][1], "target_p": tp,
                "ms": ms, "shortlist": sl}
    return route


def oracle_shortlist_router(cands, rows, k=5):
    """Diagnostic only: true intent, top-1 of the shortlist as target, its score as confidence."""
    by = {r["text"]: r for r in rows}

    def route(text, context, asked=None, material=None):
        r = by[text]
        kinds = cands["intents"][r["intent"]]["target_kinds"]
        sl = shortlist(text, context, cands, kinds, k) if kinds else []
        return {"intent": r["intent"], "target": sl[0][0] if sl else None, "agent": r.get("agent"),
                "intent_p": 1.0, "target_p": sl[0][1] if sl else 1.0, "shortlist": [t for t, _ in sl]}
    return route


def embed_router(cands, url, model):
    endpoint = url.rstrip("/") + "/v1/embeddings"

    def embed(texts):
        """-> (unit vectors, summed POST round-trip ms)"""
        out, total = [], 0.0
        for i in range(0, len(texts), 64):
            try:
                resp, ms = post(endpoint, {"model": model, "input": texts[i:i + 64]})
                out += [d["embedding"] for d in sorted(resp["data"], key=lambda d: d["index"])]
                total += ms
            except (KeyError, TypeError) as e:
                raise RouterError(f"{endpoint}: unexpected response shape ({e!r})")
        return [[x / (math.sqrt(sum(y * y for y in v)) or 1) for x in v] for v in out], total

    # documents: not timed, embedded once
    idocs = [(n, t) for n, v in cands["intents"].items() for t in [v["description"], *v["examples"]]]
    tids = list(cands["targets"])
    aids = list(cands["agents"])
    vecs = embed([t for _, t in idocs] + [cands["targets"][t]["label"] for t in tids]
                 + [cands["agents"][a] for a in aids])[0]
    ivec, rest = vecs[:len(idocs)], vecs[len(idocs):]
    tvec, avec = rest[:len(tids)], rest[len(tids):]
    dot = lambda a, b: sum(x * y for x, y in zip(a, b))

    def top(scores):  # (argmax index, softmax prob of it) at temperature 0.05
        m = max(scores)
        e = [math.exp((s - m) / 0.05) for s in scores]
        i = scores.index(m)
        return i, e[i] / sum(e)

    intents = list(cands["intents"])

    def route(text, context, asked=None, material=None):
        qs, ms = embed([f"Instruct: {EMBED_TASK}\nQuery: " + "\n".join([*context, text])])
        q = qs[0]
        iscore = {n: max(dot(q, v) for (m, _), v in zip(idocs, ivec) if m == n) for n in intents}
        ii, ip = top([iscore[n] for n in intents])
        ti, tp = top([dot(q, v) for v in tvec])
        intent = intents[ii]
        agent = aids[top([dot(q, v) for v in avec])[0]] if intent == "spawn_agent" else None
        return {"intent": intent, "target": None if tids[ti] == "none" else tids[ti],
                "agent": agent, "intent_p": ip, "target_p": tp, "ms": ms}
    return route


def exec_router(cands_path, cmd, timeout=30):
    env = dict(os.environ, BUTLER_EVAL_CANDIDATES=os.path.abspath(cands_path))
    p = subprocess.Popen(cmd, shell=True, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                         start_new_session=True)

    fd = p.stdout.fileno()
    buf = b""

    def route(text, context, asked=None, material=None):
        nonlocal buf
        t = time.perf_counter()
        deadline = t + timeout
        try:
            p.stdin.write(json.dumps({"text": text, "context": context, **({"asked": asked} if asked else {}),
                                     **({"material": material} if material is not None else {})}) + "\n")
            p.stdin.flush()
            # raw fd reads: a half line must run into the deadline, not block a buffered readline
            while b"\n" not in buf:
                left = deadline - time.perf_counter()
                if left <= 0 or not select.select([fd], [], [], left)[0]:
                    os.killpg(p.pid, 9)
                    raise RouterError(f"exec: no complete reply within {timeout} s")
                chunk = os.read(fd, 65536)
                if not chunk:
                    raise RouterError("exec: process closed stdout")
                buf += chunk
        except OSError as e:
            raise RouterError(f"exec: {e}")
        line, _, buf = buf.partition(b"\n")
        ms = (time.perf_counter() - t) * 1000
        try:
            out = json.loads(line)
            return {**{k: out.get(k) for k in KEYS}, "ms": ms}
        except (ValueError, AttributeError):
            raise RouterError(f"exec: bad reply line {line[:100]!r}")

    def close():
        with contextlib.suppress(OSError):
            p.stdin.close()
        p.stdout.close()
        try:
            p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(p.pid, 9)
            p.wait()
    route.close = close
    return route


# ---------------------------------------------------------------- scoring

def auroc(conf, ok):
    """P(correct row has higher confidence than wrong row), ties 0.5; None if one class is empty."""
    pos = [c for c, o in zip(conf, ok) if o]
    neg = [c for c, o in zip(conf, ok) if not o]
    if not pos or not neg:
        return None
    return sum((p > n) + 0.5 * (p == n) for p in pos for n in neg) / (len(pos) * len(neg))


def ask_rate(conf, ok, goal=0.95):
    """Smallest fraction asked (lowest confidence first) so accuracy on the rest >= goal."""
    order = sorted(range(len(conf)), key=lambda i: conf[i])
    for k in range(len(order) + 1):
        rest = [ok[i] for i in order[k:]]
        if not rest or sum(rest) / len(rest) >= goal:
            return k / len(order) if order else None


def target_ok(row, target):
    """target: the effective predicted id or None."""
    want = row["target"]
    if want is None:
        return target is None or target in row.get("accept", [])
    return target in [want, *row.get("accept", [])]


def mean(xs):
    return sum(xs) / len(xs) if xs else None


def effective(cands, pred):
    """(target, target_p): a targetless predicted intent drops the target and borrows intent_p."""
    if not cands["intents"].get(pred["intent"], {}).get("target_kinds", [1]):
        return None, pred["intent_p"]
    return pred["target"], pred["target_p"]


def score_run(cands, rows, preds, ms, true_sl=None):
    per = []
    for r, p, t in zip(rows, preds, ms):
        tgt, tp = effective(cands, p)
        per.append({"id": r["id"], "text": r.get("text", ""), "uc": r["uc"], "ambiguous": r["ambiguous"], "ms": t,
                    "expected": {"intent": r["intent"], "target": r["target"], "accept": r.get("accept", []),
                                 "agent": r.get("agent")},
                    "predicted": {"intent": p["intent"], "target": tgt, "agent": p["agent"]},
                    "probs": {"intent_p": p["intent_p"] or 0, "target_p": tp or 0},
                    "intent_ok": p["intent"] in [r["intent"], *r.get("accept_intents", [])], "target_ok": target_ok(r, tgt),
                    "shortlist": p.get("shortlist")})
    nonnull = [x for x in per if x["expected"]["target"] is not None]
    nul = [x for x in per if x["expected"]["target"] is None]
    nonnull_rows = [r for r in rows if r["target"] is not None]
    agt = [(r, p) for r, p in zip(rows, preds) if r["intent"] == "spawn_agent" and "agent" in r]
    ucs = {}
    for uc in sorted({x["uc"] for x in per}, key=lambda s: int(s[2:])):
        g = [x for x in per if x["uc"] == uc]
        ucs[uc] = {"n": len(g), "intent_acc": mean([x["intent_ok"] for x in g]),
                   "target_acc": mean([x["target_ok"] for x in g])}
    ip = [x["probs"]["intent_p"] for x in per]
    tp = [x["probs"]["target_p"] for x in per]
    tok = [x["target_ok"] for x in per]
    iok = [x["intent_ok"] for x in per]
    aok = [x["intent_ok"] and x["target_ok"] for x in per]
    lat = sorted(ms)
    return {
        "n": len(per),
        "intent_acc": mean(iok),
        "target_acc": mean(tok),
        "action_acc": mean(aok),
        "action_n": sum(aok),
        "nonnull_target_acc": mean([x["target_ok"] for x in nonnull]),
        "null_target_acc": mean([x["target_ok"] for x in nul]),
        "agent_acc": mean([p["agent"] == r["agent"] for r, p in agt]),
        "per_uc": ucs,
        "confidence": {
            "intent": {"auroc": auroc(ip, iok), "ask_rate_95": ask_rate(ip, iok)},
            "target": {"auroc": auroc(tp, tok), "ask_rate_95": ask_rate(tp, tok)},
            "mean_target_p_ambiguous": mean([x["probs"]["target_p"] for x in nonnull if x["ambiguous"]]),
            "mean_target_p_unambiguous": mean([x["probs"]["target_p"] for x in nonnull if not x["ambiguous"]]),
        },
        "shortlist_recall": {
            "true_intent_kinds": recall(nonnull_rows, [true_sl[r["id"]] for r in nonnull_rows]) if true_sl else None,
            "router": recall(nonnull_rows, [x["shortlist"] for x in nonnull]) if all(
                x["shortlist"] is not None for x in nonnull) and nonnull else None},
        "ask_table": ask_table(per),
        "latency_ms": {"p50": pct(lat, 50), "p95": pct(lat, 95)},
        "rows": per,
    }


def recall(rows, lists):
    """Fraction of rows whose expected target or an accept id is in its list."""
    return mean([any(t in l for t in [r["target"], *r.get("accept", [])]) for r, l in zip(rows, lists)])


def true_shortlists(cands, rows, k=5):
    """row id -> shortlist ids using the TRUE intent's target kinds (non-null rows only)."""
    return {r["id"]: [t for t, _ in shortlist(r["text"], r.get("context", []), cands,
                                              cands["intents"][r["intent"]]["target_kinds"], k)]
            for r in rows if r["target"] is not None}


def ask_table(per):
    """Ask-if-below-t table over confidence min(intent_p, target_p)."""
    wrong = [x for x in per if not (x["intent_ok"] and x["target_ok"])]
    out = []
    for t in (0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9):
        conf = lambda x: min(x["probs"]["intent_p"], x["probs"]["target_p"])
        answered = [x for x in per if conf(x) >= t]
        out.append({"t": t, "ask_rate": 1 - len(answered) / len(per),
                    "accuracy_answered": mean([x["intent_ok"] and x["target_ok"] for x in answered]),
                    "errors_caught": mean([conf(x) < t for x in wrong])})
    return out


def pct(sorted_xs, q):
    if not sorted_xs:
        return None
    return sorted_xs[min(len(sorted_xs) - 1, math.ceil(q / 100 * len(sorted_xs)) - 1)]


def failures(m, min_intent=None, min_target=None, max_p50=None, min_action=None):
    out = []
    if min_intent is not None and not (m["intent_acc"] >= min_intent):
        out.append(f"intent accuracy {m['intent_acc']:.3f} < {min_intent}")
    if min_target is not None and not ((m["target_acc"] or 0) >= min_target):
        out.append(f"target accuracy {m['target_acc']} < {min_target}")
    if min_action is not None and not ((m["action_acc"] or 0) >= min_action):
        out.append(f"action accuracy {m['action_acc']} < {min_action}")
    if max_p50 is not None and not (m["latency_ms"]["p50"] < max_p50):
        out.append(f"p50 {m['latency_ms']['p50']:.0f} ms >= {max_p50} ms")
    return out


def shortlist_parity(cands, rows, preds):
    """-> (differing rows, rows compared): replies carrying a shortlist vs this script's for the predicted intent."""
    n = bad = 0
    for r, p in zip(rows, preds):
        if p.get("shortlist") is None:
            continue
        kinds = cands["intents"].get(p["intent"], {}).get("target_kinds", [])
        want = [t for t, _ in shortlist(r["text"], r.get("context", []), cands, kinds, 5)] if kinds else []
        n += 1
        bad += p["shortlist"] != want
    return bad, n


def run(rows, route, warmup):
    for _ in range(warmup):
        route(rows[0]["text"], rows[0].get("context", []))
    preds, ms = [], []
    for r in rows:
        p = route(r["text"], r.get("context", []), r.get("asked"), r.get("material"))
        ms.append(p.pop("ms", 0.0))  # routers time their own round trip
        preds.append(p)
    return preds, ms


def fmt(x, pc=True):
    return "  - " if x is None else (f"{x * 100:5.1f}" if pc else f"{x:.3f}")


def report(m, misses=False):
    print(f"rows {m['n']}  intent {fmt(m['intent_acc'])}%  target {fmt(m['target_acc'])}%  "
          f"(non-null {fmt(m['nonnull_target_acc'])}%, null {fmt(m['null_target_acc'])}%)  agent {fmt(m['agent_acc'])}%")
    print(f"right action {m['action_n']}/{m['n']}  {fmt(m['action_acc'])}%")
    print(f"latency p50 {m['latency_ms']['p50']:.0f} ms  p95 {m['latency_ms']['p95']:.0f} ms")
    c = m["confidence"]
    for k in ("intent", "target"):
        print(f"{k} confidence: AUROC {fmt(c[k]['auroc'], False)}  ask-rate to 95% {fmt(c[k]['ask_rate_95'])}%")
    print(f"mean target_p (non-null targets): ambiguous {fmt(c['mean_target_p_ambiguous'], False)}  "
          f"unambiguous {fmt(c['mean_target_p_unambiguous'], False)}")
    sr = m["shortlist_recall"]
    print(f"shortlist recall (non-null rows): true-intent kinds {fmt(sr['true_intent_kinds'])}%  "
          f"router's own {fmt(sr['router'])}%")
    print("ask if conf < t:  ask rate  acc answered  errors caught")
    for r in m["ask_table"]:
        print(f"  t={r['t']:.1f}  {fmt(r['ask_rate']):>12}  {fmt(r['accuracy_answered']):>12}  {fmt(r['errors_caught']):>12}")
    print("UC     n  intent target")
    for uc, g in m["per_uc"].items():
        print(f"{uc:<5}{g['n']:>3}  {fmt(g['intent_acc'])}  {fmt(g['target_acc'])}")
    for x in m["rows"] if misses else []:
        if not (x["intent_ok"] and x["target_ok"]):
            e, p = x["expected"], x["predicted"]
            print(f"MISS {x['id']}: {x['text']!r}  got {p['intent']}/{p['target']}  want {e['intent']}/{e['target']}")


# ---------------------------------------------------------------- check

def validate(cands, rows, conv=False):
    errs, seen = [], set()
    for n, v in cands["intents"].items():
        tk = v.get("target_kinds")
        if not isinstance(tk, list) or any(x not in KINDS for x in tk):
            errs.append(f"intent {n}: target_kinds must be a list of known kinds")
        if len(v.get("examples", [])) < 3:
            errs.append(f"intent {n}: needs >=3 examples")
    for t, v in cands["targets"].items():
        if v.get("kind") not in KINDS:
            errs.append(f"target {t}: unknown kind {v.get('kind')}")
    # the intent examples Kev is shown must not near-copy an eval utterance
    examples = [(f"{n} example", e.strip().lower()) for n, v in cands["intents"].items() for e in v["examples"]]
    ucs = {}
    for r in rows:
        i = r.get("id")
        if i in seen:
            errs.append(f"duplicate id {i}")
        seen.add(i)
        intent = cands["intents"].get(r.get("intent"))
        if intent is None:
            errs.append(f"{i}: unknown intent {r.get('intent')}")
        kinds = (intent or {}).get("target_kinds") or []
        ai = r.get("accept_intents", [])
        ai = ai if isinstance(ai, list) else []
        allowed = kinds + [k for a in ai if isinstance(a, str) for k in cands["intents"].get(a, {}).get("target_kinds", [])]
        if r.get("target") is None and kinds and "none" not in kinds:
            errs.append(f"{i}: null target but {r['intent']} needs one (add none to its target_kinds)")
        for t in [r.get("target"), *r.get("accept", [])]:
            if t is None:
                continue
            if t not in cands["targets"]:
                errs.append(f"{i}: unknown target {t}")
            elif intent is not None and cands["targets"][t]["kind"] not in allowed:
                errs.append(f"{i}: target {t} kind outside {r['intent']} target_kinds")
        if "agent" in r and (r["agent"] not in cands["agents"] or r.get("intent") != "spawn_agent"):
            errs.append(f"{i}: bad agent {r['agent']} (only spawn_agent rows, known agents)")
        asked = r.get("asked")
        if asked is not None and not (isinstance(asked, list) and len(asked) == 2
                                      and all(a in cands["targets"] for a in asked) and (conv or r.get("intent") == "choose")):
            errs.append(f"{i}: asked must be two known target ids" + ("" if conv else " on a choose row"))
        if conv:
            if not isinstance(r.get("conv"), str):
                errs.append(f"{i}: conv must be a str")
            if not isinstance(r.get("material", ""), str):
                errs.append(f"{i}: material must be a str")
            if not all(a in cands["intents"] for a in ai) or not isinstance(r.get("accept_intents", []), list):
                errs.append(f"{i}: accept_intents must be known intent names")
            if not isinstance(r.get("keep", False), bool):
                errs.append(f"{i}: keep must be a bool")
        else:
            for f in ("accept_intents", "keep"):
                if f in r:
                    errs.append(f"{i}: {f} only on the conversations set")
        if r.get("ambiguous") and not r.get("accept"):
            errs.append(f"{i}: ambiguous row without accept")
        text = r.get("text", "").strip().lower()
        for n, e in examples:
            if difflib.SequenceMatcher(None, e, text).ratio() > 0.75:
                errs.append(f"{i}: text too close to {n} {e!r}")
        ucs[r.get("uc")] = ucs.get(r.get("uc"), 0) + 1
    if not conv:
        for n in range(1, 22):  # UC22 (the scheduled heartbeat) was retired
            if ucs.get(f"UC{n}", 0) < 5:
                errs.append(f"UC{n} has {ucs.get(f'UC{n}', 0)} rows (<5)")
    return errs


def oracle(rows):
    by = {r["text"]: r for r in rows}

    def route(text, context, asked=None, material=None):
        r = by[text]
        return {"intent": r["intent"], "target": r["target"], "agent": r.get("agent"),
                "intent_p": 1.0, "target_p": 1.0}
    return route


def stub_cmd(body):
    return f"python3 -c \"{body}\""


def main_quiet(argv):
    with contextlib.redirect_stdout(io.StringIO()):
        return main(argv)


def self_test(cands, rows, cands_path):
    bars = dict(min_intent=0.95, min_target=0.90, max_p50=300)
    plain = next(r for r in rows if r["intent"] != "choose" and r["target"] is not None)
    p, ms = run(rows, oracle(rows), 1)
    m = score_run(cands, rows, p, ms)
    assert m["intent_acc"] == 1 and m["target_acc"] == 1 and m["null_target_acc"] == 1, "oracle not perfect"
    assert m["agent_acc"] in (1, None), "oracle agent"
    assert not failures(m, **bars), f"oracle fails bars: {failures(m, **bars)}"
    # accept must count: an alternate id is correct, a stranger is not
    acc = next(r for r in rows if r.get("accept") and r["target"] is not None)
    assert target_ok(acc, acc["accept"][0]) and not target_ok(acc, "none"), "accept scoring"
    assert not target_ok(acc, None), "null prediction for non-null target"
    # null expected with accept: None or an accepted id is right, a stranger is not
    nacc = {"target": None, "accept": ["project:HOME"]}
    assert target_ok(nacc, None) and target_ok(nacc, "project:HOME") and not target_ok(nacc, "host:nas"), "null+accept"

    # a targetless predicted intent drops the target (and borrows intent_p)
    tl = next(n for n, v in cands["intents"].items() if not v["target_kinds"])
    row = {"id": "x", "uc": "UC1", "ambiguous": False, "intent": tl, "target": None}
    pr = {"intent": tl, "target": "project:HOME", "agent": None, "intent_p": .9, "target_p": .1}
    mm = score_run(cands, [row], [pr], [1.0])
    assert mm["target_acc"] == 1 and mm["rows"][0]["predicted"]["target"] is None, "targetless drop"
    assert mm["rows"][0]["probs"]["target_p"] == .9, "targetless target_p"
    tk = next(n for n, v in cands["intents"].items() if v["target_kinds"])
    mm = score_run(cands, [{**row, "intent": tk}], [{**pr, "intent": tk}], [1.0])
    assert mm["target_acc"] == 0, "targeted intent keeps its target"

    const = {"intent": "status", "target": None, "agent": None, "intent_p": .5, "target_p": .5}
    p, ms = run(rows, lambda text, context, asked=None, material=None: dict(const), 0)
    assert failures(score_run(cands, rows, p, ms), **bars), "constant router passed the bars"

    assert abs(auroc([.9, .5, .6, .1], [1, 1, 0, 0]) - 0.75) < 1e-9, "auroc"
    assert auroc([.5, .5], [1, 0]) == 0.5 and auroc([.1, .2], [1, 1]) is None, "auroc ties / degenerate"
    assert ask_rate([.1, .9, .8, .2], [0, 1, 1, 1]) == 0.25, "ask rate"

    # the real exit path: main() with an exec oracle stub -> 0, constant stub -> 1
    os.environ["STUB"] = json.dumps({r["text"]: {"intent": r["intent"], "target": r["target"],
                                                 "agent": r.get("agent"), "intent_p": 1.0, "target_p": 1.0}
                                     for r in rows})
    ok = stub_cmd("import sys,os,json;assert os.path.exists(os.environ['BUTLER_EVAL_CANDIDATES']);"
                  "o=json.loads(os.environ['STUB']);"
                  "[print(json.dumps(o[json.loads(l)['text']]),flush=True) for l in sys.stdin]")
    bad = stub_cmd("import sys,json;[print(json.dumps({'intent':'status','target':None,'agent':None,"
                   "'intent_p':.5,'target_p':.5}),flush=True) for l in sys.stdin]")
    args = ["--fixtures", os.path.dirname(cands_path), "--router", "exec", "--warmup", "1",
            "--min-intent", "0.95", "--min-target", "0.9"]
    try:
        assert main_quiet([*args, "--cmd", ok]) == 0, "main: exec oracle should pass"
        assert main_quiet([*args, "--cmd", bad]) == 1, "main: constant stub should fail"
    finally:
        del os.environ["STUB"]

    # --set conversations against a tiny fixtures dir: no default bars, --min-action gates, material reaches the stub
    with tempfile.TemporaryDirectory() as d:
        shutil.copy(cands_path, d)
        cr = {**plain, "id": "c1", "conv": "k", "material": "m", "asked": list(cands["targets"])[:2]}
        with open(os.path.join(d, "conversations.jsonl"), "w") as f:
            f.write(json.dumps(cr) + "\n")
        right = stub_cmd(f"import sys,json;[print(json.dumps({{'intent':{cr['intent']!r},'target':{cr['target']!r},"
                         f"'intent_p':1,'target_p':1}}) if json.loads(l).get('material')=='m' else '{{}}',flush=True) for l in sys.stdin]")
        cargs = ["--fixtures", d, "--set", "conversations", "--router", "exec", "--warmup", "0"]
        assert main_quiet([*cargs, "--cmd", right, "--min-action", "1"]) == 0, "conversations: right stub passes"
        assert main_quiet([*cargs, "--cmd", bad]) == 0, "conversations: no default bar"
        assert main_quiet([*cargs, "--cmd", bad, "--min-action", "1"]) == 1, "conversations: --min-action gates"
        with open(os.path.join(d, "conversations.jsonl"), "w") as f:
            f.write(json.dumps({**cr, "keep": True}) + "\n")
        assert main_quiet([*cargs, "--cmd", bad]) == 1, "a missed kept row fails without --min-action"
        assert main_quiet([*cargs, "--cmd", right]) == 0, "a kept row that is right passes"

    # exec rows carry "asked" through to the command, and only when present
    echo = exec_router(cands_path, stub_cmd("import sys,json;[print(json.dumps({'intent':'x','target':json.dumps(json.loads(l).get('asked'))}),flush=True) for l in sys.stdin]"), timeout=5)
    try:
        assert echo("t", [], ["a", "b"])["target"] == '["a", "b"]', "exec asked passthrough"
        assert echo("t", [])["target"] == "null", "exec omits asked"
    finally:
        echo.close()

    # exec rows carry "material" through to the command, and only when present
    echo = exec_router(cands_path, stub_cmd("import sys,json;[print(json.dumps({'intent':'x','target':json.dumps(json.loads(l).get('material','absent'))}),flush=True) for l in sys.stdin]"), timeout=5)
    try:
        assert echo("t", [], None, "tool output")["target"] == '"tool output"', "exec material passthrough"
        assert echo("t", [])["target"] == '"absent"', "exec omits material"
    finally:
        echo.close()

    # accept_intents counts as intent right; action_acc is intent AND target
    r0 = plain
    alt = next(n for n, v in cands["intents"].items() if n != r0["intent"] and v["target_kinds"])
    pr = {"intent": alt, "target": r0["target"], "agent": None, "intent_p": .9, "target_p": .9}
    assert score_run(cands, [r0], [pr], [1.0])["rows"][0]["intent_ok"] is False, "alt intent wrong by default"
    mm = score_run(cands, [{**r0, "accept_intents": [alt]}], [pr], [1.0])
    assert mm["rows"][0]["intent_ok"] and mm["intent_acc"] == 1, "accept_intents counts as intent right"
    mm = score_run(cands, [r0, r0, r0], [{**pr, "intent": r0["intent"]}, {**pr, "intent": r0["intent"], "target": "none"}, pr], [1.0] * 3)
    assert mm["intent_acc"] == 2 / 3 and mm["target_acc"] == 2 / 3 and abs(mm["action_acc"] - 1 / 3) < 1e-9, "action_acc is the AND"
    assert failures(mm, min_action=.5) and not failures(mm, min_action=.3), "min_action bar"
    # conversation rows: asked on any intent, accept_intents known, UC-count rule skipped for the set only
    cr = {**r0, "conv": "c1", "asked": list(cands["targets"])[:2], "accept_intents": [alt], "material": "out"}
    assert validate(cands, [cr], True) == [], f"conversation row: {validate(cands, [cr], True)}"
    assert any("asked" in e for e in validate(cands, [cr])), "asked on non-choose stays refused in utterances"
    assert any("accept_intents" in e for e in validate(cands, [{**cr, "accept_intents": ["nope"]}], True)), "unknown accept_intents"
    assert any("material" in e for e in validate(cands, [{**cr, "material": 3}], True)), "material must be str"
    assert any("conv" in e for e in validate(cands, [{k: v for k, v in cr.items() if k != "conv"}], True)), "conv required"
    ak = next(n for n, v in cands["intents"].items() if v["target_kinds"] and n != r0["intent"]
              and cands["targets"][r0["target"]]["kind"] in v["target_kinds"])
    kr = {**cr, "intent": "needs_me", "accept": [], "ambiguous": False}  # needs_me takes no target; the accepted intent's kinds make r0's target fit
    assert any("kind outside" in e for e in validate(cands, [{**kr, "accept_intents": []}], True)), "kind check still bites"
    assert validate(cands, [{**kr, "accept_intents": [ak]}], True) == [], "target kind fits an accepted intent"

    # keep and accept_intents belong to the conversations set; a kept row missed fails with no flag
    assert any("keep" in e for e in validate(cands, [{**r0, "keep": True}])), "keep refused on utterances"
    assert any("keep" in e for e in validate(cands, [{**cr, "keep": "yes"}], True)), "keep must be a bool"
    assert validate(cands, [{**cr, "keep": True}], True) == [], "keep allowed on conversations"
    assert any("accept_intents" in e for e in validate(cands, [{**r0, "accept_intents": [alt]}])), "accept_intents refused on utterances"

    # leakage guard: a near-copy of an intent example is refused
    ex = next(iter(cands["intents"].values()))["examples"][0]
    assert any("too close" in e for e in validate(cands, [{**rows[0], "text": ex + " please"}])), "leakage guard"

    # shortlist: worked literals derived by hand
    assert "127" in normalise("where's ayeaye one twenty seven at"), "spoken number: one twenty seven"
    assert "205" in normalise("two oh five") and "118" in normalise("a hundred and eighteen"), "spoken numbers"
    assert normalise("oh, one twenty is done") == ["oh", "120", "is", "done"], "oh opens no number run"
    assert normalise("v0.2 ayeaye-127") == ["v", "0", "2", "ayeaye", "127"], "letter/digit split"
    assert phonetic("imitch") == phonetic("immich"), "phonetic imitch"
    # the scorer uses that key: difflib alone gives imitch/immich 0.83, the phonetic match lifts it to 0.9
    im = next(t for t, v in cands["targets"].items() if v["kind"] == "service" and t.endswith(":immich"))
    assert score(normalise("is imitch ok"), [], im, cands["targets"][im]) > 0.84, "phonetic in score"
    # ask table on a worked case: confidences .9 right, .5 wrong, .95 wrong; at t=.6 one row is asked
    row = lambda c, ok: {"intent_ok": ok, "target_ok": True, "probs": {"intent_p": c, "target_p": 1.0}}
    t6 = next(r for r in ask_table([row(.9, True), row(.5, False), row(.95, False)]) if r["t"] == 0.6)
    assert abs(t6["ask_rate"] - 1 / 3) < 1e-9 and t6["accuracy_answered"] == 0.5 and t6["errors_caught"] == 0.5, "ask table"
    top = lambda text, kinds: [t for t, _ in shortlist(text, [], cands, kinds)]
    assert top("tell the deadwood codex to rebase", ["pane"])[0] == "pane:deadwood:4.1", "deadwood codex pane"
    assert top("mark ayeaye one nineteen done", ["issue"])[0] == "issue:AYEAYE-119", "ayeaye one nineteen"
    assert "project:SDFKIT" in top("how's sdf kid looking", ["project"]), "sdf kid"
    assert top("dead wood spike", ["checkout"])[0] == "checkout:deadwood-spike", "dead wood spike"

    # exec timeout: a stub that never answers raises RouterError quickly instead of hanging
    route = exec_router(cands_path, stub_cmd("import sys,time;sys.stdin.readline();time.sleep(10)"), timeout=0.5)
    t = time.perf_counter()
    try:
        route(rows[0]["text"], [])
        raise AssertionError("exec timeout: no RouterError")
    except RouterError:
        pass
    finally:
        route.close()
    assert time.perf_counter() - t < 5, "exec timeout took too long"

    # a half line then silence must hit the deadline, not block in readline
    route = exec_router(cands_path, stub_cmd("import sys,time;sys.stdin.readline();"
                                             "sys.stdout.write('{\\\"intent\\\": ');sys.stdout.flush();time.sleep(10)"), timeout=0.5)
    t = time.perf_counter()
    try:
        route(rows[0]["text"], [])
        raise AssertionError("half line: no RouterError")
    except RouterError as e:
        assert "no complete reply" in str(e), f"half line: wrong error {e}"
    finally:
        route.close()
    assert time.perf_counter() - t < 5, "half line blocked"

    # a reply carrying shortlist is passed through, and parity compares it
    route = exec_router(cands_path, stub_cmd("import sys,json;sys.stdin.readline();print(json.dumps({'intent':'status',"
                                             "'target':None,'agent':None,'intent_p':.5,'target_p':.5,"
                                             "'shortlist':['project:HOME']}),flush=True)"), timeout=5)
    try:
        got = route(rows[0]["text"], [])
    finally:
        route.close()
    assert got["shortlist"] == ["project:HOME"], "shortlist passthrough"
    assert shortlist_parity(cands, rows[:1], [{**got, "shortlist": ["bogus"]}]) == (1, 1), "parity flags a differing row"
    assert shortlist_parity(cands, rows[:1], [{**got, "shortlist": None}]) == (0, 0), "no shortlist, no parity"


GOLDEN = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates", "ayeaye-core", "tests", "fixtures",
                      "shortlist-golden.json")


NUMBER_CASES = [
    "where is ayeaye one oh five at",
    "oh, one twenty is done",
    "how's issue two hundred going",
    "what about ayeaye a hundred and eighteen",
    "one hundred and nineteen please",
]


def golden(cands, rows, k=5):
    """Every utterance twice (its true intent's kinds, then all kinds), with the Python shortlist as expected."""
    cases = []
    for r in rows:
        kinds = cands["intents"][r["intent"]]["target_kinds"]
        for ks in ([kinds] if kinds else []) + [None]:
            cases.append({"text": r["text"], "context": r.get("context", []), "kinds": ks, "k": k,
                          "expect": [list(x) for x in shortlist(r["text"], r.get("context", []), cands, ks, k)]})
    # Spoken-number shapes the eval rows barely use, so the Rust port is diffed on them too.
    for text in NUMBER_CASES:
        cases.append({"text": text, "context": [], "kinds": None, "k": k,
                      "expect": [list(x) for x in shortlist(text, [], cands, None, k)]})
    return json.dumps({"intents": cands["intents"], "agents": cands["agents"], "targets": cands["targets"],
                       "cases": cases}, indent=1) + "\n"


def check(fixtures):
    cands, rows = load(fixtures)
    errs = validate(cands, rows)
    if os.path.exists(os.path.join(fixtures, "conversations.jsonl")):
        errs += ["conversations: " + e for e in validate(cands, load(fixtures, "conversations")[1], True)]
    if errs:
        die("check failed: " + "; ".join(errs[:10]))
    try:
        self_test(cands, rows, os.path.join(fixtures, "candidates.json"))
    except (AssertionError, RouterError, KeyError) as e:
        die(f"check failed: self-test: {e!r}")
    try:
        with open(GOLDEN) as f:
            stale = f.read() != golden(cands, rows)
    except OSError:
        stale = True
    if stale:
        die("check failed: the shortlist golden is stale; regenerate with: python3 scripts/butler-eval.py --golden "
            "crates/ayeaye-core/tests/fixtures/shortlist-golden.json")
    print("check ok")


# ---------------------------------------------------------------- main

def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--router", choices=["kev", "kev-shortlist", "embed", "exec", "shortlist"])
    ap.add_argument("--calls", type=int, choices=[1, 2], default=2)
    ap.add_argument("--k", type=int, default=5)
    ap.add_argument("--url")
    ap.add_argument("--model")
    ap.add_argument("--cmd")
    ap.add_argument("--warmup", type=int, default=3)
    ap.add_argument("--exec-timeout", type=float, default=30)
    ap.add_argument("--json", metavar="OUT")
    ap.add_argument("--set", choices=["utterances", "conversations"], default="utterances")
    ap.add_argument("--min-intent", type=float)  # default 0.84 on utterances, no bar on conversations
    ap.add_argument("--min-target", type=float)
    ap.add_argument("--min-action", type=float)
    ap.add_argument("--max-p50-ms", type=float)
    ap.add_argument("--fixtures", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "tests", "butler-eval"))
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--intent-examples", action="store_true",
                    help="put each intent's examples in its criterion (the released, zero-shot router's shape)")
    ap.add_argument("--golden", metavar="OUT")
    a = ap.parse_args(argv)
    global EXAMPLES
    EXAMPLES = a.intent_examples
    if a.golden:
        cands, rows = load(a.fixtures)
        with open(a.golden, "w") as f:
            f.write(golden(cands, rows))
        return 0
    if a.check:
        return check(a.fixtures)
    if not a.router:
        ap.error("--router or --check required")
    if a.router == "exec" and not a.cmd:
        ap.error("--router exec needs --cmd")
    cpath = os.path.join(a.fixtures, "candidates.json")
    conv = a.set == "conversations"
    cands, rows = load(a.fixtures, a.set)
    errs = validate(cands, rows, conv)
    if errs:
        die("fixture error: " + "; ".join(errs[:10]))
    route = None
    try:
        kev_url = a.url or os.environ.get("BUTLER_EVAL_KEV_URL", SWAP + "/upstream/kev")
        if a.router == "kev":
            route = kev_router(cands, kev_url, a.model or "kev-latest")
        elif a.router == "kev-shortlist":
            route = kev_shortlist_router(cands, kev_url, a.model or "kev-latest", a.calls, a.k)
        elif a.router == "shortlist":
            print("ORACLE-INTENT DIAGNOSTIC: true intent, top-1 shortlist as target; not a candidate router")
            route = oracle_shortlist_router(cands, rows, a.k)
        elif a.router == "embed":
            url = a.url or os.environ.get("BUTLER_EVAL_EMBED_URL", SWAP)
            route = embed_router(cands, url, a.model or "qwen3-embedding")
        else:
            route = exec_router(cpath, a.cmd, a.exec_timeout)
        preds, ms = run(rows, route, a.warmup)
        m = score_run(cands, rows, preds, ms, true_shortlists(cands, rows))
        parity = shortlist_parity(cands, rows, preds)
    except RouterError as e:
        die(f"router error: {e}")
    finally:
        if hasattr(route, "close"):
            try:
                route.close()
            except Exception:
                pass
    report(m, misses=conv)
    if a.json:
        with open(a.json, "w") as f:
            json.dump({"router": a.router, **m}, f, indent=1)
    dflt = None if conv else 0.84
    bad = failures(m, dflt if a.min_intent is None else a.min_intent,
                   dflt if a.min_target is None else a.min_target, a.max_p50_ms, a.min_action)
    if parity[1]:
        print(f"shortlist parity: {parity[0]} of {parity[1]} rows differ")
        if parity[0]:
            bad.append(f"shortlist parity: {parity[0]} of {parity[1]} rows differ")
    bad += [f"kept row {x['id']} missed" for r, x in zip(rows, m["rows"])
            if r.get("keep") and not (x["intent_ok"] and x["target_ok"])]
    for b in bad:
        print("FAIL:", b)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
