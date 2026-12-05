/**
 * Anvil's shell tools for Pi.
 *
 * This extension replaces the built-in `bash` (and, on Windows, `powershell`)
 * tool with the same names and parameters, but resolves the interpreter at
 * runtime instead of reading `shellPath` from settings. The resolver probes a
 * fixed, platform-specific candidate list, caches the answer for the process,
 * and re-resolves after a shell fails to start.
 *
 * The tool definitions themselves come from Pi (`createBashToolDefinition`),
 * so schema, output truncation, timeouts and rendering stay identical; only
 * `operations.exec` is replaced.
 *
 * It also appends one line to the system prompt naming the shell that will run
 * the command. Bash and PowerShell syntax are not interchangeable, so an agent
 * that guesses wrong produces a failed command for a working shell.
 */

import { spawn, spawnSync } from 'node:child_process'
import { statSync } from 'node:fs'
import {
  createBashToolDefinition,
  createPowerShellToolDefinition,
  type BashOperations,
  type ExtensionAPI,
} from '@earendil-works/pi-coding-agent'
import {
  SHELL_COMMAND_ENV_VAR,
  createShellResolver,
  describeShell,
  isShellLaunchFailure,
  probeShell,
  withShellRetry,
  type ShellCandidate,
  type ShellKind,
  type ShellResolution,
} from './resolver.ts'

/** A shell answered the probe but could not start the real command. */
class ShellLaunchError extends Error {
  code = 'ESHELLSTART'
  constructor(message: string) {
    super(message)
    this.name = 'ShellLaunchError'
  }
}

const resolver = createShellResolver({
  platform: process.platform,
  env: process.env,
  exists(path) {
    try {
      statSync(path)
      return true
    } catch {
      return false
    }
  },
  probe(candidate) {
    return probeShell(candidate)
  },
})

interface ExecOptions {
  onData(chunk: Buffer): void
  signal?: AbortSignal
  timeout?: number
  env?: NodeJS.ProcessEnv
}

function killTree(pid: number | undefined) {
  if (!pid) return
  if (process.platform === 'win32') {
    // `taskkill /T` is what Windows offers for a process tree; the shell may
    // have started child processes before it was killed.
    spawnSync('taskkill', ['/pid', String(pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' })
    return
  }
  try {
    process.kill(-pid, 'SIGKILL')
  } catch {
    try {
      process.kill(pid, 'SIGKILL')
    } catch {
      // Already gone.
    }
  }
}

/**
 * Buffers the first bytes of an attempt so a failed shell start does not reach
 * the model as output.
 *
 * A WSL launcher prints its error on the first line and exits non-zero. Holding
 * the first line lets the retry discard it instead of showing the reader an
 * error from a shell that was replaced a moment later.
 */
function startupGate(onData: (chunk: Buffer) => void) {
  let buffered: Buffer[] = []
  let size = 0
  let open = false
  let failed = false
  const flush = () => {
    if (open) return
    open = true
    for (const chunk of buffered) onData(chunk)
    buffered = []
  }
  return {
    push(chunk: Buffer) {
      if (open) {
        onData(chunk)
        return
      }
      buffered.push(chunk)
      size += chunk.length
      const text = Buffer.concat(buffered).toString('utf8')
      if (/WSL_E_[A-Z_]+|E_DEFAULT_DISTRO/i.test(text)) {
        failed = true
        return
      }
      if (size >= 1024 || text.includes('\n')) flush()
    },
    detected: () => failed,
    text: () => Buffer.concat(buffered).toString('utf8'),
    size: () => size,
    flush,
  }
}

function spawnShell(
  candidate: ShellCandidate,
  command: string,
  cwd: string,
  options: ExecOptions,
  gateStart: boolean,
): Promise<{ exitCode: number }> {
  return new Promise((resolve, reject) => {
    const env = { ...(options.env ?? process.env) }
    let args: string[]
    if (candidate.commandTransport === 'env') {
      env[SHELL_COMMAND_ENV_VAR] = command
      args = [...candidate.args]
    } else {
      args = [...candidate.args, command]
    }

    const child = spawn(candidate.shell, args, {
      cwd,
      env,
      windowsHide: true,
      detached: process.platform !== 'win32',
      stdio: ['ignore', 'pipe', 'pipe'],
    })

    const gate = gateStart ? startupGate(options.onData) : null
    const push = (chunk: Buffer) => {
      if (gate) gate.push(chunk)
      else options.onData(chunk)
    }
    child.stdout?.on('data', push)
    child.stderr?.on('data', push)

    let timedOut = false
    let settled = false
    const timeoutMs = options.timeout === undefined ? undefined : options.timeout * 1000
    const timer = timeoutMs === undefined
      ? undefined
      : setTimeout(() => {
          timedOut = true
          killTree(child.pid)
        }, timeoutMs)
    const onAbort = () => killTree(child.pid)
    if (options.signal) {
      if (options.signal.aborted) onAbort()
      else options.signal.addEventListener('abort', onAbort, { once: true })
    }

    const cleanup = () => {
      if (timer) clearTimeout(timer)
      options.signal?.removeEventListener('abort', onAbort)
    }

    const finish = (code: number | null, signal: NodeJS.Signals | null, error?: Error) => {
      if (settled) return
      settled = true
      cleanup()
      if (error) {
        reject(error)
        return
      }
      if (options.signal?.aborted) {
        reject(new Error('aborted'))
        return
      }
      const exitCode = code ?? (signal ? 128 : 1)
      const observed = gate?.text() ?? ''
      if (gate?.detected() || (exitCode !== 0 && isShellLaunchFailure(null, observed))) {
        reject(new ShellLaunchError(`shell ${candidate.shell} failed to start:\n${observed.trim()}`))
        return
      }
      if (timedOut && (gate ? gate.size() === 0 : false)) {
        reject(new ShellLaunchError(`shell ${candidate.shell} timed out before it produced any output`))
        return
      }
      gate?.flush()
      if (timedOut) {
        // Matches pi's own timeout wording, so the tool renders it as a timeout.
        reject(new Error(`timeout:${options.timeout}`))
        return
      }
      resolve({ exitCode })
    }

    child.on('error', (error) => finish(null, null, error))
    child.on('close', (code, signal) => finish(code, signal))
    // A background process can keep inherited pipes open after the shell exits;
    // do not let that hide the exit code forever.
    child.on('exit', (code, signal) => {
      setTimeout(() => {
        if (settled) return
        child.stdout?.destroy()
        child.stderr?.destroy()
        finish(code, signal)
      }, 100)
    })
  })
}

function operations(kind: ShellKind): BashOperations {
  return {
    exec(command, cwd, options) {
      return withShellRetry(
        () => resolver.resolve(kind),
        () => resolver.invalidate(kind),
        (candidate, attempt) => spawnShell(candidate, command, cwd, options as ExecOptions, attempt === 1),
      )
    },
  }
}

function describe(resolution: ShellResolution): string {
  if (resolution.ok) return describeShell(resolution.candidate)
  return resolution.message
}

let lastDescription = ''

export default async function anvilShell(pi: ExtensionAPI) {
  const bash = createBashToolDefinition(process.cwd(), { operations: operations('bash') })
  bash.promptGuidelines = [
    ...(bash.promptGuidelines ?? []),
    'Before writing a command, read the `Shell:` line in the system prompt: bash and PowerShell syntax are not interchangeable.',
  ]
  pi.registerTool(bash)

  if (process.platform === 'win32') {
    const powershell = createPowerShellToolDefinition(process.cwd(), { operations: operations('powershell') })
    pi.registerTool(powershell)
  }

  pi.on('before_agent_start', async (event) => {
    const resolution = await resolver.resolve('bash')
    const description = describe(resolution)
    if (description !== lastDescription) {
      lastDescription = description
      // stderr reaches the host log, which is where a reader looks when a
      // machine falls back to a shell they did not expect.
      console.error(`[anvil-shell] ${description.split('\n')[0]}`)
    }
    return { systemPrompt: `${event.systemPrompt}\n\n${description}` }
  })
}
