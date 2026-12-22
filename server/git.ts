import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstat, mkdtemp, realpath, rm, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { promisify } from 'node:util';
import type { DiffFile, DiffHunk, DiffLine, DiffResponse, DiffSource, RepoInfo } from '../shared/types.js';

const execFileAsync = promisify(execFile);
const MAX_BUFFER = 128 * 1024 * 1024;

async function git(cwd: string, args: string[], env?: NodeJS.ProcessEnv): Promise<string> {
  const { stdout } = await execFileAsync('git', args, {
    cwd,
    windowsHide: true,
    env: env ? { ...process.env, ...env } : process.env,
    maxBuffer: MAX_BUFFER,
    encoding: 'utf8',
  });
  return stdout.replace(/\r?\n$/, '');
}

async function tryGit(cwd: string, args: string[]): Promise<string | null> {
  try { return await git(cwd, args); } catch { return null; }
}

export async function findRepo(cwd: string): Promise<string> {
  return git(cwd, ['rev-parse', '--show-toplevel']);
}

async function canonical(path: string): Promise<string> {
  return resolve(await realpath(path).catch(() => path));
}

async function registeredTrees(repo: string) {
  const [raw, repoReal] = await Promise.all([
    git(repo, ['worktree', 'list', '--porcelain', '-z']),
    canonical(repo),
  ]);
  const records = raw.split('\0\0').flatMap(record => {
    const [first, ...fields] = record.split('\0');
    if (!first.startsWith('worktree ') || fields.some(f => f === 'bare' || f.startsWith('prunable'))) return [];
    const path = first.slice(9);
    const branch = fields.find(f => f.startsWith('branch '))?.slice(7).replace(/^refs\/heads\//, '');
    const head = fields.find(f => f.startsWith('HEAD '))?.slice(5, 13);
    return [{ path, branch: branch || `Detached ${head}`, name: basename(path) }];
  });
  return Promise.all(records.map(async entry => ({
    ...entry,
    current: (await canonical(entry.path)) === repoReal,
  })));
}

export async function reviewTree(repo: string, path?: string) {
  if (!path) return repo;
  const [repoReal, targetReal] = await Promise.all([canonical(repo), canonical(path)]);
  if (targetReal === repoReal) return repo;
  const trees = await registeredTrees(repo);
  const matching = await Promise.all(trees.map(async tree => ({
    tree,
    matches: tree.path === path || (await canonical(tree.path)) === targetReal,
  })));
  const entry = matching.find(item => item.matches)?.tree;
  if (!entry) throw new Error('Worktree is no longer registered. Choose another worktree.');
  const common = ['rev-parse', '--path-format=absolute', '--git-common-dir'];
  const [home, target, top] = await Promise.all([git(repo, common), git(path, common), findRepo(path)]);
  if (home !== target || (await canonical(top)) !== targetReal) throw new Error('Worktree does not belong to this repository');
  return path;
}

async function modifiedAt(path: string) {
  const metadata = await lstat(path).catch(() => null);
  return metadata?.mtimeMs ?? 0;
}

async function changedPathTime(root: string, path: string, deleted: boolean) {
  // For a deletion, the nearest surviving parent is the only filesystem timestamp left.
  if (!deleted) return modifiedAt(path);
  let parent = path;
  while (parent !== root) {
    parent = dirname(parent);
    const time = await modifiedAt(parent);
    if (time) return time;
  }
  return 0;
}

export async function listWorktrees(repo: string) {
  const trees = await Promise.all((await registeredTrees(repo)).map(async tree => {
    const [status, gitDir] = await Promise.all([
      tryGit(tree.path, ['--no-optional-locks', 'status', '--porcelain=v1', '-z', '-uall']),
      tryGit(tree.path, ['rev-parse', '--absolute-git-dir']),
    ]);
    const root = resolve(tree.path);
    const changedPaths: { path: string; deleted: boolean }[] = [];
    let staged = false;
    const records = status?.split('\0') || [];
    for (let i = 0; i < records.length && records[i]; i++) {
      const [index, worktree] = records[i];
      staged ||= index !== ' ' && index !== '?';
      changedPaths.push({ path: join(root, records[i].slice(3)), deleted: worktree === 'D' });
      if (/[RC]/.test(index + worktree)) i++;
    }

    const [createdAt = 0, headAt = 0, reflogAt = 0, indexAt = 0] = gitDir ? await Promise.all([
      stat(gitDir).then(metadata => metadata.birthtimeMs).catch(() => 0),
      modifiedAt(join(gitDir, 'HEAD')),
      modifiedAt(join(gitDir, 'logs', 'HEAD')),
      staged ? modifiedAt(join(gitDir, 'index')) : 0,
    ]) : [];
    let activityAt = Math.max(createdAt, headAt, reflogAt, indexAt);
    if (gitDir && !reflogAt) {
      // A repository can disable reflogs; use the current commit date in that case.
      const commitTime = await tryGit(tree.path, ['log', '-1', '--no-show-signature', '--format=%ct']);
      activityAt = Math.max(activityAt, (Number(commitTime) || 0) * 1000);
    }
    for (let i = 0; i < changedPaths.length; i += 32) {
      const batch = changedPaths.slice(i, i + 32);
      const times = await Promise.all(batch.map(({ path, deleted }) => changedPathTime(root, path, deleted)));
      activityAt = Math.max(activityAt, ...times);
    }
    return { tree: { ...tree, changes: status === null ? null : changedPaths.length }, activityAt };
  }));
  return trees.sort((a, b) => b.activityAt - a.activityAt).map(({ tree }) => tree);
}

export async function repoInfo(repo: string): Promise<RepoInfo> {
  const [branch, head] = await Promise.all([
    tryGit(repo, ['branch', '--show-current']),
    tryGit(repo, ['rev-parse', '--verify', 'HEAD']),
  ]);
  return { name: basename(repo), path: repo, branch: branch || '(detached)', head };
}

export interface RefSuggestion {
  name: string;
  kind: 'branch' | 'tag' | 'commit';
  detail?: string;
}

/** Bounded choices for the comparison picker. Arbitrary Git refs still work in /api/diff. */
export async function listRefSuggestions(repo: string, query = ''): Promise<RefSuggestion[]> {
  const needle = query.trim().toLocaleLowerCase();
  const matches = (item: RefSuggestion) =>
    !needle || `${item.name}\n${item.detail || ''}`.toLocaleLowerCase().includes(needle);

  const [rawRefs, rawCommits] = await Promise.all([
    git(repo, [
      'for-each-ref', '--sort=-committerdate', '--count=2000',
      '--format=%(refname)%00%(refname:short)%00%(subject)',
      'refs/heads', 'refs/remotes', 'refs/tags',
    ]),
    tryGit(repo, ['log', '--all', '-8', '--pretty=format:%h%x00%s']),
  ]);

  const branches: RefSuggestion[] = [];
  const tags: RefSuggestion[] = [];
  for (const row of rawRefs.split('\n')) {
    if (!row) continue;
    const [fullName, name, subject] = row.split('\0');
    if (!fullName || !name || fullName.endsWith('/HEAD')) continue;
    if (fullName.startsWith('refs/heads/')) {
      const item = { name, kind: 'branch' as const, detail: `Local branch${subject ? ` · ${subject}` : ''}` };
      if (matches(item) && branches.length < 32) branches.push(item);
    } else if (fullName.startsWith('refs/remotes/')) {
      const item = { name, kind: 'branch' as const, detail: `Remote branch${subject ? ` · ${subject}` : ''}` };
      if (matches(item) && branches.length < 32) branches.push(item);
    } else if (fullName.startsWith('refs/tags/')) {
      const item = { name, kind: 'tag' as const, detail: subject || 'Tag' };
      if (matches(item) && tags.length < 10) tags.push(item);
    }
  }

  const commits = (rawCommits || '').split('\n').flatMap((row) => {
    const [name, detail] = row.split('\0');
    if (!name) return [];
    const item: RefSuggestion = { name, kind: 'commit', detail: detail || undefined };
    return matches(item) ? [item] : [];
  }).slice(0, 8);
  return [...branches, ...tags, ...commits].slice(0, 50);
}

export async function emptyTree(repo: string): Promise<string> {
  return git(repo, ['hash-object', '-w', '-t', 'tree', '/dev/null']);
}

/** Create a tree for the current working copy without modifying the user's index. */
export async function snapshotWorktree(repo: string): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'diff-tool-index-'));
  const env = { GIT_INDEX_FILE: join(dir, 'index') };
  try {
    const head = await tryGit(repo, ['rev-parse', '--verify', 'HEAD']);
    await git(repo, head ? ['read-tree', 'HEAD'] : ['read-tree', '--empty'], env);
    await git(repo, ['add', '-A', '--'], env);
    return await git(repo, ['write-tree'], env);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

/** Keep a captured tree reachable across ordinary Git garbage collection. */
export async function retainTurnTree(repo: string, turnId: string, phase: 'before' | 'after', tree: string): Promise<void> {
  if (!/^[0-9a-f-]{36}$/.test(turnId) || !/^[0-9a-f]{40,64}$/.test(tree)) {
    throw new Error('Invalid turn snapshot identifier');
  }
  await git(repo, ['update-ref', `refs/diff-tool/turns/${turnId}/${phase}`, tree]);
}

function unquotePath(raw: string): string {
  const s = raw.trim();
  if (!s.startsWith('"') || !s.endsWith('"')) return s;
  return s.slice(1, -1).replace(/\\([0-7]{3}|.)/g, (_, escaped: string) => {
    if (/^[0-7]{3}$/.test(escaped)) return String.fromCharCode(Number.parseInt(escaped, 8));
    const chars: Record<string, string> = { n: '\n', r: '\r', t: '\t' };
    return chars[escaped] ?? escaped;
  });
}

function pathFromMarker(marker: string): string {
  if (marker === '/dev/null') return '';
  const path = unquotePath(marker);
  return path.startsWith('a/') || path.startsWith('b/') ? path.slice(2) : path;
}

function headerPaths(line: string): { oldPath: string; newPath: string } {
  const quoted = /^diff --git ("a\/.*?") ("b\/.*")$/.exec(line);
  if (quoted) return { oldPath: pathFromMarker(quoted[1]), newPath: pathFromMarker(quoted[2]) };
  // Git does not quote spaces. For a same-path header, find the separator
  // whose two sides match (the path itself can contain " b/").
  const paths = line.slice('diff --git a/'.length);
  for (let i = paths.indexOf(' b/'); i !== -1; i = paths.indexOf(' b/', i + 1)) {
    if (paths.slice(0, i) === paths.slice(i + 3)) {
      return { oldPath: paths.slice(0, i), newPath: paths.slice(i + 3) };
    }
  }
  const plain = /^diff --git a\/(.*?) b\/(.*)$/.exec(line);
  return { oldPath: plain?.[1] ?? '', newPath: plain?.[2] ?? '' };
}

export function parsePatch(patch: string): DiffFile[] {
  const files: DiffFile[] = [];
  let file: DiffFile | null = null;
  let hunk: DiffHunk | null = null;
  let oldLine = 0;
  let newLine = 0;

  for (const line of patch.split('\n')) {
    if (line.startsWith('diff --git ')) {
      const paths = headerPaths(line);
      file = {
        id: '',
        ...paths,
        status: 'modified', additions: 0, deletions: 0, hunks: [],
      };
      files.push(file);
      hunk = null;
      continue;
    }
    if (!file) continue;
    if (line.startsWith('new file mode ')) file.status = 'added';
    else if (line.startsWith('deleted file mode ')) file.status = 'deleted';
    else if (line.startsWith('rename from ')) { file.status = 'renamed'; file.oldPath = unquotePath(line.slice(12)); }
    else if (line.startsWith('rename to ')) { file.status = 'renamed'; file.newPath = unquotePath(line.slice(10)); }
    else if (line.startsWith('Binary files ') || line.startsWith('GIT binary patch')) file.status = 'binary';
    else if (line.startsWith('--- ')) { const p = pathFromMarker(line.slice(4)); if (p) file.oldPath = p; }
    else if (line.startsWith('+++ ')) { const p = pathFromMarker(line.slice(4)); if (p) file.newPath = p; }
    else if (line.startsWith('@@ ')) {
      const m = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
      if (!m) continue;
      oldLine = Number(m[1]); newLine = Number(m[2]);
      hunk = { header: line, oldStart: oldLine, newStart: newLine, lines: [] };
      file.hunks.push(hunk);
    } else if (hunk && line.length) {
      let diffLine: DiffLine;
      if (line[0] === '+') {
        diffLine = { type: 'add', text: line.slice(1), oldLine: null, newLine: newLine++ };
        file.additions++;
      } else if (line[0] === '-') {
        diffLine = { type: 'delete', text: line.slice(1), oldLine: oldLine++, newLine: null };
        file.deletions++;
      } else if (line[0] === ' ') {
        diffLine = { type: 'context', text: line.slice(1), oldLine: oldLine++, newLine: newLine++ };
      } else if (line[0] === '\\') {
        diffLine = { type: 'meta', text: line, oldLine: null, newLine: null };
      } else continue;
      hunk.lines.push(diffLine);
    }
  }
  for (const file of files) {
    file.id = createHash('sha1').update(`${file.oldPath}\0${file.newPath}`).digest('hex').slice(0, 16);
  }
  return files;
}

function stableId(parts: string[]): string {
  return createHash('sha256').update(parts.join('\0')).digest('hex').slice(0, 24);
}

async function resolveCommit(repo: string, ref: string): Promise<string> {
  if (!ref || ref.startsWith('-')) throw new Error('Invalid Git ref');
  return git(repo, ['rev-parse', '--verify', `${ref}^{commit}`]);
}

async function defaultBranchBase(repo: string, target: string): Promise<{ ref: string; commit: string }> {
  const candidates = ['@{upstream}', 'main', 'master', 'origin/main', 'origin/master'];
  for (const ref of candidates) {
    const commit = await tryGit(repo, ['rev-parse', '--verify', `${ref}^{commit}`]);
    if (commit) return { ref, commit };
  }
  return { ref: 'parent commit', commit: (await tryGit(repo, ['rev-parse', '--verify', `${target}^`])) ?? await emptyTree(repo) };
}

export interface DiffSelection {
  source: DiffSource;
  context?: 3 | 20;
  previews?: boolean;
  target?: string;
  base?: string;
  turnId?: string;
  beforeTree?: string;
  afterTree?: string;
}

async function gitlinks(repo: string, tree: string) {
  const entries = await git(repo, ['ls-tree', '-rz', tree]);
  const links = new Map<string, string>();
  for (const entry of entries.split('\0')) {
    const match = /^160000 commit ([0-9a-f]+)\t([\s\S]+)$/.exec(entry);
    if (match) links.set(match[2], match[1]);
  }
  return links;
}

type PreviewEntry = { repo: string; tree: string; path: string; file: DiffFile; side: 'before' | 'after' };
type Comparison = {
  context: 3 | 20;
  snapshots: string[][];
  images?: PreviewEntry[];
};

async function reviewFiles(repo: string, base: string, target: string, live: boolean, comparison: Comparison, prefix = '', oldPrefix = prefix): Promise<DiffFile[]> {
  const [patch, before, after] = await Promise.all([
    git(repo, ['-c', 'core.quotePath=false', 'diff', '--no-ext-diff', '--no-color', '--find-renames', '--submodule=short', '--ignore-submodules=none', `--unified=${comparison.context}`, base, target, '--']),
    gitlinks(repo, base), gitlinks(repo, target),
  ]);
  const files = parsePatch(patch);
  comparison.snapshots.push([oldPrefix, prefix, base, target]);
  if (comparison.images) for (const file of files) {
    if (file.hunks.length || before.has(file.oldPath) || after.has(file.newPath)) continue;
    for (const [side, tree, path] of [['after', target, file.newPath], ['before', base, file.oldPath]] as const) {
      if (/\.(png|jpe?g)$/i.test(path)) comparison.images.push({ repo, tree, path, file, side });
    }
  }
  const pointers = new Map(files.map(file => [file.newPath, file]));
  const renamed = new Set(files.filter(f => f.status === 'renamed').map(f => f.oldPath));
  const children: DiffFile[] = [];
  for (const path of new Set([...after.keys(), ...before.keys()])) {
    if (!after.has(path) && renamed.has(path)) continue;
    const pointer = pointers.get(path);
    const oldPath = pointer?.status === 'renamed' ? pointer.oldPath : path;
    const from = before.get(oldPath), to = after.get(path);
    const modulePath = prefix + path;
    if (pointer) pointer.submodulePath = modulePath;
    if (from === to && !live) continue;
    try {
      // Git otherwise discovers the superproject from an uninitialized module.
      const dir = join(repo, path);
      const [dirReal, repoReal, topReal] = await Promise.all([
        realpath(dir),
        realpath(repo),
        findRepo(dir).then(canonical),
      ]);
      if (resolve(dirReal) !== resolve(repoReal, path) || topReal !== resolve(dirReal)) continue;
      const childBase = from ?? await emptyTree(dir);
      const childLive = live && !!to;
      const childTarget = childLive ? await snapshotWorktree(dir) : to ?? await emptyTree(dir);
      if (!childLive && childBase === childTarget) continue;
      children.push(...await reviewFiles(dir, childBase, childTarget, childLive, comparison, `${modulePath}/`, `${oldPrefix}${oldPath}/`));
    } catch {
      // A local checkout may lack one of the recorded commits. Keep its pointer diff.
    }
  }
  if (prefix) for (const file of files) {
    file.submodulePath ??= prefix.slice(0, -1);
    file.newPath = prefix + file.newPath;
    file.oldPath = oldPrefix + file.oldPath;
    file.id = stableId([file.oldPath, file.newPath]);
  }
  return files.concat(children);
}

// Read only ordinary blobs from the captured comparison, not the checkout.
const DIFF_BODY_LIMIT = 32 * 1024 * 1024; // Native client's response cap.
const PREVIEW_BLOB_LIMIT = 3 * 1024 * 1024;
const PREVIEW_TOTAL_LIMIT = 6 * 1024 * 1024;

async function imagePreviews(entries: PreviewEntry[], jsonBytesLeft: number) {
  const previews: NonNullable<DiffResponse['previews']> = {};
  // Reserve space for the field name, IDs, and JSON punctuation for at most 16 sides.
  let remaining = Math.min(PREVIEW_TOTAL_LIMIT, 3 * Math.floor((jsonBytesLeft - 2048) / 4));
  for (const { repo, tree, path, file, side } of entries.slice(0, 16)) {
    if (remaining <= 0) break;
    try {
      const entry = await git(repo, ['--literal-pathspecs', 'ls-tree', '-lz', tree, '--', path]);
      const match = /^100(?:644|755) blob ([a-f0-9]+) +(\d+)\t/.exec(entry);
      if (!match || entry.slice(match[0].length) !== `${path}\0` || Number(match[2]) > Math.min(remaining, PREVIEW_BLOB_LIMIT)) continue;
      const { stdout } = await execFileAsync('git', ['cat-file', 'blob', match[1]], {
        cwd: repo, windowsHide: true, encoding: 'buffer', maxBuffer: remaining,
      });
      if (!stdout.subarray(0, 8).equals(Buffer.from('89504e470d0a1a0a', 'hex')) && !stdout.subarray(0, 3).equals(Buffer.from('ffd8ff', 'hex'))) continue;
      remaining -= stdout.length;
      previews[file.id] ??= {};
      previews[file.id][side] = stdout.toString('base64');
    } catch { /* An unavailable preview must not hide the diff. */ }
  }
  return previews;
}

export function getDiff(repo: string, selection: DiffSelection): Promise<DiffResponse>;
export function getDiff(repo: string, selection: DiffSelection, knownRevision: string): Promise<DiffResponse | null>;
export async function getDiff(repo: string, selection: DiffSelection, knownRevision?: string): Promise<DiffResponse | null> {
  const source = selection.source;
  let base: string;
  let target: string;
  let label: string;
  let idParts: string[];

  if (source === 'worktree') {
    base = selection.base
      ? await resolveCommit(repo, selection.base)
      : (await tryGit(repo, ['rev-parse', '--verify', 'HEAD^{tree}'])) ?? await emptyTree(repo);
    target = await snapshotWorktree(repo);
    label = selection.base ? `Current worktree vs ${selection.base}` : 'Current worktree';
    idParts = [repo, source, selection.base || 'HEAD'];
  } else if (source === 'turn') {
    if (!selection.turnId || !selection.beforeTree || !selection.afterTree) throw new Error('Turn is not ready');
    base = selection.beforeTree; target = selection.afterTree;
    label = `Agent turn ${selection.turnId.slice(0, 8)}`;
    idParts = [repo, source, selection.turnId];
  } else if (source === 'commit') {
    target = await resolveCommit(repo, selection.target || 'HEAD');
    base = selection.base ? await resolveCommit(repo, selection.base) :
      (await tryGit(repo, ['rev-parse', '--verify', `${target}^`])) ?? await emptyTree(repo);
    label = `Commit ${target.slice(0, 8)}`;
    idParts = [repo, source, base, target];
  } else if (source === 'branch') {
    target = await resolveCommit(repo, selection.target || 'HEAD');
    const chosenBase = selection.base
      ? { ref: selection.base, commit: await resolveCommit(repo, selection.base) }
      : await defaultBranchBase(repo, target);
    base = (await tryGit(repo, ['merge-base', chosenBase.commit, target])) || chosenBase.commit;
    label = `${selection.target || 'HEAD'} vs ${chosenBase.ref}`;
    idParts = [repo, source, base, target];
  } else throw new Error('Unsupported diff source');

  const comparison: Comparison = { context: selection.context ?? 3, snapshots: [], images: selection.previews ? [] : undefined };
  const files = await reviewFiles(repo, base, target, source === 'worktree', comparison);
  const diff: DiffResponse = {
    id: stableId(idParts),
    // Snapshot identity must not depend on display context or preview availability.
    revision: createHash('sha256').update(JSON.stringify(comparison.snapshots)).digest('hex'),
    source, label, base, target, files,
    summary: {
      files: files.length,
      additions: files.reduce((n, f) => n + f.additions, 0),
      deletions: files.reduce((n, f) => n + f.deletions, 0),
    },
  };
  if (knownRevision === diff.revision) return null;
  if (comparison.images?.length) {
    const previews = await imagePreviews(comparison.images, DIFF_BODY_LIMIT - Buffer.byteLength(JSON.stringify(diff)));
    if (Object.keys(previews).length) diff.previews = previews;
  }
  return diff;
}
