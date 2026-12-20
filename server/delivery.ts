import { createHash } from 'node:crypto';
import type { Note } from '../shared/types.js';

function anchorLabel(note: Note): string {
  const anchor = note.anchor;
  const isNew = anchor.side !== 'old';
  const line = isNew ? (anchor.newLine ?? anchor.oldLine) : (anchor.oldLine ?? anchor.newLine);
  const end = isNew ? (anchor.endNewLine ?? anchor.endOldLine) : (anchor.endOldLine ?? anchor.endNewLine);
  if (line == null) return `${anchor.path}, unknown lines`;
  const span = end != null && end !== line ? `-${end}` : '';
  return isNew ? `${anchor.path}, new lines ${line}${span}` : `${anchor.path}, old lines ${line}${span} (shown as deleted)`;
}

/** Explicit copy fallback until an agent transport is connected. */
export function feedbackPayload(notes: Note[]): string {
  const items = notes.map(note => {
    const ask = note.mode === 'ask';
    const kind = ask ? 'Question' : 'Change request';
    const idKind = ask ? 'question ID' : 'request ID';
    const original = note.anchor.originalText ? `\nSelected code:\n${note.anchor.originalText}` : '';
    const anchor = note.anchor;
    const isNew = anchor.side !== 'old';
    const line = isNew ? (anchor.newLine ?? anchor.oldLine) : (anchor.oldLine ?? anchor.newLine);
    const hash = anchor.originalText
      ? createHash('sha256').update(anchor.originalText, 'utf8').digest('hex').slice(0, 8)
      : null;
    const marker = line != null && hash
      ? `\nLine check: ${line}#${hash} (SHA-256 prefix of the selected code). If the lines moved, find the selected code in the current file; the ID and the selected code stay the reference.`
      : '';
    const revision = anchor.revision ? `\nDiff revision: ${anchor.revision}` : '';
    let response = ask
      ? `\nAnswer with ${idKind} ${note.id}: call the diff_tool_answer MCP tool, or the answer hook command.`
      : `\nReport the result with ${idKind} ${note.id}: call the diff_tool_reply MCP tool, or the reply hook command.`;
    if (note.sessionId?.startsWith('pi:')) response = `\nUse diff_tool_reply with noteId ${note.id}.`;
    const location = anchor.worktree ? `\nReview worktree: ${anchor.worktree}. Use this folder for this item.` : '';
    return `[${kind} ${note.id}] ${anchorLabel(note)}${location}\n${kind}: ${note.body}${original}${marker}${revision}${response}`;
  });
  const preamble = 'Diff Tool review feedback. Each item names a file and the exact lines it refers to. Handle each item on its own and respond with its ID.';
  return `${preamble}\n\n${items.join('\n\n')}`;
}
