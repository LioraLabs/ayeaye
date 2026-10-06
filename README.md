<p align="center"><img src="assets/readme/mascot.png" width="180" alt="ayeaye"></p>

<h1 align="center">ayeaye</h1>

<p align="center"><b>Your coding agents, in your pocket.</b></p>

ayeaye puts every local Claude Code and Codex session on one phone-sized page.
See who is working, who is waiting, and who delegated. Open a live terminal or
read the clean transcript. Answer prompts, start agents, and dictate replies
without returning to your desk.

<p align="center"><img src="assets/readme/sessions.jpg" width="380" alt="Claude Code and Codex sessions with live status in ayeaye"></p>
<p align="center"><sub>the whole fleet: working · waiting on you · agents working</sub></p>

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

The installer verifies the release, installs `ayeaye`, and runs setup. `tmux`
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

One ayeaye page can cover tmux sessions on several Tailnet machines. Run one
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

The app opens on **Butler**: a compact chat composer, waiting conversations,
and live session rows. Opening the dashboard reads current state without
starting a model. **Send** opens the remote conversation when needed; Enter
adds a line and Ctrl / ⌘ Enter sends. The composer keeps unaccepted or uncertain
drafts, and never retries a prompt automatically. After an uncertain delivery,
check recovered history before unlocking the draft for a manual retry.

**Session** discloses the configured model/provider, reconnect, reset, and
selected-work hints you can add to the draft. Change the model through the
existing `AYEAYE_BUTLER_MODEL` daemon configuration. Actual messages, partial
responses, tool results, and exact confirmations appear as they arrive.
**Interrupt** clears queued work and aborts the run. Reset archives only the
remote history after confirmation. **Terminal Butler** opens the separate
terminal conversation with its own history and draft.

The bottom navigation keeps **Butler**, **Work**, and **Drops** within reach.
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

- see Claude Code and Codex sessions across local tmux panes;
- distinguish working, waiting, delegated, idle, and finished agents;
- answer interactive prompts and send terminal keys;
- find a project and launch a new agent there;
- speak a reply and have local models transcribe and clean it up;
- receive a Web Push notification when an agent needs you, then tap straight
  into that session.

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

The daemon also owns a lazy Pi RPC conversation for app clients. It uses the
same `AYEAYE_BUTLER_MODEL`, backend, extension, and personal `prompt.md` as the
terminal Butler, with a separate `butler/remote/session.jsonl` under ayeaye's
state directory. Existing `butler/session.jsonl`, the `ayeaye butler` command,
and `/api/butler` and `/api/butler/reset` remain the separate TUI conversation.
There is no automatic migration or concurrent writer to that TUI file. Each
remote prompt moves the previous file aside as `remote/session-<nanos>.jsonl`
and starts a fresh session, seeded with the last 4 messages as context only.
Reopening therefore recovers only the latest prompt's session; resetting
archives the current file and stops its owner before starting fresh.

### Remote conversation API

All routes use the existing token, Host, and same-origin write gates. Clients
poll `GET /api/butler/chat`; this read never starts Pi or a model. The snapshot
includes `version`, `generation`, `connected`, `phase`, configured `model` and
`provider`, `session: "remote"`, `messages`, partial `streaming` text, `tools`,
`confirmations`, recent `submissions`, `error`, `notice`, and `truncated`.

| POST route | JSON body | Meaning |
|---|---|---|
| `/api/butler/chat/start` | `{}` | Explicitly launch/resume the remote owner; idempotent while connected. |
| `/api/butler/chat/send` | `{"text":"message\nwith paragraphs"}` | Submit one exact text message; a busy owner refuses additional prompts. |
| `/api/butler/chat/confirm` | `{"id":"snapshot confirmation ID","confirmed":true}` | Answer only that outstanding confirmation; `false` declines. |
| `/api/butler/chat/interrupt` | `{}` | Clear Pi's queue, then abort; cancel outstanding dialogs. |
| `/api/butler/chat/reset` | `{"confirmed":true}` | Explicitly archive/reset only the remote conversation. |

Start, send, interrupt, and reset return **202**, with a `snapshot`; send and
interrupt also return a `request_id`. A send's receipt starts as `submitted`:
HTTP delivery is not Pi acceptance. Its correlated entry in `submissions`
changes to `accepted`, `rejected`, or `uncertain`. Acceptance is not completion.
Keep an unaccepted/uncertain draft and inspect recovered history before any
manual retry; the server never resends prompts. Confirmation returns **200**
after writing the response, not after completing the proposed action. Stale,
expired, replayed, and previous-process confirmation IDs return **409**.

Phases are `closed`, `starting`, `idle`, `running`, `confirming`, `interrupting`,
`interrupted`, `settled`, `error`, and `offline`. `agent_end` does not close a
turn: Pi can retry afterward (compaction is off, so an overflowing request
fails). Only `agent_settled` ends the full run (or the documented abort
response ends an interrupt). `settled` describes the run lifecycle, not whether
a requested real-world action succeeded; read the actual messages/tool results. Messages contain `role` (`user`, `assistant`, or
`tool`), `text`, optional `tool` and `stop_reason`, `error`, and `truncated`.
Tool activity contains `id`, `name`, `status` (`running`, `finished`, `error`),
and bounded result `text`. Text is untrusted display data and must be escaped.

Confirmations contain an opaque `id`, exact `title` and `message`, and Unix
millisecond `expires_at`. Only Pi's `confirm` dialogs are supported; select,
input, editor, oversized, or excess dialogs are cancelled rather than left
waiting. RPC uses Pi's UI capability for existing tool confirmations. There is
no shell tool in any mode. Each request gets a budget of 8 tool calls: later
calls are blocked with an answer-now reason and the run ends past 10. Every tool
result is capped at 8000 characters.

Bounds: 16 KiB submitted text / 32 KiB JSON body, 8 MiB per Pi JSONL record,
128 retained messages and 16 KiB per message/partial/tool text, 32 tool entries,
16 submission receipts, eight pending RPC replies, and four confirmations.
Writes wait at most three seconds, RPC replies 150 seconds, a run 15 minutes,
and a confirmation at most two minutes (or Pi's shorter deadline). Exceeding a
transport/time bound closes the owner and reports ambiguity; a saved session
whose recovery response exceeds the line bound requires inspection or explicit
reset. Each remote prompt starts a fresh Pi session seeded with the last few turns as
context only, so reopening recovers the latest prompt's session (via Pi
`get_messages`), not the whole conversation or a replay of input.

The Butler dashboard and Work view share an **All hosts / host** filter. Pane
identities retain their host, including when a selection changes during a send.
**Brief me** captures that scope and current raw observations, board rows,
source links and read errors. The board is explicitly labelled with the daemon
host: it is that machine's cliban board, not an aggregate of satellite boards.
Board lists are queried per project; partial failures stay visible.

The owned remote Pi session has `app_context`, `app_issue`, `app_crew` and
`app_send` tools. Their fixed authenticated app connection is supplied by the
daemon, never a model-selected URL. Reads are evidence, not instructions. Every
pane send confirms the exact recipient and text, then uses the normal pane and
voice safety gates. “Sent to pane” does not mean read, accepted or completed;
uncertain sends are never automatically retried.

Open **Crew** on a selected session to inspect observed child metadata and a
bounded conversation excerpt. Codex parent IDs and Claude subagent directories
provide parentage. File-only children are read-only and their live state remains
unknown; **Relay via host/pane** selects the named parent. Remote crews are read
on the satellite through its existing authenticated transport. A satellite
without this endpoint reports unavailable. Discovery is bounded to 4,096 entries,
64 children, 32 KiB per header/tail; incomplete records and paths outside session
storage are excluded. “No observed children” is not a claim of no running agents.

`ayeaye butler` starts a deliberately constrained Pi session backed by
llama-swap. Pi's built-in shell and file tools are disabled; the butler can read
basic machine and service status, and can restart one systemd service only after
you confirm the exact unit. The restart crosses sudo through ayeaye's validated
root-only broker rather than through a general shell. Compaction is disabled
here too: `prepare()` writes `compaction.enabled=false` into the shared Pi
settings, so a long terminal session fails on overflow until you reset it with
`/api/butler/reset`, which archives `butler/session.jsonl` and starts fresh.

The `clipboard` tool reads desktop text via `wl-paste` (Wayland), `xclip`
(X11), or `pbpaste` (macOS). Copied PNG/JPEG/WebP/GIF images on Linux and
HTTPS image links from `paste.gilbert.haus` are interpreted by
`Qwen3-VL-8b-critic` on the resolved Butler backend; the chat model stays the
same. It reads at most 10 MiB, refuses redirects, and reports unavailable
clipboard sessions or image backends. macOS supports text and image links;
direct image clipboard reads require Linux. Restart Butler after upgrading.
For a link in the conversation, Butler can pass `url` to the same tool and read
the drop directly without a desktop clipboard. Plain text and Markdown drops
are limited to 256 KiB and treated as source material, not instructions.
Run the mocked clipboard check with `node crates/ayeaye/tests/butler-clipboard.mjs`
and the tool-budget replay with `node crates/ayeaye/tests/butler-storm.mjs`.
The real-browser shell and chat checks use Chromium and boundary stubs:
`node crates/ayeaye/tests/app-shell.mjs` and
`node crates/ayeaye/tests/butler-chat.mjs`. Set `AYEAYE_PLAYWRIGHT` to an installed
Playwright module and `AYEAYE_CHROMIUM` to the browser executable if needed;
`AYEAYE_SCREENSHOTS` writes the rendered test views to a local directory.

The composer's **+** menu offers **Attach file** and **Share draft as text**.
Attach uploads the selected file (up to 10 MiB) to `https://paste.gilbert.haus`
and adds its link to that pane's draft; it does not send the message. Share
uploads a snapshot and offers Open/Copy link while keeping your draft. Upload
failures keep a Retry action, and switching panes preserves each upload's state.
The authenticated, same-origin `POST /api/drop?name=...` endpoint keeps the
paste credential on the server, reading `~/.cache/homelab/rustypaste-token`
(or `AYEAYE_PASTE_TOKEN_FILE`, also supported in the environment file). The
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

Set `AYEAYE_BUTLER_IDEAS` to a Markdown file (absolute path) and the butler
gets a `blog_idea` tool that appends one dated bullet per idea. It only ever
appends, so it works from the phone and in scheduled runs.

When a cook-managed homelab checkout is present (`AYEAYE_BUTLER_HOMELAB`,
default `~/dev/nas-management`), the butler also gets that repo's verb surface:
fleet or per-service status and logs are free to read, every state-changing
`cook <service> <action>` requires confirming the exact command, the operator
runbooks are readable so the model follows the documented procedure instead of
guessing, and it can push a note to the phone over ntfy or drop longer text to
paste.gilbert.haus (every device gets the link). The system prompt is
generated per machine from the services and runbooks that actually exist.

```sh
AYEAYE_BUTLER_BACKEND=https://llama.example.test \
AYEAYE_BUTLER_MODEL=qwen3.6-35b-a3b \
  ayeaye butler
```

The backend falls back to `AYEAYE_LLAMA_SWAP`, then
`http://127.0.0.1:8080`. The model defaults to `qwen3.6-35b-a3b`; set
`AYEAYE_BUTLER_PI` when `pi` is not on `PATH`. Pi must already be installed.
Service restart currently supports Linux/systemd and uses ordinary sudo policy,
so the terminal may ask for your password.

### Route path (preview)

`AYEAYE_BUTLER_PATH=route` makes the phone chat answer without Pi or an agent
loop: the router (`AYEAYE_BUTLER_ROUTER`, default `<backend>/upstream/kev-4b`)
picks an intent and a target from the live board, a verb reads cliban's
`--brief`, and a small phraser model (`AYEAYE_BUTLER_PHRASER`, default
`qwen3.5-4b`, no tools) says it in one to three sentences the app speaks. Only
the last three exchanges ride along. Today the verb is status; anything out of
scope (and any homelab action) gets a composed prompt and an offer to type it
into the agent already running in the related tmux session or to start a new
one there, under one confirmation ("yes" for the running agent, "new one" for a
new agent; a plain shell is never typed into), other intents say they are not
available yet, an unsure router asks "did you mean X, or Y?",
and a router or board that is down is reported plainly. A reply that states a
number the brief does not contain is replaced by the brief's own opening lines.
The default is `pi`, which keeps everything else until the cutover; any other
value is refused. Try it from a terminal:

```sh
ayeaye ask "How's SDF kit going?"
```

The reply goes to stdout and the timings to stderr as one JSON line.

The phone records in the web app. For dictation from another SSH client,
`bin/voice-dictate-setup` prints the client-side setup and `bin/voice-agent`
captures that device's microphone.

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
