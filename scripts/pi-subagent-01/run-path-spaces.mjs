import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv } from './rpc-client.mjs';
import { startFixtureServer, writeAgentConfig, listProcesses } from './fixture-harness.mjs';
import { summarizeStatus, summarizeEventsFile, normalizeText } from './artifact-sanitize.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const runSpaces = path.join(RUN, 'runtime with spaces');
const node = path.join(runSpaces, 'node/bin/node');
const cli = path.join(runSpaces, 'pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const sc = path.join(RUN, 'scenarios/path with spaces');
fs.rmSync(sc, { recursive: true, force: true });
const agentDir = path.join(sc, 'agent with spaces');
const extDir = path.join(agentDir, 'extensions/pi-subagents');
fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
fs.cpSync(path.join(ART, 'extracted/pi-subagents-0.91.0/package'), extDir, { recursive: true });
for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) fs.cpSync(path.join(ART, 'supply/pi-subagents-0.91.0/node_modules', d), path.join(extDir, 'node_modules', d), { recursive: true });
const workspace = path.join(RUN, 'workspace with spaces');
fs.mkdirSync(workspace, { recursive: true });
const tmpdir = path.join(sc, 'tmp dir with spaces');
const extConfig = { autoResume: false, disabledFeatures: ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'] };
const server = await startFixtureServer({ childDelayMs: 500, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply with OK', async: true, label: 'fixture-spaces', timeoutMs: 30000 } });
writeAgentConfig(agentDir, { fixturePort: server.port, extConfig, defaultProvider: 'fixture', defaultModel: 'deterministic-1' });
const env = safeEnv({ home: path.join(sc, 'home dir with spaces'), agentDir, tmpdir, nodeBinDir: path.join(runSpaces, 'node/bin') });
fs.mkdirSync(env.HOME, { recursive: true }); fs.mkdirSync(tmpdir, { recursive: true });
const p = startRpc({ node, cli, cwd: workspace, env, rawOutPath: null, rawErrPath: null });
const t0 = Date.now();
const out = { scenario: 'path-with-spaces', node: process.version, stagedPaths: { node: '<run>/runtime with spaces/node/bin/node', cli: '<run>/runtime with spaces/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js', workspace: '<run>/workspace with spaces', agentDir: '<run>/scenarios/path with spaces/agent with spaces', tmpdir: '<run>/scenarios/path with spaces/tmp dir with spaces' } };
const waitFor = async (pred, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const found = p.records.find(pred);
    if (found) return found;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label}`);
};
try {
  const st = await p.command('g1', 'get_state', {}, 30000);
  out.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id } : null };
  await p.command('p1', 'prompt', { message: 'FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.' }, 30000);
  await waitFor((r) => r.type === 'agent_settled', 30000, 'first settle');
  const asyncRoot = path.join(tmpdir, 'pi-subagents-uid-501/async-subagent-runs');
  let asyncDir = null;
  for (let i = 0; i < 100 && !asyncDir; i++) {
    if (fs.existsSync(asyncRoot)) {
      const entries = fs.readdirSync(asyncRoot, { withFileTypes: true }).filter((d) => d.isDirectory() && !d.name.startsWith('.') && fs.existsSync(path.join(asyncRoot, d.name, 'status.json')));
      if (entries.length) asyncDir = path.join(asyncRoot, entries[0].name);
    }
    if (!asyncDir) await new Promise((r) => setTimeout(r, 50));
  }
  out.asyncDirFound = Boolean(asyncDir);
  out.asyncDirNormalized = asyncDir ? normalizeText(asyncDir, RUN, ART) : null;
  const procs = listProcesses().filter((x) => x.command.includes(RUN) && /runtime with spaces|path with spaces/.test(x.command) && /subagent-runner-bootstrap/.test(x.command));
  out.runnerProcs = procs.map((x) => ({ pid: x.pid, ppid: x.ppid, pgid: x.pgid, lstart: x.lstart, command: normalizeText(x.command, RUN, ART).slice(0, 700) }));
  const notif = await waitFor((r) => r.type === 'message_start' && r.message?.customType === 'subagent-notify', 30000, 'notify');
  out.notifyRunStatus = notif.message?.details?.runs?.[0]?.status ?? null;
  await new Promise((r) => setTimeout(r, 500));
  if (asyncDir) {
    out.statusFinal = summarizeStatus(JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')), RUN, ART);
    out.eventsTypes = summarizeEventsFile(path.join(asyncDir, 'events.jsonl'))?.types;
  }
  out.fixtureRequests = server.requests.map((r) => ({ seq: r.seq, kind: r.kind, outcome: r.outcome, model: r.model }));
  out.elapsedMs = Date.now() - t0;
} catch (e) {
  out.error = String(e.message || e);
}
out.exit = await p.close(8000);
const myPid = process.pid;
await new Promise((r) => setTimeout(r, 400));
out.procsLeft = listProcesses().filter((x) => x.pid !== myPid && x.command.includes(RUN) && /runtime with spaces|path with spaces/.test(x.command) && /runtime\/node\/bin\/node/.test(x.command) && !/scripts\/run-/.test(x.command)).map((x) => ({ pid: x.pid, ppid: x.ppid, command: normalizeText(x.command, RUN, ART).slice(0, 500) }));
out.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 15).map((l) => l.slice(0, 500));
await server.close();
fs.writeFileSync(path.join(RUN, 'raw/path-spaces.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
