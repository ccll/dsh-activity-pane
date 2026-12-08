# Labels (crafty 2.0 default)

The label set is the crate manifest (`tools/crafty/src/provision/labels_manifest.json`);
this file is the human view for GitHub. `crafty provision github` executes these lines and
`crafty check` asserts they mirror the manifest exactly; a retired label is never provisioned
(retire old labels with `crafty provision labels --apply --retire`).

| group | names | purpose |
|---|---|---|
| stage | `stage:backlog`, `stage:planned`, `stage:ready`, `stage:building`, `stage:verifying`, `stage:merge-pending`, `stage:done` | lifecycle position; exactly one |
| hold | `hold:info`, `hold:approval`, `hold:decision` + `needs-owner` | one human action at a time |
| block | `blocked`, `paused` | external blocker or owner pause |
| release | `release:candidate`, `release:trial-passed` | release candidate and owner trial sign-off |
| merge | `owner-approved`, `auto-merge` | auto_merge interlock; checker/gate only |
| CI | `approved-for-ci` | maintainer unlock for the heavy CI lane |
| maintenance | `dependencies`, `chore` | dependency audit and maintenance work |

```bash
gh label create "stage:backlog" --color ededed --description "Known, not planned" --force
gh label create "stage:planned" --color fbca04 --description "Plan written; waiting for Plan gate" --force
gh label create "stage:ready" --color 0e8a16 --description "Plan gate passed; ready for an implementer" --force
gh label create "stage:building" --color 1d76db --description "Draft PR and implementation in progress" --force
gh label create "stage:verifying" --color 5319e7 --description "Independent verification and review in progress" --force
gh label create "stage:merge-pending" --color 6f42c1 --description "Merge gate passed; waiting for merge" --force
gh label create "stage:done" --color 000000 --description "Merged; terminal" --force
gh label create "hold:info" --color d876e3 --description "Owner must supply missing information" --force
gh label create "hold:approval" --color b60205 --description "Owner must approve a high-risk action" --force
gh label create "hold:decision" --color d93f0b --description "Owner must choose between options" --force
gh label create "needs-owner" --color f9d0c4 --description "Inbox umbrella for any hold:*" --force
gh label create "blocked" --color b60205 --description "External blocker; see blocker section" --force
gh label create "paused" --color c2e0c6 --description "Owner paused the work" --force
gh label create "release:candidate" --color 006b75 --description "Release candidate; awaiting trial" --force
gh label create "release:trial-passed" --color 0e8a16 --description "Owner trial sign-off" --force
gh label create "owner-approved" --color 6f42c1 --description "High-risk auto_merge interlock; owner only" --force
gh label create "auto-merge" --color 5319e7 --description "gate.yml may run the deterministic merge (crafty merge)" --force
gh label create "approved-for-ci" --color 5319e7 --description "Maintainer gate: run the heavy CI lane on this PR" --force
gh label create "dependencies" --color d876e3 --description "Dependency audit findings" --force
gh label create "chore" --color cfd3d7 --description "Maintenance: dependencies, tooling, CI" --force
```
