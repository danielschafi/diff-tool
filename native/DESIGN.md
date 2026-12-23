# Diff Tool · Native UI Design Spec

This document defines the visual, interaction, and formatting conventions for `native/src/`. Follow it whenever adding or changing GPUI views.

## 1. Design Direction

Diff Tool combines three references:

- **Herdr** — calm, modern desktop workspace with concise controls and crisp agent-workflow feedback.
- **IntelliJ** — keyboard-first code review precision, sharp monospace alignment, and compact toolbars.
- **GitHub** — unmistakable diff semantics (add/delete polarity, file status letters, and review cards).

Principles:

1. **Code first.** Chrome stays quiet so syntax-highlighted diffs, anchors, and agent responses lead.
2. **One surface language.** Every panel, card, popover, and bar shares the same radii, button variants, and text formatting.
3. **Playful precision.** Actions feel alive through a subtle, fast press pulse (`180 ms` ease-out opacity dip) rather than heavy shadows or bounce.
4. **Reversible by default.** Prefer instant action + clear undo (`Undo delete`) over repetitive inline confirmation clicks.
5. **Accessible and testable.** Interactive controls expose roles, `accessibility_label`, and stable `debug_selector` values.

## 2. Theme and Color Tokens

Use `cx.theme()` tokens everywhere. Do not introduce hardcoded hex colors outside `menus::set_theme` and `ui::accent`.

| Role | Token | Usage |
| --- | --- | --- |
| Primary surface | `theme.background` | Window, diff pane, composer, Review pane cards |
| Subtle surface | `theme.muted` (with opacity) | File header (`1.0`), hunk header (`0.5`), rail (`0.23`), review pane (`0.35`), inline note card (`0.3`) |
| Borders & dividers | `theme.border` | 1 px hairline dividers and card/input outlines |
| Primary text | `theme.foreground` | Code, body text, active labels |
| Secondary text | `theme.muted_foreground` | Paths, metadata, icons, empty states |
| Brand accent | `ui::accent(dark)` | Repo icon and Answers highlight (`#86d5cb` dark / `#167971` light) |
| Active/selected border | `theme.primary` | Selected file rail indicator, selected/active note cards |
| Diff add / success | `theme.success` | `+` counts, added lines, resolved/answered badges |
| Diff delete / danger | `theme.danger` | `−` counts, deleted lines, destructive actions, error badges |
| Warning / queued | `theme.warning` | Queued notes, connection warnings, ambiguity alerts |
| Info / ask / sent | `theme.info` | Ask badges, sent status badges |

Dark mode surface overrides live exclusively in `menus::set_theme` (`native/src/menus.rs`).

## 3. Typography and Text Formatting

Use shared helpers from `diff_tool_native::ui` and `diff_tool_native::paint`.

- **Separators:** Always use `ui::SEP` (`" · "`, single space on each side). Never use double spaces (`"  ·  "`).
- **Diff counts:** Always format with `ui::format_additions(n)` (`+n`) and `ui::format_deletions(n)` (`−n`, Unicode minus `U+2212`). Never use ASCII `-` for deletion counts.
- **File status letters:** Always use `paint::status_letter(file.status)` (`A`, `D`, `R`, `M`). Never duplicate status matching in views.
- **Ellipsis:** Always use Unicode `…` (`U+2026`), never `...`.
- **Fonts:** Use UI sans for chrome/prose (`text_sm`, `text_xs`). Use `theme.mono_font_family` for code, hunk headers, diff counts in bars, and anchor snippets.

## 4. Spacing and Border Radius

| Element | Radius |
| --- | --- |
| Buttons, tags, inline cards, snippet boxes, custom triggers, chips, count badges | `theme.radius` |
| Overlays and elevated editors (composer, command palette) | `theme.radius_lg` |

Never hardcode `.rounded(px(4.))` or mix `.rounded_md()` with `theme.radius`.

Spacing guidelines:

- Toolbar height: `h(px(40.))` with `px_3()`, button height `h(px(28.))`.
- Compact horizontal button groups: `gap_1()`.
- Card/section content groups: `gap_2()`, card padding `p_3()`.
- Bordered snippet boxes: `px_2().py_1().rounded(theme.radius).border_1().border_color(theme.border)`.

## 5. Button Hierarchy

Use `gpui_kit::component::button::Button` for all buttons. Use the exact variant chain for each role:

| Role | Builder Chain | Notes |
| --- | --- | --- |
| Toolbar trigger | `.ghost().small().h(px(28.))` | Add `.bg(theme.muted.opacity(0.65))` only when active/highlighted |
| Primary CTA | `.small().primary()` | One per dialog/form/bar. Link screen hero `connect` button may use default medium size. |
| Secondary action | `.small().outline()` | Standard for `Edit`, `Copy`, `Preview`, `Batch`, `Cancel`, `Previous`/`Next`, `Choose…`, `Undo delete` |
| Ghost utility | `.small().ghost()` | Low-emphasis actions (`Mark read`, `Hide`, `Go to`, `Restore hidden replies`, `rail-toggle`, `answers`) |
| Segmented / toggle | `.small().outline().selected(active)` | Mode pickers (`Worktree`/`Branch`/`Commit`, `Request change`/`Ask a question`, `Include`) |
| Inline destructive | `.small().ghost().danger()` | Undoable draft `Delete` |
| Confirmed destructive | `.small().danger()` | Non-undoable actions (e.g. `Discard` unsaved composer text) |
| Close | `.small().ghost().label("Close")` | Same wording and style across panes, search, setup, answers, and delivery |
| Back | `.small().ghost().label("← Back")` | Consistent arrow prefix across pickers and delivery preview |

### Custom Interactive Triggers

When a `Button` cannot be used (e.g., rich multi-line `ref-chip-*` rows, floating `+` line comment trigger, inline `hunk-context-*` pill), match Button semantics:

- `.rounded(theme.radius)`
- `.role(gpui::Role::Button)` and `.aria_label(...)`
- `.cursor_pointer()`
- `.hover(...)` highlight
- `.active(|s| s.opacity(0.6))` tactile press state

## 6. Motion and Interaction Rules

- **Press feedback:** Wrap every `Button` in `ui::pulse(id, button)` and call `ui::mark_press(id)` inside its `on_click` handler.
  - `pulse` runs an `180 ms` quadratic ease-out opacity dip (`0.55 → 1.0`).
  - Use a unique, stable `id` per control instance (e.g. `format!("review-edit-{id}")`).
  - For `flex_1()` buttons, place `.flex_1().min_w_0()` on a wrapper `div` around `pulse(...)` and `.w_full()` on the `Button`.
- **Busy state:** Disable the trigger and swap the label to a present participle with `…` (e.g. `"Saving…"`, `"Copying…"`, `"Connecting…"`, `"Loading…"`). Keep toolbar and menu copies of the same action aligned.
- **Draft deletion:** Delete drafts on a single click in inline cards, the Review pane, and the composer, and expose `Undo delete` in the status strip. Do not add a second-click confirmation step for undoable draft deletes.

## 7. Note Cards and Badges

Both inline note cards (`native/src/notes_ui.rs`) and Review pane cards (`native/src/review_pane.rs`) share:

- **Badges:** Call `notes_ui::render_note_badges(note, cx)` inside `h_flex().flex_wrap().items_center().gap_2()`. Never render plain `"Mode · Status"` text strings.
- **Active/selected border:** `theme.primary` when active or selected; `theme.border` otherwise.
- **Radius and padding:** `.rounded(theme.radius).p_3().gap_2().border_1()`.
- **Anchor snippet:** Monospace (`theme.mono_font_family`), `text_xs`, `theme.muted_foreground`, inside a bordered `rounded(theme.radius)` box with `px_2().py_1()`.

## 8. Agent Pre-Flight Checklist

Before finishing any UI change in `native/src/`:

1. Every `Button` uses the role table above and wraps with `ui::pulse` + `ui::mark_press`.
2. Custom clickable `div`s set `.role(gpui::Role::Button)`, `.aria_label(...)`, `.rounded(theme.radius)`, and `.active(...)`.
3. Separators use `" · "`, deletion counts use `ui::format_deletions`, ellipses use `…`, and status letters use `paint::status_letter`.
4. Note badges use `notes_ui::render_note_badges`.
5. No new raw hex colors or `.rounded(px(...))` / `.rounded_md()` calls.
6. Run from `native/`:
   ```sh
   cargo fmt --check
   cargo clippy --locked --all-targets -- -D warnings
   cargo test --locked
   ```
