#!/usr/bin/env node
// Minimal local HTTP server for the browser-agent fixtures. Binds loopback on
// an available port. `startFixtureServer` runs it in-process for tests or other
// callers; `startFixtureServerProcess` spawns it as an independent child so
// acceptance scripts can call the CLI synchronously without blocking the
// server's event loop. Running this file directly prints
// {"port":...,"url":...} and serves until interrupted.
import { spawn } from 'node:child_process'
import { createServer } from 'node:http'
import { readFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const here = dirname(fileURLToPath(import.meta.url))
const files = new Map([
  ['/', ['index.html', 'text/html; charset=utf-8']],
  ['/index.html', ['index.html', 'text/html; charset=utf-8']],
  ['/iframe.html', ['iframe.html', 'text/html; charset=utf-8']],
  ['/fixture.js', ['fixture.js', 'text/javascript; charset=utf-8']],
  ['/download.txt', ['download.txt', 'text/plain; charset=utf-8']],
  ['/login.html', ['login.html', 'text/html; charset=utf-8']],
  ['/login.js', ['login.js', 'text/javascript; charset=utf-8']],
  ['/window-target.html', ['window-target.html', 'text/html; charset=utf-8']],
])

export async function startFixtureServerProcess(port = 0, options = {}) {
  const requested = Number.isFinite(Number(port)) ? Number(port) : 0
  const timeoutMs = Number.isFinite(Number(options.timeoutMs)) ? Number(options.timeoutMs) : 15000
  const child = spawn(process.execPath, [fileURLToPath(import.meta.url), String(requested)], {
    stdio: ['ignore', 'pipe', 'pipe'],
    env: process.env,
    windowsHide: true,
  })
  let stderr = ''
  let exited = false
  let exitInfo = null
  const exitPromise = new Promise((resolve) => {
    child.once('exit', (code, signal) => {
      exited = true
      exitInfo = { code, signal }
      resolve(exitInfo)
    })
    child.once('error', (error) => {
      exited = true
      exitInfo = exitInfo || { error }
      resolve(exitInfo)
    })
  })
  // Always drain both pipes so the child can never block on a full buffer.
  child.stderr.setEncoding('utf8')
  child.stderr.on('data', (chunk) => {
    stderr += chunk
    if (stderr.length > 65536) stderr = stderr.slice(-65536)
  })
  child.stdout.setEncoding('utf8')

  let info
  try {
    info = await new Promise((resolve, reject) => {
      let stdout = ''
      let settled = false
      let timer = null
      const finish = (fn, value) => {
        if (settled) return
        settled = true
        if (timer) clearTimeout(timer)
        fn(value)
      }
      timer = setTimeout(() => {
        finish(reject, new Error(`fixture server did not report its address within ${timeoutMs}ms${stderr.trim() ? ': ' + stderr.trim() : ''}`))
      }, timeoutMs)
      child.stdout.on('data', (chunk) => {
        if (settled) return
        stdout += chunk
        const newline = stdout.indexOf('\n')
        if (newline === -1) return
        const line = stdout.slice(0, newline).trim()
        try {
          const parsed = JSON.parse(line)
          if (!parsed || !Number.isFinite(Number(parsed.port))) throw new Error('missing port')
          const actualPort = Number(parsed.port)
          const url = String(parsed.url || `http://127.0.0.1:${actualPort}/`)
          finish(resolve, { port: actualPort, url })
        } catch (error) {
          finish(reject, new Error(`fixture server printed invalid startup line: ${JSON.stringify(line.slice(0, 300))}`))
        }
      })
      exitPromise.then((exit) => {
        if (settled) return
        const reason = exit && exit.error
          ? `spawn error: ${exit.error.message || exit.error}`
          : `exited before reporting its address (code=${exit && exit.code}, signal=${exit && exit.signal})`
        finish(reject, new Error(`fixture server ${reason}${stderr.trim() ? ': ' + stderr.trim() : ''}`))
      })
    })
  } catch (error) {
    if (!exited) {
      try { child.kill('SIGTERM') } catch {}
      const killTimer = setTimeout(() => {
        if (!exited) {
          try { child.kill('SIGKILL') } catch {}
        }
      }, 1000)
      await exitPromise
      clearTimeout(killTimer)
    }
    throw error
  }

  return {
    port: info.port,
    url: info.url,
    pid: child.pid,
    stderr: () => stderr.trim(),
    close: async () => {
      if (exited) return
      try { child.kill('SIGTERM') } catch {}
      const killTimer = setTimeout(() => {
        if (!exited) {
          try { child.kill('SIGKILL') } catch {}
        }
      }, 2000)
      await exitPromise
      clearTimeout(killTimer)
    },
  }
}

export async function startFixtureServer(port = 0) {
  let state = {}
  const server = createServer(async (request, response) => {
    const url = new URL(request.url || '/', 'http://127.0.0.1')
    if (url.pathname === '/state') {
      if (request.method === 'POST') {
        let body = ''
        for await (const chunk of request) body += chunk
        try { state = JSON.parse(body || '{}') } catch {}
      }
      response.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' })
      response.end(JSON.stringify(state))
      return
    }
    const entry = files.get(url.pathname)
    if (!entry) {
      response.writeHead(404, { 'content-type': 'text/plain' })
      response.end('not found')
      return
    }
    try {
      const content = await readFile(join(here, entry[0]))
      response.writeHead(200, { 'content-type': entry[1], 'cache-control': 'no-store' })
      response.end(content)
    } catch (error) {
      response.writeHead(500, { 'content-type': 'text/plain' })
      response.end(String(error))
    }
  })
  await new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(port, '127.0.0.1', resolve)
  })
  const address = server.address()
  const actualPort = typeof address === 'object' && address ? address.port : port
  return {
    port: actualPort,
    url: `http://127.0.0.1:${actualPort}/`,
    state: () => state,
    close: () => new Promise((resolve) => server.close(resolve)),
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const requested = Number(process.argv[2] || 0)
  const fixture = await startFixtureServer(Number.isFinite(requested) ? requested : 0)
  console.log(JSON.stringify({ port: fixture.port, url: fixture.url }))
}
