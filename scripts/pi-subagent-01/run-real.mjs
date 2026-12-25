import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv, shapeOf } from './rpc-client.mjs';
import { writeAgentConfig, listProcesses } from './fixture-harness.mjs';
import { summarizeStatus, summarizeEventsFile, summarizeSafelyDetails, summarizeProcessTerminal, normalizeText, listRelativeTree } from './artifact-sanitize.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const MODE = process.env.REAL_MODE || 'sync';
const ALIAS = process.env.REAL_ALIAS === '1';
const LABEL = process.env.REAL_LABEL || (MODE === 'sync' ? 'real-sync' : 'real-async') + (ALIAS ? '-alias' : '');
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const sc = path.join(RUN, 'scenarios', LABEL);
fs.rmSync(sc, { recursive: true, force: true });
const agentDir = path.join(sc, 'agent');
const extDir = path.join(agentDir, 'extensions/pi-subagents');
fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
fs.cpSync(path.join(ART, 'extracted/pi-subagents-0.91.0/package'), extDir, { recursive: true });
for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) fs.cpSync(path.join(ART, 'supply/pi-subagents-0.91.0/node_modules', d), path.join(extDir, 'node_modules', d), { recursive: true });
const extConfig = {
  autoResume: false,
  disabledFeatures: ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'],
  ...(ALIAS ? { modelResponseAliases: { 'magpie/auto/deepseek-v4.1-flash': ['group/auto-deepseek-v4-1-flash'] } } : {}),
};
writeAgentConfig(agentDir, { fixturePort: null, magpieUrl: 'http://127.0.0.1:3425/v1', extConfig, defaultProvider: 'magpie', defaultModel: 'auto/deepseek-v4.1-flash' });
const tmpdir = path.join(sc, 'tmp');
const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
fs.mkdirSync(env.HOME, { recursive: true }); fs.mkdirSync(tmpdir, { recursive: true });
const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
const t0 = Date.now();
const out = { scenario: `real-${MODE}${ALIAS ? '-alias' : ''}`, label: LABEL, mode: MODE, aliasConfigured: ALIAS, node: process.version, modelConfig: { provider: 'magpie', baseUrl: 'http://127.0.0.1:3425/v1', modelId: 'auto/deepseek-v4.1-flash', apiKeyKind: 'literal-dummy-nonempty' } };
const timing = {};
const knownSynthetic = ['Reply with the single word OK and do not use tools.', 'Reply with the single word OK', 'FIXTURE_CHILD_TASK', 'FIXTURE_PARENT_PROMPT'];
function sanitizeErrorSnippet(text) {
  if (typeof text !== 'string') return null;
  let s = text;
  for (const k of knownSynthetic) s = s.split(k).join('<synthetic>');
  s = normalizeText(s, RUN, ART);
  s = s.replace(/\s+/g, ' ').trim();
  const classes = [];
  if (/model_verification_failed/i.test(s)) classes.push('model_verification_failed');
  if (/model[^.]{0,60}(?:not found|unknown|unavailable)/i.test(s)) classes.push('model_unavailable');
  if (/verification|response model|resolvedModel/i.test(s)) classes.push('model_verification');
  if (/401|unauthori[sz]ed/i.test(s)) classes.push('http_401');
  if (/429/i.test(s)) classes.push('http_429');
  if (/timeout|timed out/i.test(s)) classes.push('timeout');
  if (/ECONNREFUSED|fetch failed|connect/i.test(s)) classes.push('connection');
  if (/abort/i.test(s)) classes.push('aborted');
  if (/tool .*not found|unknown tool/i.test(s)) classes.push('tool_missing');
  if (/conflict|already registered/i.test(s)) classes.push('duplicate');
  return { classes, exactSanitizedSnippet: s.length > 500 ? s.slice(0, 500) + '…' : s, length: s.length };
}
function safeArgs(args) {
  if (!args || typeof args !== 'object') return null;
  const keys = Object.keys(args).sort();
  const safe = { keys };
  for (const k of ['agent', 'async', 'model', 'label', 'timeoutMs', 'context', 'cwd']) {
    if (args[k] !== undefined) safe[k] = typeof args[k] === 'string' && args[k].length > 200 ? `<string:${args[k].length}>` : args[k];
  }
  if (typeof args.task === 'string') safe.taskLength = args.task.length;
  if (args.options && typeof args.options === 'object') safe.optionKeys = Object.keys(args.options).sort();
  return safe;
}
function contentBlockSummary(block) {
  if (!block || typeof block !== 'object') return { type: typeof block };
  const b = { type: block.type ?? null };
  if (block.type === 'tool_call' || block.type === 'toolCall') {
    b.toolName = block.name ?? block.toolName ?? null;
    let args = block.arguments ?? block.input ?? block.args;
    if (typeof args === 'string') { try { args = JSON.parse(args); } catch { args = { __unparsedLength: args.length }; } }
    b.args = safeArgs(args);
  }
  if (block.type === 'thinking' || block.type === 'reasoning') b.thinkingLength = typeof (block.thinking ?? block.text) === 'string' ? (block.thinking ?? block.text).length : null;
  if (block.type === 'text') b.textLength = typeof block.text === 'string' ? block.text.length : null;
  if (block.type === 'tool_result' || block.type === 'toolResult') b.contentBlockCount = Array.isArray(block.content) ? block.content.length : null;
  return b;
}
function summarizeRecord(r) {
  const base = { type: r.type };
  if (r.__t) base.atMs = r.__t - t0;
  if (r.type === 'response') {
    base.command = r.command; base.success = r.success;
    if (r.error) base.error = sanitizeErrorSnippet(String(r.error));
    if (r.command === 'prompt') base.disposition = r.data?.disposition ?? null;
    if (r.command === 'get_state' && r.data) base.state = { model: r.data.model ? { provider: r.data.model.provider, id: r.data.model.id, api: r.data.model.api, reasoning: r.data.model.reasoning } : null, thinkingLevel: r.data.thinkingLevel ?? null, messageCount: r.data.messageCount ?? null };
  } else if (r.type === 'message_start' || r.type === 'message_end') {
    const m = r.message ?? {};
    base.role = m.role ?? null;
    base.stopReason = m.stopReason ?? null;
    base.errorMessage = typeof m.errorMessage === 'string' ? sanitizeErrorSnippet(m.errorMessage) : null;
    base.model = m.model && typeof m.model === 'object' ? { provider: m.model.provider ?? null, id: m.model.id ?? null } : null;
    base.usage = m.usage ? shapeOf(m.usage) : null;
    base.customType = m.customType ?? null;
    if (Array.isArray(m.content)) base.content = m.content.map(contentBlockSummary);
    else if (typeof m.content === 'string') base.contentLength = m.content.length;
    if (m.details && typeof m.details === 'object') base.details = summarizeSafelyDetails(m.details, RUN, ART);
  } else if (r.type === 'tool_execution_start') {
    base.toolName = r.toolName ?? null; base.args = safeArgs(r.args);
  } else if (r.type === 'tool_execution_update' || r.type === 'tool_execution_end') {
    base.toolName = r.toolName ?? null; base.isError = typeof r.isError === 'boolean' ? r.isError : null;
    const payload = r.type === 'tool_execution_update' ? r.partialResult : r.result;
    if (payload && typeof payload === 'object') {
      base.contentTypes = Array.isArray(payload.content) ? payload.content.map((c) => c?.type) : null;
      base.textLengths = Array.isArray(payload.content) ? payload.content.map((c) => typeof c?.text === 'string' ? c.text.length : null) : null;
      if (r.type === 'tool_execution_end' && payload.details) base.details = summarizeSafelyDetails(payload.details, RUN, ART);
    }
    if (r.type === 'tool_execution_end' && r.isError && Array.isArray(r.result?.content)) {
      const errText = r.result.content.map((c) => typeof c?.text === 'string' ? c.text : '').join('\n');
      base.errorSnippet = sanitizeErrorSnippet(errText);
    }
    if (r.result?.details) base.resultDetailsShape = shapeOf(r.result.details);
  } else if (r.type === 'extension_ui_request') {
    base.method = r.method ?? null; base.widgetKey = r.widgetKey === 'subagent-async' ? 'subagent-async' : (r.widgetKey ? 'other' : undefined);
    if (typeof r.title === 'string') base.titleLength = r.title.length;
    if (typeof r.text === 'string') base.textLength = r.text.length;
  } else {
    base.keys = Object.keys(r).filter((k) => !k.startsWith('__')).sort();
  }
  return base;
}
const myPid = process.pid;
const seenProcs = new Map();
const sampleProcs = () => {
  for (const x of listProcesses()) {
    if (x.pid === myPid || !x.command.includes(RUN)) continue;
    if (!/runtime\/node\/bin\/node/.test(x.command) || /scripts\/run-/.test(x.command)) continue;
    if (!seenProcs.has(x.pid)) seenProcs.set(x.pid, { pid: x.pid, ppid: x.ppid, pgid: x.pgid, lstart: x.lstart, command: normalizeText(x.command, RUN, ART).slice(0, 600) });
  }
};
const poll = setInterval(sampleProcs, 100);
const waitForCount = async (pred, n, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const hits = p.records.filter(pred);
    if (hits.length >= n) return hits[n - 1];
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label} x${n}`);
};
const waitForPred = async (pred, timeoutMs, label) => {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    const hit = p.records.find(pred);
    if (hit) return hit;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timeout waiting for ${label}`);
};
try {
  const st = await p.command('g1', 'get_state', {}, 30000);
  out.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id, api: st.data.model.api, reasoning: st.data.model.reasoning } : null };
  timing.getStateMs = Date.now() - t0;
  const taskPrompt = MODE === 'sync'
    ? 'Call the subagent tool exactly once with the JSON arguments {"agent":"scout","task":"Reply with the single word OK and do not use tools.","async":false,"label":"real sync probe","timeoutMs":90000}. After it returns, reply DONE.'
    : 'Call the subagent tool exactly once with the JSON arguments {"agent":"scout","task":"Reply with the single word OK and do not use tools.","async":true,"label":"real async probe","timeoutMs":90000}. After it returns, reply DONE.';
  const pr = await p.command('p1', 'prompt', { message: taskPrompt }, 30000);
  timing.promptResponseMs = Date.now() - t0;
  out.promptResponse = { success: pr.success, disposition: pr.data?.disposition ?? null };
  await waitForCount((r) => r.type === 'agent_settled', 1, 150000, 'first agent_settled');
  timing.firstSettleMs = Date.now() - t0;
  if (MODE === 'async') {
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
    out.asyncDirRel = asyncDir ? normalizeText(asyncDir, RUN, ART) : null;
    if (asyncDir) out.statusEarly = summarizeStatus(JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')), RUN, ART);
    try {
      const notif = await waitForPred((r) => (r.type === 'message_start' || r.type === 'message_end') && r.message?.customType === 'subagent-notify', 150000, 'subagent-notify');
      timing.notifyMs = notif.__t ? notif.__t - t0 : null;
      out.notify = summarizeRecord(notif);
      await waitForCount((r) => r.type === 'agent_settled', 2, 150000, 'second agent_settled');
      timing.secondSettleMs = Date.now() - t0;
    } catch (e) {
      out.asyncWaitError = String(e.message || e);
    }
    await new Promise((r) => setTimeout(r, 800));
    if (asyncDir && fs.existsSync(path.join(asyncDir, 'status.json'))) {
      out.statusFinal = summarizeStatus(JSON.parse(fs.readFileSync(path.join(asyncDir, 'status.json'), 'utf8')), RUN, ART);
      const pt = path.join(asyncDir, 'process-terminal.json');
      out.processTerminal = fs.existsSync(pt) ? summarizeProcessTerminal(JSON.parse(fs.readFileSync(pt, 'utf8'))) : null;
      out.eventsFile = summarizeEventsFile(path.join(asyncDir, 'events.jsonl'));
    }
    const resultsRoot = path.join(tmpdir, 'pi-subagents-uid-501/async-subagent-results');
    out.resultsTree = listRelativeTree(resultsRoot, RUN, ART);
  } else {
    await new Promise((r) => setTimeout(r, 400));
  }
  // Collect sanitized events
  out.events = p.records.filter((r) => r.type !== 'message_update').map(summarizeRecord);
  const toolEnds = p.records.filter((r) => r.type === 'tool_execution_end');
  out.toolEnds = toolEnds.map(summarizeRecord);
  const getStateMsgs = p.records.filter((r) => r.type === 'message_end' && r.message?.stopReason === 'error');
  out.errorMessages = getStateMsgs.map(summarizeRecord);
  // update summary briefly after events collected (already summarized status before; fine)
} catch (e) {
  out.error = String(e.message || e);
  out.partialEvents = p.records.filter((r) => r.type !== 'message_update').map(summarizeRecord);
  timing.errorMs = Date.now() - t0;
}
clearInterval(poll);
out.timing = timing;
out.observedProcesses = [...seenProcs.values()];
out.exit = await p.close(10000);
out.exitAtMs = Date.now() - t0;
await new Promise((r) => setTimeout(r, 500));
out.procsLeft = listProcesses().filter((x) => x.pid !== myPid && x.command.includes(RUN) && /runtime\/node\/bin\/node/.test(x.command) && /pi-coding-agent|subagent-runner|runner-peer/.test(x.command)).map((x) => ({ pid: x.pid, ppid: x.ppid, pgid: x.pgid, lstart: x.lstart, command: normalizeText(x.command, RUN, ART).slice(0, 600) }));
out.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 20).map((l) => l.slice(0, 600));
fs.writeFileSync(path.join(RUN, `raw/${LABEL}.summary.json`), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
