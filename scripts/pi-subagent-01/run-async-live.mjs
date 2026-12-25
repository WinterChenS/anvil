import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv } from './rpc-client.mjs';
import { startFixtureServer, writeAgentConfig, listProcesses } from './fixture-harness.mjs';
import { summarizeStatus, summarizeEventsFile, summarizeProcessTerminal, summarizeSafelyDetails, normalizeText, safeScalar, listRelativeTree } from './artifact-sanitize.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const sc = path.join(RUN, 'scenarios/async-fixture-live');
fs.rmSync(sc, { recursive: true, force: true });
const agentDir = path.join(sc, 'agent');
const extDir = path.join(agentDir, 'extensions/pi-subagents');
fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
fs.cpSync(path.join(ART, 'extracted/pi-subagents-0.91.0/package'), extDir, { recursive: true });
for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) {
  fs.cpSync(path.join(ART, 'supply/pi-subagents-0.91.0/node_modules', d), path.join(extDir, 'node_modules', d), { recursive: true });
}
const extConfig = {
  autoResume: false,
  disabledFeatures: ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'],
};
const server = await startFixtureServer({ childDelayMs: 3000, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply with OK', async: true, label: 'fixture-async', timeoutMs: 30000 } });
writeAgentConfig(agentDir, { fixturePort: server.port, extConfig, defaultProvider: 'fixture', defaultModel: 'deterministic-1' });
const tmpdir = path.join(sc, 'tmp');
const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
fs.mkdirSync(env.HOME, { recursive: true }); fs.mkdirSync(tmpdir, { recursive: true });
const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
const timing = {};
const t0 = Date.now();
const out = { scenario: 'async-fixture-live', node: process.version, timing };
const waitFor = async (pred, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const found = p.records.find(pred);
    if (found) return found;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label}`);
};
const waitForCount = async (pred, n, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (p.records.filter(pred).length >= n) return true;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label} x${n}`);
};
const myPid = process.pid;
const pickProcs = () => listProcesses().filter((x) => x.pid !== myPid && x.command.includes(RUN) && /runtime\/node\/bin\/node|runner-peer-preload|subagent-runner-bootstrap|pi-coding-agent\/dist\/bundle\/cli\.js/.test(x.command) && !/scripts\/run-/.test(x.command)).map((x) => ({ pid: x.pid, ppid: x.ppid, pgid: x.pgid, lstart: x.lstart, command: normalizeText(x.command, RUN, ART).slice(0, 500) }));
try {
  const st = await p.command('g1', 'get_state', {}, 30000);
  out.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id } : null };
  const pr = await p.command('p1', 'prompt', { message: 'FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.' }, 30000);
  timing.promptResponseMs = Date.now() - t0;
  out.promptResponse = { success: pr.success, disposition: pr.data?.disposition ?? null };
  await waitForCount((r) => r.type === 'agent_settled', 1, 60000, 'first agent_settled');
  timing.firstSettleMs = Date.now() - t0;
  const afterFirstSettleProcs = pickProcs();
  out.afterFirstSettleProcs = afterFirstSettleProcs;
  // Wait for async run dir/status
  const tempRoot = path.join(tmpdir, 'pi-subagents-uid-501');
  const asyncRoot = path.join(tempRoot, 'async-subagent-runs');
  let asyncDir = null;
  for (let i = 0; i < 100 && !asyncDir; i++) {
    if (fs.existsSync(asyncRoot)) {
      const entries = fs.readdirSync(asyncRoot, { withFileTypes: true }).filter((d) => d.isDirectory() && !d.name.startsWith('.') && fs.existsSync(path.join(asyncRoot, d.name, 'status.json')));
      if (entries.length) asyncDir = path.join(asyncRoot, entries[0].name);
    }
    if (!asyncDir) await new Promise((r) => setTimeout(r, 100));
  }
  timing.asyncDirSeenMs = Date.now() - t0;
  out.asyncDirRel = asyncDir ? normalizeText(asyncDir, RUN, ART) : null;
  let statusEarly = null;
  if (asyncDir && fs.existsSync(path.join(asyncDir, 'status.json'))) {
    statusEarly = JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8'));
  }
  const runId = statusEarly?.runId ?? (asyncDir ? path.basename(asyncDir) : null);
  out.runId = runId;
  const resultsRootEarly = path.join(tempRoot, 'async-subagent-results');
  let resultFileSeen = false, resultGoneAfter = null;
  const pollResultFile = () => {
    if (!runId) return;
    const exists = fs.existsSync(path.join(resultsRootEarly, `${runId}.json`));
    if (exists) resultFileSeen = true;
    if (resultFileSeen && !exists && resultGoneAfter === null) resultGoneAfter = Date.now() - t0;
  };
  const runnerProcs = pickProcs().filter((x) => /runner-peer-preload|subagent-runner-bootstrap/.test(x.command));
  out.runnerProcs = runnerProcs;
  if (runnerProcs.length && statusEarly) {
    out.statusEarly = summarizeStatus(statusEarly, RUN, ART);
    out.statusPidMatchesRunner = statusEarly.pid === runnerProcs[0].pid;
    out.runnerIsParentChild = runnerProcs[0].ppid === p.child.pid;
  }
  // Poll result file and runner liveness while waiting for notification
  const runnerPid = runnerProcs[0]?.pid ?? null;
  let runnerExitMs = null;
  const pollTimer = setInterval(() => {
    pollResultFile();
    if (runnerPid && runnerExitMs === null) {
      const stillThere = listProcesses().some((x) => x.pid === runnerPid && x.command.includes(RUN));
      if (!stillThere) runnerExitMs = Date.now() - t0;
    }
  }, 100);
  const notif = await waitFor((r) => (r.type === 'message_end' || r.type === 'message_start') && r.message?.customType === 'subagent-notify', 60000, 'subagent-notify');
  clearInterval(pollTimer);
  timing.notifyEventMs = Date.now() - t0;
  out.runnerExitMs = runnerExitMs;
  out.resultFileSeenDuringRun = resultFileSeen;
  out.resultFileDeletedAtMs = resultGoneAfter;
  pollResultFile();
  out.notifyEventType = notif.type;
  out.notifyMessageShape = { role: notif.message?.role, contentTypes: Array.isArray(notif.message?.content) ? notif.message.content.map((c) => c.type) : null, customType: notif.message?.customType, details: summarizeSafelyDetails(notif.message?.details, RUN, ART) };
  await waitForCount((r) => r.type === 'agent_settled', 2, 60000, 'second agent_settled');
  timing.secondSettleMs = Date.now() - t0;
  await new Promise((r) => setTimeout(r, 1200));
  out.procsAfterNotify = pickProcs();
  // Check files after completion
  out.asyncDirTree = asyncDir ? listRelativeTree(asyncDir, RUN, ART) : null;
  if (asyncDir && fs.existsSync(path.join(asyncDir, 'status.json'))) {
    out.statusFinal = summarizeStatus(JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')), RUN, ART);
  }
  if (asyncDir) {
    out.eventsFile = summarizeEventsFile(path.join(asyncDir, 'events.jsonl'));
    for (const name of ['process-terminal.json', 'process-terminal-candidate.json', 'process-terminal-unobserved.json']) {
      const f = path.join(asyncDir, name);
      if (fs.existsSync(f)) {
        try { out[name] = summarizeProcessTerminal(JSON.parse(fs.readFileSync(f, 'utf8'))); } catch { out[name] = { parseError: true, size: fs.statSync(f).size }; }
      } else out[name] = null;
    }
  }
  const resultsRoot = path.join(tempRoot, 'async-subagent-results');
  out.resultsTree = listRelativeTree(resultsRoot, RUN, ART);
  out.resultFilePresent = runId ? fs.existsSync(path.join(resultsRoot, `${runId}.json`)) : null;
  out.replayFilePresent = runId ? fs.existsSync(path.join(resultsRoot, 'completion-replay', `${runId}.json`)) : null;
  if (runId && out.replayFilePresent) {
    try {
      const rj = JSON.parse(fs.readFileSync(path.join(resultsRoot, 'completion-replay', `${runId}.json`), 'utf8'));
      out.replaySummary = { keys: Object.keys(rj).sort(), version: rj.version ?? null, runId: rj.runId ?? null, state: rj.state ?? null, sessionIdPresent: Boolean(rj.sessionId), resultsCount: Array.isArray(rj.results) ? rj.results.length : null, resultItemKeys: Array.isArray(rj.results) && rj.results[0] ? Object.keys(rj.results[0]).sort() : null, expiresAt: rj.expiresAt ?? null };
    } catch { out.replaySummary = { parseError: true }; }
  }
  if (runId && fs.existsSync(path.join(resultsRoot, 'output-archives', `${runId}.json`))) {
    try {
      const aj = JSON.parse(fs.readFileSync(path.join(resultsRoot, 'output-archives', `${runId}.json`), 'utf8'));
      out.archiveSummary = { keys: Object.keys(aj).sort(), version: aj.version ?? null, runId: aj.runId ?? null, entriesCount: Array.isArray(aj.entries ?? aj.children ?? aj.items) ? (aj.entries ?? aj.children ?? aj.items).length : null };
    } catch { out.archiveSummary = { parseError: true }; }
  }
  // Tool details summary
  out.safeToolDetails = [];
  for (const rec of p.records) {
    if ((rec.type === 'tool_execution_end' || rec.type === 'tool_execution_update') && rec.toolName === 'subagent') {
      const payload = rec.type === 'tool_execution_update' ? rec.partialResult : rec.result;
      const details = payload?.details ?? rec.details ?? null;
      out.safeToolDetails.push({ event: rec.type, details: summarizeSafelyDetails(details, RUN, ART) });
    }
  }
  out.events = p.records.filter((r) => r.type !== 'message_update').map((r) => {
    const base = { type: r.type };
    if (r.type === 'response') { base.command = r.command; base.success = r.success; if (r.data?.disposition) base.disposition = r.data.disposition; }
    else if (r.message) {
      base.role = r.message.role ?? null;
      base.contentTypes = Array.isArray(r.message.content) ? r.message.content.map((c) => c.type) : null;
      base.customType = r.message.customType ?? null;
      if (r.message.details) base.detailsKeys = Object.keys(r.message.details).sort();
    } else if (r.type.startsWith('tool_execution')) {
      base.toolName = r.toolName ?? null;
      base.argKeys = r.args ? Object.keys(r.args).sort() : null;
    } else if (r.type === 'extension_ui_request') {
      base.method = r.method ?? null; base.widgetKey = r.widgetKey === 'subagent-async' ? 'subagent-async' : undefined;
    }
    return base;
  });
  out.fixtureRequests = server.requests.map((r) => ({ seq: r.seq, kind: r.kind, outcome: r.outcome, timer: r.timer, finishedAt: r.finishedAt, model: r.model, toolNamesCount: r.toolNames.length, hasSubagentTool: r.hasSubagentTool }));
} catch (e) {
  out.error = String(e.message || e);
  timing.errorMs = Date.now() - t0;
}
const exit = await p.close(10000);
out.exit = exit;
timing.parentExitMs = Date.now() - t0;
// Wait for runner/processes to vanish
let procsLeft = [];
for (let i = 0; i < 60; i++) {
  procsLeft = pickProcs();
  if (!procsLeft.length) break;
  await new Promise((r) => setTimeout(r, 100));
}
out.procsAfterClose = procsLeft;
out.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 15).map((l) => l.slice(0, 400));
await server.close();
fs.writeFileSync(path.join(RUN, 'raw/async-fixture-live.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
