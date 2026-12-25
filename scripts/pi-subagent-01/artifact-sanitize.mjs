import fs from 'node:fs';
import path from 'node:path';
import { shapeOf } from './rpc-client.mjs';

export function normalizeText(s, RUN, ART) {
  if (typeof s !== 'string') return s;
  let out = s;
  if (RUN) out = out.replaceAll('/private' + RUN, '<run>').replaceAll(RUN, '<run>');
  if (ART) out = out.replaceAll('/private' + ART, '<art>').replaceAll(ART, '<art>');
  return out;
}

export function safeScalar(v, RUN, ART, key = '') {
  if (v === null || v === undefined) return v;
  if (typeof v === 'string') {
    if (/path|dir|file|session|mission/i.test(key)) return normalizeText(v, RUN, ART).slice(0, 300);
    return v.length > 200 ? `<string:${v.length}>` : v;
  }
  if (typeof v === 'number' || typeof v === 'boolean') return v;
  return shapeOf(v);
}

export function summarizeStatus(status, RUN, ART) {
  if (!status || typeof status !== 'object') return null;
  const safe = { keys: Object.keys(status).sort() };
  for (const k of ['runId', 'id', 'mode', 'state', 'status', 'startedAt', 'lastUpdate', 'endedAt', 'durationMs', 'pid', 'pidNamespaceScope', 'lifecycleArtifactVersion', 'requestedModel', 'model', 'resolvedModel', 'thinking', 'totalTokens', 'totalCost', 'toolCount', 'turnCount', 'exitCode', 'success', 'outputMode', 'outputState', 'launcher']) {
    if (status[k] !== undefined) safe[k] = (typeof status[k] === 'object' && status[k] !== null) ? shapeOf(status[k]) : safeScalar(status[k], RUN, ART, k);
  }
  for (const k of ['cwd', 'asyncDir', 'sessionFile', 'outputFile', 'missionPath']) {
    if (status[k] !== undefined) safe[`${k}Normalized`] = normalizeText(String(status[k]), RUN, ART).slice(0, 300);
  }
  if (status.sessionId !== undefined) safe.sessionIdPresent = true;
  if (status.processTerminal) safe.processTerminal = summarizeProcessTerminal(status.processTerminal);
  if (Array.isArray(status.steps)) {
    safe.steps = status.steps.map((s) => {
      const it = { keys: Object.keys(s || {}).sort() };
      for (const k of ['index', 'agent', 'status', 'state', 'runId', 'requestedModel', 'model', 'resolvedModel', 'thinking', 'exitCode', 'success', 'durationMs', 'outputState', 'outputMode', 'toolCount', 'turnCount']) {
        if (s?.[k] !== undefined) it[k] = safeScalar(s[k], RUN, ART, k);
      }
      if (s?.usage) it.usage = shapeOf(s.usage);
      if (s?.sessionFile) it.sessionFileNormalized = normalizeText(String(s.sessionFile), RUN, ART).slice(0, 300);
      if (typeof s?.task === 'string') it.taskLength = s.task.length;
      if (typeof s?.output === 'string') it.outputLength = s.output.length;
      if (Array.isArray(s?.progress)) it.progressCount = s.progress.length;
      if (Array.isArray(s?.messages)) it.messageCount = s.messages.length;
      return it;
    });
  }
  if (Array.isArray(status.results)) {
    safe.results = status.results.map((r) => {
      const it = { keys: Object.keys(r || {}).sort() };
      for (const k of ['index', 'agent', 'status', 'success', 'exitCode', 'runId', 'requestedModel', 'model', 'resolvedModel', 'thinking', 'durationMs']) {
        if (r?.[k] !== undefined) it[k] = safeScalar(r[k], RUN, ART, k);
      }
      if (typeof r?.output === 'string') it.outputLength = r.output.length;
      if (typeof r?.task === 'string') it.taskLength = r.task.length;
      if (r?.usage) it.usage = shapeOf(r.usage);
      return it;
    });
  }
  return safe;
}

export function summarizeProcessTerminal(pt) {
  if (!pt || typeof pt !== 'object') return shapeOf(pt);
  const out = { keys: Object.keys(pt).sort() };
  for (const k of ['version', 'runId', 'processInstanceId', 'state', 'status', 'proof', 'reason', 'observedAt', 'closeObservedAt', 'exitCode', 'signal', 'runnerPid', 'pidNamespaceScope']) {
    if (pt[k] !== undefined) out[k] = pt[k];
  }
  return out;
}

export function summarizeEventLine(line) {
  let rec;
  try { rec = JSON.parse(line); } catch { return { type: '__unparseable__', length: line.length }; }
  const out = { type: rec.type };
  for (const k of ['ts', 'runId', 'stepIndex', 'agent', 'lifecycleArtifactVersion', 'status', 'state', 'phase', 'model', 'provider', 'requestedModel', 'resolvedModel', 'thinking', 'success', 'exitCode', 'reason', 'source', 'index', 'key', 'childRunId']) {
    if (rec[k] !== undefined) out[k] = (typeof rec[k] === 'object' && rec[k] !== null) ? shapeOf(rec[k]) : (typeof rec[k] === 'string' && rec[k].length > 160 ? `<string:${rec[k].length}>` : rec[k]);
  }
  out.keys = Object.keys(rec).sort();
  if (rec.message && typeof rec.message === 'object') {
    out.messageRole = rec.message.role ?? null;
    out.messageContentTypes = Array.isArray(rec.message.content) ? rec.message.content.map((c) => c?.type) : null;
    out.messageCustomType = rec.message.customType ?? null;
    if (rec.message.details && typeof rec.message.details === 'object') out.detailsShape = shapeOf(rec.message.details);
  }
  if (rec.toolName) out.toolName = rec.toolName;
  if (rec.args && typeof rec.args === 'object') out.argKeys = Object.keys(rec.args).sort();
  if (rec.error && typeof rec.error === 'object') out.errorKeys = Object.keys(rec.error).sort();
  return out;
}

export function summarizeEventsFile(eventsPath, maxLines = 5000) {
  if (!fs.existsSync(eventsPath)) return null;
  const lines = fs.readFileSync(eventsPath, 'utf8').split('\n').filter(Boolean);
  const selected = lines.slice(0, maxLines).map(summarizeEventLine);
  const types = {};
  for (const e of selected) types[e.type] = (types[e.type] || 0) + 1;
  return { lineCount: lines.length, types, firstLines: selected.slice(0, 12), lastLines: selected.slice(-8) };
}

export function listRelativeTree(root, RUN, ART, maxEntries = 120) {
  if (!fs.existsSync(root)) return { exists: false, entries: [] };
  const entries = [];
  const walk = (dir, depth) => {
    if (entries.length >= maxEntries || depth > 5) return;
    let names;
    try { names = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
    names.sort((a, b) => a.name.localeCompare(b.name));
    for (const ent of names) {
      if (entries.length >= maxEntries) break;
      const full = path.join(dir, ent.name);
      const rel = normalizeText(full, RUN, ART);
      let size = null;
      try { if (ent.isFile()) size = fs.statSync(full).size; } catch {}
      entries.push({ path: rel, kind: ent.isDirectory() ? 'dir' : 'file', size });
      if (ent.isDirectory() && !['node-compile-cache', 'node_modules', '.git'].includes(ent.name)) walk(full, depth + 1);
    }
  };
  walk(root, 0);
  return { exists: true, entries };
}

export function summarizeSafelyDetails(details, RUN, ART) {
  if (!details || typeof details !== 'object') return null;
  const safe = { keys: Object.keys(details).sort() };
  for (const k of ['mode', 'context', 'runId', 'timeoutMs', 'totalTokens', 'totalCost', 'durationMs', 'state', 'status', 'success', 'exitCode', 'turnCount', 'toolCount']) {
    if (details[k] !== undefined) safe[k] = (typeof details[k] === 'object' && details[k] !== null) ? shapeOf(details[k]) : (typeof details[k] === 'string' && details[k].length > 200 ? `<string:${details[k].length}>` : details[k]);
  }
  for (const k of ['missionId', 'missionPath', 'asyncDir', 'resultsDir', 'artifactsDir']) {
    if (details[k] !== undefined) safe[`${k}Present`] = Boolean(details[k]);
    if (k === 'missionPath' || k === 'asyncDir' || k === 'artifactsDir') {
      if (typeof details[k] === 'string') safe[`${k}Normalized`] = normalizeText(details[k], RUN, ART).slice(0, 300);
    }
  }
  if (details.artifacts && typeof details.artifacts === 'object') {
    safe.artifacts = { dirNormalized: typeof details.artifacts.dir === 'string' ? normalizeText(details.artifacts.dir, RUN, ART).slice(0, 300) : null, fileCount: Array.isArray(details.artifacts.files) ? details.artifacts.files.length : null, files: Array.isArray(details.artifacts.files) ? details.artifacts.files.slice(0, 10).map((f) => ({ keys: f && typeof f === 'object' ? Object.keys(f).sort() : null, kind: f?.type ?? f?.kind ?? null, pathNormalized: typeof (f?.path ?? f?.file) === 'string' ? normalizeText(f.path ?? f.file, RUN, ART).slice(0, 200) : undefined })) : null };
  }
  if (details.mission && typeof details.mission === 'object') {
    safe.mission = { keys: Object.keys(details.mission).sort(), status: details.mission.status ?? null, idPresent: Boolean(details.mission.id), titleLength: typeof details.mission.title === 'string' ? details.mission.title.length : null, runCount: Array.isArray(details.mission.runs) ? details.mission.runs.length : null };
  }
  const runs = details.runs ?? details.results;
  if (Array.isArray(runs)) {
    safe.items = runs.map((r) => {
      const item = { keys: Object.keys(r || {}).sort() };
      for (const k of ['index', 'agent', 'status', 'state', 'success', 'exitCode', 'runId', 'id', 'model', 'requestedModel', 'resolvedModel', 'thinking', 'context', 'mode', 'outputMode', 'outputState', 'durationMs', 'totalTokens', 'totalCost', 'turnCount', 'toolCount', 'error', 'errorCategory', 'stopped', 'interrupted', 'detached', 'timedOut', 'acceptanceLevel']) {
        if (r?.[k] !== undefined) {
          const v = r[k];
          if (typeof v === 'string' && /path|file|dir/i.test(k)) item[k] = normalizeText(v, RUN, ART).slice(0, 300);
          else if (typeof v === 'object' && v !== null) item[k] = shapeOf(v);
          else if (typeof v === 'string' && v.length > 200) item[k] = `<string:${v.length}>`;
          else item[k] = v;
        }
      }
      for (const k of ['artifactPaths', 'usage', 'acceptance', 'launchResolvedExtensions', 'runtimeAcknowledgedExtensions', 'progressSummary', 'progress']) {
        if (r?.[k] !== undefined) item[`${k}Shape`] = shapeOf(r[k]);
      }
      for (const k of ['task', 'output', 'finalOutput', 'outputReference', 'savedOutputPath', 'transcriptPath', 'sessionFile', 'sessionName']) {
        if (r?.[k] !== undefined) {
          if (typeof r[k] === 'string') item[`${k}Length`] = r[k].length;
          if (/path|file/i.test(k)) item[`${k}Normalized`] = normalizeText(String(r[k]), RUN, ART).slice(0, 300);
        }
      }
      if (Array.isArray(r?.messages)) item.messageCount = r.messages.length;
      if (Array.isArray(r?.steps)) item.stepCount = r.steps.length;
      if (r?.artifactPaths && typeof r.artifactPaths === 'object') item.artifactPathKeys = Object.keys(r.artifactPaths).sort();
      return item;
    });
  }
  return safe;
}
