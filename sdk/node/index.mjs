import { spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);

function unwrap(result) {
  if (typeof result.error === 'string') {
    throw Object.assign(new Error(result.error), { code: result.code });
  }
  return result;
}

/** Direct calls are synchronous and require the macOS main thread. */
export function call(name, args = {}) {
  const native = require('./dormer.node');
  return unwrap(JSON.parse(native(name, JSON.stringify(args))));
}

/** One child, with independent request IDs and ordered operations per tab. */
export class Session {
  #child;
  #closed = false;
  #pending = new Map();
  #sequence = 0;
  #exit;

  constructor(executable = fileURLToPath(new URL('../bin/dormer', import.meta.url))) {
    const child = this.#child = spawn(executable, ['session'], { stdio: ['pipe', 'pipe', 'inherit'] });
    const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
    const fail = error => {
      this.#closed = true;
      for (const request of this.#pending.values()) request.reject(error);
      this.#pending.clear();
      if (child.exitCode === null && !child.signalCode) child.kill();
    };
    child.on('error', fail);
    child.stdin.on('error', fail);
    lines.on('error', fail);
    lines.on('line', line => {
      try {
        const { v, id, result } = JSON.parse(line);
        const request = this.#pending.get(id);
        if (v !== 2 || !request || !result) throw Error('Invalid session response');
        this.#pending.delete(id);
        request.resolve(result);
      } catch (error) {
        fail(error);
      }
    });
    this.#exit = new Promise(resolve => child.once('close', (code, signal) => {
      fail(Error(`Session exited (${signal ?? code})`));
      resolve();
    }));
  }

  async call(name, args = {}) {
    if (this.#closed) throw Error('Session is closed');
    if (this.#pending.size >= 32) throw Error('Session has 32 requests in flight');
    const id = ++this.#sequence;
    const line = JSON.stringify({ v: 2, id, name, arguments: args });
    if (Buffer.byteLength(line) > 1048576) throw RangeError('Request exceeds 1 MiB');
    const result = await new Promise((resolve, reject) => {
      this.#pending.set(id, { resolve, reject });
      this.#child.stdin.write(line + '\n');
    });
    return unwrap(result);
  }

  close() {
    if (!this.#closed) {
      this.#closed = true;
      this.#child.stdin.end();
    }
    return this.#exit;
  }
}
