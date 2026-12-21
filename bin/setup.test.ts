import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const run = promisify(execFile);
const cli = fileURLToPath(new URL('../bin/diff-tool.ts', import.meta.url));

test('setup codex registers the server through the codex CLI', { skip: process.platform === 'win32' }, async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool setup codex '));
  t.after(async () => { await rm(temp, { recursive: true, force: true, maxRetries: 10 }); });
  const bin = join(temp, 'bin');
  const record = join(temp, 'record');
  await mkdir(bin);
  const shim = join(bin, 'codex');
  await writeFile(shim, `#!/bin/sh\nprintf '%s\\n' "$@" > "${record}"\n`);
  await chmod(shim, 0o755);

  const { stdout } = await run(process.execPath, [cli, 'setup', 'codex'], {
    env: { ...process.env, PATH: bin },
  });
  assert.match(stdout, /Configured Diff Tool for OpenAI Codex/);
  assert.equal(await readFile(record, 'utf8'), [
    'mcp', 'add', 'diff-tool', '--', process.execPath, realpathSync(cli), 'mcp', '',
  ].join('\n'));
});

test('setup codex prints the manual block when the CLI is missing', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool setup no codex '));
  t.after(async () => { await rm(temp, { recursive: true, force: true, maxRetries: 10 }); });
  const empty = join(temp, 'empty');
  await mkdir(empty);
  const { stdout } = await run(process.execPath, [cli, 'setup', 'codex'], {
    env: { ...process.env, PATH: empty },
  });
  assert.match(stdout, /Could not run the Codex CLI/);
  assert.match(stdout, /\[mcp_servers\.diff-tool\]/);
});

test('setup antigravity merges the server into mcp_config.json', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool setup agy '));
  t.after(async () => { await rm(temp, { recursive: true, force: true, maxRetries: 10 }); });
  const configDir = join(temp, '.gemini', 'config');
  const file = join(configDir, 'mcp_config.json');
  await mkdir(configDir, { recursive: true });
  await writeFile(file, `${JSON.stringify({ mcpServers: { other: { command: 'x', args: [] } } })}\n`);
  const env = { ...process.env, HOME: temp, USERPROFILE: temp };

  const first = await run(process.execPath, [cli, 'setup', 'antigravity'], { env });
  assert.match(first.stdout, /Configured Diff Tool for Google Antigravity/);
  assert.doesNotMatch(first.stdout, /replaced/);

  const second = await run(process.execPath, [cli, 'setup', 'antigravity'], { env });
  assert.match(second.stdout, /replaced the existing diff-tool entry/);

  const config = JSON.parse(await readFile(file, 'utf8')) as {
    mcpServers: Record<string, { command: string; args: string[]; tools?: Record<string, { eager: boolean }> }>;
  };
  assert.deepEqual(config.mcpServers.other, { command: 'x', args: [] });
  const entry = config.mcpServers['diff-tool'];
  assert.equal(entry.command, process.execPath);
  assert.deepEqual(entry.args, [realpathSync(cli), 'mcp']);
  assert.deepEqual(Object.keys(entry.tools ?? {}).sort(), [
    'diff_tool_answer', 'diff_tool_open', 'diff_tool_ready', 'diff_tool_reply', 'diff_tool_start',
  ]);
  assert.ok(Object.values(entry.tools ?? {}).every(tool => tool.eager === true));
  const skill = await readFile(join(temp, '.gemini', 'config', 'skills', 'diff-tool', 'SKILL.md'), 'utf8');
  assert.match(skill, /name: diff-tool/);
  assert.match(skill, /diff_tool_open/);
});

test('setup antigravity leaves an unparseable config untouched', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool setup agy broken '));
  t.after(async () => { await rm(temp, { recursive: true, force: true, maxRetries: 10 }); });
  const configDir = join(temp, '.gemini', 'config');
  const file = join(configDir, 'mcp_config.json');
  await mkdir(configDir, { recursive: true });
  await writeFile(file, '{oops\n');
  const { stdout } = await run(process.execPath, [cli, 'setup', 'antigravity'], {
    env: { ...process.env, HOME: temp, USERPROFILE: temp },
  });
  assert.match(stdout, /not valid JSON/);
  assert.equal(await readFile(file, 'utf8'), '{oops\n');
});
