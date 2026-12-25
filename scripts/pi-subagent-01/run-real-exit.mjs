import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv } from './rpc-client.mjs';
import { writeAgentConfig, listProcesses } from './fixture-harness.mjs';
import { summarizeStatus, summarizeEventsFile, summarizeProcessTerminal, normalizeText, listRelativeTree } from './artifact-sanitize.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const LABEL = 'real-async-exit';
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const sc = path.join(RUN, 'scenarios', LABEL);
fs.rmSync(sc, { recursive: true, force: true });
const agentDir = path.join(sc, 'agent');
const extDir = path.join(agentDir, 'extensions/pi-subagents');
fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
fs.cpSync(path.join(ART, 'extracted/pi-subagents-0.91.0/package'), extDir, { recursive: true });
for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) fs.cpSync(path.join(ART, 'supply/pi-subagents-0.91.0/node_modules', d), path.join(extDir, 'node_modules', d), { recursive: true });
const extConfig = { autoResume: false, disabledFeatures: ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'] };
writeAgentConfig(agentDir, { fixturePort: null, magpieUrl: 'http://127.0.0.1:3425/v1', extConfig, defaultProvider: 'magpie', defaultModel: 'auto/deepseek-v4.1-flash' });
const tmpdir = path.join(sc, 'tmp');
const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
fs.mkdirSync(env.HOME, { recursive: true }); fs.mkdirSync(tmpdir, { recursive: true });
const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
const t0 = Date.now();
const timing = {};
const out = { scenario: LABEL, mode: 'async', exitEarly: true, node: process.version, parentPid: p.child.pid, modelConfig: { provider: 'magpie', baseUrl: 'http://127.0.0.1:3425/v1', modelId: 'auto/deepseek-v4.1-flash', apiKeyKind: 'literal-dummy-nonempty' }, timing };
const myPid = process.pid;
const pickProcs = () => listProcesses().filter((x) => x.pid !== myPid && x.command.includes(RUN) && /runtime\/node\/bin\/node/.test(x.command) && /pi-coding-agent\/dist\/bundle\/cli\.js|subagent-runner|runner-peer-preload/.test(x.command) && !/scripts\/run-/.test(x.command)).map((x) => ({ pid: x.pid, ppid: x.ppid, pgid: x.pgid, lstart: x.lstart, command: normalizeText(x.command, RUN, ART).slice(0, 600) }));
const waitForCount = async (pred, n, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (p.records.filter(pred).length >= n) return true;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label} x${n}`);
};
const simpleSummarize = (r) => {
  const o = { type: r.type };
  if (r.__t) o.atMs = r.__t - t0;
  if (r.type === 'response') { o.command = r.command; o.success = r.success; if (r.command === 'prompt') o.disposition = r.data?.disposition ?? null; if (r.command === 'get_state') o.model = r.data?.model ? { provider: r.data.model.provider, id: r.data.model.id } : null; }
  else if (r.type === 'message_start' || r.type === 'message_end') { o.role = r.message?.role ?? null; o.customType = r.message?.customType ?? null; o.stopReason = r.message?.stopReason ?? null; o.model = r.message?.model && typeof r.message.model === 'object' ? { provider: r.message.model.provider, id: r.message.model.id } : null; if (Array.isArray(r.message?.content)) o.content = r.message.content.map((c) => ({ type: c?.type, toolName: c?.type === 'toolCall' ? c.name ?? c.toolName ?? null : undefined, textLength: typeof c?.text === 'string' ? c.text.length : undefined })); if (r.message?.details && typeof r.message.details === 'object') o.detailsKeys = Object.keys(r.message.details).sort(); }
  else if (r.type === 'tool_execution_start') { o.toolName = r.toolName; o.argKeys = r.args ? Object.keys(r.args).sort() : null; o.async = r.args?.async ?? null; }
  else if (r.type === 'tool_execution_end') { o.toolName = r.toolName; o.isError = r.isError; if (r.result?.details) o.detailsKeys = Object.keys(r.result.details).sort(); if (r.result?.details?.asyncDir) o.asyncDirNormalized = normalizeText(r.result.details.asyncDir, RUN, ART); }
  return o;
};
try {
  const st = await p.command('g1', 'get_state', {}, 30000);
  out.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id, api: st.data.model.api } : null };
  const pr = await p.command('p1', 'prompt', { message: 'Call the subagent tool exactly once with the JSON arguments {"agent":"scout","task":"Reply with the single word OK and do not use tools.","async":true,"label":"real async exit probe","timeoutMs":90000}. After it returns, reply DONE.' }, 30000);
  timing.promptResponseMs = Date.now() - t0;
  out.promptResponse = { success: pr.success, disposition: pr.data?.disposition ?? null };
  await waitForCount((r) => r.type === 'agent_settled', 1, 60000, 'first agent_settled');
  timing.firstSettleMs = Date.now() - t0;
  out.procsBeforeParentExit = pickProcs();
  const toolEnd = p.records.find((r) => r.type === 'tool_execution_end' && r.toolName === 'subagent');
  const asyncDir = toolEnd?.result?.details?.asyncDir ?? null;
  out.asyncDirRel = asyncDir ? normalizeText(asyncDir, RUN, ART) : null;
  const runId = toolEnd?.result?.details?.runId ?? toolEnd?.result?.details?.asyncId ?? null;
  out.runId = runId;
  const statusEarly = asyncDir && fs.existsSync(path.join(asyncDir, 'status.json')) ? JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')) : null;
  out.statusEarly = summarizeStatus(statusEarly, RUN, ART);
  const runnerPid = statusEarly?.pid ?? null;
  out.runnerPid = runnerPid;
  // Close stdin (orderly shutdown) and observe parent exit timing versus child completion.
  timing.stdinCloseStartMs = Date.now() - t0;
  try { p.child.stdin.end(); } catch {}
  for (let i = 0; i < 100 && !p.closed; i++) await new Promise((r) => setTimeout(r, 50));
  out.parentExitedOnStdinClose = Boolean(p.closed);
  out.parentExit = p.exit;
  timing.parentExitMs = Date.now() - t0;
  out.procsAfterParentExit = pickProcs();
  // Poll status until terminal.
  let statusFinal = null;
  for (let i = 0; i < 600; i++) { // up to 60s
    if (asyncDir && fs.existsSync(path.join(asyncDir, 'status.json'))) {
      try {
        const s = JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8'));
        if (!['running', 'queued'].includes(s.state)) { statusFinal = s; timing.childTerminalMs = Date.now() - t0; break; }
      } catch {}
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  out.statusFinal = summarizeStatus(statusFinal, RUN, ART);
  out.parentExitedBeforeChildTerminal = timing.parentExitMs < (timing.childTerminalMs ?? Infinity);
  for (let i = 0; i < 200; i++) {
    const still = runnerPid ? listProcesses().some((x) => x.pid === runnerPid && x.command.includes(RUN)) : false;
    if (!still) { timing.runnerExitMs = Date.now() - t0; break; }
    await new Promise((r) => setTimeout(r, 100));
  }
  out.runnerPidDeadAfterExit = runnerPid ? !listProcesses().some((x) => x.pid === runnerPid) : null;
  await new Promise((r) => setTimeout(r, 800));
  if (asyncDir) {
    out.eventsFile = summarizeEventsFile(path.join(asyncDir, 'events.jsonl'));
    for (const name of ['process-terminal.json', 'process-terminal-candidate.json', 'process-terminal-unobserved.json']) {
      const f = path.join(asyncDir, name);
      out[name] = fs.existsSync(f) ? (() => { try { return summarizeProcessTerminal(JSON.parse(fs.readFileSync(f, 'utf8'))); } catch { return { parseError: true }; } })() : null;
    }
  }
  const resultsRoot = path.join(tmpdir, 'pi-subagents-uid-501/async-subagent-results');
  out.resultsTree = listRelativeTree(resultsRoot, RUN, ART);
  out.resultFilePresentAfterExit = runId ? fs.existsSync(path.join(resultsRoot, `${runId}.json`)) : null;
  out.replayFilePresentAfterExit = runId ? fs.existsSync(path.join(resultsRoot, 'completion-replay', `${runId}.json`)) : null;
  out.recordsAfterParentExitObserved = p.records.filter((r) => r.__t && r.__t - t0 > timing.firstSettleMs).map(simpleSummarize);
  out.events = p.records.filter((r) => r.type !== 'message_update').map(simpleSummarize);
  out.procsLeft = pickProcs();
} catch (e) {
  out.error = String(e.message || e);
  timing.errorMs = Date.now() - t0;
}
await p.close(5000);
out.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 20).map((l) => l.slice(0, 600));
fs.writeFileSync(path.join(RUN, `raw/${LABEL}.summary.json`), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
