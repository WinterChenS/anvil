/**
 * Runtime shell resolution for Pi's shell tools.
 *
 * Pi can be told a `shellPath`, but a path in a settings file is a promise the
 * machine does not have to keep: an interpreter moves, a Git install is
 * removed, or — on Windows — the path is the Microsoft Store `bash.exe` alias,
 * which starts WSL and fails before the command runs when no distribution is
 * installed. This resolver instead asks the machine, once per process: it
 * walks a fixed candidate list, probes each candidate with a real command, and
 * only returns a shell that answered.
 *
 * Windows candidates are fixed and never include a WSL launcher. A `bash.exe`
 * under WindowsApps or System32 exists on almost every Windows machine and can
 * never execute a command without a distribution, so probing it would be a
 * 3-second pause on the way to the same failure.
 *
 * The module is pure testable logic: file existence and probing are injected,
 * so tests do not need the shells they describe.
 */

import { spawnSync } from 'node:child_process'
import { statSync } from 'node:fs'
import { join, win32 } from 'node:path'

export type ShellSyntax = 'bash' | 'powershell' | 'cmd'
export type ShellKind = 'bash' | 'powershell'

/** One interpreter the resolver may use, with the argv a command needs. */
export interface ShellCandidate {
  id: string
  label: string
  syntax: ShellSyntax
  shell: string
  /** Args placed before the command for a real command. */
  args: string[]
  /** Args placed before the probe command; `args` when omitted. */
  probeArgs?: string[]
  /**
   * `env` carries the command in `PI_BASH_COMMAND` instead of argv. Windows
   * bash builds cut quoted argv after ~8 KB, so long commands need it.
   */
  commandTransport?: 'argv' | 'env'
}

export interface ShellFailure {
  id: string
  label: string
  shell: string
  reason: string
}

export type ShellResolution =
  | { ok: true; candidate: ShellCandidate; rejected: ShellFailure[] }
  | { ok: false; rejected: ShellFailure[]; message: string }

export interface ShellProbe {
  ok: boolean
  reason?: string
}

export interface ResolverEnvironment {
  platform: string
  env: Record<string, string | undefined>
  /** Whether the path exists. Not "is executable": the probe decides that. */
  exists(path: string): boolean
}

export interface ResolverDeps extends ResolverEnvironment {
  probe(candidate: ShellCandidate): ShellProbe
}

/** The command every probe runs. `echo` is an alias in all three shells. */
export const PROBE_COMMAND = 'echo __shell_ok__'
export const PROBE_MARKER = '__shell_ok__'
export const PROBE_TIMEOUT_MS = 3_000
export const SHELL_COMMAND_ENV_VAR = 'PI_BASH_COMMAND'

// Same runner pi uses: the command arrives in the environment variable, is
// unset before the command runs, and `eval --` keeps a leading `-` literal.
const WINDOWS_ENV_COMMAND_RUNNER = `: "\${${SHELL_COMMAND_ENV_VAR}?pi: the command was not passed in ${SHELL_COMMAND_ENV_VAR}}"; eval -- "unset ${SHELL_COMMAND_ENV_VAR}; $${SHELL_COMMAND_ENV_VAR}"`

function envPath(env: Record<string, string | undefined>, ...names: string[]): string | undefined {
  for (const name of names) {
    const value = env[name]
    if (value && value.trim()) return value
  }
  return undefined
}

function systemRoot(env: Record<string, string | undefined>): string {
  return envPath(env, 'SystemRoot', 'windir') ?? 'C:\\Windows'
}

function programFiles(env: Record<string, string | undefined>): string {
  return envPath(env, 'ProgramFiles') ?? 'C:\\Program Files'
}

function programFilesX86(env: Record<string, string | undefined>): string {
  return envPath(env, 'ProgramFiles(x86)') ?? 'C:\\Program Files (x86)'
}

function localAppData(env: Record<string, string | undefined>): string {
  return envPath(env, 'LOCALAPPDATA') ?? ''
}

/**
 * A Windows bash that forwards to WSL. These exist almost everywhere and can
 * never run a command without a distribution, so they are excluded by path,
 * not by probe.
 */
export function isBlockedShell(path: string, platform: string, env: Record<string, string | undefined> = {}): boolean {
  if (platform !== 'win32') return false
  const normalized = win32.normalize(path).toLowerCase()
  const segments = normalized.split('\\')
  if (segments.includes('windowsapps')) return true
  const root = win32.normalize(systemRoot(env)).toLowerCase().replace(/\\+$/, '')
  if (normalized === `${root}\\system32\\bash.exe`) return true
  if (normalized === `${root}\\sysnative\\bash.exe`) return true
  // A SystemRoot that is not a drive path (unlikely) leaves the conventional
  // location to cover.
  return /^[a-z]:\\windows\\(?:system32|sysnative)\\bash\.exe$/.test(normalized)
}

function findOnPath(names: string[], env: Record<string, string | undefined>, exists: (path: string) => boolean): string[] {
  const raw = env.PATH ?? env.Path
  if (!raw) return []
  // Only used on Unix, where PATH is colon-separated.
  const separator = ':'
  const found: string[] = []
  for (const directory of raw.split(separator)) {
    for (const name of names) {
      const candidate = join(directory, name)
      if (exists(candidate) && !found.includes(candidate)) found.push(candidate)
    }
  }
  return found
}

/** The ordered candidate list for a platform. Blocked shells are excluded. */
export function candidatesFor(environment: ResolverEnvironment): ShellCandidate[] {
  const out: ShellCandidate[] = []
  const { platform, env, exists } = environment

  if (platform === 'win32') {
    const gitBashPaths = [
      { id: 'git-bash-pf', label: 'Git Bash', shell: win32.join(programFiles(env), 'Git', 'bin', 'bash.exe') },
      { id: 'git-bash-pf86', label: 'Git Bash (x86)', shell: win32.join(programFilesX86(env), 'Git', 'bin', 'bash.exe') },
    ]
    const local = localAppData(env)
    if (local) {
      gitBashPaths.push({ id: 'git-bash-local', label: 'Git Bash (user)', shell: win32.join(local, 'Programs', 'Git', 'bin', 'bash.exe') })
    }
    for (const candidate of gitBashPaths) {
      if (isBlockedShell(candidate.shell, platform, env)) continue
      out.push({
        ...candidate,
        syntax: 'bash',
        args: ['-c', WINDOWS_ENV_COMMAND_RUNNER],
        probeArgs: ['-c'],
        commandTransport: 'env',
      })
    }
    out.push({
      id: 'powershell',
      label: 'Windows PowerShell',
      syntax: 'powershell',
      shell: win32.join(systemRoot(env), 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe'),
      args: ['-NoProfile', '-NonInteractive', '-Command'],
    })
    out.push({
      id: 'cmd',
      label: 'Command Prompt',
      syntax: 'cmd',
      shell: win32.join(systemRoot(env), 'System32', 'cmd.exe'),
      args: ['/c'],
    })
    return out
  }

  // Unix keeps pi's behaviour: bash first, sh always available as the floor.
  out.push({ id: 'bash', label: 'Bash', syntax: 'bash', shell: '/bin/bash', args: ['-lc'] })
  out.push({ id: 'sh', label: 'sh', syntax: 'bash', shell: '/bin/sh', args: ['-c'] })
  const zsh = exists('/bin/zsh') ? '/bin/zsh' : findOnPath(['zsh'], env, exists)[0]
  if (zsh) out.push({ id: 'zsh', label: 'Zsh', syntax: 'bash', shell: zsh, args: ['-lc'] })
  return out
}

function acceptFor(kind: ShellKind): (candidate: ShellCandidate) => boolean {
  if (kind === 'powershell') return (candidate) => candidate.syntax === 'powershell'
  return () => true
}

function aggregate(failures: ShellFailure[], platform: string): string {
  const lines = failures.map((failure) => `  - ${failure.label}: ${failure.shell} — ${failure.reason}`)
  const notes = platform === 'win32'
    ? [
        'WSL launchers (WindowsApps\\bash.exe, System32\\bash.exe) are never used:',
        'they only forward to a Linux distribution and fail before the command runs.',
        'Install Git for Windows for bash syntax; PowerShell and cmd are the fallbacks.',
      ]
    : ['Install bash, or keep /bin/sh available.']
  return ['No usable shell found. Anvil tried, in order:', ...lines, '', ...notes].join('\n')
}

/** Resolve one shell kind, probing only candidates that exist. */
export function resolveShell(
  deps: ResolverDeps,
  kind: ShellKind = 'bash',
): ShellResolution {
  const rejected: ShellFailure[] = []
  for (const candidate of candidatesFor(deps)) {
    if (!acceptFor(kind)(candidate)) {
      rejected.push({ id: candidate.id, label: candidate.label, shell: candidate.shell, reason: 'not offered by this tool' })
      continue
    }
    if (isBlockedShell(candidate.shell, deps.platform, deps.env)) {
      rejected.push({ id: candidate.id, label: candidate.label, shell: candidate.shell, reason: 'blocked: WSL launcher' })
      continue
    }
    if (!deps.exists(candidate.shell)) {
      rejected.push({ id: candidate.id, label: candidate.label, shell: candidate.shell, reason: 'not found' })
      continue
    }
    const probe = deps.probe(candidate)
    if (probe.ok) return { ok: true, candidate, rejected }
    rejected.push({
      id: candidate.id,
      label: candidate.label,
      shell: candidate.shell,
      reason: probe.reason?.trim() || 'probe failed',
    })
  }
  return { ok: false, rejected, message: aggregate(rejected, deps.platform) }
}

export interface ShellResolver {
  resolve(kind?: ShellKind): Promise<ShellResolution>
  invalidate(kind?: ShellKind): void
  peek(kind?: ShellKind): ShellResolution | undefined
}

/**
 * A process-wide cache around `resolveShell`.
 *
 * Concurrent callers share one in-flight resolution, so a batch of tool calls
 * pays for the probes once. `invalidate` is how a shell that answered the probe
 * and then failed to start gets replaced.
 */
export function createShellResolver(deps: ResolverDeps): ShellResolver {
  const cache = new Map<ShellKind, ShellResolution>()
  const pending = new Map<ShellKind, Promise<ShellResolution>>()
  return {
    resolve(kind = 'bash') {
      const hit = cache.get(kind)
      if (hit) return Promise.resolve(hit)
      const waiting = pending.get(kind)
      if (waiting) return waiting
      const run = Promise.resolve()
        .then(() => resolveShell(deps, kind))
        .then((result) => {
          cache.set(kind, result)
          pending.delete(kind)
          return result
        })
        .catch((error: unknown) => {
          pending.delete(kind)
          throw error
        })
      pending.set(kind, run)
      return run
    },
    invalidate(kind) {
      if (kind) {
        cache.delete(kind)
        pending.delete(kind)
        return
      }
      cache.clear()
      pending.clear()
    },
    peek(kind = 'bash') {
      return cache.get(kind)
    },
  }
}

/** Errors a failed shell *launch* leaves behind, as opposed to a command error. */
export function isShellLaunchFailure(error: unknown, output = ''): boolean {
  if (error && typeof error === 'object') {
    const code = (error as { code?: unknown }).code
    if (code === 'ENOENT' || code === 'EACCES') return true
    const message = (error as { message?: unknown }).message
    if (typeof message === 'string' && /\bENOENT\b|\bEACCES\b|spawn .* ENOENT|not found/i.test(message)) return true
  }
  return /\bWSL_E_[A-Z_]+\b|E_DEFAULT_DISTRO/i.test(output)
}

/**
 * Run once with the resolved shell; on a launch failure, drop the cache, resolve
 * again and retry once.
 *
 * A retry is only allowed for a failure to start: a command that ran and exited
 * non-zero is the command's answer, not the shell's fault.
 */
export async function withShellRetry<T>(
  resolve: () => Promise<ShellResolution>,
  invalidate: () => void,
  run: (candidate: ShellCandidate, attempt: 1 | 2) => Promise<T>,
): Promise<T> {
  const first = await resolve()
  if (!first.ok) throw new Error(first.message)
  try {
    return await run(first.candidate, 1)
  } catch (error) {
    if (!isShellLaunchFailure(error)) throw error
    invalidate()
    const second = await resolve()
    if (!second.ok) {
      throw new Error(`After the shell failed to start:\n${second.message}`)
    }
    return run(second.candidate, 2)
  }
}

// ---------------------------------------------------------------------------
// Real environment, used by the extension (not by the unit tests).

export function probeShell(candidate: ShellCandidate, probeCommand = PROBE_COMMAND, timeoutMs = PROBE_TIMEOUT_MS): ShellProbe {
  const args = [...(candidate.probeArgs ?? candidate.args), probeCommand]
  let result: ReturnType<typeof spawnSync>
  try {
    result = spawnSync(candidate.shell, args, {
      timeout: timeoutMs,
      windowsHide: true,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      env: process.env,
    })
  } catch (error) {
    return { ok: false, reason: `spawn failed: ${(error as Error).message}` }
  }
  const output = `${result.stdout ?? ''}${result.stderr ?? ''}`.trim()
  if (result.error) return { ok: false, reason: `spawn failed: ${result.error.message}` }
  if (result.status !== 0) {
    return { ok: false, reason: `exit ${result.status}: ${output.slice(0, 200) || 'no output'}` }
  }
  if (!output.includes(PROBE_MARKER)) {
    return { ok: false, reason: `no ${PROBE_MARKER} in output: ${output.slice(0, 200) || 'empty'}` }
  }
  return { ok: true }
}

export function defaultEnvironment(): ResolverEnvironment {
  return {
    platform: process.platform,
    env: process.env,
    exists(path: string) {
      try {
        statSync(path)
        return true
      } catch {
        return false
      }
    },
  }
}

export function createDefaultResolver(): ShellResolver {
  const environment = defaultEnvironment()
  return createShellResolver({ ...environment, probe: (candidate) => probeShell(candidate) })
}

/** How the prompt describes a resolved shell to the model. */
export function describeShell(candidate: ShellCandidate): string {
  switch (candidate.syntax) {
    case 'powershell':
      return `Shell: ${candidate.label} (PowerShell syntax). The bash tool runs commands with PowerShell on this machine — write PowerShell commands, not POSIX shell.`
    case 'cmd':
      return `Shell: ${candidate.label} (cmd.exe syntax). The bash tool runs commands with cmd.exe on this machine — write cmd commands, not POSIX shell.`
    default:
      return `Shell: ${candidate.label} (bash syntax). The bash tool runs POSIX shell commands.`
  }
}
