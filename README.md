<p align="center"><img src="assets/readme/mascot.png" width="180" alt="ayeaye"></p>

<h1 align="center">ayeaye</h1>

<p align="center"><b>Your coding agents, in your pocket.</b></p>

ayeaye puts every local Claude Code and Codex session on one phone-sized page.
See who is working, who needs you, and who is done. Open a live terminal or
read the clean transcript. Answer prompts, start agents, and dictate replies
without returning to your desk.

<p align="center"><img src="assets/readme/sessions.jpg" width="380" alt="Claude Code and Codex sessions with live status in ayeaye"></p>
<p align="center"><sub>the whole fleet: working · needs you · done</sub></p>

It is one self-contained Rust binary: web app, agent discovery, terminal
control, transcript rendering, setup, service management, notifications, and
voice. Speech and cleanup run on your own
[llama-swap](https://github.com/mostlygeek/llama-swap), which ayeaye talks to
over its OpenAI-compatible API. Your sessions and transcripts stay on your
machine.

## Install

Linux and macOS, x86-64 and arm64:

```sh
curl -fsSL https://raw.githubusercontent.com/LioraLabs/ayeaye/main/install.sh | sh
```

The installer verifies the release, installs `ayeaye`, and runs setup. TuiOS
is the only required runtime tool. There is one static binary per platform: no
GPU build, no CUDA runtime, nothing to match against your driver — the models
run in llama-swap, which you build for your own hardware.

```sh
ayeaye setup
ayeaye check
```

Setup normally installs and starts a user service. Open the address it prints,
or run directly with `ayeaye serve`. The default is
`http://127.0.0.1:8911`.

## Multiple hosts: hub and satellites

One ayeaye page can cover TuiOS sessions on several Tailnet machines. Run one
**hub**—the server your phone opens—and stock `ayeaye serve` as a **satellite**
on every other machine. Peer traffic is plain HTTP over the Tailnet, so list
fixed Tailscale addresses rather than exposing satellites publicly or adding a
discovery service.

Use one `AYEAYE_TOKEN` for the whole deployment. On each satellite, run
`ayeaye setup`, choose **satellite**, and enter its name, Tailscale bind address,
and the value from the hub's `~/.local/state/ayeaye/token`. Satellite setup
writes `AYEAYE_ROLE=satellite`,
`AYEAYE_NAME`, and `AYEAYE_BIND`; it skips the service and model questions, so
start it with `ayeaye serve` or manage it with your existing service tooling.
The name becomes the host prefix on its pane ids.

When converting an existing hub into a satellite, remove `AYEAYE_PEERS` from
its settings and restart any inherited ayeaye service after setup. The service
can keep running the satellite; the restart makes it reread the new role.

On the hub, keep its role as `AYEAYE_ROLE=hub`, give it a distinct
`AYEAYE_NAME`, and add the satellites to `~/.config/ayeaye/env` as a
comma-separated `name=http://tailnet-address:port` registry:

```sh
AYEAYE_ROLE=hub
AYEAYE_NAME=cachy
AYEAYE_PEERS=desk=http://100.64.0.12:8911,gpu=http://100.64.0.13:8911
```

The name on the left of each `AYEAYE_PEERS` entry must exactly match that
satellite's `AYEAYE_NAME`. Restart the hub after editing the file, then run
`ayeaye check` on the hub. It authenticates to every satellite's `/api/panes`
with the shared token, reports unreachable peers, and rejects name mismatches.

The hub merges local and satellite sessions into the overview through each
satellite's `/api/events` stream. Terminal, transcript, prompt, key, file, and
session requests remain HTTP-proxied to the named host. An unreachable host
stays visible with an error row, but stale session cards are removed. Project
browsing and agent spawning can target any registered host. Notifications and
voice processing run only on the hub: satellites neither push nor need
llama-swap or `ffmpeg`; the hub transcribes and cleans speech, then routes the
resulting text to the satellite.

## Run the room from your phone

The app opens on **Inbox** without starting a model. **While you were away**
shows pending decisions, observed turn completions and pull request changes.
Tap an agent to open its conversation, a ticket or PR to see the source, or
**Read aloud** to hear the counts and up to five updates. The first visit
establishes a baseline on this device. **Mark reviewed** acknowledges changes
for visible online hosts. Pending decisions stay visible. Changes between
observations can be missed.

Tap **Ask or direct agents…** to type or use the microphone to talk to
**Butler**. Both reach all hosts even when Inbox is filtered. Name the agent,
session and host when needed, as in “Tell the codex in ocean on mini to run
the tests.” Check the proposed recipient and exact message before confirming.
**Send** opens the remote conversation when needed. Enter
adds a line and Ctrl / ⌘ Enter sends. The composer keeps unaccepted or uncertain
drafts, and never retries a prompt automatically. After an uncertain delivery,
check recovered history before unlocking the draft for a manual retry.

**Session** discloses the model, reconnect, reset, and selected-work hints you
can add to the draft. Messages, exact confirmations and the notice that models
are loading appear as they arrive. **Interrupt** abandons the request in
flight. Reset clears the conversation after confirmation.

The bottom navigation links **Inbox**, **Butler**, **Work** and **Drops**.
Work holds the session remote, new-agent picker, cliban board link and Car mode.
Drops has a Ramble/Upload/Share draft toolbar plus actual upload/share results
from the current page. You can attach to the selected conversation or share its draft without
sending a message. Failed uploads and recordings retain their retry controls.
The result list resets on reload; saved links and vault files remain at their
destinations. Navigation preserves pane drafts and dictation's original target,
and an active dictation keeps a Stop control available in every section.

App and board surfaces use the [official Kanagawa Dragon/Wave palette](https://github.com/rebelot/kanagawa.nvim),
with blue source links and visible keyboard focus. `/?pane=<encoded-pane-id>` opens an
exact conversation in Work; browser Back also restores section/source navigation.

The sessions view derives live state from the agents and their panes—no agent
plugin or check-in protocol required. Tap any session to move between its real
terminal and a readable, live transcript.

On the phone, **Inbox** groups agents by host. Tap a host to collapse it, or
use **All hosts** to filter. Agents waiting for input come first. Tap a name to
open the conversation, or tap a worker count or parent name to see the tree.
Swipe a row left or tap **⋯** to reveal **Kill**, then tap **Kill** to stop
that pane. Tapping the row again closes the action.

**Send** submits a Codex message in one tap, including multiple
lines. **Insert text only** leaves it in the terminal for editing. Scroll to
the top of **transcript** and tap **Load earlier messages** to keep reading.
**↓ Latest** takes you back to the live conversation. If a new pane has no
transcript yet, the terminal opens first. **Load earlier output** shows the
scrollback TuiOS retained. Codex can run in an alternate screen with little
terminal history, so use the transcript for earlier turns.

<p align="center"><img src="assets/readme/terminal.jpg" width="380" alt="A live Claude Code terminal controlled from a phone"></p>
<p align="center"><sub>the real terminal: inspect it, type into it, answer prompts</sub></p>

<p align="center"><img src="assets/readme/transcript.jpg" width="380" alt="A formatted Claude Code transcript on a phone"></p>
<p align="center"><sub>the same session as a readable conversation</sub></p>

**Keys → Full** opens a direct US QWERTY keyboard for the selected pane; **Compact**
keeps the navigation pad. Shift selects uppercase or shifted symbols, **123 / #+=**
opens numbers and punctuation, and Ctrl/Alt apply to the next key only. Each tap
sends one key without changing your message draft or adding Enter. The target is
shown above the keys. Rapid taps send in order; an unconfirmed request cancels
pending keys, so check the pane before continuing. **Message** returns to your draft.

From the same screen you can:

- see Claude Code and Codex sessions across local TuiOS panes;
- distinguish working, needs-you, done, idle, and gone agents;
- answer interactive prompts and send terminal keys;
- find a project and launch a new agent there;
- speak a reply and have local models transcribe and clean it up;
- receive a Web Push notification when an agent needs you, then tap straight
  into that session.

## Desktop keys

The desktop app (`/desktop`) is driven from the keyboard, Vim style. It is
modal: **normal mode** everywhere, **insert mode** while a text field has
focus. In insert mode keys type; **Esc** leaves the field, and **Ctrl-I**
opens the message in `$EDITOR` (the one binding that works there).

**Space** is the leader. Pressing it opens a which-key panel at the bottom
right listing the next keys and groups; it waits for your next key. Other
multi-key sequences (`g g`, `] a`) time out after **1 s**. Esc, a click, or
focus into a text field clears a pending sequence. **Ctrl-K** or **:** opens
the command palette: a fuzzy finder over every action, agent and board issue.
**Space p s k** opens the same list of keys inside the app, marking the ones
not yet available.

Bindings live in one table, `share/desktop/keymap.js`. Ctrl also accepts ⌘.

| Group | Keys | Does |
|---|---|---|
| Move | `j` / `k`, arrows | next / previous item in the focused list (agent tree, inbox, drops, board, transcript) |
| | `h` / `l` | collapse or go to the parent / expand or go to the child; board column left / right |
| | `g g` / `G` | first / last item |
| | `Ctrl-D` / `Ctrl-U` | scroll half a page |
| | `Ctrl-H` / `Ctrl-J` / `Ctrl-L` | column left / panel down / column right |
| | `Enter` / `Esc` | open the row / close the overlay or panel |
| | `f` | label every visible clickable thing; type a label to click it (or focus a field), Esc cancels |
| Find | `:` or `Ctrl-K` | command palette (in it: Up/Down or Ctrl-N/Ctrl-P move, Enter runs, Esc closes) |
| | `Space p b` / `Space f p` / `Space f w` | find an agent / agents by project / by worktree |
| | `Space p k` | the board |
| | `Space p s k` | this list |
| | `/`, `n` / `N` | search the view, next / previous match |
| Agent | `i` or `a` | message the agent |
| | `K` | peek: task card, state, ticket |
| | `g d` / `g D` / `g r` | its ticket / its parent / its children |
| | `] a` / `[ a` | next / previous agent that is waiting or blocked |
| | `Space g p v` / `Space g p b` | its PR in the rail / in the browser |
| Pins | `Space a` | pin or unpin the agent |
| | `Space e` | list the pins |
| | `Ctrl-1` … `Ctrl-9` | go to pin N |
| | `Ctrl-Shift-H` / `Ctrl-Shift-L` | previous / next pin |
| Inbox | `Space Space d` | what needs me |
| | `1`–`9`, `s` | answer option N (the palette's "Answer N" too), settle the item |
| | `Space u n` | settle every done item |
| View | `Space z` / `Space Z` | zen (hide the side columns) / zoom (only the focused column) |
| | `Space Space x` | close the panel |

These are bound but inert until AYEAYE-242 lands: search (`/`, `n`, `N`),
closing a panel (`Space Space x`), PR checks and list (`Space g p s/l`),
asking the agent to review its diff (`Space i g`) and closing an agent
(`Space b d`). Pressing one says it is not available.

Pins are kept by the daemon in `pins.json` in its state directory, so they
survive an app restart and are shared by every desktop that connects to it.

## HTTPS for notifications

Install ayeaye to your phone's home screen, serve it over HTTPS, then tap
**enable notifications**. The watcher runs locally and uses Web Push only when
an agent needs attention.

The shortest HTTPS setup is [Tailscale Serve](https://tailscale.com/kb/1242/tailscale-serve):

```sh
tailscale serve --bg http://127.0.0.1:8911
```

For local TLS, [Caddy](https://caddyserver.com/docs/automatic-https#local-https)
works too:

```caddyfile
ayeaye.localhost {
	reverse_proxy 127.0.0.1:8911
}
```

Plain HTTP still runs the app; browsers simply refuse notifications there.

## Voice

Voice needs `ffmpeg` and a running [llama-swap](https://github.com/mostlygeek/llama-swap)
serving two models: a speech model (anything that answers OpenAI's
`/v1/audio/transcriptions` with `{"text": ...}` — whisper.cpp's `whisper-server`
on a graphics card, or Parakeet TDT on the CPU through a small sherpa-onnx
server) and a language model for cleaning transcripts up. ayeaye downloads
nothing and loads nothing — llama-swap owns the weights, the acceleration, and
the swapping in and out.

Point ayeaye at it, then pick which of its models plays which part:

```sh
ayeaye model ls                       # what the backend is serving
ayeaye model choose                   # pick both, smoke-testing each
ayeaye model use speech whisper       # or one at a time, by name
ayeaye model use cleanup qwen3-coder
```

The names are whatever keys you gave those models in llama-swap's `config.yaml`.
`choose` and `use` check the name against what the backend is actually serving,
and `choose` proves each model answers before writing the choice down.

A minimal `config.yaml` on the other side:

```yaml
models:
  "whisper":
    checkEndpoint: /v1/audio/transcriptions/
    cmd: |
      whisper-server --host 127.0.0.1 --port ${PORT}
        -m ggml-large-v3-turbo-q8_0.bin
        --request-path /v1/audio/transcriptions --inference-path ""
  "qwen3-coder":
    cmd: llama-server --port ${PORT} -m Qwen3-Coder-30B-Q5_K_XL.gguf
```

Set `AYEAYE_LLAMA_SWAP` if it is not on `http://127.0.0.1:8080` — `https://` and
a path prefix both work, and a backend on another machine is an ordinary setup:

```sh
AYEAYE_LLAMA_SWAP=https://llama.example.test
```

If whatever fronts that backend asks for a bearer key, set
`AYEAYE_LLAMA_SWAP_KEY` and ayeaye sends it as `Authorization: Bearer` on every
request. It goes through a curl config file, never the command line.

Cleanup is optional. Without `AYEAYE_CLEANUP_MODEL`, dictation types the raw
transcript, which is what it degrades to when the model is unreachable anyway.

## Butler

To use one local Qwen4 35B A3B for routing, phrasing and follow-ups, serve
`qwen4-35b-a3b` on the hub’s llama-swap backend with OpenAI-compatible
`/v1/chat/completions` and JSON schema support. Add this line to
`~/.config/ayeaye/env` (or set it in the daemon environment) and restart the hub.

```sh
AYEAYE_BUTLER_MODEL=qwen4-35b-a3b
```

Typed and voice chat, `ayeaye ask` and `ayeaye ask --eval` use this setting.
Butler connects to `AYEAYE_BUTLER_BACKEND`, then `AYEAYE_LLAMA_SWAP`, defaulting
to `http://127.0.0.1:8080`. It validates the model’s intent and agent choices
and offers up to five live targets. It can ask for clarification. Routing
scores in this mode record a choice as 1 and an absent target as 0.
The verb reads the source or proposes a change for confirmation. The model
phrases the reply using the last few exchanges. **Brief me** bypasses both
model calls.

Dictation cleanup has a separate setting. To keep the same model resident,
use the same llama-swap backend and run `ayeaye model use cleanup qwen4-35b-a3b`.
Speech recognition can stay on the CPU with `ayeaye model use speech parakeet`.

To roll back, remove `AYEAYE_BUTLER_MODEL` from the settings file and environment
and restart the hub. This restores `AYEAYE_BUTLER_ROUTER` (default
`<backend>/upstream/kev-4b`) and `AYEAYE_BUTLER_PHRASER` (default
`qwen3.6-35b-a3b-iq4xs`). Restore the previous cleanup model separately if
changed. The original two-model group is documented in nas-management
(`docs/runbook-butler.md`).

Gate router changes against the eval fixtures. The harness sets
`BUTLER_EVAL_CANDIDATES` for the command.

```sh
python3 scripts/butler-eval.py --router exec --cmd "ayeaye ask --eval" \
  --min-intent 0.84 --min-target 0.84 --max-p50-ms 800
```

Measured on 133 rows with the fine-tuned Kev-4B: intent 95.5%, target 92.5%,
right action 122/133, p50 about 125 ms.

A fallback must not drop single-turn accuracy. This is the floor it has to
keep passing, the router's 122/133:

```sh
python3 scripts/butler-eval.py --set utterances --router exec \
  --cmd "ayeaye ask --eval" --min-action 0.917
```

The follow-up set grades what Butler does with a short answer or a correction
after it has asked or answered: 13 turns from 7 real conversations. Each row
carries the user's words, the fixture Butler lines before them and, where
Butler had just read something, the fixture tool output as `material`. It
never reads live board data. A turn counts only when intent and target are both
right. Right action scores intent and target only. The agent and the written
arguments (task text, pane, checkout) aren't scored, so a writer reusing a
stale proposal isn't caught here. A fallback has to beat the router, so the bar
is just above its 8/13. Rows marked `keep` are ones the router already gets
right, and a fallback must not lose them: the harness fails any run that misses
one, with or without the bar.

```sh
python3 scripts/butler-eval.py --set conversations --router exec \
  --cmd "ayeaye ask --eval" --min-action 0.616
```

Router baseline on the 13 turns: right action 8/13, intent 69.2%, target
92.3%. It misses fu-02, fu-08, fu-09, fu-11 and fu-12. The kept rows are fu-01,
fu-03, fu-04, fu-05, fu-06, fu-07, fu-10 and fu-13. fu-06 and fu-07 (the
Cook-file follow-up) were real failures until the router learned `last_answer`;
they stay as guards.

`ask --eval` hands a fumbled turn that has history to the tool loop, as the live
Butler does, and scores the loop's first action (the read is never run;
answering from material with no tool call counts as `last_answer`; a grounded
write counts as its action). A write call is only proposed, through its writer
and the confirm slot, for a target the user clearly named; one that is not
clearly named, or not live, is asked about. The eval uses the shared model when
configured. Otherwise it needs both the phraser and Kev reachable.

A turn is fumbled when it has history and the router says `choose` or
`out_of_scope`, or is under 0.7 sure of the intent. A `last_answer`, `cancel`
or `homelab_action` route always stays with the router. Measured with the loop
on qwen3.6: conversations 10/13 (it now gets fu-02 and fu-09; p50 810 ms,
p95 about 3.1 s), utterances 122/133, the same as the router alone (p50 126 ms,
p95 234 ms).

### Chat API

All routes use the existing token, Host, and same-origin write gates. Clients
poll `GET /api/butler/chat`; this read never starts a model. The snapshot
includes `version`, `generation`, `connected`, `phase`, `model`, `provider`,
`session`, `messages`, `confirmations`, `submissions`,
`error`, `notice`, and `truncated`. If the pipeline could not be built, `error`
says why and every action answers 503.

| POST route | JSON body | Meaning |
|---|---|---|
| `/api/butler/chat/start` | `{}` | Open the chat; idempotent while connected. |
| `/api/butler/chat/send` | `{"text":"message"}` | Submit one message; a busy chat refuses another. |
| `/api/butler/chat/confirm` | `{"id":"snapshot confirmation ID","confirmed":true}` | Answer the outstanding confirmation; `false` declines. |
| `/api/butler/chat/interrupt` | `{}` | Abandon the request in flight; a pending confirmation survives. |
| `/api/butler/chat/reset` | `{"confirmed":true}` | Clear the conversation. |

Phases are `closed`, `idle`, `running`, `settled`, `interrupted` and `offline`.
`settled` describes the request, not whether a requested real-world action
succeeded; read the messages. Text is untrusted display data and must be
escaped. Confirmations contain an opaque `id`, exact `title` and `message`, and
Unix millisecond `expires_at`; stale, expired and replayed IDs return **409**.
Bounds: 16 KiB submitted text / 32 KiB JSON body, 128 retained messages and
16 KiB per message, 16 submission receipts, and a confirmation lasts at most
two minutes.

Inbox and Work share an **All hosts / host** filter. Pane
identities retain their host, including when a selection changes during a send.
Butler’s **Brief me** covers all hosts and the hub’s cliban board. It counts
agents awaiting input and issues in review before naming a few, reports
recent completions and flags unavailable sources.

Open **Crew** on a selected session to inspect observed child metadata and a
bounded conversation excerpt. Codex parent IDs and Claude subagent directories
provide parentage. File-only children are read-only and their live state remains
unknown; **Relay via host/pane** selects the named parent. Remote crews are read
on the satellite through its existing authenticated transport. A satellite
without this endpoint reports unavailable. Discovery is bounded to 4,096 entries,
64 children, 32 KiB per header/tail; incomplete records and paths outside session
storage are excluded. “No observed children” is not a claim of no running agents.

The real-browser shell and chat checks use Chromium and boundary stubs:
`node crates/ayeaye/tests/app-shell.mjs` and
`node crates/ayeaye/tests/butler-chat.mjs`. Set `AYEAYE_PLAYWRIGHT` to an installed
Playwright module and `AYEAYE_CHROMIUM` to the browser executable if needed;
`AYEAYE_SCREENSHOTS` writes the rendered test views to a local directory.

Drops need two services of your own, both optional: a
[rustypaste](https://github.com/orhun/rustypaste) server and an
[ntfy](https://ntfy.sh) topic that drop links are announced on. Point ayeaye at
them in `~/.config/ayeaye/env`:

```sh
AYEAYE_PASTE_URL=https://paste.example.com        # unset: no uploads
AYEAYE_PASTE_TOKEN_FILE=~/.cache/homelab/rustypaste-token   # the default
AYEAYE_DROPS_TOPIC=https://ntfy.example.com/drops # unset: no Drops feed or pushes
AYEAYE_NTFY_TOKEN_FILE=~/.cache/homelab/ntfy-token          # the default
```

Both URLs must be plain `https://`; anything else is ignored with a warning.
With a topic set, the daemon follows it and files each drop for the Drops page.

The composer's **+** button opens the file picker straight away. The chosen file
(up to 10 MiB) uploads to the paste server and its link is added to
that pane's draft; it does not send the message. **Share draft** on Drops
uploads a snapshot and offers Open/Copy link while keeping your draft. Upload
failures keep a Retry action, and switching panes preserves each upload's state.
The authenticated, same-origin `POST /api/drop?name=...` endpoint keeps the
paste credential on the server, reading `AYEAYE_PASTE_TOKEN_FILE`. The
credential is a raw Authorization token, not a Bearer token. Uploads do not
broadcast notifications. Upload filenames are normalized to letters, numbers,
spaces, dots, dashes and underscores while preserving normal extensions; the
original filename is shown during upload. The API rejects unsafe names.

The **Ramble** button records one long take from the phone. The transcript is
saved word for word, with no cleanup pass, to `AYEAYE_RAMBLE_DIR` as
`<date> <time> ramble.md`. If `AYEAYE_RAMBLE_MODEL` names a llama-swap model,
that model then writes `<date> <time> draft.md` next to it in the background,
and a Web Push says when the draft is ready. The phone keeps its screen awake
while recording, because most phones stop a browser recording when the screen
locks.

Set `AYEAYE_BUTLER_IDEAS` to a Markdown file (absolute path) and Butler can
append one dated bullet per blog idea, after a read-back and a yes.

When a cook-managed homelab checkout is present (`AYEAYE_BUTLER_HOMELAB`,
default `~/dev/nas-management`), fleet or per-service status is free to read and
a request to change a service or host is offered to an agent in that checkout
under one confirmation (see below); Butler itself never runs a state-changing
`cook` command. Butler can push a note to the phone over ntfy (`AYEAYE_BUTLER_NTFY`) or
drop longer text on the paste server and announce it on the drops topic.

Out-of-scope requests get a composed prompt and an offer to type it into the
agent already running in the related TuiOS session or to start a new one there,
under one confirmation ("yes" for the running agent, "new one" for a new agent;
a plain shell is never typed into). An unsure router asks "did you mean X, or
Y?", and a router or board that is down is reported plainly. A reply that states
a number the brief does not contain is replaced by the brief's own opening
lines. Talk to Butler from a terminal with:

```sh
ayeaye ask "How's SDF kit going?"
```

The reply goes to stdout and the trace to stderr as one JSON line.

The phone records in the web app.

## Configuration

```text
ayeaye setup [--yes] [--no-service] [--no-model]
ayeaye check
ayeaye service <install|repair|enable|disable|start|stop|status|remove>
ayeaye model <ls|choose [speech|cleanup]|use [speech|cleanup] NAME>
ayeaye dictate <host/pane> [client-pid]
```

Configuration lives at `~/.config/ayeaye/env` by default; the access token
lives at `~/.local/state/ayeaye/token`. `XDG_CONFIG_HOME` and `XDG_STATE_HOME`
are respected.

`AYEAYE_PR_WATCH=on` makes the daemon wake an agent when its branch's open PR
turns red in CI or gets a new review or comment: it queues the agent one short
message per event, delivered once the agent is at rest. It is off by default,
and `ayeaye check` shows whether it is on. Gitea PRs are read through `tea` as
the `agents` login, whose own reviews and comments never wake anyone. GitHub
PRs are read through `gh`, and every review and comment there wakes the agent
unless `AYEAYE_GITHUB_ME` names the login it came from. Events already told are remembered in
`~/.local/state/ayeaye/prwatch.json`, so a restart does not repeat them, and
whatever is already on a PR when the watch first sees it is not news.

## Build

Rust 1.88 or newer:

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

The app-shell browser check runs the shipped HTML in Chromium, replacing only
network and microphone boundaries. With Playwright already available, run:

```sh
AYEAYE_PLAYWRIGHT=/absolute/path/to/playwright/index.mjs \
  node crates/ayeaye/tests/app-shell.mjs
```

`AYEAYE_CHROMIUM` selects the Chromium executable (default `/usr/bin/chromium`);
`AYEAYE_SCREENSHOTS=dist/ux-review/app-shell` retains local review screenshots.
`AYEAYE_APP_HTML` can point to a baseline HTML file for a regression flip check.

MIT licensed.

### Butler speech (local George)

Butler's **Voice** button enables speech for new, settled assistant replies.
**Replay** speaks the latest complete reply; **Play/Pause**, **Stop audio** and
**End voice** affect phone audio only. The existing **Interrupt** button cancels
Butler work. Navigation, dictation, new prompts and reconnects invalidate old
audio. Transcript and sources remain available when audio fails. Mobile browsers
may require a second **Play** tap after synthesis; no browser voice is substituted.
Pace lives under **Session** and defaults to native synthesis speed **1.18×**;
playback stays at 1×. Fenced code, inline code and URLs are omitted from speech.

Run the CPU service on the same machine as the main ayeaye daemon. It does not
load or evict any GPU model. Python 3.12+ and libsndfile are required:

```sh
python3 -m venv ~/.local/share/ayeaye/speech/venv
~/.local/share/ayeaye/speech/venv/bin/pip install kokoro-onnx==0.6.1 onnxruntime==1.30.0 soundfile==0.14.0
mkdir -p ~/.local/share/ayeaye/speech/models
curl -fL https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/kokoro-v1.0.onnx -o ~/.local/share/ayeaye/speech/models/kokoro-v1.0.onnx
curl -fL https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.1/voices-v1.0.bin -o ~/.local/share/ayeaye/speech/models/voices-v1.0.bin
~/.local/share/ayeaye/speech/venv/bin/python scripts/butler-speech.py \
  --model ~/.local/share/ayeaye/speech/models/kokoro-v1.0.onnx \
  --voices ~/.local/share/ayeaye/speech/models/voices-v1.0.bin
```

Set `AYEAYE_SPEECH_URL=http://127.0.0.1:18917/tts` in the ayeaye daemon's
environment. The service listens only on loopback and accepts no browser origins;
the authenticated `/api/butler/speech` route applies the usual host/origin/token
gates. The phone connects only to ayeaye. Satellites need no voice installation:
briefings retain the selected host scope and explicit qualified pane targets.
Keep the speech service supervised using your usual local service manager if
voice should survive logout. This setup does not install or restart a live service.

The endpoint contract is JSON `{"text":"Hello.","speed":1.18}` to a fixed
server-configured URL, returning `audio/wav` (PCM16, mono, 24 kHz). Text is capped
at 4,000 UTF-8 bytes, pace at 0.8–1.5, audio at 8 MiB and requests at 45 seconds.
Only one synthesis request runs at a time; busy/unconfigured/unhealthy providers
produce explicit errors. Cancelling playback aborts the phone request and discards
late audio; a CPU synthesis already running may finish on the service. There is
no cloud fallback. The server does not accept caller-chosen URLs or voices.

The selected service defaults are `bm_george`, `en-gb`, four CPU intra-op threads
and one inter-op thread. For later voice auditions, the service accepts `--voice`
and `--lang`; the shipped phone label reflects the current George default. The
measured service generated a 9.259-second George clip in 1.612 seconds on the
implementation machine (warm request, speed 1.18). Speed varies by CPU and text.
Model/voice distribution and licenses are documented by
[Kokoro ONNX](https://github.com/thewh1teagle/kokoro-onnx).

Reproduce the HTTP and browser checks with `cargo test -p ayeaye --test speech`
and `node crates/ayeaye/tests/butler-speech.mjs` (set `AYEAYE_PLAYWRIGHT` to an
installed Playwright module and `AYEAYE_CHROMIUM` if Chromium is elsewhere).
`AYEAYE_REAL_WAV=/absolute/path/to/a/service-generated.wav` additionally exercises
that real sample through the shipped UI's audio path; screenshots can be retained
with `AYEAYE_SCREENSHOTS=/output/directory`.

## Desktop app

`ayeaye-desktop` is a native window onto a daemon's `/desktop` page, with the
tray, notifications and terminal launching that a browser tab cannot do.

### Build it

`desktop/` is its own Cargo workspace on its own toolchain: tauri-cli 2.12
needs Rust 1.90, while the daemon's floor stays at 1.88.
`desktop/rust-toolchain.toml` pins 1.90, so rustup picks it up inside
`desktop/`. You need:

- **Linux:** the webkit2gtk-4.1 and libsoup3 development packages, plus GTK 3
  and libayatana-appindicator (Arch: `webkit2gtk-4.1 libsoup3
  libayatana-appindicator`; Debian/Ubuntu, untested here: `build-essential
  libwebkit2gtk-4.1-dev libsoup-3.0-dev libayatana-appindicator3-dev
  libxdo-dev`).
- **macOS:** the Xcode Command Line Tools (`xcode-select --install`).
- **Both:** the Tauri CLI, installed from inside `desktop/` so that it builds
  on the pinned toolchain: `cd desktop && cargo install tauri-cli --version '~2.12' --locked`.
  Moving to a newer tauri-cli may mean raising the pin too.

Then, on each platform:

```sh
cook desktop-bundle     # or: cd desktop && CI=true NO_STRIP=true cargo tauri build
```

The bundles land in `desktop/target/release/bundle/`:

- Linux: `appimage/ayeaye_<version>_amd64.AppImage` and `deb/ayeaye_<version>_amd64.deb`.
- macOS: `dmg/ayeaye_<version>_<arch>.dmg`, built for the Mac you build on.

Install the .deb with `sudo apt install ./ayeaye_<version>_amd64.deb`. The
AppImage needs no install: `chmod +x` it and run it.

`NO_STRIP` works around linuxdeploy's strip, which cannot read current
distros' libraries. `CI` skips the .dmg's Finder layout script, which times
out over ssh. Nothing is signed or notarized, and there is no auto-update.

**First launch on macOS.** The app is unsigned, so Gatekeeper refuses a
downloaded copy, calling it "damaged" or from an unidentified developer.
Drag `ayeaye.app` into Applications, then clear the quarantine flag once:

```sh
xattr -dr com.apple.quarantine /Applications/ayeaye.app
```

A copy you built yourself, or copied over ssh, carries no quarantine flag and
opens as is.

**AppImage notes.** If AppImageLauncher is installed, its integration can
hold the first start for 20 s or more. `APPIMAGELAUNCHER_DISABLE=1` skips it.
Terminals started from the AppImage inherit its bundled environment
(`PYTHONHOME`, `LD_LIBRARY_PATH` and more). kitty fails under it, and an
editor's Python and Perl plugins can too. Until that is fixed, set `terminal`
to ghostty or foot, or use the .deb.

### First run

The first window asks for a **daemon URL** (e.g. `http://cachy:8765`) and its
**token**, the contents of `~/.local/state/ayeaye/token` on that daemon's
host. The token is kept in the system keychain (Secret Service on Linux,
Keychain on macOS). Next time, the page fills in the last daemon and lists
every daemon you have used: leave the token empty, or click a daemon in the
list, to reconnect with its saved token.

### Settings

Optional settings live in `settings.json` in the app's config directory:
`~/.config/dev.ayeaye.desktop/` on Linux and
`~/Library/Application Support/dev.ayeaye.desktop/` on macOS. Every key is
optional, and unknown keys are ignored:

| Key | Value | Default |
|---|---|---|
| `terminal` | the terminal program and its arguments, split like shell words (`"wezterm start --"`) | `$TERMINAL`, then the first of ghostty, kitty, alacritty, gnome-terminal; on macOS then iTerm or Terminal |
| `editor` | the editor for Ctrl-I drafts, split like shell words (`"code -w"`) | `$VISUAL`, then `$EDITOR`, then `nvim` |
| `hosts` | daemon host name → tuios host name, or `"local"` | the same name |
| `ssh` | tuios host name → ssh alias (`name` or `user@name`) for a shell there | the host's tuios address |
| `hotkey` | the global show/hide key (`"Super+Shift+A"`) | Ctrl+Alt+A (Cmd+Option+A on macOS) |

The keyboard bindings are listed under [Desktop keys](#desktop-keys).

### Tray and hotkey

`ayeaye-desktop` keeps running in the tray: closing the window hides it there,
and Quit is in the tray menu. Ctrl+Alt+A (Cmd+Option+A on macOS) shows the
window, or hides it when you are looking at it. Change the key with `hotkey` in
`<config dir>/dev.ayeaye.desktop/settings.json`, e.g. `{"hotkey": "Super+Shift+A"}`.

On Wayland that hotkey is only global for X11 windows, so bind your compositor
instead: `ayeaye-desktop --toggle` toggles the running window the same way, and
a plain `ayeaye-desktop` shows it (only one ever runs). In niri, inside `binds {}`:

```kdl
Ctrl+Alt+A { spawn "ayeaye-desktop" "--toggle"; }
```

With the AppImage, spawn its path in place of `ayeaye-desktop`. A second
launch hands its arguments to the running copy and exits.
