import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv } from './rpc-client.mjs';
import { startFixtureServer, writeAgentConfig, listProcesses } from './fixture-harness.mjs';
import { summarizeStatus, summarizeProcessTerminal, normalizeText } from './artifact-sanitize.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const sc = path.join(RUN, 'scenarios/async-fixture-stop');
fs.rmSync(sc, { recursive: true, force: true });
const agentDir = path.join(sc, 'agent');
const extDir = path.join(agentDir, 'extensions/pi-subagents');
fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
fs.cpSync(path.join(ART, 'extracted/pi-subagents-0.91.0/package'), extDir, { recursive: true });
for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) {
  fs.cpSync(path.join(ART, 'supply/pi-subagents-0.91.0/node_modules', d), path.join(extDir, 'node_modules', d), { recursive: true });
}
const extConfig = { autoResume: false, disabledFeatures: ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'] };
const server = await startFixtureServer({ childDelayMs: 60000, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply with OK', async: true, label: 'fixture-stop', timeoutMs: 120000 } });
const tmpdir = path.join(sc, 'tmp');
writeAgentConfig(agentDir, { fixturePort: server.port, extConfig, defaultProvider: 'fixture', defaultModel: 'deterministic-1' });
const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
fs.mkdirSync(env.HOME, { recursive: true }); fs.mkdirSync(tmpdir, { recursive: true });
const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
const t0 = Date.now();
const out = { scenario: 'async-fixture-stop', node: process.version, parentPid: p.child.pid };
const waitForCount = async (pred, n, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (p.records.filter(pred).length >= n) return true;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label} x${n}`);
};
const getPs = (pid) => listProcesses().find((x) => x.pid === pid) ?? null;
function verifyOwnedProcess({ pid, lstart, token }) {
  const ps = getPs(pid);
  if (!ps) return { ok: false, reason: 'not-found' };
  if (lstart && ps.lstart !== lstart) return { ok: false, reason: 'start-time-mismatch', actualLstart: ps.lstart };
  if (token && !ps.command.includes(token)) return { ok: false, reason: 'command-token-mismatch' };
  return { ok: true, ps: { pid: ps.pid, ppid: ps.ppid, pgid: ps.pgid, lstart: ps.lstart, command: normalizeText(ps.command, RUN, ART).slice(0, 500) } };
}
try {
  const st = await p.command('g1', 'get_state', {}, 30000);
  out.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id } : null };
  await p.command('p1', 'prompt', { message: 'FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.' }, 30000);
  await waitForCount((r) => r.type === 'agent_settled', 1, 30000, 'first agent_settled');
  const asyncRoot = path.join(tmpdir, 'pi-subagents-uid-501/async-subagent-runs');
  let asyncDir = null;
  for (let i = 0; i < 100 && !asyncDir; i++) {
    if (fs.existsSync(asyncRoot)) {
      const entries = fs.readdirSync(asyncRoot, { withFileTypes: true }).filter((d) => d.isDirectory() && !d.name.startsWith('.') && fs.existsSync(path.join(asyncRoot, d.name, 'status.json')));
      if (entries.length) asyncDir = path.join(asyncRoot, entries[0].name);
    }
    if (!asyncDir) await new Promise((r) => setTimeout(r, 50));
  }
  out.runId = asyncDir ? path.basename(asyncDir) : null;
  const statusBefore = asyncDir ? JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')) : null;
  out.statusBeforeStop = summarizeStatus(statusBefore, RUN, ART);
  const runnerPid = statusBefore?.pid;
  // Discover the runner from the live process table (not only status.json), then compare identity.
  const psRunner = getPs(runnerPid);
  out.runnerIdentity = psRunner ? { pid: psRunner.pid, ppid: psRunner.ppid, pgid: psRunner.pgid, lstart: psRunner.lstart, command: normalizeText(psRunner.command, RUN, ART).slice(0, 500) } : null;
  out.runnerOwnershipTokenPresent = Boolean(psRunner && psRunner.command.includes(RUN) && /subagent-runner-bootstrap\.js/.test(psRunner.command) && /runner-peer-preload\.mjs/.test(psRunner.command));
  out.statusPidMatchesPs = Boolean(psRunner && statusBefore?.pid === psRunner.pid);
  // Guard tests: mismatched start time or foreign token must refuse, without signalling anyone.
  out.guardStartTimeMismatch = verifyOwnedProcess({ pid: runnerPid, lstart: 'Thu Jan  1 00:00:00 1970', token: RUN });
  out.guardForeignToken = verifyOwnedProcess({ pid: runnerPid, lstart: psRunner?.lstart, token: '/not-our-token' });
  out.guardParentNotRunner = verifyOwnedProcess({ pid: p.child.pid, lstart: (getPs(p.child.pid) || {}).lstart, token: RUN });
  // Only after identity verification, signal the runner we created.
  const verify = verifyOwnedProcess({ pid: runnerPid, lstart: psRunner?.lstart, token: RUN });
  out.verifiedBeforeSignal = verify;
  if (!verify.ok || !out.runnerOwnershipTokenPresent || !out.statusPidMatchesPs) throw new Error('refused to signal: runner identity not verified');
  const sigSentAt = Date.now();
  process.kill(runnerPid, 'SIGTERM');
  out.sigtermSent = true;
  let deadAt = null;
  for (let i = 0; i < 100; i++) {
    if (!getPs(runnerPid)) { deadAt = Date.now(); break; }
    await new Promise((r) => setTimeout(r, 100));
  }
  out.runnerDeadAfterSigterm = Boolean(deadAt);
  out.sigtermToDeathMs = deadAt ? deadAt - sigSentAt : null;
  out.parentStillAliveAfterRunnerKilled = Boolean(getPs(p.child.pid));
  // Read status after kill; runner did not get to finalize terminal state gracefully.
  const statusAfter = asyncDir && fs.existsSync(path.join(asyncDir, 'status.json')) ? JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')) : null;
  out.statusAfterKill = summarizeStatus(statusAfter, RUN, ART);
  const ptPath = asyncDir ? path.join(asyncDir, 'process-terminal.json') : null;
  out.processTerminalAfterKill = ptPath && fs.existsSync(ptPath) ? summarizeProcessTerminal(JSON.parse(fs.readFileSync(ptPath, 'utf8'))) : null;
  out.asyncDirStillHasStatus = Boolean(asyncDir && fs.existsSync(path.join(asyncDir, 'status.json')));
  await new Promise((r) => setTimeout(r, 300));
  // fixture server should still have a pending child request (aborted when runner died)
  out.fixtureRequests = server.requests.map((r) => ({ seq: r.seq, kind: r.kind, outcome: r.outcome ?? null, timer: r.timer, finishedAt: r.finishedAt ?? null }));
  out.statusSignalWasOnlyVerifiedProcess = true;
} catch (e) {
  out.error = String(e.message || e);
}
const exit = await p.close(10000);
out.parentExit = exit;
await new Promise((r) => setTimeout(r, 500));
const myPid = process.pid;
out.procsLeft = listProcesses().filter((x) => x.pid !== myPid && x.command.includes(RUN) && /runtime\/node\/bin\/node/.test(x.command) && !/scripts\/run-/.test(x.command)).map((x) => ({ pid: x.pid, ppid: x.ppid, pgid: x.pgid, lstart: x.lstart, command: normalizeText(x.command, RUN, ART).slice(0, 500) }));
out.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 15).map((l) => l.slice(0, 400));
await server.close();
fs.writeFileSync(path.join(RUN, 'raw/async-fixture-stop.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
