# What people want from Butler

The goals a training set for Butler's router is generated from. One row per
thing a user wants, with how they'd say it, the intent and target kind it
routes to, and whether Butler can do it today.

**Can do:** ✓ works · ~ routes right but the verb falls short (note says how) ·
\+ needs a proposed intent (below) · → handed to an agent · ✗ no verb, said politely

The hand-written eval (`utterances.jsonl`) is never a generation seed; these
goals are.

## Board: reading

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 1 | How a project is going | "how's sdf kit coming along" | status | project | ✓ |
| 2 | How far along a milestone is | "where are we on car mode" | status | milestone | ✓ |
| 3 | Where one ticket stands | "where's 118 at" | status | issue | ✓ |
| 4 | What a ticket is about, its spec | "what's 120 about, read me the spec" | status | issue | ~ brief gives the spec gist only |
| 5 | What's going on in a checkout | "what's happening in the git canvas checkout" | status | checkout | ✓ |
| 6 | What needs me | "what's waiting on me" | needs_me | – | ✓ |
| 7 | What's in review | "anything I need to approve" | needs_me | – | ✓ |
| 8 | Morning briefing | "brief me" / "catch me up" | needs_me | – | ✓ |
| 9 | What changed recently | "what happened today" | what_changed | none | ✓ |
| 10 | What changed on one project | "what moved on cliban this week" | what_changed | project | ✓ |
| 11 | A ticket's history | "what's the story on 112" | what_changed | issue | ✓ |
| 12 | What's in progress | "what's everyone working on" | find_issues | none/project | + |
| 13 | What's blocked | "what's stuck" | find_issues | none/project | + |
| 14 | What to pick up next | "what should I do next on ayeaye" | find_issues | project | + |
| 15 | Anything urgent | "anything on fire" | find_issues | none | + |
| 16 | What's due soon | "what's due this week" | find_issues | none/project | + needs a due-date filter (cliban has none) |
| 17 | Find a ticket by words | "find the ticket about the sync button" | find_issues | none/project | + |
| 18 | Open bugs | "what bugs are open on cook" | find_issues | project | + |
| 19 | Which milestones are open | "what milestones does ayeaye have" | find_issues | project | + |
| 20 | Ticket order in a milestone | "what order do the hub and spoke tickets go in" | status | milestone | ~ needs `milestone waves` |
| 21 | What projects exist | "what projects have I got" | find_issues | none | + |
| 22 | Which agent is on a ticket | "who's working on 119" | status | issue | ~ needs claims joined to panes |

Follow-ups: "and the other one?", "what about cook?", "read me the next one",
"which of those is oldest?"

## Board: writing

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 23 | Approve | "approve the launch post" / "ship 112" | move_issue | issue | ✓ |
| 24 | Send back | "send 118 back, the tests fail" | move_issue | issue | ✓ |
| 25 | Mark blocked, with why | "mark 42 blocked, waiting on the API key" | move_issue | issue | ✓ |
| 26 | Park it | "park that in the backlog" | move_issue | issue | ✓ |
| 27 | Move to review | "put 80 in review" | move_issue | issue | ✓ |
| 28 | New ticket | "new ticket for cliban, activity needs an until flag" | capture_issue | project | ✓ |
| 29 | New ticket with priority | "file an urgent bug on homelab, the nas keeps dropping" | capture_issue | project | ~ priority is always medium |
| 30 | New ticket in a milestone | "add one to car mode: bigger buttons" | capture_issue | project | ~ no milestone on capture |
| 31 | Note on a ticket | "add a note to 42, tried the retry, still flaky" | edit_issue | issue | + |
| 32 | Change priority | "bump 42 to high" | edit_issue | issue | + |
| 33 | Set or clear a due date | "42 is due friday" | edit_issue | issue | + |
| 34 | Put in a milestone | "put 42 in car mode" | edit_issue | issue | + |
| 35 | Label | "tag 42 as a bug" | edit_issue | issue | + |
| 36 | Blocking edge | "42 is blocked by 40" | edit_issue | issue | + needs a second issue target |
| 37 | Rename | "rename 42 to retry the sender" | edit_issue | issue | + |
| 38 | Claim or release | "I'll take 42" | edit_issue | issue | + needs `--by alex` |
| 39 | Archive | "archive 42" | edit_issue | issue | + project-wide archiving is clean_up |
| 40 | Tick a plan step | "tick off step two on 42" | edit_issue | issue | + |
| 41 | New milestone | "new milestone launch week, due november first" | out_of_scope | – | → |
| 42 | Move or close a milestone | "push car mode to december" | out_of_scope | – | → |
| 43 | Project note | "note on ayeaye: wake word needs retraining" | out_of_scope | – | → |

Follow-ups: "actually make it high", "no, 43", "and move it to review too".

## Agents: reading

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 44 | What an agent is doing | "fill me in on the claude in loom" | agent_recap | pane | ✓ |
| 45 | Did it finish | "is the codex in cook done" | agent_recap | pane | ✓ |
| 46 | What it's asking | "what's the deadwood agent asking me" | agent_recap | pane | ~ reads the screen, not the prompt |
| 47 | Its last message | "read me the last thing the claude in dev said" | agent_recap | pane | ~ screen tail, not the transcript |
| 48 | Which agents are working | "list every agent that's running" | agents | none/host | + |
| 49 | How long one has been idle | "how long has loom been sitting there" | agents | pane | + |
| 50 | Which agents are on a host | "what's running on the gpu box" | agents | host | + |
| 51 | Subagents | "what are its helpers up to" | crew | pane | ✓ |
| 52 | Did the subagents finish | "are the cook subagents done" | crew | pane | ✓ |
| 53 | Which agent is stuck | "is any agent waiting on me" | needs_me | – | ✓ |
| 54 | A file an agent mentioned | "read me line 40 of the file it's talking about" | out_of_scope | – | ✗ desk task |

Follow-ups: "and the other pane?", "what did it change?", "tell it to carry on"
(→ tell_agent with the pane from context).

## Agents: acting

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 55 | Tell an agent something | "tell the loom claude to commit what it has" | tell_agent | pane | ✓ |
| 56 | Nudge it on | "type continue into sdfkit" | tell_agent | pane | ✓ |
| 57 | Answer its question yes/no | "say yes to the codex prompt" | answer_prompt | pane | + |
| 58 | Pick a prompt option | "pick option two on the deadwood prompt" | answer_prompt | pane | + hard negative vs `choose` |
| 59 | Allow a permission | "let it run that" / "allow it" | answer_prompt | pane | + risk verdict: desk prompts refused |
| 60 | Press a key | "hit enter in sdfkit" / "escape out of that" | answer_prompt | pane | + |
| 61 | Interrupt a stuck agent | "control c the deadwood agent" | answer_prompt | pane | + confirm first |
| 62 | Close a pane | "kill the codex pane in cook, it's done" | stop_agent | pane | + confirm first |
| 63 | Stop its helpers | "tell the helpers to stop" | tell_agent | pane | ✓ relays to the parent |
| 64 | Start an agent on a task | "fire up claude on cook to fix the flaky test" | spawn_agent | checkout/project | ✓ |
| 65 | Start an agent on a ticket | "get a codex on 118" | spawn_agent | issue | ✓ |
| 66 | Start a pi agent | "launch a pi agent in loom" | spawn_agent | checkout | ✗ says it starts claude or codex only |
| 67 | Start on another host | "start a claude on the gpu host in sdfkit" | spawn_agent | checkout | ~ spawn ignores host |
| 68 | Start where I was yesterday | "spawn a codex where I was yesterday" | spawn_agent | checkout | ~ no recency ranking |
| 69 | Hand off anything else | "get an agent to rename these files" | out_of_scope | – | → ✓ |
| 70 | Give an agent my clipboard | "share my clipboard with the loom agent" | tell_agent | pane | ~ text only |
| 71 | Give an agent a photo | "send the last photo to the claude in dev" | tell_agent | pane | ~ no drop attach |

Follow-ups: "yes", "new one", "no, the other agent", "and tell it to push too".

## Capture and devices

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 72 | Blog idea | "idea for a post: kanban for agents" | blog_idea | – | ✓ |
| 73 | Spoken ramble | "here's a ramble for the blog…" | blog_idea | – | ✓ one line, no draft |
| 74 | Is my ramble draft ready | "is my draft done" | out_of_scope | – | ✗ app only |
| 75 | Read the clipboard | "what did I just copy" | drop | – | ✓ |
| 76 | What's in a photo | "what's in the photo I sent" | drop | – | ✓ |
| 77 | Photo to a vault note | "turn that photo into a note" | drop | – | ~ AYEAYE-142 |
| 78 | Send to my phone | "send that to my phone" | push_phone | – | ✓ |
| 79 | Buzz me | "buzz my phone" | push_phone | – | ✓ |
| 80 | Notify me when X finishes | "tell me when the deadwood agent is done" | schedule | pane | ✗ no verb |
| 81 | Reminder | "remind me in an hour to check the build" | schedule | none | ✗ no verb |
| 82 | List or cancel reminders | "what reminders have I got" | schedule | none | ✗ no verb |
| 83 | Change what notifies | "only buzz me when something's blocked" | out_of_scope | – | ✗ settings |

## Homelab

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 84 | Is everything up | "is everything green" | fleet_health | none | ✓ |
| 85 | Is one service up | "is immich running" | fleet_health | service | ✓ |
| 86 | Is a host alive | "is the mini alive" | fleet_health | host | ✓ |
| 87 | Did the backup run | "did last night's backup work" | fleet_health | service | ✓ |
| 88 | Disk space | "how much disk is left on cachy" | fleet_health | host | ~ local host, `/` only |
| 89 | NAS space and health | "how full is the nas" | fleet_health | host | ~ `nas-status` not wired |
| 90 | Is git / CI up | "is gitea up" | fleet_health | service | ~ gitea is a separate recipe |
| 91 | What's on the GPU | "what models are loaded" | fleet_health | service | ✓ llama-swap in fleet |
| 92 | Why is X slow | "why is the chat slow" | homelab_action | service | → |
| 93 | Logs | "show me the caddy logs" | homelab_action | service | → |
| 94 | Restart | "restart paperless" | homelab_action | service | → |
| 95 | Unload a model | "unload the big model" | homelab_action | service | → |
| 96 | Back up now | "run a backup now" | homelab_action | service | → |
| 97 | Deploy | "deploy the wiki" | homelab_action | service | → |
| 98 | Tailnet | "who's on the tailnet" | homelab_action | none | → no cook verb |
| 99 | Updates | "any updates pending" | homelab_action | host | → no cook verb |

Follow-ups: "and the nas?", "restart it then", "what did the logs say?".

## Butler and the conversation

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 100 | Stop | "stop" / "forget it" | cancel | – | ✓ |
| 101 | Pick from "A, or B?" | "the second one" | choose | any | ✓ |
| 102 | Follow up on the last answer | "and what about cook?" | (the earlier intent) | from context | ✓ |
| 103 | Are my machines connected | "is the desk satellite reachable" | fleet_health | host | ✓ |
| 104 | Model settings | "switch speech to parakeet" | out_of_scope | – | → |
| 105 | Car mode | "turn on car mode" | out_of_scope | – | ✗ app only |
| 106 | Conversation memory | "what did I ask you earlier" | out_of_scope | – | ✗ |
| 107 | General chat or code | "write me a python script" | out_of_scope | – | → |
| 114 | Ask about Butler's last answer | "what was the file?" / "why did it fail?" | last_answer | – | ✓ |

## Cleaning up

| # | Goal | Said like | Intent | Target | Can do |
|---|---|---|---|---|---|
| 108 | Clear out idle agents | "kill every agent that hasn't said anything in a day" | clean_up | none | + |
| 109 | Clear out finished agents | "close all the agents that are done" | clean_up | none | + |
| 110 | Clear out one host's agents | "clean up the old panes on the gpu box" | clean_up | host | + |
| 111 | Tidy a project | "clean up sdfkit" | clean_up | project/checkout | + idle agents, merged worktrees and branches in one readback |
| 112 | Delete merged branches | "delete the merged branches in deadwood" | clean_up | project/checkout | + |
| 113 | Remove stale worktrees everywhere | "get rid of the old worktrees" | clean_up | none | + |

Follow-ups: "those too", "keep the car mode one", "what's left?".

## Proposed intents

Intents go from 18 to 24. Everything else stays where it is.

- **find_issues**: list issues by status, priority, label, due date or words
  (`cliban issue ls` filters). Rows 12–19 and 21. Read-only.
- **edit_issue**: everything about one ticket that isn't its status: note,
  priority, due date, milestone, label, edge, title, claim, archive, plan tick.
  Rows 31–40. A writer, so it's read back and confirmed.
- **agents**: list agent panes with state, idle time and host (`/api/overview`
  cards). Rows 48–50. Read-only.
- **answer_prompt**: answer an agent's prompt or press a key in its pane
  (`/api/prompt`, `/api/answer`, with the risk verdict). Rows 57–61. A writer.
- **stop_agent**: close one named pane (`/api/kill`). Row 62. A writer.
- **clean_up**: everything stale in a scope (one project, one host, or
  everywhere), in one readback and one yes. Rows 108–113. A writer. What is
  stale:
  - Agent panes idle longer than the time said (default a day, from the
    overview card's age), or done.
  - Branches already in main, and the worktrees holding them. "In main" has
    to be proven by git: an ancestor of main, or every commit's patch already
    there (`git cherry`). Plain `git branch --merged` is not enough here: in
    ayeaye it finds 2 of 70 branches, `git cherry` finds 26.
  - Never touched: a worktree with uncommitted or unpushed work, one an agent
    pane is sitting in, or `main`. A branch whose ticket or milestone is done
    on cliban but that git can't prove merged is read out as "probably merged"
    and kept unless the user says "those too".

Also fix: drop `pi` from the router's agent list (row 66); Butler starts claude or codex only.

## Hard near-misses for the generator

These are the pairs the training data must separate, with the same words on
both sides where possible.

- **status vs agent_recap** when a project and a pane share a name:
  "how is ayeaye going" (project) vs "how is the ayeaye agent going" (pane).
  This is the first real logged turn: it went to agent_recap at p 0.20.
- **fleet_health vs out_of_scope**: "is X up / down / slow" is homelab, never
  out of scope. This is most of the misses in the AYEAYE-131 eval.
- **fleet_health vs homelab_action**: "is caddy ok" vs "check caddy's logs".
- **answer_prompt vs choose**: "pick option two" is a prompt answer only when
  Butler has not just asked "A, or B?".
- **answer_prompt vs tell_agent**: "say yes to it" vs "tell it yes, go ahead
  and push".
- **tell_agent vs spawn_agent**: "get the loom agent to…" vs "get an agent on
  loom to…".
- **move_issue vs edit_issue**: "move 42 to blocked" vs "42 is blocked by 40".
- **find_issues vs needs_me vs status**: "what's in review" (needs_me) vs
  "what's in progress" (find_issues) vs "how's ayeaye" (status).
- **blog_idea vs capture_issue vs push_phone**: "note this down", "ticket
  this", "send this to me".
- **cancel vs move_issue/stop_agent**: "stop" vs "stop the deadwood agent".
- **stop_agent vs tell_agent vs clean_up**: "kill the deadwood agent" vs
  "tell the agent to stop what it's doing" vs "kill the idle agents".
- **clean_up vs status**: "clean up sdfkit" vs "what's the state of sdfkit".
- **agents vs agent_recap**: "is the loom agent idle" / "which agents are
  running" (agents) vs "is the loom agent done" / "what's it doing" (agent_recap).
- **agents vs needs_me vs find_issues**: "which agents are idle" (agents) vs
  "which agent is stuck on me" / "what's blocked on me" (needs_me) vs "what's
  blocked" (find_issues).
- **edit_issue vs clean_up**: "archive 42" (edit_issue) vs "clear out the done
  stuff on cook" (clean_up, project-wide).
- **schedule vs push_phone**: "tell me when the deadwood agent is done"
  (schedule) vs "send that to my phone" (push_phone).
- **last_answer vs a re-routed follow-up vs out_of_scope memory**: "what was
  the file" (last_answer, asks about Butler's own reply) vs "and what about
  cook?" (goal 102, a new ask of the earlier intent) vs "what did I ask you
  earlier" (goal 106, out_of_scope conversation memory).
