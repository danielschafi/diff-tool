import { createHash } from 'node:crypto';
import type { Note } from '../shared/types.js';

function anchorLabel(note: Note): string {
  const line = note.anchor.newLine ?? note.anchor.oldLine;
  const end = note.anchor.endNewLine ?? note.anchor.endOldLine;
  const range = line == null ? '' : `:${line}${end != null && end !== line ? `-${end}` : ''}`;
  return `${note.anchor.path}${range}`;
}

/** Explicit copy fallback until an agent transport is connected. */
export function feedbackPayload(notes: Note[]): string {
  return notes.map(note => {
    const kind = note.mode === 'ask' ? 'Question' : 'Change request';
    const original = note.anchor.originalText ? `\nSelected code:\n${note.anchor.originalText}` : '';
    const line = note.anchor.newLine ?? note.anchor.oldLine;
    const hash = note.anchor.originalText
      ? createHash('sha256').update(note.anchor.originalText, 'utf8').digest('hex').slice(0, 8)
      : null;
    const marker = line != null && hash ? `\nLine check: ${line}#${hash} (SHA-256 of exact selected text; verify before editing)` : '';
    const revision = note.anchor.revision ? `\nDiff revision: ${note.anchor.revision}` : '';
    let response = note.mode === 'ask'
      ? `\nReturn the answer through the configured Diff Tool answer hook using question ID ${note.id}.`
      : `\nReturn the result through the configured Diff Tool reply hook using request ID ${note.id}.`;
    if (note.sessionId?.startsWith('pi:')) response = `\nUse diff_tool_reply with noteId ${note.id}.`;
    const location = note.anchor.worktree ? `\nReview worktree: ${note.anchor.worktree}. Use this folder for this item.` : '';
    return `[${kind} ${note.id}] ${anchorLabel(note)}${location}\n${note.body}${original}${marker}${revision}${response}`;
  }).join('\n\n');
}
