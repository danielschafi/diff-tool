import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import { StringDecoder } from 'node:string_decoder';

/** Herdr's `hc connect` protocol is newline-delimited JSON-RPC 2.0. */
export interface HerdrTerminal {
  address: string;
  name?: string | null;
  title?: string;
  cwd: string;
  foreground?: { argv?: string[]; cwd?: string; name?: string; pid?: number } | null;
  state: string;
  status?: { state: string; app?: string; title?: string; msg?: string; [key: string]: unknown } | null;
  turn?: number;
  labels: Record<string, string>;
  [key: string]: unknown;
}

export interface HerdrListResult {
  terminals: HerdrTerminal[];
  hidden_finished: number;
  machines: unknown[];
}

export interface HerdrSendResult {
  turn: number;
  status?: string | null;
  started?: boolean | null;
  wait?: unknown | null;
}

export interface HerdrClientOptions {
  /** Defaults to `hc`. Override for a fixture or an SSH command. */
  command?: string;
  /** Defaults to `['connect']`. For SSH use e.g. `['host', 'hc', 'connect']`. */
  args?: string[];
  /** Deadline for one JSON-RPC call, in milliseconds. */
  timeoutMs?: number;
  onNotification?: (method: string, params: unknown) => void;
}

type Pending = {
  resolve: (result: unknown) => void;
  reject: (error: Error) => void;
  timer: NodeJS.Timeout;
};

type RpcError = { code: number; message: string; data?: { kind?: string; hint?: string } };

export class HerdrRpcError extends Error {
  constructor(public readonly rpc: RpcError) {
    super(`${rpc.message}${rpc.data?.hint ? `: ${rpc.data.hint}` : ''}`);
    this.name = 'HerdrRpcError';
  }
}

/**
 * Optional Herdr transport. It discovers and sends to a *specific* terminal;
 * it never interprets terminal screen output as a structured agent answer.
 */
export class HerdrClient {
  private process: ChildProcessWithoutNullStreams | null = null;
  private pending = new Map<number, Pending>();
  private nextId = 1;
  private stdoutBuffer = '';
  private stderrTail = '';
  private closed = false;
  private readonly command: string;
  private readonly args: string[];
  private readonly timeoutMs: number;
  private readonly onNotification?: (method: string, params: unknown) => void;

  constructor(options: HerdrClientOptions = {}) {
    this.command = options.command ?? 'hc';
    this.args = options.args ?? ['connect'];
    this.timeoutMs = options.timeoutMs ?? 5_000;
    this.onNotification = options.onNotification;
  }

  async listTerminals(options: { all?: boolean; labels?: Record<string, string> } = {}): Promise<HerdrTerminal[]> {
    const result = await this.call<HerdrListResult>('terminal.list', options);
    if (!result || !Array.isArray(result.terminals)) {
      throw new Error('Herdr returned an invalid terminal.list result');
    }
    return result.terminals;
  }

  async getTerminal(terminalId: string): Promise<HerdrTerminal> {
    const result = await this.call<HerdrTerminal>('terminal.get', { terminal: terminalId });
    if (!result || typeof result.address !== 'string') {
      throw new Error('Herdr returned an invalid terminal.get result');
    }
    return result;
  }

  /**
   * Submit text only if the pinned terminal is exactly idle. Herdr handles the
   * idle check atomically; callers should keep a failed send queued and retry
   * after a status update instead of falling back to another terminal.
   */
  async sendWhenIdle(terminalId: string, text: string): Promise<HerdrSendResult> {
    if (!terminalId.trim()) throw new Error('A terminal ID is required');
    if (!text.trim()) throw new Error('Cannot send an empty message');
    const result = await this.call<HerdrSendResult>('terminal.send', {
      terminal: terminalId,
      text,
      if: 'idle',
      wait: false,
    }, { timeoutMs: Math.max(this.timeoutMs, 20_000) });
    if (!result || typeof result.turn !== 'number') {
      throw new Error('Herdr returned an invalid terminal.send result');
    }
    return result;
  }

  /**
   * Submit text to a terminal reported as idle or done. Uses `if: "idle"` for
   * idle terminals; omits `if` for done terminals because Herdr rejects `done`
   * under `if: "idle"` while still refusing `blocked` terminals (`force: false`).
   */
  async sendWhenReady(terminalId: string, text: string, statusState: string): Promise<HerdrSendResult> {
    if (statusState === 'idle') return this.sendWhenIdle(terminalId, text);
    if (statusState !== 'done') {
      throw new HerdrRpcError({ code: -32000, message: `Terminal ${terminalId} is ${statusState}, not ready`, data: { kind: 'status_mismatch' } });
    }
    if (!terminalId.trim()) throw new Error('A terminal ID is required');
    if (!text.trim()) throw new Error('Cannot send an empty message');
    const result = await this.call<HerdrSendResult>('terminal.send', {
      terminal: terminalId,
      text,
      wait: false,
    }, { timeoutMs: Math.max(this.timeoutMs, 20_000) });
    if (!result || typeof result.turn !== 'number') {
      throw new Error('Herdr returned an invalid terminal.send result');
    }
    return result;
  }

  /** Do not call events.subscribe on a shared client: plain mode becomes notification-only. */
  async call<T>(method: string, params: Record<string, unknown> = {}, options?: { timeoutMs?: number }): Promise<T> {
    if (this.closed) throw new Error('Herdr client is closed');
    const child = this.ensureProcess();
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n';
    const timeoutMs = options?.timeoutMs ?? this.timeoutMs;

    return new Promise<T>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`Herdr ${method} timed out after ${timeoutMs} ms`));
      }, timeoutMs);
      this.pending.set(id, { resolve: resolve as (result: unknown) => void, reject, timer });
      child.stdin.write(payload, (error) => {
        if (error) this.rejectOne(id, error);
      });
    });
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    const child = this.process;
    this.process = null;
    this.rejectAll(new Error('Herdr client closed'));
    child?.kill();
  }

  private ensureProcess(): ChildProcessWithoutNullStreams {
    if (this.process) return this.process;
    const child = spawn(this.command, this.args, { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
    this.process = child;
    this.stdoutBuffer = '';
    this.stderrTail = '';
    const decoder = new StringDecoder('utf8');

    child.stdout.on('data', (chunk: Buffer) => {
      this.stdoutBuffer += decoder.write(chunk);
      let newline: number;
      while ((newline = this.stdoutBuffer.indexOf('\n')) !== -1) {
        const line = this.stdoutBuffer.slice(0, newline).trim();
        this.stdoutBuffer = this.stdoutBuffer.slice(newline + 1);
        if (line) this.handleLine(line);
      }
      if (this.stdoutBuffer.length > 16 * 1024 * 1024) {
        child.kill();
        this.onExit(new Error('Herdr emitted an oversized JSON-RPC line'));
      }
    });
    child.stderr.on('data', (chunk: Buffer) => {
      this.stderrTail = (this.stderrTail + chunk.toString('utf8')).slice(-4_096);
    });
    child.on('error', (error) => this.onExit(error));
    child.on('exit', (code, signal) => {
      this.onExit(new Error(`Herdr connection exited (${signal ?? code ?? 'unknown'})${this.stderrTail ? `: ${this.stderrTail.trim()}` : ''}`));
    });
    return child;
  }

  private handleLine(line: string): void {
    let message: unknown;
    try {
      message = JSON.parse(line);
    } catch {
      const child = this.process;
      this.onExit(new Error('Herdr emitted invalid JSON-RPC'));
      child?.kill();
      return;
    }
    if (!message || typeof message !== 'object') return;
    const rpc = message as { id?: unknown; method?: unknown; params?: unknown; result?: unknown; error?: RpcError };
    if (typeof rpc.method === 'string' && rpc.id === undefined) {
      try {
        this.onNotification?.(rpc.method, rpc.params);
      } catch {
        // User callbacks cannot break the transport or strand pending calls.
      }
      return;
    }
    if (typeof rpc.id !== 'number') return;
    const pending = this.pending.get(rpc.id);
    if (!pending) return; // A response to a timed-out request is harmless.
    this.pending.delete(rpc.id);
    clearTimeout(pending.timer);
    if (rpc.error) pending.reject(new HerdrRpcError(rpc.error));
    else pending.resolve(rpc.result);
  }

  private rejectOne(id: number, error: Error): void {
    const pending = this.pending.get(id);
    if (!pending) return;
    this.pending.delete(id);
    clearTimeout(pending.timer);
    pending.reject(error);
  }

  private rejectAll(error: Error): void {
    for (const id of this.pending.keys()) this.rejectOne(id, error);
  }

  private onExit(error: Error): void {
    if (!this.process) return;
    this.process = null;
    this.rejectAll(error);
  }
}
