# Reviewed marks: scope and isolation (B-marks, #10)

Ticket #10 asks what a reviewed mark is scoped to, proves it survives a
restart without leaking to another range or tree, and records any id
collision for B-state (#11). This note is the evidence record. Storage
was not changed here.

## Expected browser-compatible scope

A mark belongs to exactly one Node diff id (`DiffResponse.id`). Both
clients key only by that id:

- Browser: `localStorage["diff-tool-reviewed:<diff.id>"]` holds a JSON
  list of file ids (`client/src/App.tsx` — `loadPreference` on diff
  change, `toggleReviewed` on toggle).
- Native: `UiState.reviewed[diff.id]` holds the same kind of list in
  `state.json` (lookup in `native/src/main.rs` on load/switch, insert
  in `toggle_reviewed`).

The key space is therefore shared, but the stores are separate. Marks
do not transfer between browser and native; each client needs its own
toggle to recreate them under the same diff id.

How the server builds the diff id (`stableId()` in `server/git.ts`:
SHA-256 of the parts joined with `\0`, first 24 hex chars) decides the
scope. `repo` below is the selected review tree path, so a linked
worktree is a different `repo` from the original tree.

| Source | Diff id parts | Scope effect |
|---|---|---|
| `worktree` | `repo`, `worktree`, requested base string or `HEAD` | Tree and base name; the base is **not** resolved |
| `turn` | `repo`, `turn`, turn id | One captured turn in one tree |
| `commit` | `repo`, `commit`, resolved base, resolved target | Pinned endpoints, ref names do not matter |
| `branch` | `repo`, `branch`, resolved merge-base, resolved target | Pinned endpoints, ref names do not matter |

The values stored under a key are file ids, not paths. A file id is
SHA-1 of `oldPath\0newPath`, first 16 hex chars (`parsePatch()`), except
submodule files, which are re-id'd with the `stableId()` form over
root-relative prefixed paths. A file id carries no repo, range,
revision, status or content. Isolation between scopes therefore rests
entirely on the diff id key.

## What isolation holds today

Verified against `getDiff()` from `server/git.ts` on a disposable
repository (two commits, one dirty file, one linked worktree; ids
themselves depend on the temp path, the equalities do not):

- Restart / same review: the same selection returns the same diff id,
  and the native tests in `native/tests/reviewed_scope.rs` prove the
  saved list comes back under that id after a save/load cycle.
- Another tree: the linked worktree's default worktree diff has a
  different id from the original tree's, although the file id inside
  is identical (`a.ts` in both). Marks keyed by diff id cannot leak.
- Another range, pinned sources: `commit` with target `HEAD` equals
  `commit` with the target commit SHA, and differs from other ranges;
  `branch` behaves the same way via its resolved merge-base. Ref
  aliases converge because the endpoints are resolved before hashing.
- Another range, worktree source: an explicit base changes the id.
  Base = first commit SHA gave a different id and revision from the
  default, with the same file id.

## Failing cases for B-state (#11)

Two worktree-source behaviours break the "same review, and no other"
rule. Both are inherited from the browser-compatible id, so the native
client matches the browser today. B-state owns any storage or keying
change; neither is changed here.

1. **Collision across revisions (marks leak to a different tree).**
   The worktree id hashes the requested base *string* (`HEAD` when
   omitted) and nothing about the resolved base, the worktree snapshot
   or the revision. In the disposable run, editing the dirty file and
   then committing a new HEAD both left the default worktree id
   unchanged while `revision` changed every time; the file id also
   stayed the same. Result: a file marked reviewed stays marked after
   the commit moves and after its content changes, because the new
   tree reuses the old key. The same applies to base = a moving ref
   name (for example `main`): the id follows the name, not the commit.
2. **Split across aliases (marks do not follow the same review).**
   Base omitted and base = `HEAD` resolve to the same diff but that
   pair is the lucky case: the server resolves the omitted base to
   `HEAD^{tree}` and `HEAD` to the commit, yet both hash the string
   `HEAD`, so they share an id. Base = `main` when `HEAD` is `main`
   resolves to the same commit, the same files and the same revision,
   but hashes a different string and gets a different id. Marks made
   under one name are invisible under the other.

Cases 1 and 2 are two sides of the unresolved string: identity follows
the name the user typed, not the range it currently resolves to.
B-state should decide whether the key should include the resolved
base (and possibly the snapshot/revision) — accepting that existing
browser and native marks then stop matching — or keep browser parity
and document that live-worktree marks are name-scoped, not
content-scoped.

## Older and malformed native state

`native/src/state.rs` loads tolerantly, and
`native/tests/reviewed_scope.rs` pins each behaviour:

- Missing file or directory: `try_load_from` returns defaults (Ok);
  `load_from` the same.
- Older files: fields added later default (`single_file` → continuous
  scrolling, `reviewed`/`split` → empty/false). Unknown fields are
  ignored and the known fields survive; an unknown field is dropped
  on the next save.
- Malformed files (garbage, empty, `null`, trailing data, non-UTF-8,
  wrong field types, truncated JSON): `try_load_from` returns an
  `InvalidData` error, which the window surfaces as a warning;
  `load_from` returns all-defaults, marks included. Loading never
  rewrites the file.
- One tolerant exception: `[]` decodes as an all-defaults state
  (serde's sequence form with per-field defaults) instead of an
  error. Pinned by test so tightening it later is a visible decision.
- Fidelity: list order and duplicates are stored as given, and an
  emptied scope remains present as `[]` after unmarking the last file.
  The state layer never sorts, dedupes, trims or case-folds scope
  keys; Node ids are lowercase hex, so exact matching is what occurs
  in practice.

## Evidence

- `native/tests/reviewed_scope.rs` (7 tests): restart round-trip per
  scope in a disposable directory with a second-session edit that must
  not disturb other scopes; order/duplicate/empty fidelity; opaque
  exact keys; older-state defaults; malformed-state behaviour;
  `[]` tolerance; missing file/directory.
- Disposable Node run described above: default ≡ `HEAD` (same id,
  different resolved `base` field), `main` ≠ `HEAD` (different id,
  same revision), linked tree ≠ original tree (different id, same
  file id), pinned `commit`/`branch` aliases equal, dirty edit and
  new commit keep the worktree id while `revision` changes.
