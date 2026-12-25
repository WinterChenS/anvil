import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { startRpc, safeEnv, shapeOf } from './rpc-client.mjs';

const RUN = process.env.RUN_DIR;
const ART = process.env.ART_DIR;
const node = path.join(RUN, 'runtime/node/bin/node');
const variants = [
  { label: 'pi-1.8.0', root: path.join(RUN, 'runtime-180') },
  { label: 'pi-1.11.0', root: path.join(RUN, 'runtime/pi') },
];
const out = { scenario: 'version-compare', node: process.version, variants: [] };
for (const v of variants) {
  const cli = path.join(v.root, 'node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js');
  const pkg = JSON.parse(fs.readFileSync(path.join(v.root, 'node_modules/@earendil-works/pi-coding-agent/package.json'), 'utf8'));
  const sc = path.join(RUN, 'scenarios', 'version-' + v.label);
  fs.rmSync(sc, { recursive: true, force: true });
  const agentDir = path.join(sc, 'agent');
  const tmpdir = path.join(sc, 'tmp');
  const home = path.join(sc, 'home');
  fs.mkdirSync(agentDir, { recursive: true }); fs.mkdirSync(tmpdir, { recursive: true }); fs.mkdirSync(home, { recursive: true });
  const env = safeEnv({ home, agentDir, tmpdir, nodeBinDir: path.join(RUN, 'runtime/node/bin') });
  const ver = spawnSync(node, [cli, '--version'], { env, cwd: path.join(RUN, 'workspace'), encoding: 'utf8', timeout: 20000 });
  const p = startRpc({ node, cli, cwd: path.join(RUN, 'workspace'), env, rawOutPath: null, rawErrPath: null });
  const res = {
    label: v.label,
    packageJsonVersion: pkg.version,
    cliVersionStdout: (ver.stdout || '').trim().slice(0, 40),
    cliVersionExit: ver.status,
    packagePaths: {
      distBundleCli: fs.existsSync(path.join(v.root, 'node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js')),
      examplesSubagent: fs.existsSync(path.join(v.root, 'node_modules/@earendil-works/pi-coding-agent/examples/extensions/subagent/index.ts')),
      piAiProvidersAll: fs.existsSync(path.join(v.root, 'node_modules/@earendil-works/pi-ai/dist/providers/all.js')),
      piMcpIndex: fs.existsSync(path.join(v.root, 'node_modules/@earendil-works/pi-mcp/dist/index.js')),
      typebox: fs.existsSync(path.join(v.root, 'node_modules/typebox/build/index.mjs')),
    },
    nestedVersions: Object.fromEntries(['pi-agent-core', 'pi-ai', 'pi-codemode', 'pi-mcp', 'pi-schema', 'pi-telemetry', 'pi-tui'].map((p) => [p, JSON.parse(fs.readFileSync(path.join(v.root, 'node_modules/@earendil-works', p, 'package.json'), 'utf8')).version])),
    typescriptFeature: fs.existsSync(path.join(v.root, 'node_modules/@earendil-works/pi-coding-agent/dist/index.d.ts')),
  };
  try {
    const st = await p.command('g1', 'get_state', {}, 12000);
    res.get_state = { success: st.success, dataShape: st.data ? shapeOf(st.data) : null, modelPresent: Boolean(st.data?.model), sessionFilePresent: st.data?.sessionFile != null };
    const cmds = await p.command('g2', 'get_commands', {}, 12000);
    res.get_commands = { success: cmds.success, count: cmds.data?.commands?.length ?? null, commands: (cmds.data?.commands ?? []).map((c) => ({ name: c.name, source: c.source, scope: c.sourceInfo?.scope ?? null, origin: c.sourceInfo?.origin ?? null })).sort((a, b) => a.name.localeCompare(b.name)) };
    await new Promise((r) => setTimeout(r, 300));
    res.widgetMethods = p.records.filter((r) => r.type === 'extension_ui_request').map((r) => r.method);
  } catch (e) { res.error = String(e.message || e); }
  res.exit = await p.close(5000);
  res.stderr = p.stderrText().replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>').replaceAll(ART, '<art>').split('\n').filter(Boolean).slice(0, 10).map((l) => l.slice(0, 300));
  out.variants.push(res);
}
fs.writeFileSync(path.join(RUN, 'raw/version-compare.summary.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
