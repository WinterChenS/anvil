import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv } from './rpc-client.mjs';
import { writeAgentConfig } from './fixture-harness.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const extSrc = path.join(ART, 'extracted/pi-subagents-0.91.0/package');
const depSrc = path.join(ART, 'supply/pi-subagents-0.91.0/node_modules');
const legacySrc = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent');

function stagePiAgents(agentDir) {
  const dest = path.join(agentDir, 'extensions/pi-subagents');
  fs.mkdirSync(path.join(dest, 'node_modules'), { recursive: true });
  fs.cpSync(extSrc, dest, { recursive: true });
  for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) fs.cpSync(path.join(depSrc, d), path.join(dest, 'node_modules', d), { recursive: true });
}
function stageLegacy(agentDir) {
  const dest = path.join(agentDir, 'extensions/legacy-subagent');
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  fs.cpSync(legacySrc, dest, { recursive: true });
}

const cases = [
  { name: 'legacy-only', stage: (a) => stageLegacy(a), config: {} },
  { name: 'duplicate-both-extensions', stage: (a) => { stagePiAgents(a); stageLegacy(a); }, config: { autoResume: false } },
  { name: 'removed-toolActivation-config', stage: (a) => stagePiAgents(a), config: { toolActivation: 'eager' } },
  { name: 'invalid-disabled-feature', stage: (a) => stagePiAgents(a), config: { disabledFeatures: ['not-a-real-feature'] } },
  { name: 'autoResume-false-accepted', stage: (a) => stagePiAgents(a), config: { autoResume: false } },
  { name: 'autoResume-nonboolean-rejected', stage: (a) => stagePiAgents(a), config: { autoResume: 'no' } },
  { name: 'default-config-no-file', stage: (a) => stagePiAgents(a), config: null },
];

const results = [];
for (const c of cases) {
  const sc = path.join(RUN, 'scenarios/load-cases', c.name);
  fs.rmSync(sc, { recursive: true, force: true });
  const agentDir = path.join(sc, 'agent');
  fs.mkdirSync(agentDir, { recursive: true });
  c.stage(agentDir);
  writeAgentConfig(agentDir, { fixturePort: null, magpieUrl: null, extConfig: c.config ?? {}, defaultProvider: null, defaultModel: null });
  if (c.config === null) fs.rmSync(path.join(agentDir, 'extensions/subagent/config.json'), { force: true });
  const tmpdir = path.join(sc, 'tmp');
  fs.mkdirSync(tmpdir, { recursive: true });
  const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
  fs.mkdirSync(env.HOME, { recursive: true });
  const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
  const res = { case: c.name, config: c.config, node: process.version };
  try {
    const st = await p.command('g1', 'get_state', {}, 8000);
    res.get_state_success = st.success;
    const cmds = await p.command('g2', 'get_commands', {}, 8000);
    res.get_commands = { success: cmds.success, count: cmds.data?.commands?.length ?? null, extensionCommandNames: (cmds.data?.commands ?? []).filter((x) => x.source === 'extension').map((x) => x.name).sort() };
    await new Promise((r) => setTimeout(r, 400));
    res.widgetMethods = p.records.filter((r) => r.type === 'extension_ui_request').map((r) => r.method);
  } catch (e) {
    res.error = String(e.message || e);
  }
  res.exit = await p.close(3000);
  const stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>');
  res.stderrMatch = stderr.split('\n').filter((l) => /Error:|already|removed|not-a-real|invalid|unknown|duplicate|config|Failed to load/i.test(l)).slice(0, 6).map((l) => l.slice(0, 500));
  res.stderrLineCount = stderr.split('\n').filter(Boolean).length;
  results.push(res);
}
const out = { scenario: 'load-cases', node: process.version, cases: results };
fs.writeFileSync(path.join(RUN, 'raw/load-cases.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
