# Agent workflow

This 2.0 contract file is **framework**: a refresh re-renders it from the current template; project-specific
workflow additions go in another spec file or a project-authored skill, not in this file.

Enforced by: `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- workflow` (structure, gates, advance), `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- report`
(agent write-back guards), `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check commit` (commit subjects and PR titles), `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- worktree check --hook` (checkout isolation), `gate.yml` (deterministic stage moves) and the `gate` check.
Labels and ownership are judgment calls for the owner; this spec states the contract.

This file is normative for dsh-activity-pane. Issue/PR is the only state bus; host labels
are the machine state, comments are the evidence, and a deterministic checker is the
only writer of the Merge-gate stage.

## Stages

`stage:backlog → stage:planned → stage:ready → stage:building → stage:verifying →
stage:merge-pending → stage:done`

Exactly one `stage:*` per issue/PR. `stage:verifying` means verification is running,
not that it passed. `stage:merge-pending` may be written only by
`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- workflow pr --online --advance --apply --repo <owner/repo> --number <N>`.

| gate | evidence | writer |
|---|---|---|
| Plan gate | issue has `acceptance`; planner's `plan` comment; latest `plan-review` pass and matching `plan-sha` | reviewer job (phase=plan) + its check |
| Merge gate | current head required checks all `success` (`neutral`/`skipped` do not count as green); `code-review` approve; `verification` pass; high risk owner `crafty:approval`; no `hold:*`/`blocked`/`needs-owner`/`paused` on the PR or linked issue | `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- workflow` |
| Release gate | release candidate CI record; owner trial comment and `release:trial-passed`; release notes ready | owner |

## Holds and ownership

`hold:info|approval|decision` always carries `needs-owner`; only one hold at a time.
Agents may clear `hold:info` after an explicit owner answer; only the owner clears
`hold:approval` and `hold:decision`. `blocked` and `paused` do not replace a stage.

`workflow.owners` lists the owner logins: they are the only humans allowed to write
`crafty:approval` and clear `hold:approval`/`hold:decision`. Every Actions job writes with the
built-in job token (`github.token` / `gitea.token`); there is no role→login map. Roles are
workflow/job provenance plus the agent/gate markers, not accounts.

## Identity and issue authorship

Every agent job acts as exactly one role but all jobs share the same built-in Actions bot identity.
A write is attributed by its job, the `<!-- agent:<role> ... -->` marker and the gate/check it
produces; the `author` and `merged_by` fields are not role evidence. Never introduce a per-role bot
account or token: local/manual sessions use one shared bot token (or the owner account), and
Actions jobs use the host's built-in token only.

An agent-created issue is authored by whichever agent job (or human) created it; the body template is
mandatory for every author. An agent-created PR is authored by the implementing job. The on-demand
researcher is read-only: no token of its own, its report returns to the requester. The owner may
create issues/PRs, approve high-risk work and merge directly.

An agent-created issue body uses the canonical skeleton below: the heading is in the project language,
the markers are fixed English tokens, and optional trailing sections (for example a source section or
an out-of-scope note) come only after the four sections.

```markdown
<!-- crafty:section problem -->
## <project-language heading for the problem>
...
<!-- crafty:section acceptance -->
## <project-language heading for acceptance>
...
<!-- crafty:section constraints -->
## <project-language heading for constraints>
...
<!-- crafty:section open-questions -->
## <project-language heading for open questions>
...
```

The generated issue forms (both hosts, bug and feature) carry the same four markers in the same order
and the same required fields, so a human-created and an agent-created issue read as one structure.

## Comment contract

Comments are append-only, except a planner/owner may edit the planner's `plan`
comment. Every report starts with `<!-- agent:<role> ... -->` and one
`<!-- crafty:section <id> -->`; every gate evidence carries
`<!-- crafty:gate <name> ... -->`, and the gate's withheld-merge question carries
`<!-- crafty:merge-request head=<sha> -->` (one per head, never repeated). A later
fail/request-changes blocks an earlier pass; the marker's head must equal the
current PR head, and `plan-review` binds the planner comment's `plan-sha`.

## Agent triggers

`agent.yml` runs a one-shot agent for: an owner/member `/agent <role> [phase]` comment; a
`stage:planned` label set by an owner; and a non-draft same-repo PR event (verifier + reviewer
phase=code). Fork/draft PRs and untrusted senders are ignored. Automatic runs are dry-run unless the
repository variable `CRAFTY_AGENT_APPLY=true`; manual dispatch may pass `dry_run=false`.

A write made with the built-in token does **not** start another workflow run. Stages that follow a
bot write are started by the owner/orchestrator with an explicit `workflow_dispatch`; the generated
workflow does not auto-dispatch. Do not rely on bot-written PR, push, comment or label events. The deterministic
`gate.yml` owns every stage move; agents only comment and plan labels. Both `gate.yml` and
`agent.yml` are default-branch `pull_request_target` workflows, so a same-repo PR cannot edit the
workflow that holds the gate: the gate checks out only the PR base commit (never the PR tree), and
only the agent job checks out the PR head.

## Branch and merge topology

A PR branch forks from the default branch and synchronises with it by **rebase**; it never merges
another branch (the default branch or a sibling feature branch) into itself. The default branch
receives one merge commit per PR (`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- merge` uses merge commits and never squash), so
`git log --first-parent` reads as the integration history while each side branch stays linear.
`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- history` enforces the topology in the `pr-declarations` job and therefore in the
required `ci` check: a merge commit inside `<merge-base(base, head)>..head`, or a non-default PR base
without a body line `Stacked on #N`, fails the PR. A stacked PR targets its parent branch temporarily
and must be rebased onto the default branch before its own merge. `integration/*`, `release/*` and
`hotfix/*` are owner-approved exceptions documented in this contract and, when the project has one,
its CONTRIBUTING; without that record they are not allowed. Delete the branch after merge; branch ancestry is not a review goal.

## Checkout isolation

The **primary checkout** (the repository's main working tree) stays on the default branch and is
read-only: do not edit files, switch branches, stage, commit, reset or restore there. Every authoring
change happens in a linked worktree opened from the primary checkout with the toolkit's worktree open
subcommand, and closed again when it is clean. The generated `.githooks/pre-commit` runs
`cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- worktree check --hook`, so a commit from
the primary checkout fails with the worktree command as its way out; a second session switching the
primary checkout then cannot lose the work. CI runner checkouts are exempt: the guard passes on a
detached HEAD.

## Commit subjects and PR titles

The default branch receives one merge commit per PR, so the PR title is the merge subject: commit
subjects and the PR title are part of this contract. Commit subjects use Conventional Commits with
English tokens — `type(scope): summary` (`scope` optional, `!` marks a breaking change; the summary
is non-empty) — and the summary is written in the project language (`.crafty.json`
`language.business`: `zh` requires a CJK summary, `en` requires a Latin-letter summary). The PR title
carries the same summary language and needs no type prefix; a title that names the type is fine when
the project's own PR template asks for one.

The `pr-declarations` job runs `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check commit`
over the PR's commits and its title, so the required `ci` check fails on a violating commit. The
branch is rebase-only, so the fix is to rewrite the commit's subject (interactive rebase) — never to
squash it away in review. Merge commits, a subject produced by `git revert`, and host automation
authors (`[bot]`, dependabot, renovate) are exempt: the host wrote those messages, not the author.
Locally, `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check commit` checks the
current branch against its merge base with the default branch.

## Merge decision

The Merge gate passing is not the end of a task; the end is a **merge decision**. The deterministic
path is `gate.yml` + `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- merge`: it runs on the host schedule (every 10 minutes), on an
explicit `workflow_dispatch`, and on gate label events. It advances `stage:verifying` to
`stage:merge-pending` through `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- workflow pr --online --advance --apply --repo <owner/repo> --number <N>`, adds `auto-merge`
only when the Merge gate and the auto_merge preconditions both pass, and then merges with the built-in
token; a refusal clears the label instead of leaving a misleading signal.

When the Merge gate passes but auto_merge declines (high risk, gate change, declared default change,
`risk.auto_merge.enabled=false`, ...), the gate posts one idempotent
`<!-- crafty:merge-request head=<sha> -->` comment naming every reason and the owner action. That
comment is the recorded question: the owner answers by merging by hand or, when an approval is the
missing item, by writing `<!-- crafty:approval head=<sha> by=owner -->` and adding `owner-approved` —
the deterministic path then merges. A session that asks the owner may record that approval only for an
explicit answer it quotes, and only with the owner account: the marker's author must be a login in
`workflow.owners`, so a shared bot token cannot approve. It never self-approves.

Every task ends in one of three states: `merged` (read back from the host), `merge-requested` (the
question is on the PR and the owner was asked), or `blocked` (the missing item is named). A green PR
with no merge decision is an unfinished task, not a deliverable. Agents never merge by judgement: the
deterministic gate/tool performs the merge.

## Merge and release

Agents never publish or tag; the merge itself is the deterministic gate job's step, allowed only after
the Merge gate and auto_merge preconditions pass, so the integrator role does not merge itself. Branch
protection requires the configured checks with `required_approvals=0` (one built-in identity cannot
approve its own PR). On Gitea 29+ with a merge queue the queue API rejects the Actions token: keep the
queue off or let the owner merge manually. Release is a human decision; `release:trial-passed` is the
only lifecycle gate label retained.

## Default

This contract is generated by default. A generated or refreshed crafty project has
`workflow.enabled=true`, the 2.0 labels, `agent.yml`/`gate.yml`, the checker/runtime
tools and at least one dry-run dispatch. Automatic writes stay off until the owner
sets `CRAFTY_AGENT_APPLY=true`. External governance is migrated through
`extend`/`upgrade`/`replace` with a parity table; crafty does not delete a working
older gate silently.
