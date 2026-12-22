export type DiffSource = 'worktree' | 'commit' | 'branch' | 'turn';

export interface DiffLine {
  type: 'context' | 'add' | 'delete' | 'meta';
  text: string;
  oldLine: number | null;
  newLine: number | null;
}

export interface DiffHunk {
  header: string;
  oldStart: number;
  newStart: number;
  lines: DiffLine[];
}

export interface DiffFile {
  id: string;
  /** Superproject-relative browser group; equals newPath for a gitlink entry. */
  submodulePath?: string;
  oldPath: string;
  newPath: string;
  status: 'added' | 'modified' | 'deleted' | 'renamed' | 'binary';
  additions: number;
  deletions: number;
  hunks: DiffHunk[];
}

export interface DiffResponse {
  id: string;
  revision: string;
  source: DiffSource;
  label: string;
  base: string;
  target: string;
  files: DiffFile[];
  /** Snapshot image blobs, keyed by file ID, in base64. */
  previews?: Record<string, { before?: string; after?: string }>;
  summary: { files: number; additions: number; deletions: number };
}

export interface RepoInfo {
  name: string;
  path: string;
  branch: string;
  head: string | null;
}

export interface Anchor {
  path: string;
  oldLine?: number | null;
  newLine?: number | null;
  endOldLine?: number | null;
  endNewLine?: number | null;
  side?: 'old' | 'new';
  revision?: string;
  originalText?: string;
  [key: string]: unknown;
}

export interface Note {
  id: string;
  reviewId: string;
  mode: 'change' | 'ask';
  body: string;
  anchor: Anchor;
  sessionId: string | null;
  status: 'draft' | 'queued' | 'sent' | 'answered' | 'error';
  answer: string | null;
  reply: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface Turn {
  id: string;
  sessionId: string;
  status: 'capturing' | 'ready';
  startedAt: string;
  readyAt: string | null;
  beforeTree: string;
  afterTree: string | null;
  label: string | null;
}

export type DeliveryDestination = 'copy' | 'pi' | 'herdr';

export interface DeliveryPreviewResponse {
  notes: Note[];
  versions: Record<string, string>;
  payload: string;
  sessionId: string | null;
  destination: DeliveryDestination;
  canSend: boolean;
  error?: string;
}

export interface StaleSendResponse {
  error: string;
  stale: true;
}
