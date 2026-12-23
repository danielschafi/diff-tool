import { createHash } from 'node:crypto';
import type { DeliveryDestination, DeliveryPreviewResponse, Note } from '../shared/types.js';

export const STALE_PREVIEW_MESSAGE = 'Preview is stale; refresh preview before sending';

export interface DeliveryExpectations {
  expectedVersions?: Record<string, string>;
  expectedSessionId?: string | null;
  expectedPayload?: string;
}

export class StalePreviewError extends Error {
  readonly stale = true as const;
  constructor(message = STALE_PREVIEW_MESSAGE) {
    super(message);
    this.name = 'StalePreviewError';
  }
}

function canonicalJson(value: unknown): string {
  if (value === null || typeof value !== 'object') return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(item => (item === undefined ? 'null' : canonicalJson(item))).join(',')}]`;
  const entries = Object.entries(value as Record<string, unknown>)
    .filter(([, v]) => v !== undefined)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonicalJson(v)}`).join(',')}}`;
}

/** Deterministic version token over the canonical fields of a note. */
export function noteVersion(note: Note): string {
  const canonical = canonicalJson({
    id: note.id,
    reviewId: note.reviewId,
    mode: note.mode,
    body: note.body,
    sessionId: note.sessionId,
    status: note.status,
    updatedAt: note.updatedAt,
    anchor: note.anchor,
  });
  return createHash('sha256').update(canonical, 'utf8').digest('hex').slice(0, 16);
}

export function deliveryDestination(sessionId: string | null): DeliveryDestination {
  if (!sessionId) return 'copy';
  return sessionId.startsWith('pi:') ? 'pi' : 'herdr';
}

/** Non-mutating delivery preview matching deliverNotes validation and payload formatting. */
export function previewDelivery(notes: Note[]): DeliveryPreviewResponse {
  const payload = feedbackPayload(notes);
  const versions = Object.fromEntries(notes.map(note => [note.id, noteVersion(note)]));
  const firstSessionId = notes[0]?.sessionId ?? null;
  const mixedSessions = notes.some(note => (note.sessionId ?? null) !== firstSessionId);
  const sessionId = mixedSessions ? null : firstSessionId;
  const destination = deliveryDestination(sessionId);

  let error: string | undefined;
  if (!sessionId || mixedSessions) {
    error = 'Choose one agent session to send to';
  } else if (notes.some(note => note.status !== 'draft')) {
    error = 'One or more items were already sent or queued';
  }

  return {
    notes,
    versions,
    payload,
    sessionId,
    destination,
    canSend: !error,
    ...(error ? { error } : {}),
  };
}

export function hasDeliveryExpectations(expectations?: DeliveryExpectations): boolean {
  return !!expectations && (
    expectations.expectedVersions !== undefined ||
    expectations.expectedSessionId !== undefined ||
    expectations.expectedPayload !== undefined
  );
}

/** Throws StalePreviewError if any caller-supplied preview expectation no longer matches. */
export function assertDeliveryFresh(notes: Note[], expectations?: DeliveryExpectations): void {
  if (!expectations) return;
  if (expectations.expectedVersions !== undefined) {
    const keys = Object.keys(expectations.expectedVersions);
    if (keys.length !== notes.length || notes.some(note => expectations.expectedVersions![note.id] !== noteVersion(note))) {
      throw new StalePreviewError();
    }
  }
  if (expectations.expectedSessionId !== undefined) {
    if (notes.some(note => (note.sessionId ?? null) !== expectations.expectedSessionId)) {
      throw new StalePreviewError();
    }
  }
  if (expectations.expectedPayload !== undefined) {
    if (feedbackPayload(notes) !== expectations.expectedPayload) {
      throw new StalePreviewError();
    }
  }
}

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
      ? `\nAnswer with ${idKind} ${note.id}: call the diff_tool_answer MCP tool, or run \`diff-tool answer ${note.id} --text "<your answer>"\`.`
      : `\nReport the result with ${idKind} ${note.id}: call the diff_tool_reply MCP tool, or run \`diff-tool reply ${note.id} --text "<summary>"\`.`;
    if (note.sessionId?.startsWith('pi:')) response = `\nUse diff_tool_reply with noteId ${note.id}.`;
    const location = anchor.worktree ? `\nReview worktree: ${anchor.worktree}. Use this folder for this item.` : '';
    return `[${kind} ${note.id}] ${anchorLabel(note)}${location}\n${kind}: ${note.body}${original}${marker}${revision}${response}`;
  });
  const preamble = 'Diff Tool review feedback. Each item names a file and the exact lines it refers to. Handle each item on its own and respond with its ID.';
  return `${preamble}\n\n${items.join('\n\n')}`;
}
