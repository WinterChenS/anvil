#!/usr/bin/env node
// Minimal local HTTP server for the browser-agent fixtures. Binds loopback on
// an available port; the smoke script starts one in-process, and running this
// file directly prints {"port":...,"url":...} and serves until interrupted.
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
