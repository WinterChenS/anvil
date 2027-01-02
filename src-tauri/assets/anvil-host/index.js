/**
 * Anvil host capability extension for Pi.
 *
 * Registers the anvil_* tools that expose Anvil's application, browser, plan,
 * task, user, goal and pending capabilities to the model. Every tool forwards
 * one validated call to the Rust host loopback bridge, which owns policy,
 * approvals and the actual handlers; this extension never approves anything.
 *
 * The bridge endpoint and bearer token arrive through the process environment
 * set by the host when it launches Pi. Missing configuration fails closed.
 */

import http from "node:http";

const BRIDGE_NOT_CONFIGURED = "Anvil host bridge is not configured";
const MAX_ERROR_CHARS = 400;
// The host bounds its own results; this only stops a broken bridge from
// buffering an unbounded response inside the Pi process. The byte cap is
// enforced while reading the response body, not after buffering it.
const MAX_RESPONSE_BYTES = 4 * 1024 * 1024;

function readBridgeConfig() {
  const rawUrl = process.env.ANVIL_HOST_BRIDGE_URL;
  const rawToken = process.env.ANVIL_HOST_BRIDGE_TOKEN;
  const url = typeof rawUrl === "string" ? rawUrl.trim() : "";
  const token = typeof rawToken === "string" ? rawToken.trim() : "";
  if (url.length === 0 || token.length === 0) {
    throw new Error(BRIDGE_NOT_CONFIGURED);
  }
  let parsed;
  try {
    parsed = new URL(url);
  } catch {
    throw new Error("Anvil host bridge URL is invalid");
  }
  // The bridge is a loopback-only host service; refuse other endpoints so a
  // misconfigured environment cannot leak the bearer token off the machine.
  if (parsed.protocol !== "http:" || parsed.hostname !== "127.0.0.1") {
    throw new Error("Anvil host bridge URL must be loopback http");
  }
  return { url: parsed.toString(), token };
}

function boundedErrorText(value, token) {
  let text = typeof value === "string" ? value : "";
  if (token.length > 0) {
    text = text.split(token).join("[redacted]");
  }
  text = text.replace(/\s+/g, " ").trim();
  if (text.length === 0) {
    return "host rejected the request";
  }
  return text.length > MAX_ERROR_CHARS ? `${text.slice(0, MAX_ERROR_CHARS)}...` : text;
}

function abortError() {
  const aborted = new Error("Anvil host bridge request was aborted");
  aborted.name = "AbortError";
  return aborted;
}

// Pi may wait indefinitely for a trusted approval card, so bridge calls must
// not inherit Node fetch/undici's default ~5-minute headers/body timeout.
// node:http also lets us stop reading as soon as the 4 MiB cap is exceeded.
function postToHost(endpoint, token, body, signal) {
  return new Promise((resolve, reject) => {
    if (signal && signal.aborted) {
      reject(abortError());
      return;
    }
    let settled = false;
    let response = null;
    let request = null;
    let onAbort = null;
    const cleanup = () => {
      if (signal && onAbort) {
        signal.removeEventListener("abort", onAbort);
      }
    };
    const finish = (error, value) => {
      if (settled) return;
      settled = true;
      cleanup();
      if (error) reject(error);
      else resolve(value);
    };
    onAbort = () => {
      const error = abortError();
      finish(error);
      if (response) response.destroy();
      if (request) request.destroy();
    };
    try {
      request = http.request(endpoint, {
        method: "POST",
        // A fresh connection avoids any pooled keep-alive timing surprises;
        // the bridge itself answers with Connection: close.
        agent: false,
        headers: {
          Authorization: `Bearer ${token}`,
          "Content-Type": "application/json",
          "Content-Length": Buffer.byteLength(body),
        },
      });
    } catch {
      finish(new Error("Anvil host bridge request failed"));
      return;
    }
    if (signal) {
      if (signal.aborted) {
        onAbort();
        return;
      }
      signal.addEventListener("abort", onAbort, { once: true });
    }
    request.on("response", (res) => {
      response = res;
      const chunks = [];
      let total = 0;
      res.on("data", (chunk) => {
        if (settled) return;
        total += chunk.length;
        if (total > MAX_RESPONSE_BYTES) {
          finish(new Error("Anvil host bridge response is too large"));
          res.destroy();
          request.destroy();
          return;
        }
        chunks.push(chunk);
      });
      res.on("end", () => {
        if (settled) return;
        const status = typeof res.statusCode === "number" ? res.statusCode : 0;
        finish(null, {
          ok: status >= 200 && status < 300,
          status,
          text: Buffer.concat(chunks).toString("utf8"),
        });
      });
      res.on("error", () => {
        finish(new Error("Anvil host bridge response could not be read"));
      });
      res.on("aborted", () => {
        finish(new Error("Anvil host bridge response could not be read"));
      });
    });
    request.on("error", () => {
      finish(new Error("Anvil host bridge request failed"));
    });
    request.end(body);
  });
}

async function callHost(toolCallId, tool, params, signal) {
  const config = readBridgeConfig();
  // The bridge only serves POST /tool; the configured URL is its loopback base.
  const endpoint = `${config.url.replace(/\/+$/, "")}/tool`;
  const body = JSON.stringify({
    requestId: typeof toolCallId === "string" ? toolCallId : "",
    tool,
    arguments: params ?? {},
  });
  let response;
  try {
    response = await postToHost(endpoint, config.token, body, signal);
  } catch (error) {
    if (error && (error.name === "AbortError" || error.name === "TimeoutError")) {
      throw abortError();
    }
    if (
      error instanceof Error &&
      (error.message === "Anvil host bridge request failed" ||
        error.message === "Anvil host bridge response could not be read" ||
        error.message === "Anvil host bridge response is too large")
    ) {
      throw error;
    }
    // Never surface low-level transport errors: they may include request metadata.
    throw new Error("Anvil host bridge request failed");
  }
  const text = response.text;
  let payload = null;
  try {
    payload = JSON.parse(text);
  } catch {
    payload = null;
  }
  const isObject = payload !== null && typeof payload === "object" && !Array.isArray(payload);
  if (!response.ok) {
    const message = isObject ? boundedErrorText(payload.error, config.token) : "request rejected";
    throw new Error(`Anvil host bridge error (${response.status}): ${message}`);
  }
  if (!isObject) {
    throw new Error("Anvil host bridge returned an invalid response");
  }
  if (payload.ok !== true) {
    throw new Error(`Anvil host tool error: ${boundedErrorText(payload.error, config.token)}`);
  }
  const result = payload.result ?? null;
  return {
    content: [{ type: "text", text: JSON.stringify(result) }],
    details: result,
  };
}

const stringProp = (description) => ({ type: "string", description });
const booleanProp = (description) => ({ type: "boolean", description });
const numberProp = (description) => ({ type: "number", description });
const objectProp = (description) => ({ type: "object", description });

// Mirrors the host's validated plan step shape so bad shapes fail before the
// bridge round-trip.
const stepSchema = {
  type: "object",
  properties: {
    id: stringProp("Existing step id to update; omit to create a new step."),
    title: stringProp("Short step title."),
    text: stringProp("Step text alias for title."),
    status: stringProp("Step status: todo, doing, done, blocked or skipped."),
    note: stringProp("Optional short note."),
  },
  additionalProperties: false,
};

const stepsProp = (description) => ({
  type: "array",
  description,
  items: stepSchema,
});

function validateSchema(toolName, path, schema, value) {
  if (schema.type === "object") {
    if (value === null || typeof value !== "object" || Array.isArray(value)) {
      throw new Error(`${path} must be an object`);
    }
    const properties = schema.properties ?? {};
    for (const required of schema.required ?? []) {
      if (!Object.prototype.hasOwnProperty.call(value, required) || value[required] === undefined) {
        throw new Error(`${path}: missing required argument ${required}`);
      }
    }
    for (const key of Object.keys(value)) {
      if (!Object.prototype.hasOwnProperty.call(properties, key)) {
        if (schema.additionalProperties === false) {
          throw new Error(`${path}: unexpected argument ${key}`);
        }
        continue;
      }
      if (value[key] === undefined) {
        continue;
      }
      validateSchema(toolName, `${path}.${key}`, properties[key], value[key]);
    }
    return value;
  }
  if (schema.type === "array") {
    if (!Array.isArray(value)) {
      throw new Error(`${path} must be an array`);
    }
    if (schema.items) {
      value.forEach((item, index) => validateSchema(toolName, `${path}[${index}]`, schema.items, item));
    }
    return value;
  }
  if (schema.type === "string") {
    if (typeof value !== "string") {
      throw new Error(`${path} must be a string`);
    }
    return value;
  }
  if (schema.type === "number") {
    if (typeof value !== "number" || !Number.isFinite(value)) {
      throw new Error(`${path} must be a finite number`);
    }
    return value;
  }
  if (schema.type === "boolean") {
    if (typeof value !== "boolean") {
      throw new Error(`${path} must be a boolean`);
    }
    return value;
  }
  return value;
}

// Shared registration wrapper: every tool validates its arguments against its
// own schema, then passes its call id, signal and exact name to callHost.
function bridgeTool(spec) {
  return {
    name: spec.name,
    label: spec.label,
    description: spec.description,
    promptSnippet: spec.promptSnippet,
    parameters: spec.parameters,
    async execute(toolCallId, params, signal) {
      const raw = params === undefined ? {} : params;
      const args = validateSchema(spec.name, spec.name, spec.parameters, raw);
      return callHost(toolCallId, spec.name, args, signal);
    },
  };
}

export default function anvilHostExtension(pi) {
  pi.registerTool(bridgeTool({
    name: "anvil_app_capabilities",
    label: "Anvil App Capabilities",
    description: "Discover Anvil application capabilities. Call app.capabilities to discover all application actions before using anvil_app_read or anvil_app_write.",
    promptSnippet: "anvil_app_capabilities(): call app.capabilities to discover all application actions first.",
    parameters: {
      type: "object",
      properties: {},
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_app_read",
    label: "Anvil App Read",
    description: "Read Anvil application data through one validated app action. Call app.capabilities to discover all application actions first; read actions run automatically.",
    promptSnippet: "anvil_app_read({action, params?}): read app data; call app.capabilities to discover all application actions first.",
    parameters: {
      type: "object",
      properties: {
        action: stringProp("Application action name from app.capabilities."),
        params: objectProp("Action-specific parameters object."),
      },
      required: ["action"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_app_write",
    label: "Anvil App Write",
    description: "Write Anvil application data through one validated app action. Call app.capabilities to discover all application actions; writes create a trusted host approval card and never self-approve.",
    promptSnippet: "anvil_app_write({action, params?}): request an app write; call app.capabilities to discover all application actions first.",
    parameters: {
      type: "object",
      properties: {
        action: stringProp("Application action name from app.capabilities."),
        params: objectProp("Action-specific parameters object."),
      },
      required: ["action"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_browser_open",
    label: "Anvil Browser Open",
    description: "Open a URL in the host-owned isolated browser page. Browser tools run only on this owned isolated page, never shared tabs; observe before act.",
    promptSnippet: "anvil_browser_open({url, sessionId?}): open the owned isolated page; observe before act and never use shared tabs.",
    parameters: {
      type: "object",
      properties: {
        url: stringProp("http/https URL to open in the owned isolated page."),
        sessionId: stringProp("Session binding id; omit for the default session."),
      },
      required: ["url"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_browser_observe",
    label: "Anvil Browser Observe",
    description: "Observe the host-owned isolated page and return bounded refs and a summary. Always observe before act; browser tools never touch shared tabs.",
    promptSnippet: "anvil_browser_observe({sessionId?, includeRefs?, maxElements?}): observe the owned isolated page before act; never shared tabs.",
    parameters: {
      type: "object",
      properties: {
        sessionId: stringProp("Session binding id; omit for the default session."),
        includeRefs: booleanProp("Include interactive element refs for later actions."),
        maxElements: numberProp("Maximum number of elements to include."),
      },
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_browser_text",
    label: "Anvil Browser Text",
    description: "Read bounded visible text from the host-owned isolated page (untrusted content). Observe before act; browser tools never touch shared tabs.",
    promptSnippet: "anvil_browser_text({sessionId?, selector?, maxChars?}): read bounded text from the owned isolated page; never shared tabs.",
    parameters: {
      type: "object",
      properties: {
        sessionId: stringProp("Session binding id; omit for the default session."),
        selector: stringProp("Optional CSS selector to scope the read."),
        maxChars: numberProp("Maximum characters to return."),
      },
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_browser_html",
    label: "Anvil Browser HTML",
    description: "Read bounded redacted HTML from the host-owned isolated page or selector (untrusted content). Observe before act; browser tools never touch shared tabs.",
    promptSnippet: "anvil_browser_html({sessionId?, selector?, maxChars?}): read bounded HTML from the owned isolated page; never shared tabs.",
    parameters: {
      type: "object",
      properties: {
        sessionId: stringProp("Session binding id; omit for the default session."),
        selector: stringProp("Optional CSS selector to scope the read."),
        maxChars: numberProp("Maximum characters to return."),
      },
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_browser_act",
    label: "Anvil Browser Act",
    description: "Act on the host-owned isolated page (click, fill, press, navigate and similar). Always observe before act; browser tools never touch shared tabs.",
    promptSnippet: "anvil_browser_act({action, ...}): act on the owned isolated page after observing; never shared tabs.",
    parameters: {
      type: "object",
      properties: {
        action: stringProp("Action name validated by the host (for example click, fill, press, navigate or close)."),
        sessionId: stringProp("Session binding id; omit for the default session."),
        ref: stringProp("Element ref returned by anvil_browser_observe."),
        selector: stringProp("CSS selector for the target element."),
        text: stringProp("Text to type or fill."),
        url: stringProp("URL for navigate actions."),
        key: stringProp("Key name for press actions."),
        option: stringProp("Option value for select actions."),
        checked: booleanProp("Target checked state for checkbox-like actions."),
        condition: stringProp("Condition for waitFor actions."),
        direction: stringProp("Scroll direction: up, down, left or right."),
        amount: numberProp("Scroll amount in pixels."),
        x: numberProp("Viewport x coordinate."),
        y: numberProp("Viewport y coordinate."),
        timeoutMs: numberProp("Timeout in milliseconds."),
      },
      required: ["action"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_browser_close",
    label: "Anvil Browser Close",
    description: "Close the host-owned isolated page binding; the next open creates a fresh isolated page. Browser tools never touch shared tabs.",
    promptSnippet: "anvil_browser_close({sessionId?}): close the owned isolated page binding; never shared tabs.",
    parameters: {
      type: "object",
      properties: {
        sessionId: stringProp("Session binding id; omit for the default session."),
      },
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_plan_get",
    label: "Anvil Plan (read)",
    description: "Read the persistent Anvil plan and progress summary.",
    promptSnippet: "anvil_plan_get(): read the persistent plan before changing it.",
    parameters: {
      type: "object",
      properties: {},
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_plan_update",
    label: "Anvil Plan (update)",
    description: "Update the persistent Anvil plan goal, status or steps; omitted fields keep their current values.",
    promptSnippet: "anvil_plan_update({goal?, status?, steps?}): update the persistent plan; read anvil_plan_get first.",
    parameters: {
      type: "object",
      properties: {
        goal: stringProp("Plan goal text."),
        status: stringProp("Plan status, for example active, done, blocked or paused."),
        steps: stepsProp("Replacement plan steps."),
      },
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_task_list",
    label: "Anvil Tasks",
    description: "List Anvil task records, optionally filtered by status.",
    promptSnippet: "anvil_task_list({status?}): list Anvil tasks and their states.",
    parameters: {
      type: "object",
      properties: {
        status: stringProp("Optional task status filter."),
      },
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_ask_user",
    label: "Anvil Ask User",
    description: "Ask the user a question through the trusted Anvil UI; optional choices are shown as selectable options.",
    promptSnippet: "anvil_ask_user({question, choices?}): ask the user when a decision needs human input.",
    parameters: {
      type: "object",
      properties: {
        question: stringProp("Question text shown to the user."),
        choices: {
          type: "array",
          description: "Optional selectable answers.",
          items: { type: "string" },
        },
      },
      required: ["question"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_goal_create",
    label: "Anvil Goal (create)",
    description: "Create a persisted Anvil goal with an optional description and steps.",
    promptSnippet: "anvil_goal_create({title, description?, steps?}): create a persisted goal for long-running work.",
    parameters: {
      type: "object",
      properties: {
        title: stringProp("Short goal title."),
        description: stringProp("Optional goal description."),
        steps: stepsProp("Initial goal steps."),
      },
      required: ["title"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_goal_update",
    label: "Anvil Goal (update)",
    description: "Update a persisted Anvil goal by id; omitted fields keep their current values.",
    promptSnippet: "anvil_goal_update({id, title?, description?, status?, steps?}): update a persisted goal.",
    parameters: {
      type: "object",
      properties: {
        id: stringProp("Goal id to update."),
        title: stringProp("New goal title."),
        description: stringProp("New goal description."),
        status: stringProp("New goal status."),
        steps: stepsProp("Replacement goal steps."),
      },
      required: ["id"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_pending_create",
    label: "Anvil Pending (create)",
    description: "Create a pending decision for the user with background, options and a recommended next step.",
    promptSnippet: "anvil_pending_create({title, background, options, next}): register a pending decision for the user.",
    parameters: {
      type: "object",
      properties: {
        title: stringProp("Short pending decision title."),
        background: stringProp("Why the decision is needed."),
        options: {
          type: "array",
          description: "Available decision options.",
          items: { type: "string" },
        },
        next: stringProp("Recommended next step."),
      },
      required: ["title", "background", "options", "next"],
      additionalProperties: false,
    },
  }));

  pi.registerTool(bridgeTool({
    name: "anvil_pending_clear",
    label: "Anvil Pending (clear)",
    description: "Clear a persisted pending decision by id once it is resolved.",
    promptSnippet: "anvil_pending_clear({id}): clear a pending decision once it is resolved.",
    parameters: {
      type: "object",
      properties: {
        id: stringProp("Pending decision id to clear."),
      },
      required: ["id"],
      additionalProperties: false,
    },
  }));
}
