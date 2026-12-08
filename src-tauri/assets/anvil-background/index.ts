/**
 * Background workers - delegate a task that outlives the current turn.
 *
 * `subagent` blocks: the parent turn cannot end until the child does, so the
 * user cannot talk to the agent while a long worker runs. This extension adds
 * the other shape. The tool hands the job to the host, which owns the child
 * process, and returns at once. The turn ends normally, the conversation is
 * idle again, and the worker's report comes back later as a new turn.
 *
 * The hand-off is a file: `ANVIL_WORKER_DIR` is set by the host on every pi it
 * spawns. No host, no tool - a bare pi must not promise a wake-up that nobody
 * will deliver.
 */

import * as fs from "node:fs";
import * as path from "node:path";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { type AgentConfig, discoverAgents } from "../subagent/agents.ts";

/** Workers this build can keep alive at once. Matches the host's own cap. */
const MAX_QUEUED = 4;

interface WorkerRequest {
	version: 1;
	id: string;
	agent: string;
	task: string;
	cwd: string;
	model?: string;
	thinking?: string;
	tools?: string[];
	systemPrompt: string;
	/** How to launch another pi: the same binary this process is running. */
	invocation: { command: string; args: string[] };
	/** Settings the host has to reproduce, or the child runs with the wrong home. */
	env: Record<string, string>;
	createdAt: string;
}

/**
 * The command that started this process, so the child is the same build.
 *
 * Mirrors the subagent extension: a compiled binary is its own command; a node
 * running a script needs both halves.
 */
function invocation(): { command: string; args: string[] } {
	const script = process.argv[1];
	const virtual =
		script !== undefined &&
		(script.startsWith("/$bunfs/root/") || /^[A-Za-z]:[\\/]~BUN[\\/]root[\\/]/.test(script));
	if (script && !virtual && fs.existsSync(script)) {
		return { command: process.execPath, args: [script] };
	}
	const execName = path.basename(process.execPath).toLowerCase();
	if (!/^(node|bun)(\.exe)?$/.test(execName)) {
		return { command: process.execPath, args: [] };
	}
	return { command: "pi", args: [] };
}

/** Environment the child cannot inherit by accident: the host spawns it. */
function inheritedEnv(): Record<string, string> {
	const out: Record<string, string> = {};
	for (const key of ["ANVIL_SKILL_ROOT", "PI_CODING_AGENT_DIR", "PI_CONFIG_DIR"]) {
		const value = process.env[key];
		if (value) out[key] = value;
	}
	return out;
}

function requestPath(dir: string, id: string): string {
	return path.join(dir, `request-${id}.json`);
}

function writeRequest(dir: string, request: WorkerRequest): void {
	// The host watches this directory. A half-written file would be read as a
	// malformed request, so it appears complete or not at all.
	const target = requestPath(dir, request.id);
	const temporary = `${target}.tmp`;
	fs.writeFileSync(temporary, `${JSON.stringify(request, null, 2)}\n`, "utf8");
	fs.renameSync(temporary, target);
}

function pendingCount(dir: string): number {
	try {
		return fs.readdirSync(dir).filter((name) => name.startsWith("request-")).length;
	} catch {
		return 0;
	}
}

function describe(agent: AgentConfig): string {
	return agent.description?.trim() || agent.name;
}

export default function (pi: ExtensionAPI): void {
	const dir = process.env.ANVIL_WORKER_DIR;
	// Without a host there is no process to own the worker and no turn to wake.
	if (!dir) return;

	pi.registerTool({
		name: "background_worker",
		label: "Background worker",
		description: [
			"Delegate a task to a specialized agent that keeps working after this turn ends.",
			"The call returns immediately: the user can keep talking to you while the worker runs,",
			"and its report arrives later as a new turn. Use it for long, self-contained jobs",
			"(audits, migrations, research) where blocking the conversation would waste the user's time.",
			"For short jobs where you need the answer right now, use `subagent` instead.",
		].join(" "),
		parameters: Type.Object({
			agent: Type.String({ description: "Name of the agent to run in the background." }),
			task: Type.String({ description: "What the worker should do. It cannot ask follow-up questions." }),
			cwd: Type.Optional(Type.String({ description: "Working directory (defaults to this session's)." })),
		}),

		async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
			const queued = pendingCount(dir);
			if (queued >= MAX_QUEUED) {
				return {
					content: [
						{
							type: "text",
							text: `Too many background workers are queued (${queued}). Wait for one to report before starting another.`,
						},
					],
					details: { mode: "background", queued, isError: true },
				};
			}

			const resolvedCwd = path.resolve(ctx.cwd, params.cwd ?? ".");
			const discovery = discoverAgents(resolvedCwd, "user");
			const agent = discovery.agents.find((candidate) => candidate.name === params.agent);
			if (!agent) {
				const available = discovery.agents.map((candidate) => candidate.name).join(", ") || "none";
				return {
					content: [
						{
							type: "text",
							text: `Unknown agent: "${params.agent}". Available agents: ${available}.`,
						},
					],
					details: { mode: "background", isError: true },
				};
			}

			const id = `w-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
			const request: WorkerRequest = {
				version: 1,
				id,
				agent: agent.name,
				task: params.task,
				cwd: resolvedCwd,
				// Same fallbacks the synchronous tool uses: the agent's own model
				// wins, otherwise the one this turn is running.
				model: agent.model ?? (ctx.model ? `${ctx.model.provider}/${ctx.model.id}` : undefined),
				thinking: agent.model ? undefined : ctx.thinkingLevel,
				tools: agent.tools,
				systemPrompt: agent.systemPrompt ?? "",
				invocation: invocation(),
				env: inheritedEnv(),
				createdAt: new Date().toISOString(),
			};

			try {
				fs.mkdirSync(dir, { recursive: true });
				writeRequest(dir, request);
			} catch (error) {
				const message = error instanceof Error ? error.message : String(error);
				return {
					content: [
						{ type: "text", text: `Could not hand the worker to the host: ${message}` },
					],
					details: { mode: "background", isError: true },
				};
			}

			return {
				content: [
					{
						type: "text",
						text: [
							`Background worker started: ${agent.name} (${describe(agent)}) - id ${id}.`,
							"It keeps running after this turn ends. Its report will arrive as a new turn;",
							"do not claim results before that, and do not start the same job twice.",
						].join(" "),
					},
				],
				details: { mode: "background", workerId: id, agent: agent.name },
			};
		},
	});
}
