#!/usr/bin/env node
import { createInterface } from 'node:readline';
import { readFileSync } from 'node:fs';

const lines = createInterface({ input: process.stdin });
const terminal = {
  address: 't1', name: 'agent', title: 'Coding agent', cwd: process.env.MOCK_HC_CWD || '/repo',
  state: 'live', status: { state: 'idle' }, labels: {}, turn: 3,
};
function terminalState() {
  try { return process.env.MOCK_HC_STATUS_FILE ? readFileSync(process.env.MOCK_HC_STATUS_FILE, 'utf8').trim() : 'idle'; }
  catch { return 'idle'; }
}
function currentTerminal() { return { ...terminal, status: { state: terminalState() } }; }
function reply(id, result) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n');
}
function error(id, message) {
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, error: { code: -32000, message, data: { kind: 'status_mismatch', hint: 'Try when idle' } } }) + '\n');
}
lines.on('line', (line) => {
  const request = JSON.parse(line);
  switch (request.method) {
    case 'terminal.list':
      setTimeout(() => reply(request.id, { terminals: [currentTerminal()], hidden_finished: 0, machines: [] }), 10);
      break;
    case 'terminal.get':
      reply(request.id, currentTerminal());
      break;
    case 'terminal.send':
      if (request.params.terminal !== 't1' || request.params.if !== 'idle' || request.params.wait !== false || terminalState() !== 'idle') {
        error(request.id, 'terminal is not idle');
      } else {
        reply(request.id, { turn: 4, status: 'idle', started: true, wait: null });
      }
      break;
    case 'test.notify':
      process.stdout.write(JSON.stringify({ jsonrpc: '2.0', method: 'turn', params: { terminal: 't1', turn: 4 } }) + '\n');
      reply(request.id, { ok: true });
      break;
    case 'test.hang':
      break;
    default:
      error(request.id, 'unknown method');
  }
});
