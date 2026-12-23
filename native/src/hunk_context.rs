//! Selectively expand individual hunks with more context while keeping the
//! other hunks of a review unchanged.
//!
//! The service renders a comparison with either 3 or 20 context lines. A
//! selective expansion reuses the 20-context response and splices only the
//! chosen hunk's extra context lines into the 3-context view. Hunk boundaries
//! stay those of the 3-context view and never overlap a neighbouring hunk,
//! even when the service merged nearby hunks at 20 context lines.

use crate::wire::{DiffFile, DiffHunk, DiffLine, DiffLineType, DiffResponse};
use std::collections::BTreeSet;

/// Standard context line count requested from the service.
pub const STANDARD_CONTEXT: usize = 3;
/// Expanded context line count requested from the service.
pub const EXPANDED_CONTEXT: usize = 20;

/// Stable identity of one hunk across context changes and refresh of the same
/// review snapshot. Hunk indices and start lines move when context changes;
/// the changed lines themselves stay identical.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HunkKey {
    file_id: String,
    changes: Vec<LineKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct LineKey {
    kind: u8,
    old_line: Option<u32>,
    new_line: Option<u32>,
    text: String,
}

fn line_key(line: &DiffLine) -> LineKey {
    LineKey {
        kind: match line.kind {
            DiffLineType::Context => 0,
            DiffLineType::Add => 1,
            DiffLineType::Delete => 2,
            DiffLineType::Meta => 3,
        },
        old_line: line.old_line,
        new_line: line.new_line,
        text: line.text.clone(),
    }
}

fn is_change(line: &DiffLine) -> bool {
    matches!(line.kind, DiffLineType::Add | DiffLineType::Delete)
}

/// Stable key for a hunk on a file. Uses the changed lines; a synthetic hunk
/// with no changes falls back to its complete line sequence.
pub fn hunk_key(file: &DiffFile, hunk: &DiffHunk) -> HunkKey {
    let mut changes: Vec<LineKey> = hunk
        .lines
        .iter()
        .filter(|line| is_change(line))
        .map(line_key)
        .collect();
    if changes.is_empty() {
        changes = hunk.lines.iter().map(line_key).collect();
    }
    HunkKey {
        file_id: file.id.clone(),
        changes,
    }
}

/// Build the displayed diff from a base context diff and an expanded context
/// diff. Only hunks whose key is in `expanded` take lines from `expanded_diff`.
/// Every other hunk keeps the base diff's lines byte for byte.
pub fn apply_expanded_hunks(
    base: &DiffResponse,
    expanded_diff: &DiffResponse,
    expanded: &BTreeSet<HunkKey>,
    max_context: usize,
) -> DiffResponse {
    let mut displayed = base.clone();
    if expanded.is_empty() {
        return displayed;
    }
    for (file_ix, file) in base.files.iter().enumerate() {
        let Some(expanded_file) = expanded_diff
            .files
            .iter()
            .find(|candidate| candidate.id == file.id)
        else {
            continue;
        };
        if file.hunks.is_empty() {
            continue;
        }

        // Map each base hunk to (expanded hunk index, slice start/end within
        // that hunk). A 20-context response can merge several base hunks into
        // one expanded hunk; all of them map to slices of the same block.
        let mut mappings: Vec<Option<(usize, usize, usize)>> = Vec::with_capacity(file.hunks.len());
        for hunk in &file.hunks {
            let mut found = None;
            if !hunk.lines.is_empty() {
                'hunks: for (alt_hunk_ix, alt_hunk) in expanded_file.hunks.iter().enumerate() {
                    let lines = &alt_hunk.lines;
                    if hunk.lines.len() > lines.len() {
                        continue;
                    }
                    for start in 0..=lines.len() - hunk.lines.len() {
                        let end = start + hunk.lines.len();
                        if lines[start..end] == hunk.lines[..] {
                            found = Some((alt_hunk_ix, start, end));
                            break 'hunks;
                        }
                    }
                }
            }
            mappings.push(found);
        }

        // Group base hunks by the expanded hunk that contains them.
        let mut alt_indices: Vec<usize> = mappings
            .iter()
            .filter_map(|mapped| mapped.map(|(alt, _, _)| alt))
            .collect();
        alt_indices.sort_unstable();
        alt_indices.dedup();

        let mut desired: Vec<Option<(usize, usize)>> = mappings
            .iter()
            .map(|mapped| mapped.map(|(_, start, end)| (start, end)))
            .collect();

        for alt_ix in alt_indices {
            let Some(alt_hunk) = expanded_file.hunks.get(alt_ix) else {
                continue;
            };
            let members: Vec<usize> = mappings
                .iter()
                .enumerate()
                .filter_map(|(hunk_ix, mapped)| {
                    (mapped.map(|(alt, _, _)| alt) == Some(alt_ix)).then_some(hunk_ix)
                })
                .collect();

            for (position, &hunk_ix) in members.iter().enumerate() {
                let Some((_, base_start, base_end)) = mappings[hunk_ix] else {
                    continue;
                };
                let base_hunk = &file.hunks[hunk_ix];
                let key = hunk_key(file, base_hunk);
                if !expanded.contains(&key) {
                    desired[hunk_ix] = Some((base_start, base_end));
                    continue;
                }
                let Some(first_change) = base_hunk.lines.iter().position(is_change) else {
                    desired[hunk_ix] = Some((base_start, base_end));
                    continue;
                };
                let last_change = base_hunk.lines.len()
                    - 1
                    - base_hunk
                        .lines
                        .iter()
                        .rev()
                        .position(is_change)
                        .unwrap_or(0);
                let leading_context = base_hunk.lines[..first_change]
                    .iter()
                    .filter(|line| line.kind == DiffLineType::Context)
                    .count();
                let trailing_context = base_hunk.lines[last_change + 1..]
                    .iter()
                    .filter(|line| line.kind == DiffLineType::Context)
                    .count();

                // Do not extend into an adjacent base hunk's existing lines.
                let lower_bound = members[..position]
                    .iter()
                    .rev()
                    .find_map(|&prev| mappings[prev].map(|(_, _, end)| end))
                    .unwrap_or(0);
                let upper_bound = members[position + 1..]
                    .iter()
                    .find_map(|&next| mappings[next].map(|(_, start, _)| start))
                    .unwrap_or(alt_hunk.lines.len());

                let mut start = base_start;
                let mut remaining = max_context.saturating_sub(leading_context);
                while start > lower_bound && remaining > 0 {
                    let candidate = &alt_hunk.lines[start - 1];
                    if is_change(candidate) {
                        break;
                    }
                    if candidate.kind == DiffLineType::Context {
                        remaining -= 1;
                    }
                    start -= 1;
                }
                let mut end = base_end;
                let mut remaining = max_context.saturating_sub(trailing_context);
                while end < upper_bound && remaining > 0 {
                    let candidate = &alt_hunk.lines[end];
                    if is_change(candidate) {
                        break;
                    }
                    if candidate.kind == DiffLineType::Context {
                        remaining -= 1;
                    }
                    end += 1;
                }
                desired[hunk_ix] = Some((start, end));
            }

            // Adjacent expanded hunks must not claim the same gap lines. Split
            // the overlap at its midpoint so every source line stays in one
            // hunk and no row is duplicated.
            for pair in members.windows(2) {
                let left = pair[0];
                let right = pair[1];
                let (Some((_, left_end)), Some((right_start, _))) = (desired[left], desired[right])
                else {
                    continue;
                };
                if left_end > right_start {
                    let split = left_end.midpoint(right_start);
                    if let Some((start, _)) = desired[left] {
                        desired[left] = Some((start, split));
                    }
                    if let Some((_, end)) = desired[right] {
                        desired[right] = Some((split, end));
                    }
                }
            }
        }

        for (hunk_ix, mapped) in mappings.iter().enumerate() {
            let Some((alt_ix, base_start, base_end)) = *mapped else {
                continue;
            };
            let Some((start, end)) = desired[hunk_ix] else {
                continue;
            };
            if start == base_start && end == base_end {
                continue;
            }
            let Some(alt_hunk) = expanded_file.hunks.get(alt_ix) else {
                continue;
            };
            let mut hunk = file.hunks[hunk_ix].clone();
            hunk.lines = alt_hunk.lines[start..end].to_vec();
            update_header(&mut hunk);
            displayed.files[file_ix].hunks[hunk_ix] = hunk;
        }
    }
    displayed
}

fn update_header(hunk: &mut DiffHunk) {
    let old_start = hunk
        .lines
        .iter()
        .filter_map(|line| line.old_line)
        .min()
        .unwrap_or(hunk.old_start);
    let new_start = hunk
        .lines
        .iter()
        .filter_map(|line| line.new_line)
        .min()
        .unwrap_or(hunk.new_start);
    let old_count = hunk
        .lines
        .iter()
        .filter(|line| line.old_line.is_some())
        .count() as u32;
    let new_count = hunk
        .lines
        .iter()
        .filter(|line| line.new_line.is_some())
        .count() as u32;
    let suffix = hunk
        .header
        .find(" @@")
        .map(|ix| &hunk.header[ix + 3..])
        .unwrap_or("");
    hunk.old_start = old_start;
    hunk.new_start = new_start;
    hunk.header = format!(
        "@@ -{}{} +{}{} @@{}",
        old_start,
        count_suffix(old_count),
        new_start,
        count_suffix(new_count),
        suffix
    );
}

fn count_suffix(count: u32) -> String {
    if count == 1 {
        String::new()
    } else {
        format!(",{count}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffLine, DiffLineType, DiffResponse, DiffSource, DiffSummary, FileStatus};

    fn line(kind: DiffLineType, text: &str, old: Option<u32>, new: Option<u32>) -> DiffLine {
        DiffLine {
            kind,
            text: text.into(),
            old_line: old,
            new_line: new,
        }
    }

    fn context(text: &str, n: u32) -> DiffLine {
        line(DiffLineType::Context, text, Some(n), Some(n))
    }

    fn add(text: &str, n: u32) -> DiffLine {
        line(DiffLineType::Add, text, None, Some(n))
    }

    fn hunk(old_start: u32, new_start: u32, lines: Vec<DiffLine>) -> DiffHunk {
        DiffHunk {
            header: format!("@@ -{old_start} +{new_start} @@"),
            old_start,
            new_start,
            lines,
        }
    }

    fn file(hunks: Vec<DiffHunk>) -> DiffFile {
        DiffFile {
            id: "f1".into(),
            submodule_path: None,
            old_path: "a.txt".into(),
            new_path: "a.txt".into(),
            status: FileStatus::Modified,
            additions: 0,
            deletions: 0,
            hunks,
        }
    }

    fn diff(file: DiffFile) -> DiffResponse {
        DiffResponse {
            previews: Default::default(),
            id: "d1".into(),
            revision: "r1".into(),
            source: DiffSource::Worktree,
            label: "L".into(),
            base: "HEAD".into(),
            target: "worktree".into(),
            files: vec![file],
            summary: DiffSummary {
                files: 1,
                additions: 0,
                deletions: 0,
            },
        }
    }

    fn base_with_two_hunks() -> DiffResponse {
        diff(file(vec![
            hunk(
                8,
                8,
                vec![
                    context("c8", 8),
                    context("c9", 9),
                    context("c10", 10),
                    line(DiffLineType::Delete, "old11", Some(11), None),
                    add("new11", 11),
                    context("c12", 12),
                    context("c13", 13),
                    context("c14", 14),
                ],
            ),
            hunk(
                20,
                20,
                vec![
                    context("c20", 20),
                    context("c21", 21),
                    context("c22", 22),
                    add("new23", 23),
                    context("c24", 24),
                    context("c25", 25),
                    context("c26", 26),
                ],
            ),
        ]))
    }

    fn expanded_with_two_hunks_merged() -> DiffResponse {
        let lines: Vec<DiffLine> = (1..=32).map(|n| context(&format!("c{n}"), n)).collect();
        let mut lines = lines;
        lines[10] = line(DiffLineType::Delete, "old11", Some(11), None);
        lines[11] = add("new11", 11);
        lines[22] = add("new23", 23);
        // Remove duplicated context created by replacing lines; easier build:
        let mut merged = Vec::new();
        for n in 1..=10 {
            merged.push(context(&format!("c{n}"), n));
        }
        merged.push(line(DiffLineType::Delete, "old11", Some(11), None));
        merged.push(add("new11", 11));
        for n in 12..=22 {
            merged.push(context(&format!("c{n}"), n));
        }
        merged.push(add("new23", 23));
        for n in 24..=32 {
            merged.push(context(&format!("c{n}"), n));
        }
        diff(file(vec![hunk(1, 1, merged)]))
    }

    #[test]
    fn expanding_one_hunk_keeps_the_other_hunk_identical() {
        let base = base_with_two_hunks();
        let expanded_diff = expanded_with_two_hunks_merged();
        let key = hunk_key(&base.files[0], &base.files[0].hunks[0]);
        let mut keys = BTreeSet::new();
        keys.insert(key);
        let out = apply_expanded_hunks(&base, &expanded_diff, &keys, EXPANDED_CONTEXT);
        assert_eq!(out.id, base.id);
        assert_eq!(out.revision, base.revision);
        assert_eq!(out.label, base.label);
        assert_eq!(out.files[0].hunks[1], base.files[0].hunks[1]);
        let hunk = &out.files[0].hunks[0];
        assert!(hunk.lines.len() > base.files[0].hunks[0].lines.len());
        assert_eq!(hunk.lines.first().unwrap().old_line, Some(1));
        // The expanded hunk stops before the second hunk's first line.
        assert_eq!(hunk.lines.last().unwrap().old_line, Some(19));
        assert_eq!(out.files[0].hunks[1].lines[0].text, "c20");
    }

    #[test]
    fn both_expanded_hunks_share_the_gap_without_duplicates() {
        let base = base_with_two_hunks();
        let expanded_diff = expanded_with_two_hunks_merged();
        let keys: BTreeSet<_> = base.files[0]
            .hunks
            .iter()
            .map(|hunk| hunk_key(&base.files[0], hunk))
            .collect();
        let out = apply_expanded_hunks(&base, &expanded_diff, &keys, EXPANDED_CONTEXT);
        let first = &out.files[0].hunks[0];
        let second = &out.files[0].hunks[1];
        let first_last = first.lines.last().unwrap().old_line.unwrap();
        let second_first = second.lines.first().unwrap().old_line.unwrap();
        assert!(first_last < second_first, "{first_last} < {second_first}");
        assert_eq!(second_first, first_last + 1);
    }

    #[test]
    fn empty_expansion_set_returns_the_base_diff() {
        let base = base_with_two_hunks();
        let expanded_diff = expanded_with_two_hunks_merged();
        assert_eq!(
            apply_expanded_hunks(&base, &expanded_diff, &BTreeSet::new(), EXPANDED_CONTEXT),
            base
        );
    }

    #[test]
    fn header_reflects_the_trimmed_hunk_range() {
        let base = base_with_two_hunks();
        let expanded_diff = expanded_with_two_hunks_merged();
        let key = hunk_key(&base.files[0], &base.files[0].hunks[1]);
        let mut keys = BTreeSet::new();
        keys.insert(key);
        let out = apply_expanded_hunks(&base, &expanded_diff, &keys, EXPANDED_CONTEXT);
        let hunk = &out.files[0].hunks[1];
        assert!(hunk.header.starts_with("@@ -15,"), "{}", hunk.header);
        assert!(hunk.header.contains(" +15,"), "{}", hunk.header);
        assert_ne!(hunk.header, base.files[0].hunks[1].header);
    }

    #[test]
    fn mismatched_file_id_at_same_index_is_not_used() {
        let base = base_with_two_hunks();
        let mut expanded_diff = expanded_with_two_hunks_merged();
        expanded_diff.files[0].id = "other-file".into();
        let key = hunk_key(&base.files[0], &base.files[0].hunks[0]);
        let mut keys = BTreeSet::new();
        keys.insert(key);
        let out = apply_expanded_hunks(&base, &expanded_diff, &keys, EXPANDED_CONTEXT);
        assert_eq!(out.files[0].hunks, base.files[0].hunks);
    }

    #[test]
    fn missing_expanded_hunk_leaves_base_unchanged() {
        let base = base_with_two_hunks();
        let mut expanded_diff = expanded_with_two_hunks_merged();
        // Break the selected hunk's changed line so it no longer maps.
        let line = expanded_diff.files[0].hunks[0]
            .lines
            .iter_mut()
            .find(|line| line.kind == DiffLineType::Delete)
            .expect("delete line");
        line.text = "different".into();
        let key = hunk_key(&base.files[0], &base.files[0].hunks[0]);
        let mut keys = BTreeSet::new();
        keys.insert(key);
        let out = apply_expanded_hunks(&base, &expanded_diff, &keys, EXPANDED_CONTEXT);
        assert_eq!(out.files[0].hunks, base.files[0].hunks);
    }
}
