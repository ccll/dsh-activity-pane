---
status: current
audience: operators
verified: 6cc8b2a4466ee63445e555eafc99a42f18d58480 2026-12-08
source: .github/ (crafty GitHub host pack) + .crafty.json
---
# Host setup and rotation runbook

This runbook is **framework**: a refresh re-renders it from the current template, so project-specific
operational notes go in a separate project reference document, not in this file.

For the owner or admin of `ccll/dsh-activity-pane` (GitHub). Run once when the host is prepared, and
again when the runner, branch protection or the local session token changes. Every Actions job writes
with the built-in `github.token`; there are no per-role bot accounts to rotate.

## 1. What must exist

| Item | Who creates it | Check |
|---|---|---|
| Labels the workflows filter by (`stage:*`, `hold:*`, `owner-approved`, `auto-merge`, `approved-for-ci`, `dependencies`, `chore` — crate manifest `tools/crafty/src/provision/labels_manifest.json`) | `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- provision --apply` (owner, admin token); `... provision labels --audit` reports drift; retired labels are an owner action | every label the workflows filter by exists |
| Default-branch protection (`required_approvals=0`, required check, PR rule, no force-push/deletion) | the same `crafty provision --apply` plan | ruleset reads back as intended: PR required, one required status check, no bypass |
| Required check context | the aggregate `ci` job in `.github/workflows/ci.yml` | `workflow.required_checks` in `.crafty.json` is `["ci"]`; the ruleset requires `ci` (transition: it still requires the legacy `verify` alias until the owner applies the plan) |
| Gate label | the same label set | template gate label equals `hosting.gate_labels.full_ci` = `approved-for-ci` |
| Actions identity | repository setting **Settings → Actions → General → Workflow permissions → Allow GitHub Actions to create and approve pull requests** (needed only for the agent workflow to open PRs) | every job uses the built-in token; no `CRAFTY_<ROLE>_TOKEN` secret exists |
| Runner label and agent image | the independent image project, not this repository | see `docs/reference/guides/agent-runtime.md`; **currently an OWNER ACTION** (0 self-hosted runners on this repo) |

## 2. Apply, in this order

1. `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- provision --dry-run` and read the plan:
   labels + the ruleset with one required check (aggregate `ci`), PR required, no force-push, no
   deletion. Then `--apply` as an admin. The previous ruleset payload/label set is the rollback state.
2. Enable **Allow GitHub Actions to create and approve pull requests** before the agent workflow may
   open PRs; native required approvals stay at 0 (one built-in identity cannot approve its own PR;
   owner approval is the marker + label path).
3. Labels: `crafty provision labels --audit` lists missing/drift labels and retired ones. Apply
   `--apply`, and retire the pre-crafty labels (`in progress`, `ready to merge`) once `stage:*` is
   authoritative: `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- provision labels --apply --retire`
   (recorded in `.crafty.json upgrades.decisions`).
4. `workflow.provisioned` stays `false` until you ran the plan and verified it; record it with the next
   `/crafty` refresh (or set it after verification). The checker warns while it is false.

## 3. Verify

- The label list matches the workflows' filters; a missing label silently skips a lane.
- A PR against `main` shows the single required check `ci`; the heavy/e2e lanes wait for
  `approved-for-ci` (a maintainer label; the author, human or agent, never adds it to its own PR).
- `node tools/xtask.mjs ci --fast` and `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- check`
  pass locally; `cargo run --quiet --manifest-path tools/crafty/Cargo.toml -- workflow repo` passes.
- Trust boundary: `gate.yml`/`agent.yml` are `pull_request_target` workflows; gate jobs check out only
  the PR base commit, never the PR tree; the agent job reads `agent_runtime.command` from the trusted
  base `.crafty.json`; no secret sits at workflow-level `env:`; the 1.x auto-merge job is
  `workflow_dispatch`-only.
- Bot-written events start no workflow run: stage chaining uses an explicit `workflow_dispatch`.

## 4. Rotation and drift

- The built-in Actions token is issued per job; nothing to rotate.
- One shared local session token (or the owner account) is kept outside the repository and rotated on
  its own schedule.
- A retired per-role bot login or `CRAFTY_<ROLE>_TOKEN` secret left in a workflow is a defect; remove
  it in the same change.
- When the runner label or image changes, update `.crafty.json agent_runtime` and re-run the manual
  dispatch; a stale label fails every agent job without a code change.

## 5. Rolling back

- Keep the previous ruleset payload/label set in the host-scope change record; restoring is applying
  the recorded previous state, not editing protection by hand.
- Revoke a leaked token immediately; the rollback for a token is rotation, not a revert.
