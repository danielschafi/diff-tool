import { randomUUID } from 'node:crypto';
import { mkdir } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import type { Anchor, Note, Turn } from '../shared/types.js';
import { assertDeliveryFresh, hasDeliveryExpectations, StalePreviewError, type DeliveryExpectations } from './delivery.js';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

export interface Dispatch {
  id: string;
  noteIds: string[];
  sessionId: string;
  payload: string;
  status: 'queued' | 'sending' | 'sent' | 'failed' | 'cancelled';
  error: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface Store {
  db: DatabaseSync;
  listNotes(reviewId?: string): Note[];
  getNote(id: string): Note | null;
  createNote(input: { reviewId: string; mode: 'change' | 'ask'; body: string; anchor: Anchor; sessionId?: string | null }): Note;
  updateNote(id: string, patch: Partial<Pick<Note, 'body' | 'mode' | 'status' | 'answer' | 'reply' | 'sessionId'>>): Note | null;
  deleteDraftNote(id: string): boolean;
  listTurns(): Turn[];
  getTurn(id: string): Turn | null;
  startTurn(sessionId: string, beforeTree: string, label?: string): Turn;
  readyTurn(id: string, afterTree: string): Turn | null;
  enqueueDispatch(notes: Note[], sessionId: string, payload: string, expectations?: DeliveryExpectations): Dispatch;
  listQueuedDispatches(): Dispatch[];
  claimDispatch(id: string): boolean;
  finishDispatch(id: string, status: 'queued' | 'sent' | 'failed' | 'cancelled', error?: string): Dispatch | null;
  getDispatch(id: string): Dispatch | null;
  findQueuedDispatchForNote(noteId: string): Dispatch | null;
  close(): void;
}

function rowDispatch(row: Record<string, unknown>): Dispatch {
  return {
    id: String(row.id),
    noteIds: JSON.parse(String(row.note_ids_json)) as string[],
    sessionId: String(row.session_id),
    payload: String(row.payload),
    status: row.status as Dispatch['status'],
    error: row.error == null ? null : String(row.error),
    createdAt: String(row.created_at),
    updatedAt: String(row.updated_at),
  };
}

function rowNote(row: Record<string, unknown>): Note {
  return {
    id: String(row.id), reviewId: String(row.review_id), mode: row.mode as Note['mode'],
    body: String(row.body), anchor: JSON.parse(String(row.anchor_json)) as Anchor,
    sessionId: row.session_id == null ? null : String(row.session_id),
    status: row.status as Note['status'],
    answer: row.answer == null ? null : String(row.answer),
    reply: row.reply == null ? null : String(row.reply),
    createdAt: String(row.created_at), updatedAt: String(row.updated_at),
  };
}

function rowTurn(row: Record<string, unknown>): Turn {
  return {
    id: String(row.id), sessionId: String(row.session_id),
    status: row.status as Turn['status'],
    startedAt: String(row.started_at),
    readyAt: row.ready_at == null ? null : String(row.ready_at),
    beforeTree: String(row.before_tree),
    afterTree: row.after_tree == null ? null : String(row.after_tree),
    label: row.label == null ? null : String(row.label),
  };
}

export async function openStore(repo: string): Promise<Store> {
  const { stdout } = await execFileAsync('git', ['rev-parse', '--git-path', 'diff-tool/review.sqlite'], { cwd: repo });
  const path = resolve(repo, stdout.trim());
  await mkdir(dirname(path), { recursive: true });
  const db = new DatabaseSync(path);
  db.exec(`
    PRAGMA journal_mode = WAL;
    CREATE TABLE IF NOT EXISTS notes (
      id TEXT PRIMARY KEY,
      review_id TEXT NOT NULL,
      mode TEXT NOT NULL,
      body TEXT NOT NULL,
      anchor_json TEXT NOT NULL,
      session_id TEXT,
      status TEXT NOT NULL,
      answer TEXT,
      reply TEXT,
      created_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS notes_review_id ON notes(review_id);
    CREATE TABLE IF NOT EXISTS turns (
      id TEXT PRIMARY KEY,
      session_id TEXT NOT NULL,
      status TEXT NOT NULL,
      started_at TEXT NOT NULL,
      ready_at TEXT,
      before_tree TEXT NOT NULL,
      after_tree TEXT,
      label TEXT
    );
    CREATE INDEX IF NOT EXISTS turns_started_at ON turns(started_at DESC);
    CREATE TABLE IF NOT EXISTS dispatches (
      id TEXT PRIMARY KEY,
      note_ids_json TEXT NOT NULL,
      session_id TEXT NOT NULL,
      payload TEXT NOT NULL,
      status TEXT NOT NULL,
      error TEXT,
      created_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS dispatches_status ON dispatches(status, created_at);
  `);
  // A process can stop after sending to Herdr but before recording the reply.
  // Do not replay that uncertain delivery on restart: a duplicate change request
  // is worse than asking the user to inspect and retry it explicitly.
  db.exec('BEGIN IMMEDIATE');
  try {
    const interrupted = db.prepare("SELECT note_ids_json FROM dispatches WHERE status='sending'").all();
    const now = new Date().toISOString();
    db.prepare("UPDATE dispatches SET status='failed', error='Delivery interrupted; check the agent session before retrying', updated_at=? WHERE status='sending'")
      .run(now);
    const updateNote = db.prepare("UPDATE notes SET status='error', updated_at=? WHERE id=? AND status='queued'");
    for (const row of interrupted) {
      for (const noteId of JSON.parse(String(row.note_ids_json)) as string[]) updateNote.run(now, noteId);
    }
    db.exec('COMMIT');
  } catch (error) {
    db.exec('ROLLBACK');
    throw error;
  }

  const api: Store = {
    db,
    listNotes(reviewId) {
      const rows = reviewId
        ? db.prepare('SELECT * FROM notes WHERE review_id = ? ORDER BY created_at, id').all(reviewId)
        : db.prepare('SELECT * FROM notes ORDER BY created_at, id').all();
      return rows.map(row => rowNote(row as Record<string, unknown>));
    },
    getNote(id) {
      const row = db.prepare('SELECT * FROM notes WHERE id = ?').get(id);
      return row ? rowNote(row as Record<string, unknown>) : null;
    },
    createNote(input) {
      const now = new Date().toISOString();
      const note: Note = {
        id: randomUUID(), reviewId: input.reviewId, mode: input.mode,
        body: input.body, anchor: input.anchor, sessionId: input.sessionId ?? null,
        status: 'draft', answer: null, reply: null,
        createdAt: now, updatedAt: now,
      };
      db.prepare(`INSERT INTO notes (id, review_id, mode, body, anchor_json, session_id, status, answer, reply, created_at, updated_at)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`).run(
        note.id, note.reviewId, note.mode, note.body, JSON.stringify(note.anchor), note.sessionId,
        note.status, note.answer, note.reply, note.createdAt, note.updatedAt,
      );
      return note;
    },
    updateNote(id, patch) {
      const old = api.getNote(id);
      if (!old) return null;
      const updated = { ...old, ...patch, updatedAt: new Date().toISOString() };
      db.prepare(`UPDATE notes SET mode=?, body=?, session_id=?, status=?, answer=?, reply=?, updated_at=? WHERE id=?`).run(
        updated.mode, updated.body, updated.sessionId, updated.status, updated.answer,
        updated.reply, updated.updatedAt, id,
      );
      return updated;
    },
    deleteDraftNote(id) {
      return db.prepare("DELETE FROM notes WHERE id=? AND status='draft'").run(id).changes === 1;
    },
    listTurns() {
      return db.prepare('SELECT * FROM turns ORDER BY started_at DESC').all()
        .map(row => rowTurn(row as Record<string, unknown>));
    },
    getTurn(id) {
      const row = db.prepare('SELECT * FROM turns WHERE id=?').get(id);
      return row ? rowTurn(row as Record<string, unknown>) : null;
    },
    startTurn(sessionId, beforeTree, label) {
      const turn: Turn = {
        id: randomUUID(), sessionId, status: 'capturing',
        startedAt: new Date().toISOString(), readyAt: null, beforeTree, afterTree: null,
        label: label || null,
      };
      db.prepare(`INSERT INTO turns (id, session_id, status, started_at, ready_at, before_tree, after_tree, label)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?)`).run(
        turn.id, turn.sessionId, turn.status, turn.startedAt, turn.readyAt,
        turn.beforeTree, turn.afterTree, turn.label,
      );
      return turn;
    },
    readyTurn(id, afterTree) {
      const old = api.getTurn(id);
      if (!old) return null;
      const now = new Date().toISOString();
      db.prepare('UPDATE turns SET status=?, ready_at=?, after_tree=? WHERE id=?')
        .run('ready', now, afterTree, id);
      return { ...old, status: 'ready', readyAt: now, afterTree };
    },
    enqueueDispatch(notes, sessionId, payload, expectations) {
      if (!notes.length || notes.some(note => note.sessionId !== sessionId)) {
        throw new Error('Dispatch needs notes for one selected session');
      }
      const now = new Date().toISOString();
      const dispatch: Dispatch = {
        id: randomUUID(), noteIds: notes.map(note => note.id), sessionId, payload,
        status: 'queued', error: null, createdAt: now, updatedAt: now,
      };
      db.exec('BEGIN IMMEDIATE');
      try {
        const currentNotes: Note[] = [];
        for (const note of notes) {
          const current = api.getNote(note.id);
          if (!current) {
            if (hasDeliveryExpectations(expectations)) throw new StalePreviewError();
            throw new Error('Only unsent drafts can be dispatched');
          }
          currentNotes.push(current);
        }
        assertDeliveryFresh(currentNotes, expectations);
        if (currentNotes.some(current => current.status !== 'draft')) {
          throw new Error('Only unsent drafts can be dispatched');
        }
        if (currentNotes.some(current => current.sessionId !== sessionId)) {
          throw new Error('Dispatch needs notes for one selected session');
        }
        db.prepare(`INSERT INTO dispatches (id, note_ids_json, session_id, payload, status, error, created_at, updated_at)
          VALUES (?, ?, ?, ?, ?, ?, ?, ?)`).run(
          dispatch.id, JSON.stringify(dispatch.noteIds), dispatch.sessionId, dispatch.payload,
          dispatch.status, dispatch.error, dispatch.createdAt, dispatch.updatedAt,
        );
        const update = db.prepare('UPDATE notes SET status=?, updated_at=? WHERE id=?');
        for (const note of notes) update.run('queued', now, note.id);
        db.exec('COMMIT');
      } catch (error) {
        db.exec('ROLLBACK');
        throw error;
      }
      return dispatch;
    },
    listQueuedDispatches() {
      return db.prepare("SELECT * FROM dispatches WHERE status='queued' ORDER BY created_at, id").all()
        .map(row => rowDispatch(row as Record<string, unknown>));
    },
    claimDispatch(id) {
      const now = new Date().toISOString();
      const result = db.prepare("UPDATE dispatches SET status='sending', updated_at=? WHERE id=? AND status='queued'")
        .run(now, id);
      return result.changes === 1;
    },
    finishDispatch(id, status, error) {
      const dispatch = api.getDispatch(id);
      if (!dispatch) return null;
      const allowed = dispatch.status === 'queued' ? status === 'cancelled' :
        dispatch.status === 'sending' ? status !== 'cancelled' : false;
      if (!allowed) return null;
      const noteStatus = status === 'sent' ? 'sent' : status === 'failed' ? 'error' : status === 'cancelled' ? 'draft' : 'queued';
      const now = new Date().toISOString();
      db.exec('BEGIN IMMEDIATE');
      try {
        db.prepare('UPDATE dispatches SET status=?, error=?, updated_at=? WHERE id=?')
          .run(status, error || null, now, id);
        const update = db.prepare("UPDATE notes SET status=?, updated_at=? WHERE id=? AND status='queued'");
        for (const noteId of dispatch.noteIds) update.run(noteStatus, now, noteId);
        db.exec('COMMIT');
      } catch (cause) {
        db.exec('ROLLBACK');
        throw cause;
      }
      return { ...dispatch, status, error: error || null, updatedAt: now };
    },
    getDispatch(id) {
      const row = db.prepare('SELECT * FROM dispatches WHERE id=?').get(id);
      return row ? rowDispatch(row as Record<string, unknown>) : null;
    },
    findQueuedDispatchForNote(noteId) {
      return api.listQueuedDispatches().find(dispatch => dispatch.noteIds.includes(noteId)) || null;
    },
    close() { db.close(); },
  };
  return api;
}
