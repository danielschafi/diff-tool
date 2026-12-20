import assert from 'node:assert/strict';
import { execFile, spawn, type ChildProcess } from 'node:child_process';
import { mkdtemp, realpath, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const run = promisify(execFile);
const cli = fileURLToPath(new URL('../bin/diff-tool.ts', import.meta.url));

type RpcError = Error & { code?: number };

/** Minimal JSON-RPC client for one MCP stdio child process. */
class McpClient {
  private next = 1;
  private readonly pending = new Map<number, { resolve: (value: any) => void; reject: (error: RpcError) => void; timer: NodeJS.Timeout }>();
  readonly unexpected: unknown[] = [];

  constructor(private readonly child: ChildProcess) {
    createInterface({ input: child.stdout! }).on('line', line => {
      let message: any;
      try {
        message = JSON.parse(line);
      } catch {
        this.unexpected.push(line);
        return;
      }
      const entry = message?.id !== undefined ? this.pending.get(message.id) : undefined;
      if (!entry) {
        this.unexpected.push(message);
        return;
      }
      this.pending.delete(message.id);
      clearTimeout(entry.timer);
      if (message.error) {
        const error: RpcError = new Error(message.error.message);
        error.code = message.error.code;
        entry.reject(error);
      } else {
        entry.resolve(message.result);
      }
    });
    child.stderr!.on('data', () => {}); // Drain protocol warnings.
  }

  request(method: string, params: Record<string, unknown> = {}, timeout = 60_000): Promise<any> {
    const id = this.next++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`MCP ${method} timed out`));
      }, timeout);
      this.pending.set(id, { resolve, reject, timer });
      this.child.stdin!.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
    });
  }

  notify(method: string): void {
    this.child.stdin!.write(`${JSON.stringify({ jsonrpc: '2.0', method, params: {} })}\n`);
  }

  raw(line: string): void {
    this.child.stdin!.write(`${line}\n`);
  }

  close(): void {
    this.child.stdin!.end();
    this.child.kill('SIGTERM');
  }
}

async function makeRepo(temp: string, name: string): Promise<string> {
  const repo = join(temp, name);
  await run('git', ['init', '-q', repo]);
  await run('git', ['-C', repo, '-c', 'user.name=Test', '-c', 'user.email=test@example.com',
    'commit', '--allow-empty', '-qm', 'Base']);
  return repo;
}

test('MCP server captures a turn end to end and maps failures to tool results', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool mcp '));
  const pids = new Set<number>();
  const clients: McpClient[] = [];
  t.after(async () => {
    for (const client of clients) client.close();
    for (const pid of pids) process.kill(pid);
    await rm(temp, { recursive: true, force: true, maxRetries: 10 });
  });
  await writeFile(join(temp, 'index.html'), 'review');

  const repo = await makeRepo(temp, 'repo');
  const env = {
    ...process.env, DIFF_TOOL_NO_OPEN: '1', DIFF_TOOL_URL: '', DIFF_TOOL_BROWSER_URL: '',
    DIFF_TOOL_HC_COMMAND: 'diff-tool-test-no-hc', HC_TERMINAL_ID: 'mcp7', DIFF_TOOL_CLIENT_DIST: temp,
  };
  const mcp = new McpClient(spawn(process.execPath, [cli, 'mcp'], { cwd: repo, env }));
  clients.push(mcp);

  const init = await mcp.request('initialize', { protocolVersion: '2025-06-18' });
  assert.equal(init.protocolVersion, '2025-06-18');
  assert.ok(init.capabilities.tools);
  assert.equal(init.serverInfo.name, 'diff-tool');
  assert.ok(String(init.instructions).includes('diff_tool_start'));
  mcp.notify('notifications/initialized');

  const list = await mcp.request('tools/list');
  assert.deepEqual(list.tools.map((tool: { name: string }) => tool.name).sort(), [
    'diff_tool_answer', 'diff_tool_open', 'diff_tool_ready', 'diff_tool_reply', 'diff_tool_start',
  ]);
  for (const tool of list.tools) {
    assert.equal(tool.inputSchema.type, 'object');
    assert.equal(tool.inputSchema.additionalProperties, false);
  }

  const unknownMethod = await mcp.request('resources/subscribe').then(() => assert.fail(), (error: RpcError) => error);
  assert.equal(unknownMethod.code, -32601);
  const unknownTool = await mcp.request('tools/call', { name: 'diff_tool_nope', arguments: {} })
    .then(() => assert.fail(), (error: RpcError) => error);
  assert.equal(unknownTool.code, -32602);
  mcp.raw('not json at all');
  assert.deepEqual(await mcp.request('ping'), {});

  const start = await mcp.request('tools/call', { name: 'diff_tool_start', arguments: { label: 'Add file' } });
  const turnId = String(start.content[0].text).match(/^Turn (\S+) started\./)?.[1];
  assert.ok(turnId, `Unexpected start result: ${JSON.stringify(start)}`);

  await writeFile(join(repo, 'file.txt'), 'hello');
  const ready = await mcp.request('tools/call', { name: 'diff_tool_ready', arguments: { turnId } });
  const reviewUrl = String(ready.content[0].text).match(/Review: (\S+)$/)?.[1];
  assert.ok(reviewUrl, `Unexpected ready result: ${JSON.stringify(ready)}`);
  assert.equal(new URL(reviewUrl).searchParams.get('turnId'), turnId);

  const health = await (await fetch(new URL('/api/health', reviewUrl))).json() as { repo: string; pid: number };
  assert.equal(await realpath(health.repo), await realpath(repo));
  pids.add(health.pid);

  const answer = await mcp.request('tools/call', { name: 'diff_tool_answer', arguments: { questionId: 'missing', text: 'No idea' } });
  assert.equal(answer.isError, true);
  assert.match(String(answer.content[0].text), /Question not found/i);

  const missingArgument = await mcp.request('tools/call', { name: 'diff_tool_ready', arguments: {} });
  assert.equal(missingArgument.isError, true);
  assert.match(String(missingArgument.content[0].text), /Provide turnId/);
  assert.deepEqual(mcp.unexpected, []);
});

test('MCP tools report an unreachable review service as a tool error', async t => {
  const temp = await mkdtemp(join(tmpdir(), 'diff tool mcp down '));
  const mcp = new McpClient(spawn(process.execPath, [cli, 'mcp'], {
    cwd: await makeRepo(temp, 'repo'),
    env: { ...process.env, DIFF_TOOL_URL: 'http://127.0.0.1:1' },
  }));
  t.after(async () => {
    mcp.close();
    await rm(temp, { recursive: true, force: true, maxRetries: 10 });
  });
  await mcp.request('initialize', { protocolVersion: '2025-06-18' });
  const result = await mcp.request('tools/call', { name: 'diff_tool_start', arguments: { label: 'Task' } });
  assert.equal(result.isError, true);
  assert.match(String(result.content[0].text), /Cannot reach Diff Tool/);
  assert.deepEqual(mcp.unexpected, []);
});
