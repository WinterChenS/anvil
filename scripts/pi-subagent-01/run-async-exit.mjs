import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv } from './rpc-client.mjs';
import { startFixtureServer, writeAgentConfig, listProcesses } from './fixture-harness.mjs';
import { summarizeStatus, summarizeEventsFile, summarizeProcessTerminal, summarizeSafelyDetails, normalizeText, listRelativeTree } from './artifact-sanitize.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const sc = path.join(RUN, 'scenarios/async-fixture-exit');
fs.rmSync(sc, { recursive: true, force: true });
const agentDir = path.join(sc, 'agent');
const extDir = path.join(agentDir, 'extensions/pi-subagents');
fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
fs.cpSync(path.join(ART, 'extracted/pi-subagents-0.91.0/package'), extDir, { recursive: true });
for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) {
  fs.cpSync(path.join(ART, 'supply/pi-subagents-0.91.0/node_modules', d), path.join(extDir, 'node_modules', d), { recursive: true });
}
const extConfig = { autoResume: false, disabledFeatures: ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'] };
const server = await startFixtureServer({ childDelayMs: 4000, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply with OK', async: true, label: 'fixture-exit', timeoutMs: 30000 } });
const tmpdir = path.join(sc, 'tmp');
writeAgentConfig(agentDir, { fixturePort: server.port, extConfig, defaultProvider: 'fixture', defaultModel: 'deterministic-1' });
const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
fs.mkdirSync(env.HOME, { recursive: true }); fs.mkdirSync(tmpdir, { recursive: true });
const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
const t0 = Date.now();
const timing = {};
const out = { scenario: 'async-fixture-exit', node: process.version, parentPid: p.child.pid, timing };
const myPid = process.pid;
const pickProcs = () => listProcesses().filter((x) => x.pid !== myPid && x.command.includes(RUN) && /runtime\/node\/bin\/node/.test(x.command) && !/scripts\/run-/.test(x.command)).map((x) => ({ pid: x.pid, ppid: x.ppid, pgid: x.pgid, lstart: x.lstart, command: normalizeText(x.command, RUN, ART).slice(0, 500) }));
const waitFor = async (pred, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const found = p.records.find(pred);
    if (found) return found;
    await new Promise((r) => setTimeout(r, 40));
  }
  throw new Error(`timeout waiting for ${label}`);
};
const waitForCount = async (pred, n, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (p.records.filter(pred).length >= n) return true;
    await new Promise((r) => setTimeout(r, 40));
  }
  throw new Error(`timeout waiting for ${label} x${n}`);
};
const tempRoot = path.join(tmpdir, 'pi-subagents-uid-501');
const asyncRoot = path.join(tempRoot, 'async-subagent-runs');
try {
  const st = await p.command('g1', 'get_state', {}, 30000);
  out.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id } : null };
  const pr = await p.command('p1', 'prompt', { message: 'FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.' }, 30000);
  timing.promptResponseMs = Date.now() - t0;
  out.promptResponse = { success: pr.success, disposition: pr.data?.disposition ?? null };
  await waitForCount((r) => r.type === 'agent_settled', 1, 60000, 'first agent_settled');
  timing.firstSettleMs = Date.now() - t0;
  out.procsBeforeParentExit = pickProcs();
  let asyncDir = null;
  for (let i = 0; i < 100 && !asyncDir; i++) {
    if (fs.existsSync(asyncRoot)) {
      const entries = fs.readdirSync(asyncRoot, { withFileTypes: true }).filter((d) => d.isDirectory() && !d.name.startsWith('.') && fs.existsSync(path.join(asyncRoot, d.name, 'status.json')));
      if (entries.length) asyncDir = path.join(asyncRoot, entries[0].name);
    }
    if (!asyncDir) await new Promise((r) => setTimeout(r, 50));
  }
  const runId = asyncDir ? path.basename(asyncDir) : null;
  out.runId = runId;
  out.asyncDirRel = asyncDir ? normalizeText(asyncDir, RUN, ART) : null;
  const statusEarly = asyncDir ? JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')) : null;
  out.statusEarly = summarizeStatus(statusEarly, RUN, ART);
  const runnerPid = statusEarly?.pid ?? null;
  out.runnerPid = runnerPid;
  // Orderly stdin close, mimicking an adapter ending its turn.
  timing.stdinCloseStartMs = Date.now() - t0;
  try { p.child.stdin.end(); } catch {}
  // Poll whether parent exits while child still running.
  let parentExitNaturalMs = null;
  for (let i = 0; i < 40; i++) { // up to 2s
    if (p.closed) { parentExitNaturalMs = Date.now() - t0; break; }
    await new Promise((r) => setTimeout(r, 50));
  }
  out.parentExitedOnStdinClose = Boolean(p.closed);
  if (!p.closed) {
    out.parentStillAliveAfterStdinClose = true;
    out.parentAliveAtMs = timing.stdinCloseStartMs;
    // Send one SIGTERM and observe
    try { p.child.kill('SIGTERM'); } catch {}
    timing.sigtermSentMs = Date.now() - t0;
    for (let i = 0; i < 40; i++) {
      if (p.closed) break;
      await new Promise((r) => setTimeout(r, 50));
    }
    out.parentExitedOnSigterm = Boolean(p.closed);
    if (!p.closed) {
      // second signal exits at once per Pi RPC docs
      try { p.child.kill('SIGTERM'); } catch {}
      timing.secondSigtermSentMs = Date.now() - t0;
      for (let i = 0; i < 40; i++) {
        if (p.closed) break;
        await new Promise((r) => setTimeout(r, 50));
      }
      out.parentExitedOnSecondSigterm = Boolean(p.closed);
    }
  }
  out.parentExit = p.exit;
  timing.parentExitMs = Date.now() - t0;
  out.procsAfterParentExit = pickProcs();
  // Wait for child to finish in detached runner
  const statusPath = asyncDir ? path.join(asyncDir, 'status.json') : null;
  let statusFinal = null;
  for (let i = 0; i < 300; i++) { // up to 30s
    if (statusPath && fs.existsSync(statusPath)) {
      try {
        const stj = JSON.parse(fs.readFileSync(statusPath, 'utf8'));
        if (!['running', 'queued'].includes(stj.state)) { statusFinal = stj; timing.childTerminalMs = Date.now() - t0; break; }
      } catch {}
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  out.statusFinal = summarizeStatus(statusFinal, RUN, ART);
  out.parentExitedBeforeChildTerminal = timing.parentExitMs < (timing.childTerminalMs ?? Infinity);
  // Wait for runner process to disappear
  for (let i = 0; i < 100; i++) {
    const still = runnerPid ? listProcesses().some((x) => x.pid === runnerPid && x.command.includes(RUN)) : false;
    if (!still) { timing.runnerExitMs = Date.now() - t0; break; }
    await new Promise((r) => setTimeout(r, 100));
  }
  out.procsAfterRunnerExit = pickProcs();
  out.runnerPidDeadAfterExit = runnerPid ? !listProcesses().some((x) => x.pid === runnerPid) : null;
  await new Promise((r) => setTimeout(r, 800));
  if (asyncDir) {
    out.asyncDirTree = listRelativeTree(asyncDir, RUN, ART);
    out.eventsFile = summarizeEventsFile(path.join(asyncDir, 'events.jsonl'));
    for (const name of ['process-terminal.json', 'process-terminal-candidate.json', 'process-terminal-unobserved.json']) {
      const f = path.join(asyncDir, name);
      out[name] = fs.existsSync(f) ? (() => { try { return summarizeProcessTerminal(JSON.parse(fs.readFileSync(f, 'utf8'))); } catch { return { parseError: true }; } })() : null;
    }
  }
  const resultsRoot = path.join(tempRoot, 'async-subagent-results');
  out.resultsTree = listRelativeTree(resultsRoot, RUN, ART);
  out.resultFilePresentAfterExit = runId ? fs.existsSync(path.join(resultsRoot, `${runId}.json`)) : null;
  out.replayFilePresentAfterExit = runId ? fs.existsSync(path.join(resultsRoot, 'completion-replay', `${runId}.json`)) : null;
  out.recordsAfterFirstSettle = p.records.filter((r) => r.__t && r.__t - t0 > timing.firstSettleMs).filter((r) => r.type !== 'message_update').map((r) => ({ type: r.type, command: r.command, customType: r.message?.customType ?? undefined, toolName: r.toolName }) );
  out.fixtureRequests = server.requests.map((r) => ({ seq: r.seq, kind: r.kind, outcome: r.outcome, timer: r.timer, finishedAt: r.finishedAt }));
} catch (e) {
  out.error = String(e.message || e);
  timing.errorMs = Date.now() - t0;
}
await p.close(5000);
out.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 15).map((l) => l.slice(0, 400));
await server.close();
fs.writeFileSync(path.join(RUN, 'raw/async-fixture-exit.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
