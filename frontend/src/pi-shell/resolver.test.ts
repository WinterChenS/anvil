import { describe, expect, it } from 'vitest'
import {
  candidatesFor,
  createShellResolver,
  isBlockedShell,
  isShellLaunchFailure,
  resolveShell,
  withShellRetry,
  type ResolverDeps,
  type ShellCandidate,
  type ShellResolution,
} from '../../../src-tauri/assets/pi-shell/resolver.ts'

const WINDOWS_ENV = {
  ProgramFiles: 'C:\\Program Files',
  'ProgramFiles(x86)': 'C:\\Program Files (x86)',
  LOCALAPPDATA: 'C:\\Users\\reader\\AppData\\Local',
  SystemRoot: 'C:\\Windows',
  PATH: 'C:\\Windows\\System32',
}

const GIT_BASH = 'C:\\Program Files\\Git\\bin\\bash.exe'
const POWERSHELL = 'C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe'
const CMD = 'C:\\Windows\\System32\\cmd.exe'
const WSL_STORE = 'C:\\Users\\reader\\AppData\\Local\\Microsoft\\WindowsApps\\bash.exe'
const WSL_SYSTEM = 'C:\\Windows\\System32\\bash.exe'

function windows(existing: string[], probe: (candidate: ShellCandidate) => { ok: boolean; reason?: string }): ResolverDeps {
  const present = new Set(existing.map((path) => path.toLowerCase()))
  return {
    platform: 'win32',
    env: WINDOWS_ENV,
    exists: (path) => present.has(path.toLowerCase()),
    probe,
  }
}

describe('shell candidates', () => {
  it('orders Windows bash first, then PowerShell, then cmd', () => {
    const ids = candidatesFor({
      platform: 'win32',
      env: WINDOWS_ENV,
      exists: () => true,
    }).map((candidate) => candidate.id)
    expect(ids).toEqual(['git-bash-pf', 'git-bash-pf86', 'git-bash-local', 'powershell', 'cmd'])
  })

  it('never offers a WSL launcher, even when the file exists', () => {
    const shells = candidatesFor({
      platform: 'win32',
      env: WINDOWS_ENV,
      exists: () => true,
    }).map((candidate) => candidate.shell.toLowerCase())
    expect(shells).not.toContain(WSL_STORE.toLowerCase())
    expect(shells).not.toContain(WSL_SYSTEM.toLowerCase())
    expect(shells.some((shell) => shell.includes('windowsapps'))).toBe(false)
  })

  it('recognises both WSL forwarders as blocked', () => {
    expect(isBlockedShell(WSL_STORE, 'win32', WINDOWS_ENV)).toBe(true)
    expect(isBlockedShell(WSL_SYSTEM, 'win32', WINDOWS_ENV)).toBe(true)
    expect(isBlockedShell('c:\\windows\\sysnative\\bash.exe', 'win32', WINDOWS_ENV)).toBe(true)
    // A real Git Bash is not blocked, and nothing is blocked off Windows.
    expect(isBlockedShell(GIT_BASH, 'win32', WINDOWS_ENV)).toBe(false)
    expect(isBlockedShell(WSL_SYSTEM, 'linux', {})).toBe(false)
  })

  it('gives each Windows bash the environment transport for long commands', () => {
    const bash = candidatesFor({ platform: 'win32', env: WINDOWS_ENV, exists: () => true })[0]
    expect(bash.commandTransport).toBe('env')
    expect(bash.args).toContain('-c')
    expect(bash.probeArgs).toEqual(['-c'])
    // The command travels in the variable pi's own transport uses.
    expect(bash.args.join(' ')).toContain('PI_BASH_COMMAND')
  })

  it('keeps the Unix order: bash, sh, zsh', () => {
    const ids = candidatesFor({
      platform: 'linux',
      env: { PATH: '/usr/local/bin:/usr/bin:/bin' },
      exists: (path) => ['/bin/bash', '/bin/sh', '/bin/zsh'].includes(path),
    }).map((candidate) => candidate.id)
    expect(ids).toEqual(['bash', 'sh', 'zsh'])
  })

  it('always keeps /bin/sh as the floor even when it is the only one left', () => {
    const ids = candidatesFor({
      platform: 'darwin',
      env: { PATH: '/usr/bin' },
      exists: (path) => path === '/bin/sh',
    }).map((candidate) => candidate.id)
    expect(ids).toEqual(['bash', 'sh'])
  })
})

describe('probing', () => {
  it('skips a candidate that misses the marker and returns the next one', () => {
    const probed: string[] = []
    const result = resolveShell(
      windows([GIT_BASH, POWERSHELL, CMD], (candidate) => {
        probed.push(candidate.id)
        return candidate.id === 'git-bash-pf'
          ? { ok: false, reason: 'exit 1: WSL_E_DEFAULT_DISTRO_NOT_FOUND' }
          : { ok: true }
      }),
    )
    expect(result.ok).toBe(true)
    expect(result.ok && result.candidate.id).toBe('powershell')
    expect(probed).toEqual(['git-bash-pf', 'powershell'])
    // The other Git installs are reported as missing before the answer.
    expect(result.rejected.map((failure) => failure.id)).toEqual([
      'git-bash-pf',
      'git-bash-pf86',
      'git-bash-local',
    ])
    expect(result.rejected[0].reason).toContain('WSL_E_DEFAULT_DISTRO_NOT_FOUND')
  })

  it('does not probe a path that is not installed', () => {
    const probed: string[] = []
    const result = resolveShell(
      windows([POWERSHELL], (candidate) => {
        probed.push(candidate.id)
        return { ok: true }
      }),
    )
    expect(result.ok && result.candidate.id).toBe('powershell')
    expect(probed).toEqual(['powershell'])
    expect(result.rejected.map((failure) => failure.reason)).toEqual(['not found', 'not found', 'not found'])
  })

  it('reports every path and reason when nothing works', () => {
    const result = resolveShell(
      windows([GIT_BASH, POWERSHELL, CMD], (candidate) => ({
        ok: false,
        reason: candidate.id === 'cmd' ? 'timed out after 3s' : 'exit 1: no marker',
      })),
    )
    expect(result.ok).toBe(false)
    if (result.ok) return
    expect(result.message).toContain('No usable shell found')
    expect(result.message).toContain(GIT_BASH)
    expect(result.message).toContain(POWERSHELL)
    expect(result.message).toContain(CMD)
    expect(result.message).toContain('exit 1: no marker')
    expect(result.message).toContain('timed out after 3s')
    // The blocked forwarders are named as a rule, not passed over silently.
    expect(result.message).toContain('WindowsApps')
  })

  it('for the powershell tool only considers a PowerShell interpreter', () => {
    const result = resolveShell(
      windows([GIT_BASH, POWERSHELL], () => ({ ok: true })),
      'powershell',
    )
    expect(result.ok && result.candidate.id).toBe('powershell')
    expect(result.rejected.some((failure) => failure.id === 'git-bash-pf')).toBe(true)
  })
})

describe('caching', () => {
  it('probes a machine once for concurrent callers', async () => {
    let probes = 0
    const resolver = createShellResolver(
      windows([GIT_BASH], () => {
        probes += 1
        return { ok: true }
      }),
    )
    const all = await Promise.all([resolver.resolve(), resolver.resolve(), resolver.resolve(), resolver.resolve()])
    expect(all.every((result) => result.ok)).toBe(true)
    expect(probes).toBe(1)
    await resolver.resolve()
    expect(probes).toBe(1)
  })

  it('re-probes after the cached shell failed to start', async () => {
    let probes = 0
    const resolver = createShellResolver(
      windows([GIT_BASH, POWERSHELL], () => {
        probes += 1
        return { ok: true }
      }),
    )
    await resolver.resolve()
    resolver.invalidate()
    await resolver.resolve()
    expect(probes).toBe(2)
  })
})

describe('retry after a failed start', () => {
  const first: ShellCandidate = { id: 'git', label: 'Git Bash', syntax: 'bash', shell: GIT_BASH, args: ['-c'] }
  const second: ShellCandidate = { id: 'ps', label: 'PowerShell', syntax: 'powershell', shell: POWERSHELL, args: ['-Command'] }

  it('re-resolves once and retries the command with the new shell', async () => {
    const tried: string[] = []
    let resolution: ShellResolution = { ok: true, candidate: first, rejected: [] }
    let invalidations = 0
    const result = await withShellRetry(
      async () => resolution,
      () => {
        invalidations += 1
        resolution = { ok: true, candidate: second, rejected: [] }
      },
      async (candidate, attempt) => {
        tried.push(`${candidate.id}:${attempt}`)
        if (attempt === 1) throw Object.assign(new Error('spawn bash ENOENT'), { code: 'ENOENT' })
        return 'ran'
      },
    )
    expect(result).toBe('ran')
    expect(tried).toEqual(['git:1', 'ps:2'])
    expect(invalidations).toBe(1)
  })

  it('does not retry a command that merely failed', async () => {
    let attempts = 0
    await expect(
      withShellRetry(
        async () => ({ ok: true, candidate: first, rejected: [] }),
        () => {
          attempts += 1
        },
        async () => {
          throw new Error('exit 1: bad command')
        },
      ),
    ).rejects.toThrow('bad command')
    expect(attempts).toBe(0)
  })

  it('names the failures when the retry cannot resolve a shell', async () => {
    let calls = 0
    const failed: ShellResolution = { ok: false, rejected: [], message: 'No usable shell found.' }
    await expect(
      withShellRetry(
        async () => (calls++ === 0 ? { ok: true, candidate: first, rejected: [] } : failed),
        () => undefined,
        async () => {
          throw Object.assign(new Error('spawn bash EACCES'), { code: 'EACCES' })
        },
      ),
    ).rejects.toThrow(/No usable shell found/)
  })

  it('treats a WSL error and a missing binary as launch failures', () => {
    expect(isShellLaunchFailure(new Error('boom'), 'WSL_E_DEFAULT_DISTRO_NOT_FOUND')).toBe(true)
    expect(isShellLaunchFailure(Object.assign(new Error('x'), { code: 'ENOENT' }))).toBe(true)
    expect(isShellLaunchFailure(new Error('exit 1: command failed'))).toBe(false)
  })
})
