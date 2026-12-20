# Draft wire contracts

Sanitized create, list, edit and delete examples for unsent review drafts,
captured against a disposable Node service with fake Pi sessions. Replayed by
`scripts/gpui/draft-contract.test.mjs`; the replay asserts IDs, revision,
side, text, range and error statuses. No delivery calls are made.

## Regeneration command

```sh
node --test scripts/gpui/draft-contract.test.mjs
```

The replay starts a fresh disposable Node service per file, resolves the
review id and diff revision from it, then replays every step. If a step
fails, either the Node service regressed or an example is stale: compare the
observed response with the recorded one and update the JSON only when the new
behavior is intended.

## Files

- `create-list.json` — create a change draft on the new side and list it.
- `create-ask.json` — create an ask draft on the old side and list it.
- `edit-delete.json` — edit body and mode, rejected edits, delete and empty list.
- `anchor-fields.json` — unknown anchor fields survive create and list.
- `session-scoped.json` — fake sessions scope drafts; wrong-session access is denied.
