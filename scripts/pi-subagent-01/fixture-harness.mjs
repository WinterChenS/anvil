import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { startRpc, safeEnv, shapeOf } from './rpc-client.mjs';

const MARK_PARENT = 'FIXTURE_PARENT_PROMPT';
const MARK_CHILD = 'FIXTURE_CHILD_TASK';

function flattenMessageText(message) {
  const content = message?.content;
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) return content.map((c) => (typeof c?.text === 'string' ? c.text : '')).join('\n');
  return '';
}

function schemaSummary(tool) {
  const fn = tool?.function ?? tool;
  const params = fn?.parameters ?? fn?.inputSchema ?? null;
  const props = params?.properties && typeof params.properties === 'object' ? params.properties : {};
  const propKeys = Object.keys(props).sort();
  const propTypes = {};
  for (const k of propKeys) {
    const p = props[k];
    propTypes[k] = { type: Array.isArray(p?.type) ? p.type.join('|') : (p?.type ?? 'unknown'), enumCount: Array.isArray(p?.enum) ? p.enum.length : undefined, hasProps: Boolean(p?.properties), propKeys: p?.properties ? Object.keys(p.properties).length : undefined };
  }
  return {
    name: fn?.name ?? null,
    descriptionLength: typeof fn?.description === 'string' ? fn.description.length : null,
    requiredCount: Array.isArray(params?.required) ? params.required.length : null,
    topLevelPropertyCount: propKeys.length,
    propertyTypes: propTypes,
  };
}

export async function startFixtureServer(options) {
  const requests = [];
  const server = http.createServer((req, res) => {
    if (req.method !== 'POST') { res.writeHead(404); res.end(); return; }
    let raw = '';
    req.setEncoding('utf8');
    req.on('data', (c) => { raw += c; });
    req.on('end', async () => {
      let body = {};
      try { body = JSON.parse(raw); } catch {}
      const seq = requests.length + 1;
      const messages = Array.isArray(body.messages) ? body.messages : [];
      const tools = Array.isArray(body.tools) ? body.tools : [];
      const firstUser = messages.find((m) => m.role === 'user');
      const firstUserText = flattenMessageText(firstUser);
      const isChild = firstUserText.includes(MARK_CHILD);
      const isParent = firstUserText.includes(MARK_PARENT);
      const roles = messages.map((m) => m.role);
      const hasToolResult = messages.some((m) => m.role === 'tool' || (m.role === 'user' && Array.isArray(m.content) && m.content.some((c) => c?.type === 'tool_result')));
      const toolNames = tools.map((t) => t?.name ?? t?.function?.name).filter(Boolean);
      const subagentTool = tools.find((t) => (t?.name ?? t?.function?.name) === 'subagent');
      const meta = {
        seq,
        kind: isChild ? 'child' : (isParent ? 'parent' : 'unknown'),
        hasToolResult,
        messageRoleCounts: roles.reduce((a, r) => { a[r] = (a[r] || 0) + 1; return a; }, {}),
        model: typeof body.model === 'string' ? body.model : null,
        stream: body.stream === true,
        toolNames,
        hasSubagentTool: Boolean(subagentTool),
        subagentSchema: subagentTool ? schemaSummary(subagentTool) : null,
        requestKeys: Object.keys(body).sort(),
        hasAuthHeader: Boolean(req.headers.authorization),
        maxTokens: typeof body.max_tokens === 'number' ? body.max_tokens : null,
        reasoningEffort: typeof body.reasoning_effort === 'string' ? body.reasoning_effort : null,
      };
      const startedAt = Date.now();
      meta.timer = startedAt;
      requests.push(meta);

      const modelEcho = typeof body.model === 'string' && body.model ? body.model : 'deterministic-1';
      const send = (payload) => {
        if (res.writableEnded || res.destroyed) return;
        res.write(`data: ${JSON.stringify(payload)}\n\n`);
      };
      const baseChunk = (delta, finishReason = null) => ({
        id: `chatcmpl-fixture-${seq}`,
        object: 'chat.completion.chunk',
        created: Math.floor(Date.now() / 1000),
        model: modelEcho,
        choices: [{ index: 0, delta, finish_reason: finishReason }],
      });
      const finish = (finishReason, usage) => {
        send(baseChunk({}, finishReason));
        if (body.stream !== false) {
          send({ id: `chatcmpl-fixture-${seq}`, object: 'chat.completion.chunk', created: Math.floor(Date.now() / 1000), model: modelEcho, choices: [], usage });
          res.write('data: [DONE]\n\n');
          res.end();
        }
      };

      if (isChild) {
        const delay = Number(options.childDelayMs || 0);
        if (delay > 0) await new Promise((r) => setTimeout(r, delay));
        if (res.destroyed || req.aborted) return;
        if (body.stream === false) {
          res.writeHead(200, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ id: `chatcmpl-fixture-${seq}`, object: 'chat.completion', created: Math.floor(Date.now() / 1000), model: modelEcho, choices: [{ index: 0, message: { role: 'assistant', content: 'FIXTURE_CHILD_OK' }, finish_reason: 'stop' }], usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 } }));
          meta.finishedAt = Date.now(); meta.outcome = 'text';
          return;
        }
        res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache', connection: 'keep-alive' });
        send(baseChunk({ role: 'assistant', content: 'FIXTURE_CHILD_OK' }));
        finish('stop', { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 });
        meta.finishedAt = Date.now(); meta.outcome = 'text';
        return;
      }

      if (isParent && !hasToolResult && !(options.activationFirst && seq > 1)) {
        res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache', connection: 'keep-alive' });
        const useEnable = !subagentTool && toolNames.includes('subagents_enable');
        const toolCall = useEnable
          ? { name: 'subagents_enable', arguments: '{}' }
          : { name: 'subagent', arguments: JSON.stringify(options.toolArgs) };
        if (!subagentTool && !useEnable) {
          send(baseChunk({ role: 'assistant', content: 'FIXTURE_NO_SUBAGENT_TOOL' }));
          finish('stop', { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 });
          meta.outcome = 'missing_tool';
          meta.finishedAt = Date.now();
          return;
        }
        const callId = useEnable ? `call_fixture_enable_${seq}` : `call_fixture_subagent_${seq}`;
        send(baseChunk({ role: 'assistant', tool_calls: [{ index: 0, id: callId, type: 'function', function: { name: toolCall.name, arguments: toolCall.arguments } }] }));
        finish('tool_calls', { prompt_tokens: 20, completion_tokens: 10, total_tokens: 30 });
        meta.outcome = `tool_call:${toolCall.name}`;
        meta.finishedAt = Date.now();
        return;
      }

      res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache', connection: 'keep-alive' });
      send(baseChunk({ role: 'assistant', content: 'FIXTURE_PARENT_DONE' }));
      finish('stop', { prompt_tokens: 30, completion_tokens: 8, total_tokens: 38 });
      meta.outcome = 'text';
      meta.finishedAt = Date.now();
    });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  return {
    port: address.port,
    baseUrl: `http://127.0.0.1:${address.port}/v1`,
    requests,
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

export function writeAgentConfig(agentDir, { fixturePort, magpieUrl, extConfig, defaultProvider, defaultModel }) {
  const providers = {};
  if (fixturePort) {
    providers.fixture = {
      baseUrl: `http://127.0.0.1:${fixturePort}/v1`,
      api: 'openai-completions',
      apiKey: 'fixture-dummy-key',
      models: [{ id: 'deterministic-1', name: 'Deterministic Fixture', reasoning: false, input: ['text'], contextWindow: 128000, maxTokens: 8192, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }],
    };
  }
  if (magpieUrl) {
    providers.magpie = {
      baseUrl: magpieUrl,
      api: 'openai-completions',
      apiKey: 'local-dummy-key',
      models: [{ id: 'auto/deepseek-v4.1-flash', name: 'DeepSeek V4.1 Flash', reasoning: true, input: ['text'], contextWindow: 1048576, maxTokens: 384000, cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 } }],
    };
  }
  fs.writeFileSync(path.join(agentDir, 'models.json'), JSON.stringify({ providers }, null, 2) + '\n');
  const settings = {};
  if (defaultProvider) settings.defaultProvider = defaultProvider;
  if (defaultModel) settings.defaultModel = defaultModel;
  fs.writeFileSync(path.join(agentDir, 'settings.json'), JSON.stringify(settings, null, 2) + '\n');
  fs.mkdirSync(path.join(agentDir, 'extensions', 'subagent'), { recursive: true });
  fs.writeFileSync(path.join(agentDir, 'extensions', 'subagent', 'config.json'), JSON.stringify(extConfig ?? {}, null, 2) + '\n');
}

export function sanitizeEventSummary(rec) {
  const out = { type: rec.type };
  if (rec.type === 'response') {
    out.command = rec.command; out.success = rec.success;
    if (rec.error) out.errorPresent = true;
    if (rec.data && rec.command === 'prompt') out.disposition = rec.data.disposition ?? null;
    if (rec.data && rec.command === 'get_state') out.stateShape = shapeOf(rec.data);
  } else if (rec.type === 'message_start' || rec.type === 'message_end' || rec.type === 'message_update') {
    const m = rec.message ?? {};
    out.role = m.role ?? null;
    out.contentTypes = Array.isArray(m.content) ? m.content.map((c) => c?.type).filter(Boolean) : [];
    out.customType = typeof m.customType === 'string' ? m.customType : null;
    out.stopReason = typeof m.stopReason === 'string' ? m.stopReason : null;
    if (m.model && typeof m.model === 'object') out.model = { provider: m.model.provider ?? null, id: m.model.id ?? null };
    if (m.details && typeof m.details === 'object') out.detailsShape = shapeOf(m.details);
  } else if (rec.type === 'tool_execution_start') {
    out.toolName = rec.toolName ?? null;
    out.toolCallIdPresent = Boolean(rec.toolCallId);
    out.argKeys = rec.args && typeof rec.args === 'object' ? Object.keys(rec.args).sort() : null;
  } else if (rec.type === 'tool_execution_update' || rec.type === 'tool_execution_end') {
    out.toolName = rec.toolName ?? null;
    out.toolCallIdPresent = Boolean(rec.toolCallId);
    out.isError = typeof rec.isError === 'boolean' ? rec.isError : null;
    out.recordKeys = Object.keys(rec).sort();
    const payload = rec.type === 'tool_execution_update' ? rec.partialResult : rec.result;
    if (payload && typeof payload === 'object') {
      out.payloadKeys = Object.keys(payload).sort();
      if (payload.details && typeof payload.details === 'object') out.detailsShape = shapeOf(payload.details);
    }
    if (rec.details && typeof rec.details === 'object') out.detailsShape = shapeOf(rec.details);
  } else if (rec.type === 'extension_ui_request') {
    out.method = rec.method ?? null;
    if (typeof rec.widgetKey === 'string') out.widgetKey = rec.widgetKey === 'subagent-async' ? 'subagent-async' : 'other';
    if (typeof rec.title === 'string') out.titleLength = rec.title.length;
    if (typeof rec.text === 'string') out.textLength = rec.text.length;
  } else if (rec.type === 'agent_end' || rec.type === 'agent_start' || rec.type === 'agent_settled' || rec.type === 'turn_start' || rec.type === 'turn_end' || rec.type === 'session_start') {
    out.keys = Object.keys(rec).sort();
  } else {
    out.keys = Object.keys(rec).sort();
  }
  return out;
}

export function listProcesses() {
  const ps = spawnSync('ps', ['-axo', 'pid=,ppid=,pgid=,lstart=,command='], { encoding: 'utf8' });
  if (ps.status !== 0) return [];
  return ps.stdout.split('\n').filter(Boolean).map((line) => {
    const m = line.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+(.{24})\s+(.*)$/);
    if (!m) return null;
    return { pid: Number(m[1]), ppid: Number(m[2]), pgid: Number(m[3]), lstart: m[4].trim(), command: m[5] };
  }).filter(Boolean);
}

export function parsePsLine(line) {
  const m = line.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+(.{24})\s+(.*)$/);
  if (!m) return null;
  return { pid: Number(m[1]), ppid: Number(m[2]), pgid: Number(m[3]), lstart: m[4].trim(), command: m[5] };
}
