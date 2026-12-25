import fs from 'node:fs';
import path from 'node:path';
import { startRpc, safeEnv, shapeOf } from './rpc-client.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const node = path.join(RUN, 'runtime/node/bin/node');
const cli = path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
const extSrc = path.join(ART, 'extracted/pi-subagents-0.91.0/package');
const depSrc = path.join(ART, 'supply/pi-subagents-0.91.0/node_modules');
const results = [];
for (const mode of ['copy-only', 'full-closure']) {
  const sc = path.join(RUN, 'scenarios/load-smoke', mode);
  fs.rmSync(sc, { recursive: true, force: true });
  const agentDir = path.join(sc, 'agent');
  const extDir = path.join(agentDir, 'extensions/pi-subagents');
  fs.mkdirSync(extDir, { recursive: true });
  fs.cpSync(extSrc, extDir, { recursive: true });
  if (mode === 'full-closure') {
    fs.mkdirSync(path.join(extDir, 'node_modules'), { recursive: true });
    for (const d of ['@js-temporal', 'acorn', 'jiti', 'jsbi', 'undici', 'yaml']) fs.cpSync(path.join(depSrc, d), path.join(extDir, 'node_modules', d), { recursive: true });
  }
  const tmpdir = path.join(sc, 'tmp');
  fs.mkdirSync(tmpdir, { recursive: true });
  const env = safeEnv({ home: path.join(sc, 'home'), agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
  fs.mkdirSync(env.HOME, { recursive: true });
  const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
  const res = { mode, node: process.version, piVersion: JSON.parse(fs.readFileSync(path.join(RUN, 'runtime/pi/node_modules/@earendil-works/pi-coding-agent/package.json'), 'utf8')).version, extensionVersion: JSON.parse(fs.readFileSync(path.join(extSrc, 'package.json'), 'utf8')).version };
  try {
    const st = await p.command('g1', 'get_state', {}, 15000);
    res.get_state = { success: st.success, dataShape: st.data ? shapeOf(st.data) : null, safe: st.data ? { thinkingLevel: st.data.thinkingLevel ?? null, isStreaming: st.data.isStreaming, messageCount: st.data.messageCount, modelPresent: Boolean(st.data.model), sessionFilePresent: st.data.sessionFile != null } : null };
    const cmds = await p.command('g2', 'get_commands', {}, 15000);
    const list = cmds.data?.commands ?? [];
    res.get_commands = { success: cmds.success, count: list.length, commands: list.map((c) => ({ name: c.name, source: c.source, origin: c.sourceInfo?.origin ?? null, scope: c.sourceInfo?.scope ?? null })).sort((a, b) => a.name.localeCompare(b.name)) };
    await new Promise((r) => setTimeout(r, 500));
    res.extensionUiRequests = p.records.filter((r) => r.type === 'extension_ui_request').map((r) => ({ method: r.method, widgetKey: r.widgetKey === 'subagent-async' ? 'subagent-async' : undefined }));
  } catch (e) { res.error = String(e.message || e); }
  res.exit = await p.close(5000);
  const stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>');
  res.moduleResolutionErrors = [...stderr.matchAll(/Cannot find (?:module|package) '([^']+)'/g)].map((m) => m[0]);
  res.stderrMatch = stderr.split('\n').filter((l) => /Failed to load|Cannot find|Error:/.test(l)).slice(0, 4).map((l) => l.slice(0, 400));
  results.push(res);
}
const out = { scenario: 'load-smoke', node: process.version, cases: results };
fs.writeFileSync(path.join(RUN, 'raw/load-smoke.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
