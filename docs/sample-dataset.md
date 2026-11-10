# Try the sample company

> The app carries this corpus: on first launch the wizard's **Try the sample corpus** writes it to `sample/` inside your data folder (`~/.anchorcore/sample` by default; `/data/sample` in the Team image) and syncs it. The same request again (`POST /system/sample`) only restores files that are missing — files you edited there are never overwritten. You can also download [sample.zip](https://anchorcore.dev/sample.zip) and unzip it anywhere (built from the repo's `sample/` at every site build). Release zips ship the app only; the corpus lives inside the binary.

A fictional payments company ("the payments team"): decisions, meetings, specs,
and people — designed so you can try every part of the product in a minute.

> Prefer a software company as the example? The repo ships a second corpus in
> `sample-ai/` — see the AI startup guide (`docs/sample-ai.md`).

## Connect it

In the app → Library tab → **Add source**:

- Connector: **Local folder**
- Path: the absolute path to the `sample/` directory — click **Browse…** to navigate, or paste it (e.g.
  `~/.anchorcore/sample` once the wizard wrote it, or `C:\Users\you\anchorcore\sample`)
- Name: anything, e.g. "Sample company"

Then click **Sync now** (new and changed files are picked up automatically
after that).

## What's inside

| File | What's in it |
|---|---|
| `sprint12.md` | Decisions, actions and status from a sprint |
| `people.md` | People and who owns what |
| `decisions/d1-instant-payments-scope.md` | A decision with its reasoning |
| `decisions/d2-billing-provider-approval.md` | A decision with an approval and constraints |
| `decisions/d3-mobile-wallet-postponed.md` | A postponed decision with a revisit date |
| `decisions/d4-payments-infra-migration.md` | A finished decision plus an open item |
| `meetings/m1-sprint12-retro.md` | Retro notes: action items with owners |
| `meetings/m2-q3-planning.md` | Planning notes: actions, risks, cross-references |
| `specs/instant-payments-spec.md` | A spec with numbered steps — made for follow-up questions |
| `specs/billing-migration-runbook.md` | A runbook with numbered steps |

Two things in here are deliberate test content, not mistakes: the same
decision appears twice (in `sprint12.md` and `d1`), and one meeting note
contradicts another. They exist so you can see how answers cite both, and
try disputing a record in the Records tab.

## Things to try (in the Ask tab)

**1. The 60-second wow**
- "What was decided about instant payments, and why?"
- Expect: the decision with its reasoning, cited.

**2. Follow-ups**
- "How does an outgoing instant payment work?"
- "show the steps for it" — the follow-up is understood from context.
- "and what happens if delivery fails?" — answered from the rollback note.

**3. Decisions and actions (in the Records tab)**
- Decisions: the four decision records with their status and owner — read
  from the files' own `Status:` / `Owner:` lines, no model involved.
- Actions: the retro and planning action items with owners; filter to open ones.
- Dispute: a record that is wrong can be disputed with a reason — it drops
  out of the Decisions/Actions lists and the AI agents' `decisions`/`actions`
  tools, and comes back with Restore (find it under the Disputed filter).

**4. People & ownership**
- "Who owns the billing provider migration?" → Sarah, cited from the decisions and notes.
