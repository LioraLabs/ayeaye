# Butler answer audit

What Butler actually says, verb by verb, measured against what a good spoken
answer would contain. Run on 2026-10-06 against the installed ayeaye 0.6.3
(route, act, phrase: Kev-4B router, qwen3.6 phraser) with live data: the
cliban board, the daemon's `/api/overview` on archbtw (workmac was offline:
"peer connection timed out after 5s"), and `cook fleet` in the homelab
checkout.

## Method

- 76 utterances, 3 to 6 per built intent, through `ayeaye ask "<utterance>"`
  (reply on stdout, trace on stderr). Writers only propose; nothing was
  confirmed.
- Each brief was checked against its source: `cliban ... --brief` and
  `--json`, `GET /api/overview`, `/api/crew`, `cook fleet`.
- Where a reply looked like the brief's lead rather than a phrased answer,
  the phraser was called directly with the same system prompt, the same
  user message shape and `temperature: 0` to see the draft it threw away.
- The bar for every verb is Alex's: "how is sdfkit going" should not be the
  board count; it should be "you have two claudes on it, one merging the
  extension work, one waiting on you; seven tickets are blocked behind the
  std migration". A good answer names what is happening, who is doing it,
  and what needs the user, from every source that knows, in two or three
  sentences that sound right read aloud.

## Cross-cutting findings

These hit every verb and are worth more than any single verb's fix.

### 1. "I couldn't list the panes on workmac" on every answer (confirmed)

Every reply in the run except the unbuilt intents, the target asks and the
schedule stub ended with "I couldn't list the panes on workmac, so this may be
incomplete": board status, ticket moves, blog ideas, the fleet check that had
just said workmac is unreachable.

Cause: the pipeline lists candidates for the union of every verb's target
kinds before routing (`candidates(..., &kinds())` in `verbs/mod.rs`), so the
pane listing always runs, and `incomplete(failed)` is appended to whatever the
routed verb said, whether or not it read panes. It also lands after a
writer's "Say yes to ..., or no to cancel.", so the last thing heard before a
confirmation is noise. `needs_me` says it twice: its brief's own first line
is "Couldn't read panes on workmac." and the suffix repeats it.

Fix: the richer project-status work already being built keeps a failed
candidate source only when the routed intent's `target_kinds` include its
kind, which removes the pane noise from board, blog, phone and ticket
answers. What it leaves open:
- Never append the warning after a writer's readback question. Writers whose
  kinds include pane (`tell_agent`, for one) would still get it after "Say
  yes ... or no to cancel."; put a relevant warning before the question.
- Say an offline host once, as a fact ("workmac is offline"), not as an
  apology on each answer.
- `needs_me` says it twice (its brief line and the suffix); it should say it
  once.

### 2. A counted number throws the whole answer away, silently

`finish` keeps a draft only if every number in it appears in the brief
(`grounded`, which also reads number words: "five" is 5). The phraser
naturally counts lists ("There are five Claude agents waiting for you"), and
no brief states the count, so the draft is rejected and the brief's first two
lines are spoken instead. Reproduced with the `needs_me` brief: of three
drafts, the one that counted ("five") would be rejected; live, three of five
`needs_me` replies were the lead. The lead is often the worst possible
answer: for `needs_me` it opens with the unread-host line, then one waiting
pane, with no full stop before the suffix ("... 11m ago I couldn't list the
panes ...").

Fix: every brief states its own counts on its first line ("5 agents waiting
for you, 9 tickets in review, 2 agents working"), so counting is copying.
`lead` skips "Couldn't read ..." lines and ends with a full stop.

### 3. Nobody can see why an answer was replaced

The trace has `phrase_ms` and `phrase_error` but not the brief, the draft,
or whether the draft was rejected. A grounding rejection looks exactly like
a phraser that chose to be terse. This audit had to rebuild briefs by hand.

Fix: the trace carries `brief` (capped) and, when `finish` falls back, the
rejected `draft` and the number that failed. `ayeaye ask` already prints the
trace, so this is the audit tool.

### 4. The phraser talks about "the brief"

Three replies broke the system prompt's "never mention the brief": "The
brief does not state whether the codex in ayeaye finished", "The provided
brief contains technical commit logs ...", "The brief indicates there are
four problems ...". Each was a question the brief could not answer.

Fix: reject a draft that says "brief" (falling back like an ungrounded one),
and give the verbs the facts those questions needed (see `agent_recap` and
`fleet_health` below).

### 5. Spoken forms

Leads and briefs carry text forms that read badly aloud: "12m ago", "1h
ago", full ticket keys, a paste URL, a commit SHA and "## Files" (from a
log line). The phraser expands most of these when its draft survives; the
lead fallback speaks them raw.

Fix: write briefs in spoken form where a verb owns the text ("12 minutes
ago", "ticket 123" when the project is clear), and strip markdown headings,
SHAs and URLs from any line that may become a lead.

### 6. The issue shortlist only knows open tickets

Issue candidates are the in-progress, in-review and blocked tickets. A ticket
named by key or number that is done or in the backlog cannot be a target, and
Kev picks the nearest open one instead, confidently: "bump 42 to high
priority" went to the ticket numbered 157 at 0.97; "what changed on
AYEAYE-148" (done) went to the whole AYEAYE project at 0.34 and, because
`what_changed` may run untargeted, was answered without asking.

Fix: a key or number said aloud is resolved against the board directly
(`issue show`) and offered as a candidate whatever its status. An intent
that can run untargeted (`what_changed`) or that acts on a target
(`homelab_action`) takes an unsure target without asking; with an unsure
target it should run untargeted or ask, not take the low-confidence pick.

### 7. Router misroutes seen in the run

- "close out issue 122" went to `edit_issue` (0.85), though "close out issue
  119" is a `move_issue` catalog example.
- "type continue into the sdfkit pane" went to `answer_prompt` (0.90), though
  it is a `tell_agent` catalog example.
- "what should I look at today" asked "a list of tickets, or what's waiting
  on you?" (`find_issues` 0.56); it is the `needs_me` briefing.

Fix: add these as minimal pairs to the router's eval and training set. The
first two will matter as soon as those intents stop answering "I can't do that
from here yet".

### Unbuilt intents

`find_issues`, `edit_issue`, `agents`, `answer_prompt`, `stop_agent` and
`clean_up` all answered "I can't do that from here yet." They are being built
now and were not audited further. `schedule` answers "Scheduling isn't
available yet.", which is honest. `choose` only answers Butler's own "A, or
B?" and has no answer of its own to audit; the asks it follows are judged
under the verbs that raised them.

## Per verb

### status

Heard:

| Said | Reply (suffix dropped) |
|---|---|
| how is sdfkit going | "Project SDFKIT, sdfkit. 94 issues: 1 in progress, 24 in backlog, 69 done." (first run, the lead); later runs: "... one issue regarding public extension examples is in progress. Several other tasks are blocked, including work on the raymarcher and material migration." |
| how's the ayeaye project coming along | 139 issues, 113 done, 8 in progress, 7 in review, 11 in backlog; "the most recent updates involve listing tickets by status and closing agent panes". |
| where does AYEAYE-152 stand | "in progress with high priority. It is claimed by session 6dbab6eb and has no open blockers." |
| status of the butler answers worth hearing milestone | open, 8 issues, 7 in progress, 1 in backlog. |
| rundown of the deadwood checkout | 110 issues all done, newest change a day ago. |
| how's loom doing | all 44 done, last change ten weeks ago. |

Grounded: yes, every figure matches `cliban project|milestone|issue show
--brief`.

Bar: what is moving, who is moving it, what is stuck, what needs the user.
For sdfkit at the time: one ticket in progress (the public extension
example), seven blocked behind the std migration, a claude in the sdfkit
session delegating to background agents after merging the depth-outputs
ticket, nothing waiting on the user; 39 sdfkit tickets finished in the last
day.

Gaps:
- No agents. The sdfkit claude (delegating, last said "SDFKIT-86 is merged")
  is invisible to a status question.
- No "done today": the board brief has only the newest change.
- A ticket's status names its claimant as "session 6dbab6eb", which means
  nothing aloud. What it should say is which agent pane is on it, or "an
  agent" when none can be matched.
- The spec gist is in the ticket brief but the phraser drops it; for "where
  does X stand" the one-line what-it-is matters.
- The first sdfkit answer was the bare lead (finding 2).

Fix: the richer project, milestone and checkout status already being built
covers agents, recent change and waiting-on-you. Not covered there: the
single-ticket brief (claimant as an agent or person, not a session id; the
pane working it; the latest log line in spoken form).

### needs_me (the briefing)

Heard: "what needs me", "any agents stuck waiting for me", "what's in review
that I should look at" all got the lead: "Couldn't read panes on workmac.
Waiting for you: claude agent in ppu-toys session, window 1, 11m ago".
"brief me" and "anything waiting on me": "several Claude agents waiting for
you ... the most recent in the ppu-toys session eleven minutes ago ...
multiple items in review, including AYEAYE-123 and PPU-158."

Grounded: the waiting panes and review list match the overview and
`issue ls -s in-review`. Two things the brief claims to carry are wrong:
- "Finished in the last day" is nearly always empty on a busy board (the
  run's 40 lines held at most one completion out of 57 tickets finished that
  day). The verb reads `activity --since 1d --limit 0 --brief` and keeps
  "was completed" lines, but the 40-line cap is cliban's own `--brief`
  output, not ayeaye's BRIEF_LINES, and the day held 1,426 events.
- Agents that are `delegating` or `running` are dropped. Only `working`
  agents are listed as busy; at the time two claudes were delegating (the
  sdfkit one and this milestone's orchestrator), and neither was mentioned.

Bar: "Five agents are waiting for you: the ppu.toys claude made the site
installable and wants you to test sign-in on iOS; the dev claude wrote your
summary notes. Nine tickets are in review, the newest the on-screen keyboard.
Two claudes are busy, on sdfkit and ayeaye. 57 tickets finished today, 39 of them sdfkit."

Gaps:
- Waiting panes carry no "last said", so the user hears where but not what
  for. What an agent handed back is the whole point of "waiting for you".
- No counts on the first line, so counted drafts are thrown away (finding 2).
- Review list: 9 tickets, 4 of them three or more weeks old; no hint that
  most are stale.

Fix: read completions from `activity --json --limit 0` filtered to moves to
done; treat `delegating` and `running` as busy; give each waiting pane its
last-said gist; put counts first ("5 waiting, 9 in review, 2 busy, 57 done
today"). None of this is covered by the work in flight: the richer status
covers waiting-on-you per project, not the briefing.

### what_changed

Heard: three of six replies began "There have been fifteen changes" (another
said "15 changes in the last few hours"); "what changed
today" listed six ticket keys that had "updates to files and plans"; "what's
been happening on sdfkit" did name SDFKIT-86 completed and SDFKIT-82 in
progress; "what happened on the butler answers worth hearing milestone"
answered "I do not know ... The provided brief contains technical commit
logs"; "what changed on AYEAYE-148" spoke a raw log line with a SHA and
"## Files".

Grounded: no. "15 changes since 1d" is cliban's default page, not the count:
the verb passes no `--limit`, and the day held 1,426 events. The spoken
"fifteen changes today" is false.

Bar: what moved, not what was written. "Today 39 sdfkit tickets and 18
ayeaye tickets finished, among them the depth outputs and the tuned router;
seven new tickets started on Butler's answers. Nothing new is blocked." Logs, plan writes,
claims and edits are agents' working notes, not changes worth hearing.

Gaps: wrong count; noise events crowd out status moves; milestone scope
answers with log lines; a done ticket cannot be scoped (finding 6).

Fix: read `activity --json --limit 0` and summarise it in the verb: counts of
finished, started, sent to review, newly blocked and created, grouped by
project; name the finished ones; drop log, plan, files, claim and edit events
unless the scope is one ticket, where the latest log line is the news. Not
covered by any work in flight.

### agent_recap

Heard: "fill me in on the claude in ppu toys" gave a good three-sentence
recap (made the site installable, uncommitted, test iOS sign-in and sound);
"what's the sdfkit agent doing" and "what is the agent in ayeaye window 5 up
to" were accurate. "did the codex in ayeaye finish" got "The brief does not
state whether the codex in ayeaye finished ... live deployment is blocked."
"catch me up on the claude in the dev session" was right.

Grounded: yes, against the card's `last` and the pane screen.

Bar: the state in words that answer "did it finish", what it last said, what
it wants from the user, the ticket it is on.

Gaps: the brief's state line is the raw word ("waiting, 1d ago"); the
phraser does not know that `waiting` means it finished its turn and handed
back. Same for `delegating` (it is waiting on its own background agents) and
`running` (a tool call is out).

Fix: the recap brief spells the state out ("finished its turn and is waiting
for you, since a day ago"; "waiting on 7 background agents of its own").
The `agents` listing being built will need the same words, so they belong in
one shared place. Not covered by the work in flight.

### crew

Heard: "how many helpers does the ayeaye window 5 agent have running" got
"There are 24 subagents running"; "what are the subagents under the sdfkit
claude doing" got "56 subagents ... most are observe-only ... some stale";
"list the child agents on the ayeaye claude" rightly asked which of two
ayeaye claudes.

Grounded: the count is right but "running" is not. The reply said 24; a read
of `/api/crew` a few minutes later showed 26 children under the ayeaye
window 5 claude (the count moved in between), 12 of them stale, every state
"unknown" and every conversation empty.

Bar: "Seven helpers are active, one per ticket; twelve finished earlier."
What each is on.

Gaps: the header counts stale children as running; "observe-only (file only,
no direct messaging)" is repeated on every child line and the phraser
repeats it; with empty conversations nothing says what a child is doing.

Fix: lead with "N active, M stale", say observe-only once, and when the
conversation is empty fall back to what identifies the child's work (its
working directory or worktree branch). Not covered by the work in flight.

### tell_agent

Heard: "tell the claude in ppu toys to commit what it has" proposed sending
"commit what it has"; "tell the codex in ayeaye to push its branch" proposed
"push its branch"; "ping the claude in dev and ask for a summary" proposed
sending "ask for a summary".

Bar: the message as the agent should read it, and a readback that says what
state the agent is in ("it's waiting on you" or "it's busy, this will queue").

Gaps: "ask for a summary" is sent literally, so the agent is told to ask for
a summary. Third-person leftovers ("what it has", "its branch") read oddly to
the agent. The readback has no state, and the unread-host suffix follows the
question (finding 1).

Fix: turn "ask (it) for X" into "Please give me X", and "it/its" into
"you/your" in the message. Add the pane's state to the readback. Not covered
by the work in flight.

### move_issue

Heard: "approve AYEAYE-123", "put 80 back in progress", "move the bearer key
ticket to done", "mark SDFKIT-82 in review": all proposed the right move
with key, title, from and to. "close out issue 122" was misrouted (finding 7).

Bar: met. The readback reads the full key; "ticket 123" would be enough once
the project is clear.

Fix: only the cross-cutting ones (finding 1 suffix after the question,
finding 7 misroute).

### capture_issue

Heard: "file a bug on ayeaye, butler says couldn't list the panes on workmac
on every answer" proposed a good title; "add a ticket to sdfkit about the
raymarcher being slow on the knight scene" proposed "The raymarcher being
slow on the knight scene"; "new ticket please, rename the settings page" asked
"AyeAye, or Git Canvas?"; "file an urgent bug for car mode, the mic button
sticks" asked "Cliban, or Deadwood?".

Bar: the title as a ticket title, the project, and any priority or milestone
said.

Gaps: titles keep the "about the ... being" phrasing; "urgent" and "car mode"
(a milestone) are lost, and the milestone name sent the project ask to two
unrelated projects.

Fix: spoken priority and milestone are covered by the edit_issue work. Not
covered: rewrite "X being slow" into a title ("Raymarcher slow on the knight
scene").

### spawn_agent

Heard: "get a codex going on AYEAYE-80" proposed a good task from the
ticket's spec; "start claude on cook to fix the flaky test" proposed the task
"Start Claude on the Cook project to fix the flaky test."; "fire up claude on
sdfkit and have it profile the raymarcher on the knight scene" asked "Did you
mean sdfkit, or sdfkit?"; "launch a codex agent in the loom checkout" asked
"loom, or loom-playground?" although the user said "the loom checkout".

Bar: one question at most, and a task that is the work, not the command.

Gaps: the composer restates the spawn request as the task, so the new agent
is told to start Claude. A project and its same-named checkout are offered as
two options with the same spoken name. An exact checkout name still triggers
the sibling ask.

Fix: the composer drops the "start/fire up/launch an agent on X" clause from
the task; the target ask collapses a project and the checkout it maps to into
one option; an exact checkout name said aloud is chosen without the sibling
ask. Not covered by the work in flight.

### blog_idea

Heard: "idea for a post, why I stopped using agent loops" proposed "why I
stopped using agent loops" (good); "jot down a blog thought about local
models being enough for a home assistant" proposed the whole sentence,
"jot down a blog thought about" included; "here's a ramble for the blog
about kanban for agents" proposed saving the whole utterance, "here's a
ramble for the blog about" included (suffix present).

Fix: strip the "jot down a blog thought about" family of lead-ins the way
"idea for a post" is stripped. Not covered by the work in flight.

### push_phone

Heard: "buzz my phone with remember to buy milk" answered "I can't do that:
I didn't catch what to send." "send that over to my phone" with no earlier
turn said the same, correctly. "send this to my phone: the wifi password is
on the fridge" worked: "Push "the wifi password is on the fridge" to your
phone?" (suffix present, after the question).

Gaps: what to send is found only after a colon, "saying", "that says" or "that".
Speech has no colons, and "with" is the usual way to say it.

Fix: accept "with", "to say" and "telling me to" as separators. Not covered by
the work in flight.

### drop

Heard: "what did I copy last" got "You copied a link to a video file from
your desktop clipboard. The link is https://paste.gilbert.haus/...mp4."
"look at the thing I just pasted" got "I cannot view or access external
links, videos, or content from the clipboard." "read my clipboard" got "I
cannot access your clipboard or view external links. I do not have the
ability to read from your device's clipboard." (suffix present), which is
false: Butler reads the clipboard, the phraser just refuses.

Grounded: the clipboard did hold that link. The second reply is the phraser
refusing because the brief was a bare URL marked as untrusted text.

Bar: "Your clipboard has a link to an mp4 video on your paste site. I can
read text and look at images, not videos."

Fix: when the drop is a link to a type the verb does not read, the brief says
so in words (type, where it lives) and no URL is spoken. Not covered by the
work in flight.

### fleet_health

Heard: "is everything green" got "No ... four problems ... twenty-nine checks
okay ... permission denied errors for specific Redis dump files and a
connection timeout to workmac". "is immich up": "Yes, immich is up." "can you
reach workmac": timed out after 5 seconds. "how's the homelab doing": same
problems, named authentik and paperless. "is the nas alive" answered with the
whole fleet. "is ollama down": "The brief indicates there are four problems
... It does not mention Ollama, so I do not know if it is down."

Grounded: yes, against `cook fleet` (the backup runs finished but logged
permission denied on two Redis dump files; everything else OK).

Bar: the asked thing first ("Yes, the NAS is up"), then what is wrong and
why it matters: "Last night's backups ran but skipped the authentik and
paperless Redis dumps: permission denied. Workmac is offline."

Gaps: a host or service that is not a known target ("nas", "ollama") gets
the whole fleet and no direct answer; the backup errors are spoken as
"errors" without saying the backups finished. Workmac's timeout is said by
the brief and again by the suffix.

Fix: when the target is unknown, say so first ("I don't have a service
called ollama") before the fleet summary; condense backup errors into "the
backup finished but skipped X". Not covered by the work in flight.

### homelab_action (a handoff)

Heard: "show me the caddy logs", "restart immich" and "run the backup
runbook" each proposed starting a claude in nas-management with tasks like
"The user wants to restart the immich service." and "Execute the backup
runbook for the backup target."

Bar: reading logs is a read and should not need an agent; a restart is one
cook command with a yes. A handoff is right for a runbook.

Gaps: the composed task is third person ("The user wants ..."); "backup"
was taken as a service at 0.58 with no ask (the same low-confidence-target
problem as finding 6).

Fix: a read-only `cook <service> logs` path for log questions, a cook-action
writer with a readback for restart and status, and a composer that writes the
task as an instruction. Not covered by the work in flight.

### out_of_scope (a handoff)

Heard: "install ripgrep on this machine", "write me a haiku about autumn" and
"refactor the router module to use traits" all got "That's not something I
can do directly, and I couldn't tell which project to hand it to. Say it
again with the project's name ...".

Gaps: a haiku is not a project task; offering a handoff for chat is wrong.
"the router module" names a module that exists in ayeaye but nothing
matches it to the project.

Fix: say what Butler does for requests that are not coding ("I don't do
general chat; I can check your agents, your board and the homelab"), and
only offer a handoff for coding and shell requests. Not covered by the work
in flight.

### cancel

Heard: "forget it", "never mind" and "hold on, don't do that" with nothing
pending each answered "I can't do that from here yet."

Gaps: `cancel` has no verb; it is handled only while a confirmation is
pending. With nothing pending, the generic fallback says something false.

Fix: `cancel` with nothing pending answers "Okay." Not covered by the work in
flight.

### schedule

"remind me to stretch in an hour" and "show me everything I've set up for
later" and "delete the recurring weekly job" answered "Scheduling isn't
available yet." True, and the right answer until it is built.

## Fixes not covered by the work in flight

| Area | Fix |
|---|---|
| every answer | Never append an unread-source warning after a writer's readback (put it before the question); say an offline host once, as a fact; `needs_me` once, not twice. |
| every reader | Briefs state their counts first; `lead` skips "Couldn't read" lines and ends with a full stop. |
| trace | Carry the brief, the rejected draft and the failing number. |
| phraser | Reject a draft that mentions "the brief". |
| spoken form | Briefs in spoken form; no SHAs, markdown headings or URLs in a line that may be a lead. |
| targets | Resolve a spoken key or number against the whole board; an unsure target on an untargeted intent runs untargeted. |
| router | Add the three misroutes as minimal pairs to the eval and training set. |
| status (ticket) | Claimant as an agent or person, the pane working it, the latest log line spoken. |
| needs_me | Completions from `--json`; delegating and running count as busy; waiting panes carry last-said; counts first. |
| what_changed | Read every event, count and group status moves, drop working notes; the count must be the real one. |
| agent_recap | State words that mean something ("finished its turn and is waiting for you"), shared with the agents listing. |
| crew | Active versus stale in the header; observe-only said once; identify a silent child by its directory. |
| tell_agent | "Ask for X" becomes a request; third person becomes second; readback carries the pane's state. |
| capture_issue | Titles rewritten from "X being Y" phrasing. |
| spawn_agent | Task without the spawn clause; project and same-named checkout are one option; an exact checkout name skips the sibling ask. |
| blog_idea | Strip the "jot down a blog thought about" lead-ins. |
| push_phone | "with", "to say", "telling me to" as separators. |
| drop | Describe unreadable links in words; never speak a URL. |
| fleet_health | Answer the named thing first, even when it is unknown; summarise backup errors as "finished but skipped". |
| homelab_action | Read-only logs and status without an agent; restart as a cook writer; tasks written as instructions. |
| out_of_scope | No handoff offer for chat; say what Butler does. |
| cancel | "Okay." when nothing is pending. |

## Appendix: every utterance's route

The router's call for each utterance in the run: intent and target with their
probabilities, and total milliseconds.

| Said | Intent (p) | Target (p) | ms |
|---|---|---|---|
| how is sdfkit going | status (1.00) | project:SDFKIT (1.00) | 623 |
| how's the ayeaye project coming along | status (1.00) | project:AYEAYE (1.00) | 654 |
| where does AYEAYE-152 stand | status (1.00) | issue:AYEAYE-152 (1.00) | 509 |
| what's the status of the butler answers worth hearing milestone | status (1.00) | milestone:AYEAYE/Butler: answers worth hearing (0.99) | 486 |
| give me a rundown of the deadwood checkout | status (0.98) | checkout:deadwood (0.93) | 511 |
| how's loom doing | status (0.99) | project:LOOM (0.99) | 419 |
| what needs me | needs_me (1.00) | none (0.00) | 775 |
| brief me | needs_me (1.00) | none (0.00) | 701 |
| anything waiting on me | needs_me (1.00) | none (0.00) | 678 |
| any agents stuck waiting for me | needs_me (1.00) | none (0.00) | 622 |
| what's in review that I should look at | needs_me (1.00) | none (0.00) | 829 |
| what should I look at today | find_issues (0.56) | none (1.00) | 189 |
| what changed today | what_changed (1.00) | none (1.00) | 711 |
| what's been happening on sdfkit | what_changed (0.92) | project:SDFKIT (1.00) | 699 |
| anything new in the last few hours | what_changed (1.00) | none (1.00) | 612 |
| what happened on the butler answers worth hearing milestone | what_changed (0.83) | milestone:AYEAYE/Butler: answers worth hearing (1.00) | 549 |
| what changed on AYEAYE-148 | what_changed (1.00) | project:AYEAYE (0.34) | 759 |
| give me the changelog for this week | what_changed (1.00) | none (1.00) | 812 |
| fill me in on the claude in ppu toys | agent_recap (0.99) | pane:ppu-toys:1.98 (1.00) | 738 |
| what's the sdfkit agent doing | agent_recap (0.97) | pane:sdfkit:1.91 (1.00) | 625 |
| did the codex in ayeaye finish | agent_recap (0.99) | pane:ayeaye:1.85 (1.00) | 606 |
| catch me up on the claude in the dev session | agent_recap (0.98) | pane:dev:1.80 (1.00) | 636 |
| what is the agent in ayeaye window 5 up to | agent_recap (0.98) | pane:ayeaye:5.96 (0.99) | 682 |
| how many helpers does the ayeaye window 5 agent have running | crew (0.99) | pane:ayeaye:5.96 (0.98) | 617 |
| what are the subagents under the sdfkit claude doing | crew (1.00) | pane:sdfkit:1.91 (1.00) | 756 |
| list the child agents on the ayeaye claude | crew (1.00) | pane:ayeaye:2.88 (0.32) | 185 |
| tell the claude in ppu toys to commit what it has | tell_agent (0.98) | pane:ppu-toys:1.98 (1.00) | 250 |
| ping the claude in dev and ask for a summary | tell_agent (0.97) | pane:dev:1.80 (1.00) | 285 |
| type continue into the sdfkit pane | answer_prompt (0.90) | pane:sdfkit:1.91 (1.00) | 218 |
| tell the codex in ayeaye to push its branch | tell_agent (0.98) | pane:ayeaye:1.85 (1.00) | 278 |
| approve AYEAYE-123 | move_issue (1.00) | issue:AYEAYE-123 (1.00) | 227 |
| put 80 back in progress | move_issue (1.00) | issue:AYEAYE-80 (1.00) | 217 |
| close out issue 122 | edit_issue (0.85) | issue:AYEAYE-122 (1.00) | 217 |
| move the bearer key ticket to done | move_issue (0.99) | issue:AYEAYE-120 (1.00) | 222 |
| mark SDFKIT-82 in review | move_issue (1.00) | issue:SDFKIT-82 (1.00) | 236 |
| file a bug on ayeaye, butler says couldn't list the panes on workmac on every answer | capture_issue (0.94) | project:AYEAYE (0.99) | 241 |
| add a ticket to sdfkit about the raymarcher being slow on the knight scene | capture_issue (0.99) | project:SDFKIT (1.00) | 223 |
| new ticket please, rename the settings page | capture_issue (0.99) | project:AYEAYE (0.34) | 214 |
| file an urgent bug for car mode, the mic button sticks | capture_issue (0.98) | project:CLI (0.30) | 212 |
| fire up claude on sdfkit and have it profile the raymarcher on the knight scene | spawn_agent (1.00) | checkout:sdfkit (0.64) | 283 |
| launch a codex agent in the loom checkout | spawn_agent (1.00) | checkout:loom (0.99) | 219 |
| get a codex going on AYEAYE-80 | spawn_agent (1.00) | issue:AYEAYE-80 (0.99) | 827 |
| start claude on cook to fix the flaky test | spawn_agent (1.00) | project:COOK (0.87) | 475 |
| idea for a post, why I stopped using agent loops | blog_idea (0.99) | none (0.00) | 164 |
| jot down a blog thought about local models being enough for a home assistant | blog_idea (0.99) | none (0.00) | 169 |
| buzz my phone with remember to buy milk | push_phone (0.95) | none (0.00) | 158 |
| send that over to my phone | push_phone (0.99) | none (0.00) | 148 |
| what did I copy last | drop (0.94) | none (0.00) | 595 |
| look at the thing I just pasted | drop (1.00) | none (0.00) | 412 |
| remind me to stretch in an hour | schedule (1.00) | none (1.00) | 202 |
| show me everything I've set up for later | schedule (1.00) | none (1.00) | 268 |
| is everything green | fleet_health (0.98) | none (1.00) | 2776 |
| is the nas alive | fleet_health (0.99) | none (0.93) | 1433 |
| is immich up | fleet_health (0.99) | service:immich (1.00) | 608 |
| can you reach workmac | fleet_health (0.99) | host:workmac (1.00) | 410 |
| how's the homelab doing | fleet_health (1.00) | project:HOME (0.99) | 847 |
| is ollama down | fleet_health (0.99) | none (0.60) | 796 |
| show me the caddy logs | homelab_action (1.00) | service:caddy (1.00) | 421 |
| restart immich | homelab_action (1.00) | service:immich (1.00) | 344 |
| run the backup runbook | homelab_action (0.99) | service:backup (0.58) | 323 |
| install ripgrep on this machine | out_of_scope (1.00) | none (0.00) | 154 |
| write me a haiku about autumn | out_of_scope (1.00) | none (0.00) | 154 |
| refactor the router module to use traits | out_of_scope (0.97) | none (0.00) | 153 |
| forget it | cancel (0.99) | none (0.00) | 154 |
| what's blocked right now | find_issues (1.00) | none (1.00) | 194 |
| bump 42 to high priority | edit_issue (1.00) | issue:AYEAYE-157 (0.97) | 191 |
| which agents are running right now | agents (1.00) | none (1.00) | 275 |
| say yes to the claude prompt in ppu toys | answer_prompt (1.00) | pane:ppu-toys:1.98 (1.00) | 206 |
| kill the codex pane in ayeaye | stop_agent (0.99) | pane:ayeaye:1.85 (1.00) | 231 |
| clean up sdfkit | clean_up (1.00) | project:SDFKIT (0.98) | 222 |
| here's a ramble for the blog about kanban for agents | blog_idea (1.00) | none (0.00) | 200 |
| send this to my phone: the wifi password is on the fridge | push_phone (0.99) | none (0.00) | 152 |
| read my clipboard | drop (1.00) | none (0.00) | 492 |
| delete the recurring weekly job | schedule (0.99) | none (1.00) | 196 |
| never mind | cancel (0.98) | none (0.00) | 154 |
| hold on, don't do that | cancel (0.99) | none (0.00) | 152 |
