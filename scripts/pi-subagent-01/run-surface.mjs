import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv } from './rpc-client.mjs';
import { startFixtureServer, writeAgentConfig, sanitizeEventSummary, listProcesses } from './fixture-harness.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const disabled = ['agent-management','watchdog','panes','missions','lane-management','spawn-budget-grants','preflight','lane-metadata','gates','usage-budgets','tool-budgets','control-overrides','extension-bindings','external-machines','session-sharing','workflow-scripts'];
const cases = [
  { name: 'surface-default', config: null, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply OK', async: false, label: 'surface-default', timeoutMs: 20000 }, childDelayMs: 0 },
  { name: 'surface-hardened', config: { autoResume: false, disabledFeatures: disabled }, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply OK', async: false, label: 'surface-hardened', timeoutMs: 20000 }, childDelayMs: 0 },
  { name: 'default-omitted-async', config: null, toolArgs: { agent: 'scout', task: 'FIXTURE_CHILD_TASK: reply OK', label: 'omitted-async', timeoutMs: 20000 }, childDelayMs: 800 },
];
const results = [];
for (const c of cases) {
  const sc = path.join(RUN, 'scenarios', c.name);
  fs.rmSync(sc, { recursive: true, force: true });
  const agentDir = path.join(sc, 'agent');
  const extDir = path.join(agentDir, 'extensions/pi-subagents');
  fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
  fs.cpSync(path.join(ART, 'extracted/pi-subagents-0.91.0/package'), extDir, { recursive: true });
  for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) fs.cpSync(path.join(ART, 'supply/pi-subagents-0.91.0/node_modules', d), path.join(extDir, 'node_modules', d), { recursive: true });
  const server = await startFixtureServer({ childDelayMs: c.childDelayMs, toolArgs: c.toolArgs });
  writeAgentConfig(agentDir, { fixturePort: server.port, magpieUrl: null, extConfig: c.config ?? {}, defaultProvider: 'fixture', defaultModel: 'deterministic-1' });
  if (c.config === null) fs.rmSync(path.join(agentDir, 'extensions/subagent/config.json'), { force: true });
  const tmpdir = path.join(sc, 'tmp');
  fs.mkdirSync(tmpdir, { recursive: true });
  const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
  fs.mkdirSync(env.HOME, { recursive: true });
  const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
  const t0 = Date.now();
  const res = { case: c.name, node: process.version, configKeys: c.config ? Object.keys(c.config) : null };
  try {
    const st = await p.command('g1', 'get_state', {}, 20000);
    res.get_state = { success: st.success, model: st.data?.model ? { provider: st.data.model.provider, id: st.data.model.id } : null };
    const cmds = await p.command('g2', 'get_commands', {}, 20000);
    res.commands = (cmds.data?.commands ?? []).filter((x) => x.source === 'extension').map((x) => x.name).sort();
    const pr = await p.command('p1', 'prompt', { message: 'FIXTURE_PARENT_PROMPT: Use the subagent tool exactly once for the fixture task, then respond briefly.' }, 20000);
    res.promptResponse = { success: pr.success, disposition: pr.data?.disposition ?? null };
    const settled1 = await p.waitFor((r) => r.type === 'agent_settled', 30000, 'first settle');
    res.firstSettleMs = settled1.__t ? settled1.__t - t0 : null;
    if (c.toolArgs.async === false) {
      // Wait for second settle to ensure full sync flow done
      const start = Date.now();
      while (Date.now() - start < 15000 && p.records.filter((r) => r.type === 'agent_settled').length < 2) await new Promise((r) => setTimeout(r, 50));
    } else {
      await new Promise((r) => setTimeout(r, 2500));
    }
    const toolEnd = p.records.find((r) => r.type === 'tool_execution_end' && r.toolName === 'subagent');
    res.toolEnd = toolEnd ? { atMs: toolEnd.__t ? toolEnd.__t - t0 : null, detailsKeys: toolEnd.result?.details ? Object.keys(toolEnd.result.details).sort() : null, hasAsyncDir: Boolean(toolEnd.result?.details?.asyncDir), runIdPresent: Boolean(toolEnd.result?.details?.runId) } : null;
    res.fixtureRequests = server.requests.map((r) => ({ seq: r.seq, kind: r.kind, outcome: r.outcome, model: r.model, toolNames: r.toolNames, subagentSchema: r.subagentSchema ? { name: r.subagentSchema.name, descriptionLength: r.subagentSchema.descriptionLength, requiredCount: r.subagentSchema.requiredCount, topLevelPropertyCount: r.subagentSchema.topLevelPropertyCount, propertyTypes: r.subagentSchema.propertyTypes } : null, hasToolResult: r.hasToolResult }));
    await new Promise((r) => setTimeout(r, 300));
    res.events = p.records.filter((r) => r.type !== 'message_update').map(sanitizeEventSummary).map((e) => ({ type: e.type, role: e.role, customType: e.customType, toolName: e.toolName }));
  } catch (e) { res.error = String(e.message || e); }
  res.exit = await p.close(8000);
  const myPid = process.pid;
  await new Promise((r) => setTimeout(r, 500));
  res.procsLeft = listProcesses().filter((x) => x.pid !== myPid && x.command.includes(RUN) && /runtime\/node\/bin\/node/.test(x.command) && /pi-coding-agent|subagent-runner/.test(x.command) && !/scripts\/run-/.test(x.command)).length;
  res.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 10).map((l) => l.slice(0, 300));
  await server.close();
  results.push(res);
}
const out = { scenario: 'surface-compare', node: process.version, cases: results };
fs.writeFileSync(path.join(RUN, 'raw/surface-compare.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
