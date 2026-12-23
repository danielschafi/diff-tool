import { createInterface } from 'node:readline';
import {
  connectServer, friendlyError, openReviewUrl, readyTurn, respondNote, shareReview, startTurn,
} from './hook-api.ts';

/**
 * Diff Tool as an MCP stdio server. Codex, Antigravity, Pi and other MCP clients
 * expose the agent hook as tools instead of shell commands. The first 512
 * characters of the instructions must stand alone: some clients truncate there.
 */
const instructions = `Review Git changes with Diff Tool while you code.

Before changing files in a Git worktree, call diff_tool_start once and keep the returned turn ID. When your changes are ready for the user to review, call diff_tool_ready with that ID; it returns a private review URL and opens the browser on a local session. When Diff Tool feedback is pasted or delivered to your terminal, it contains question IDs or request IDs: answer each separately with diff_tool_answer (questions) or diff_tool_reply (change requests) using the exact ID.

If a call fails, tell the user the capture or answer was not recorded and continue the task normally. Never claim the browser received an answer unless the call succeeded.

The tools review the Git worktree they run in. A review server for that worktree is found or started automatically; set DIFF_TOOL_URL if it runs on another address, and DIFF_TOOL_TOKEN if it requires one. Call diff_tool_open at any time to open a review of the current worktree, the branch, or a Git ref.`;

type JsonSchema = {
  type: 'object';
  properties: Record<string, { type: 'string'; description: string }>;
  required?: string[];
  additionalProperties: false;
};

interface ToolSpec {
  name: string;
  description: string;
  inputSchema: JsonSchema;
}

const tools: ToolSpec[] = [
  {
    name: 'diff_tool_start',
    description: 'Capture the Git state before you change files. Call this once before each coding task in a Git worktree and keep the returned turn ID. If it fails, tell the user an exact turn diff is unavailable and continue the task normally.',
    inputSchema: {
      type: 'object',
      properties: {
        label: { type: 'string', description: 'Short task name shown in the review, for example "Add login form"' },
        session: { type: 'string', description: 'Terminal or session ID that should receive the review feedback. Omit it unless the user gave you one.' },
      },
      additionalProperties: false,
    },
  },
  {
    name: 'diff_tool_ready',
    description: 'Record the after state of a captured turn and get its review URL. Call this when your changes are ready for the user to review, not after every command. On a local session the browser opens automatically; over SSH the user must forward the port.',
    inputSchema: {
      type: 'object',
      properties: {
        turnId: { type: 'string', description: 'Turn ID returned by diff_tool_start' },
      },
      required: ['turnId'],
      additionalProperties: false,
    },
  },
  {
    name: 'diff_tool_answer',
    description: 'Answer a Diff Tool review question. Use the exact question ID from the feedback you received (pasted or delivered to your terminal). Answer that one question directly; you may edit code if it helps, and say what changed.',
    inputSchema: {
      type: 'object',
      properties: {
        questionId: { type: 'string', description: 'Question ID from the Diff Tool feedback' },
        text: { type: 'string', description: 'The answer, shown under the question in the review' },
      },
      required: ['questionId', 'text'],
      additionalProperties: false,
    },
  },
  {
    name: 'diff_tool_reply',
    description: 'Report the result of a Diff Tool change request. Use the exact request ID from the feedback you received (pasted or delivered to your terminal). If the feedback includes a line check, verify the referenced line before editing.',
    inputSchema: {
      type: 'object',
      properties: {
        requestId: { type: 'string', description: 'Request ID from the Diff Tool feedback' },
        text: { type: 'string', description: 'Concise summary of what you changed, shown under the request in the review' },
      },
      required: ['requestId', 'text'],
      additionalProperties: false,
    },
  },
  {
    name: 'diff_tool_open',
    description: 'Open a Diff Tool review and get its URL. Mode "all" reviews the worktree against HEAD, "branch" the current branch against its merge base, "last" the latest captured turn, and any other value is used as the base Git ref, for example "main". Omit the mode for the latest captured turn or the worktree.',
    inputSchema: {
      type: 'object',
      properties: {
        mode: { type: 'string', description: '"all", "branch", "last", or a Git ref to use as the base' },
      },
      additionalProperties: false,
    },
  },
];

type Arguments = Record<string, unknown>;

function text(arguments_: Arguments, key: string, required: boolean): string | undefined {
  const value = arguments_[key];
  if (value === undefined || value === null) {
    if (required) throw new Error(`Provide ${key} as nonempty text`);
    return undefined;
  }
  if (typeof value !== 'string' || !value.trim()) throw new Error(`${key} must be nonempty text`);
  return value.trim();
}

async function callTool(name: string, arguments_: Arguments): Promise<string> {
  await connectServer();
  switch (name) {
    case 'diff_tool_start': {
      const id = await startTurn({ label: text(arguments_, 'label', false), session: text(arguments_, 'session', false) });
      return `Turn ${id} started. Call diff_tool_ready with turnId "${id}" when your changes are ready for review.`;
    }
    case 'diff_tool_ready': {
      const turn = await readyTurn(text(arguments_, 'turnId', true)!);
      shareReview(turn.url);
      const overSsh = Boolean(process.env.SSH_CONNECTION || process.env.SSH_CLIENT || process.env.SSH_TTY);
      return `Turn ${turn.id} ready. Review: ${turn.url}${overSsh ? ' Forward the server port over SSH to open it locally.' : ''}`;
    }
    case 'diff_tool_answer': {
      const id = await respondNote('answer', text(arguments_, 'questionId', true)!, text(arguments_, 'text', true)!);
      return `Answer recorded for ${id}. It appears under the question in the review.`;
    }
    case 'diff_tool_reply': {
      const id = await respondNote('reply', text(arguments_, 'requestId', true)!, text(arguments_, 'text', true)!);
      return `Reply recorded for ${id}. It appears under the change request in the review.`;
    }
    case 'diff_tool_open': {
      const mode = text(arguments_, 'mode', false);
      if (mode && (/\s/.test(mode) || mode.startsWith('-'))) {
        throw new Error('Mode must be "all", "branch", "last", or a Git ref');
      }
      const review = await openReviewUrl(mode);
      shareReview(review.url);
      return `Review: ${review.url}`;
    }
    default:
      throw new Error(`Unknown tool ${name}`);
  }
}

interface Message {
  id?: number | string;
  method?: string;
  params?: { name?: string; arguments?: Arguments; protocolVersion?: string };
}

export async function runMcpServer(): Promise<void> {
  const send = (message: Record<string, unknown>): void => { process.stdout.write(`${JSON.stringify(message)}\n`); };
  const reply = (id: number | string, result: Record<string, unknown>): void => { send({ jsonrpc: '2.0', id, result }); };
  const fail = (id: number | string, code: number, message: string): void => { send({ jsonrpc: '2.0', id, error: { code, message } }); };

  async function dispatch(message: Message): Promise<void> {
    if (message.id === undefined || message.id === null) return; // A notification needs no response.
    switch (message.method) {
      case 'initialize': {
        const requested = message.params?.protocolVersion;
        const protocolVersion = typeof requested === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(requested) ? requested : '2025-06-18';
        return reply(message.id, {
          protocolVersion,
          capabilities: { tools: {} },
          serverInfo: { name: 'diff-tool', version: '0.1.0' },
          instructions,
        });
      }
      case 'ping':
        return reply(message.id, {});
      case 'tools/list':
        return reply(message.id, { tools });
      case 'resources/list':
        return reply(message.id, { resources: [] });
      case 'prompts/list':
        return reply(message.id, { prompts: [] });
      case 'tools/call': {
        const name = message.params?.name;
        if (typeof name !== 'string') return fail(message.id, -32602, 'Expected a tool name');
        if (!tools.some(tool => tool.name === name)) return fail(message.id, -32602, `Unknown tool ${name}`);
        const arguments_ = message.params?.arguments ?? {};
        if (typeof arguments_ !== 'object' || Array.isArray(arguments_)) {
          return fail(message.id, -32602, 'Expected tool arguments as an object');
        }
        try {
          const output = await callTool(name, arguments_);
          return reply(message.id, { content: [{ type: 'text', text: output }] });
        } catch (error) {
          return reply(message.id, { content: [{ type: 'text', text: friendlyError(error) }], isError: true });
        }
      }
      default:
        return fail(message.id, -32601, `Unknown method ${String(message.method)}`);
    }
  }

  const lines = createInterface({ input: process.stdin });
  lines.on('line', line => {
    if (!line.trim()) return;
    let message: Message;
    try {
      message = JSON.parse(line) as Message;
    } catch {
      process.stderr.write('diff-tool mcp: ignored a malformed message\n');
      return;
    }
    if (typeof message !== 'object' || message === null) {
      process.stderr.write('diff-tool mcp: ignored a malformed message\n');
      return;
    }
    void dispatch(message).catch(error => {
      if (message.id !== undefined && message.id !== null) fail(message.id, -32603, friendlyError(error));
    });
  });
  await new Promise<void>(resolve => lines.once('close', resolve));
}
