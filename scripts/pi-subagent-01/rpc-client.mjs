import { spawn } from 'node:child_process';
import fs from 'node:fs';

export function safeEnv({ home, agentDir, tmpdir, nodeBinDir, extra = {} }) {
  const env = {
    HOME: home,
    TMPDIR: tmpdir,
    TMP: tmpdir,
    TEMP: tmpdir,
    PATH: `${nodeBinDir}:/usr/bin:/bin:/usr/sbin:/sbin`,
    LANG: 'C.UTF-8',
    TERM: 'dumb',
    PI_CODING_AGENT_DIR: agentDir,
  };
  for (const [k, v] of Object.entries(extra)) if (v !== undefined) env[k] = v;
  return env;
}

export class RpcProcess {
  constructor(child, rawOutPath, rawErrPath) {
    this.child = child;
    this.records = [];
    this.stderrChunks = [];
    this.rawOut = rawOutPath ? fs.createWriteStream(rawOutPath) : null;
    this.rawErr = rawErrPath ? fs.createWriteStream(rawErrPath) : null;
    this.pendingLines = '';
    this.waiters = [];
    this.closed = false;
    this.exit = null;
    child.stdout.on('data', (chunk) => {
      if (this.rawOut) this.rawOut.write(chunk);
      this.pendingLines += chunk.toString('utf8');
      let idx;
      while ((idx = this.pendingLines.indexOf('\n')) >= 0) {
        const line = this.pendingLines.slice(0, idx).replace(/\r$/, '');
        this.pendingLines = this.pendingLines.slice(idx + 1);
        if (!line.trim()) continue;
        let rec;
        try { rec = JSON.parse(line); } catch { rec = { type: '__unparseable__' }; }
        try { rec.__t = Date.now(); } catch {}
        this.records.push(rec);
        this.notify(rec);
      }
    });
    child.stderr.on('data', (chunk) => {
      if (this.rawErr) this.rawErr.write(chunk);
      this.stderrChunks.push(chunk.toString('utf8'));
    });
    child.on('exit', (code, signal) => {
      this.closed = true;
      this.exit = { code, signal };
      this.notify({ type: '__exit__', code, signal });
    });
  }
  notify(rec) {
    const list = this.waiters;
    this.waiters = [];
    for (const w of list) {
      if (w.pred(rec)) w.resolve(rec);
      else this.waiters.push(w);
    }
  }
  send(obj) {
    this.child.stdin.write(JSON.stringify(obj) + '\n');
  }
  waitFor(pred, timeoutMs, label = 'record') {
    const existing = this.records.find(pred);
    if (existing) return Promise.resolve(existing);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`timeout waiting for ${label}`)), timeoutMs);
      const wrapped = { pred, resolve: (rec) => { clearTimeout(timer); resolve(rec); } };
      this.waiters.push(wrapped);
    });
  }
  async command(id, type, extra = {}, timeoutMs = 30000) {
    this.send({ id, type, ...extra });
    const rec = await this.waitFor((r) => r.type === 'response' && r.id === id, timeoutMs, `response ${type}`);
    return rec;
  }
  async close(timeoutMs = 15000) {
    if (!this.closed) {
      try { this.child.stdin.end(); } catch {}
      await new Promise((resolve) => {
        if (this.closed) return resolve();
        const timer = setTimeout(() => { try { this.child.kill('SIGTERM'); } catch {} resolve(); }, timeoutMs);
        this.child.once('exit', () => { clearTimeout(timer); resolve(); });
      });
    }
    this.rawOut?.end(); this.rawErr?.end();
    return this.exit;
  }
  stderrText() { return this.stderrChunks.join(''); }
}

export function startRpc({ node, cli, cwd, env, rawOutPath, rawErrPath, extraArgs = [] }) {
  const child = spawn(node, [cli, '--mode', 'rpc', '--no-session', ...extraArgs], {
    cwd, env, stdio: ['pipe', 'pipe', 'pipe']
  });
  return new RpcProcess(child, rawOutPath, rawErrPath);
}

export function shapeOf(v, depth = 0) {
  if (v === null) return 'null';
  if (Array.isArray(v)) return { type: 'array', len: v.length, item: v.length ? shapeOf(v[0], depth + 1) : null };
  const t = typeof v;
  if (t !== 'object') return t;
  if (depth >= 2) return 'object';
  const out = {};
  for (const k of Object.keys(v).sort()) out[k] = shapeOf(v[k], depth + 1);
  return out;
}
