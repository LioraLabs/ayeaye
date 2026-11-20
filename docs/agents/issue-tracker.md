# Issue tracker: cliban

Work for this repo is tracked on the local cliban board, driven by the `cliban` CLI.
Every read takes `--json`. The command surface is specified by the `cliban` skill;
the workflow contract that governs where each artifact lands is the
`cliban-workflow` skill, which ships in the separate `cliban-flow` plugin.

- **Project key:** AYEAYE
- **Key policy:** everywhere (dispatcher branches and commits carry keys; source code, comments, tests, and docs do not)
- **Workspace convention:** dispatcher-managed worktree at `.worktrees/<git_branch_name>`
- **Reviewer:** none — general-purpose agent with the inline brief
- **Forge:** gitea remote=agents repo=lioralabs/ayeaye login=agents

## Where artifacts live

| Artifact | Home |
|---|---|
| Spec / PRD | issue `## Spec` |
| Implementation plan | issue `## Plan` — proportional and optionally structured for `lint`/`tick`/`promote` |
| Progress, findings, dead ends | issue `## Activity Log` via `cliban issue log` |
| Durable reusable lessons | project `## Notes` — search first: `cliban project search AYEAYE "<terms>" --json` |
| ADRs, CONTEXT.md, domain docs | this repo, plaintext, git-tracked — never cliban |

Implementation plans are deliberately not git-tracked. ADRs deliberately are.

## When a skill says "publish to the issue tracker"

```bash
cliban issue add "<title>" --project AYEAYE --label <bug|feature|refactor|chore> \
  --description-file - --json <<'EOF'
## Spec

<the spec>
EOF
```

## When a skill says "fetch the relevant ticket"

```bash
cliban issue show KEY --json                    # whole issue
cliban issue cat KEY --section spec|plan|activity|notes
cliban issue current --json                     # issue for the current branch
```

## When the question is "how's it going?"

Status questions (from Butler, by voice, or from an agent checking in) take
`--brief`: at most 40 lines of plain sentences with relative ages, safe to read
aloud or paste into a prompt. Reach for `show --json` only when you need a field.

```bash
cliban project show AYEAYE --brief              # counts, in progress, blocked, newest change
cliban milestone show "<name>" -p AYEAYE --brief
cliban issue show KEY --brief                   # title, status, spec gist, blockers, latest log
cliban issue ls -p AYEAYE -s blocked --brief
cliban activity -p AYEAYE --since 1d --brief
```

`--brief` needs a cliban new enough to have it; an older binary rejects the flag
with exit 2, so fall back to `--json` on that exit.

## Blocking edges

`--blocks` / `--blocked-by` on `issue add` / `issue edit`. Relations live on the
board — never as `Blocked by:` text lines in repo files.
