import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { startRpc, safeEnv, shapeOf } from './rpc-client.mjs';
import { startFixtureServer, writeAgentConfig, sanitizeEventSummary, listProcesses } from './fixture-harness.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const RUN_PATH = RUN;
const extSrc = path.join(ART, 'extracted/pi-subagents-0.91.0/package');
const depSrc = path.join(ART, 'supply/pi-subagents-0.91.0/node_modules');
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const sc = path.join(RUN, 'scenarios/sync-fixture');
fs.rmSync(sc, { recursive: true, force: true });
const agentDir = path.join(sc, 'agent');
const extDir = path.join(agentDir, 'extensions/pi-subagents');
fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
fs.cpSync(extSrc, extDir, { recursive: true });
for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) {
  fs.cpSync(path.join(depSrc, d), path.join(extDir, 'node_modules', d), { recursive: true });
}
const server = await startFixtureServer({ childDelayMs: 0, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply with OK', async: false, label: 'fixture-sync', timeoutMs: 30000 } });
const extConfig = {
  autoResume: false,
  disabledFeatures: ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'],
};
writeAgentConfig(agentDir, { fixturePort: server.port, extConfig, defaultProvider: 'fixture', defaultModel: 'deterministic-1' });
const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir: path.join(sc, 'tmp'), nodeBinDir: path.join(RUN, 'runtime/node/bin') });
fs.mkdirSync(env.HOME, { recursive: true }); fs.mkdirSync(env.TMPDIR, { recursive: true });
const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
const out = { scenario: 'sync-fixture', node: process.version };
const t0 = Date.now();
try {
  const st = await p.command('g1', 'get_state', {}, 30000);
  out.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id, api: st.data.model.api } : null, thinkingLevel: st.data?.thinkingLevel ?? null };
  const promptResp = await p.command('p1', 'prompt', { message: 'FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.' }, 30000);
  out.promptResponse = { success: promptResp.success, disposition: promptResp.data?.disposition ?? null };
  await p.waitFor((r) => r.type === 'agent_settled', 90000, 'agent_settled');
  await new Promise((r) => setTimeout(r, 500));
} catch (e) {
  out.error = String(e.message || e);
}
out.durationMs = Date.now() - t0;
out.exit = await p.close(10000);
const stderr = p.stderrText().replaceAll(RUN_PATH, '<run>').replaceAll(ART, '<artifact>');
out.stderr = stderr.split('\n').filter(Boolean).slice(0, 20).map((l) => l.slice(0, 400));
out.events = p.records.filter((r) => r.type !== 'message_update').map(sanitizeEventSummary);
// safe details extraction for subagent tool end/update and custom messages
const safeDetails = [];
for (const rec of p.records) {
  if ((rec.type === 'tool_execution_end' || rec.type === 'tool_execution_update') && rec.toolName === 'subagent') {
    const payload = rec.type === 'tool_execution_update' ? rec.partialResult : rec.result;
    const details = payload?.details ?? rec.details ?? null;
    safeDetails.push({ event: rec.type, recordKeys: Object.keys(rec).sort(), payloadKeys: payload ? Object.keys(payload).sort() : null, detailsShape: details ? shapeOf(details) : null, safe: extractSafe(details) });
  }
  if ((rec.type === 'message_end' || rec.type === 'message_start') && rec.message?.customType) {
    safeDetails.push({ event: rec.type, customType: rec.message.customType, detailsShape: rec.message.details ? shapeOf(rec.message.details) : null, safe: extractSafe(rec.message.details) });
  }
}
function extractSafe(details) {
  if (!details || typeof details !== 'object') return null;
  const safe = { keys: Object.keys(details).sort() };
  for (const k of ['mode','state','status','success','exitCode','durationMs','totalTokens','totalCost','agent','requestedModel','resolvedModel','asyncDir','runId','id']) {
    if (details[k] !== undefined) safe[k] = (typeof details[k] === 'string' && details[k].length > 240) ? `<string:${details[k].length}>` : details[k];
  }
  const runs = details.runs ?? details.results;
  if (Array.isArray(runs)) {
    safe.items = runs.map((r) => {
      const item = { keys: Object.keys(r || {}).sort() };
      for (const k of ['agent','status','state','success','exitCode','exitSignal','runId','id','requestedModel','resolvedModel','mode','durationMs','totalTokens','totalCost','turnCount','toolCount','asyncDir','outputFile','sessionFile','error']) {
        if (r?.[k] !== undefined) item[k] = typeof r[k] === 'string' && r[k].length > 240 ? `<string:${r[k].length}>` : r[k];
      }
      if (Array.isArray(r?.messages)) item.messageCount = r.messages.length;
      if (Array.isArray(r?.steps)) item.stepCount = r.steps.length;
      if (r?.artifactPaths && typeof r.artifactPaths === 'object') item.artifactPathKeys = Object.keys(r.artifactPaths).sort();
      return item;
    });
  }
  return safe;
}
out.safeDetails = safeDetails;
out.fixtureRequests = server.requests;
out.processes = listProcesses().filter((x) => x.command.includes(RUN_PATH)).map((x) => ({ ...x, command: x.command.replaceAll(RUN_PATH, '<run>') }));
await server.close();
fs.writeFileSync(path.join(RUN, 'raw/sync-fixture.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
