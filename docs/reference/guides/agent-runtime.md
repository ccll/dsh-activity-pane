---
status: current
audience: operators
verified: 6cc8b2a4466ee63445e555eafc99a42f18d58480 2026-12-08
source: .github/workflows/agent.yml + .github/workflows/gate.yml + .crafty.json agent_runtime
---
# Agent runtime runbook

This runbook is **framework**: a refresh re-renders it from the current template, so project-specific
operational notes go in a separate project reference document, not in this file.

This runbook covers the in-repository agent runtime for `ccll/dsh-activity-pane`: which role acts at
which stage, what each may write, the runner/image contract, and what to check after a model, CLI or
image change.

## 0. Owner actions before the agent workflow can run

| Fact | Current value | Owner action |
|---|---|---|
| `agent_runtime.runner` | **OWNER ACTION**: no self-hosted GitHub runner exists on this repo (`gh api .../actions/runners` → 0) | register a self-hosted runner with an agent image that ships `pi`, the provider client and the project's model config; set the runner label in `.crafty.json` and re-run `/crafty` refresh |
| `agent_runtime.image` | **OWNER ACTION**: built by the independent image project from crafty's `templates/agent-image/` contract | build/publish the image (amd64), reference it in the runner config and `.crafty.json` |
| `CRAFTY_AGENT_API_KEY` | not configured (`gh secret list` empty) | add the provider key as a repository secret; the runtime exports it to the model step only |
| `CRAFTY_AGENT_APPLY` | unset → automatic runs are dry-run | set to `true` only after a dry-run dispatch was reviewed |
| GitHub Actions PR permission | `can_approve_pull_request_reviews=false` | enable "Allow GitHub Actions to create and approve pull requests" if agent jobs should open PRs |

Until the runner/image are provisioned, disable the agent workflow to avoid queued jobs:
`gh workflow disable agent.yml`. `gate.yml` does not need the image and may stay enabled.

## 1. Roles and identities

| Role | Acts on | May write | May not |
|---|---|---|---|
| planner | an issue with `stage:planned` | a `plan` comment | code, next-stage labels |
| reviewer (plan/code) | plan review, a non-draft PR | a review comment/marker | implementation, merge |
| implementer | an issue in `stage:building` | a draft PR, commits on its branch, comments | merge, gate labels |
| verifier | a PR awaiting verification | a `verification` comment | code, tests |
| integrator | a merge-pending PR | a human-readable integration summary | gate markers, merge |
| researcher | an on-demand question | nothing on the host; report returns to requester | code, decisions, unlimited scope |
| merger (gate job) | a PR whose Merge gate passed | merge/enqueue in the deterministic gate job | stage markers authored by an agent |
| checker | deterministic jobs only | stage/merge markers | nothing else |

Roles run as separate workflow/job invocations and all write with the built-in `github.token`; there is
no per-role bot identity or token secret. Role evidence is the `<!-- agent:<role> -->` marker plus the
job/check that produced it; a comment's `author` is not role evidence. Local/manual sessions use one
shared bot token (or the owner account) outside the repository.

## 2. Model and secrets

- Provider/model (from the owner's local DSH configuration): provider `RTX-6000D`, model
  `deepseek-v4.1-flash-1m`. Changing them is the owner's call: update the image's model config,
  `.crafty.json agent_runtime.provider/model`, then re-run a dry-run dispatch.
- Only repository secret for the runtime: `CRAFTY_AGENT_API_KEY` (provider key; exported as the
  runtime expects). Never put the admin token, a bot password or the provider key in `.crafty.json`,
  workflow YAML, image layers or commits.
- `CRAFTY_AGENT_APPLY=true` switches automatic runs from dry-run to write; manual dispatch can still
  choose dry-run.

## 3. Verify after any change

1. `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check` and
   `node tools/xtask.mjs ci --fast` pass; `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- workflow repo`
   passes on the 2.0 pack.
2. A manual dispatch `gh workflow run agent.yml -f role=verifier -f target=ccll/dsh-activity-pane#<N> -f dry_run=true`
   writes a report artifact and changes no label.
3. Turn the apply switch on only after 2 passes; then dispatch once on a real issue/PR and confirm the
   comment/label appears with the role marker and the current head.
4. For a model/CLI upgrade: rebuild the image, re-run 2–3, then re-enable automatic runs.
5. For the shared local session token: rotate outside the repository, dry-run, check the identity on a
   comment, then revoke the old token. The built-in Actions token needs no rotation.
6. Trust boundary after any workflow edit: `gate.yml`/`agent.yml` are `pull_request_target` workflows;
   gate jobs check out only the PR base commit; the agent job overlays `tools/` from `.crafty-base`;
   every job uses the built-in token; no secret at workflow-level `env:`.

## 4. Failure triage

- Job waits: runner label or image missing on the host.
- Dry-run passes but apply writes nothing: built-in token permission or apply switch wrong.
- A gate never advances: the checker needs a marker bound to the current head; a push invalidates
  every marker and resets the stage.
- A stage never starts after a bot write: bot-written events start no workflow run; dispatch the next
  stage explicitly.

## 5. Rolling back

- Turn the apply switch off first; automatic runs go back to dry-run without touching state.
- Restore the previous image reference/runner label; a failed upgrade is a revert of workflow input,
  not of the project's protocol.
- Revoke any rotated-away token; a leaked token is rotated, never reverted.
