#!/usr/bin/env node
// Browser-agent login + slider acceptance fixture runner.
//
// Drives a local fixture page ONLY through ~/.anvil/bin/anvil-browser.mjs
// (the same CLI an agent uses). It never starts, replaces or touches a real
// Anvil instance, and never prints the fixture credentials.
//
// Usage:
//   node scripts/browser-agent-login-acceptance.mjs [--cli <path>]
//        [--screenshot-dir <dir>] [--base-url <url>] [--config <path>]
// Exit: 0 pass, 1 acceptance step failed, 2 missing configuration/environment.
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { homedir, tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { spawnSync } from 'node:child_process'
import { startFixtureServerProcess } from './browser-fixtures/server.mjs'

// Local fixture-only credentials (also hard-coded in browser-fixtures/login.js).
const FIXTURE_ACCOUNT = 'agent@example.test'
const FIXTURE_PASSWORD = 'fixture-pass-2026'

function parseArgs(argv) {
  const options = {
    cli: process.env.ANVIL_BROWSER_CLI || join(homedir(), '.anvil', 'bin', 'anvil-browser.mjs'),
    config: join(homedir(), '.anvil', 'browser.json'),
    screenshotDir: join(tmpdir(), 'anvil-browser-login-acceptance'),
    baseUrl: null,
  }
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]
    if (arg === '--cli') options.cli = resolve(argv[++i] || '')
    else if (arg === '--config') options.config = resolve(argv[++i] || '')
    else if (arg === '--base-url') options.baseUrl = argv[++i]
    else if (arg === '--screenshot-dir') options.screenshotDir = resolve(argv[++i] || '')
    else throw new Error('unknown argument: ' + arg)
  }
  return options
}

function readBridgePort(configPath) {
  if (!existsSync(configPath)) {
    throw new Error(`browser bridge config not found: ${configPath} (is Anvil running?)`)
  }
  const parsed = JSON.parse(readFileSync(configPath, 'utf8'))
  if (!parsed || !Number.isFinite(Number(parsed.port))) {
    throw new Error(`browser bridge config has no port: ${configPath}`)
  }
  return Number(parsed.port)
}

function redactedParams(method, params) {
  if (params === undefined) return {}
  const copy = JSON.parse(JSON.stringify(params))
  if (method === 'fill') copy.value = '[redacted]'
  if ((method === 'cookies' || method === 'storage') && Object.prototype.hasOwnProperty.call(copy, 'value')) {
    copy.value = '[redacted]'
  }
  if (method === 'dialog' && copy.text !== undefined) copy.text = '[redacted]'
  if (method === 'setDialogPolicy' && copy.promptText !== undefined) copy.promptText = '[redacted]'
  return copy
}

function runCli(cli, method, params) {
  const args = [cli, method]
  if (params !== undefined) args.push(JSON.stringify(params))
  const child = spawnSync(process.execPath, args, {
    encoding: 'utf8',
    env: process.env,
    timeout: 180000,
  })
  let response = null
  try {
    response = JSON.parse(child.stdout || '')
  } catch {}
  return {
    exitCode: child.status == null ? 1 : child.status,
    response,
    stderr: (child.stderr || '').trim(),
    stdout: (child.stdout || '').trim(),
  }
}

async function main() {
  let options
  try {
    options = parseArgs(process.argv.slice(2))
  } catch (error) {
    console.error(String(error.message || error))
    process.exit(2)
  }
  if (!existsSync(options.cli)) {
    console.error(`anvil-browser CLI not found: ${options.cli}`)
    process.exit(2)
  }
  let bridgePort
  try {
    bridgePort = readBridgePort(options.config)
  } catch (error) {
    console.error(String(error.message || error))
    process.exit(2)
  }
  mkdirSync(options.screenshotDir, { recursive: true })

  const fixture = options.baseUrl
    ? { url: options.baseUrl, close: async () => {} }
    : await startFixtureServerProcess(0)
  const loginUrl = new URL('/login.html', fixture.url).toString()
  const steps = []
  const artifacts = []
  const state = {
    fixtureUrl: fixture.url,
    loginUrl,
    bridgePort,
    screenshotDir: options.screenshotDir,
  }
  let fixtureTabId = null

  function call(name, method, params) {
    const result = runCli(options.cli, method, params)
    const ok = result.exitCode === 0 && result.response && result.response.ok === true
    steps.push({
      name,
      method,
      command: `anvil-browser ${method} ${JSON.stringify(redactedParams(method, params))}`,
      exitCode: result.exitCode,
      ok,
      code: result.response && result.response.code,
      error: result.response && result.response.error,
    })
    if (!ok) {
      const detail = result.response
        ? JSON.stringify(result.response).slice(0, 1200)
        : (result.stderr || result.stdout || 'no output').slice(0, 1200)
      throw new Error(`${name} (${method}) failed: exit=${result.exitCode} ${detail}`)
    }
    return result.response
  }

  let exitCode = 0
  try {
    const opened = call('open login fixture tab', 'newTab', { url: loginUrl })
    fixtureTabId = opened.value && opened.value.activeId
    call('wait login ready', 'waitForFunction', {
      expression: "document.readyState === 'complete' && !!document.getElementById('login-account') && !!document.getElementById('login-password')",
      timeoutMs: 15000,
      intervalMs: 100,
    })
    call('wait login url', 'waitFor', { url: loginUrl, timeoutMs: 10000 })

    const snapshot = call('snapshot login page', 'snapshot', { limit: 64, includeBounds: false })
    const rows = Array.isArray(snapshot.value) ? snapshot.value : []
    state.snapshotCount = rows.length
    const accountRow = rows.find((row) => row.tag === 'input' && row.nameAttr === 'account')
    const passwordRow = rows.find((row) => row.tag === 'input' && row.type === 'password')
    const submitRow = rows.find((row) => row.tag === 'button' && /登录/.test(row.name || row.text || ''))
    if (!accountRow || !accountRow.ref) throw new Error('snapshot did not expose the account input ref')
    if (!passwordRow || !passwordRow.ref) throw new Error('snapshot did not expose the password input ref')
    if (!submitRow || !submitRow.ref) throw new Error('snapshot did not expose the login button ref')
    if (passwordRow.value !== '••••' && passwordRow.value !== '') {
      throw new Error('snapshot leaked a password value')
    }
    state.refs = { account: accountRow.ref, password: passwordRow.ref, submit: submitRow.ref }

    call('fill account', 'fill', { ref: accountRow.ref, value: FIXTURE_ACCOUNT })
    call('fill password', 'fill', { ref: passwordRow.ref, value: FIXTURE_PASSWORD })
    call('click login', 'click', { ref: submitRow.ref })

    call('wait slider visible', 'waitFor', {
      selector: '#captcha-track',
      state: 'visible',
      timeoutMs: 5000,
      intervalMs: 100,
    })

    call('scroll slider into view', 'evaluate', {
      expression: "(() => { const el = document.querySelector('#captcha-track'); if (!el) throw new Error('slider track not found'); el.scrollIntoView({ block: 'center', inline: 'center' }); return true; })()",
      readOnly: true,
    })
    call('wait slider in viewport', 'waitForFunction', {
      expression: "(() => { const el = document.querySelector('#captcha-track'); if (!el) return false; const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0 && r.left >= 0 && r.top >= 0 && r.right <= window.innerWidth && r.bottom <= window.innerHeight; })()",
      timeoutMs: 5000,
      intervalMs: 100,
    })
    const viewport = call('slider viewport', 'metrics', {}).value
    const thumbBox = call('bounding box slider thumb', 'boundingBox', { selector: '#captcha-thumb' }).value
    const trackBox = call('bounding box slider track', 'boundingBox', { selector: '#captcha-track' }).value
    if (!thumbBox || !trackBox) throw new Error('slider bounding boxes are missing')
    if (!viewport || !Number.isFinite(Number(viewport.width)) || !Number.isFinite(Number(viewport.height))) {
      throw new Error('viewport metrics are missing: ' + JSON.stringify(viewport))
    }
    for (const [label, box] of [['slider thumb', thumbBox], ['slider track', trackBox]]) {
      if (!(box.w > 0 && box.h > 0)) throw new Error(label + ' bounding box is invalid: ' + JSON.stringify(box))
      const epsilon = 0.5
      if (box.x < -epsilon || box.y < -epsilon || box.x + box.w > viewport.width + epsilon || box.y + box.h > viewport.height + epsilon) {
        throw new Error(`${label} is not inside viewport after scrollIntoView: box=${JSON.stringify(box)} viewport=${JSON.stringify(viewport)}`)
      }
    }
    const dragParams = {
      fromX: thumbBox.x + thumbBox.w / 2,
      fromY: thumbBox.y + thumbBox.h / 2,
      toX: trackBox.x + trackBox.w - 6,
      toY: trackBox.y + trackBox.h / 2,
      steps: 18,
      durationMs: 320,
      jitter: 1.2,
    }
    call('drag slider to right', 'drag', dragParams)

    call('wait success panel', 'waitFor', {
      selector: '#success-panel',
      state: 'visible',
      timeoutMs: 8000,
      intervalMs: 100,
    })
    call('wait success text', 'waitFor', {
      text: '登录成功',
      state: 'visible',
      timeoutMs: 5000,
      intervalMs: 100,
    })
    const titleResponse = call('read success title', 'title', {})
    const title = String(titleResponse.value || '')
    if (!title.includes('登录成功')) {
      throw new Error('unexpected success page title: ' + title)
    }
    state.title = title
    const metrics = call('metrics', 'metrics', {}).value
    state.url = metrics && metrics.url

    const loginState = call('read fixture state', 'evaluate', {
      expression: "({ success: window.loginFixtureState.success, verified: window.loginFixtureState.verified, wrongCredentials: window.loginFixtureState.wrongCredentials, sliderFailed: window.loginFixtureState.sliderFailed, intermediateSteps: window.loginFixtureState.intermediateSteps, maxProgress: window.loginFixtureState.maxProgress, maxTravel: window.loginFixtureState.maxTravel, moves: window.loginFixtureState.moves, activeKind: window.loginFixtureState.activeKind })",
      readOnly: true,
    }).value
    state.login = loginState
    if (!loginState || loginState.success !== true) throw new Error('login fixture did not reach success state')
    if (loginState.intermediateSteps < 2) throw new Error('slider recorded too few intermediate steps: ' + JSON.stringify(loginState))
    if (Number(loginState.maxProgress) < Number(loginState.maxTravel) - 3) {
      throw new Error('slider did not reach the right threshold: ' + JSON.stringify(loginState))
    }

    const shotPath = join(options.screenshotDir, 'login-acceptance-success.png')
    const shot = call('screenshot success page', 'screenshot', { path: shotPath, format: 'png' })
    if (!shot.value || !shot.value.path || !existsSync(shot.value.path) || statSync(shot.value.path).size <= 0) {
      throw new Error('success screenshot did not write a non-empty file')
    }
    artifacts.push({
      path: shot.value.path,
      bytes: shot.value.bytes,
      width: shot.value.width,
      height: shot.value.height,
      cssWidth: shot.value.cssWidth,
      cssHeight: shot.value.cssHeight,
      dpr: shot.value.dpr,
    })
    state.screenshot = artifacts[0]

    console.log(JSON.stringify({ ok: true, cli: options.cli, steps, artifacts, state }, null, 2))
  } catch (error) {
    exitCode = 1
    console.log(JSON.stringify({ ok: false, cli: options.cli, error: String((error && error.message) || error), steps, artifacts, state }, null, 2))
  } finally {
    if (fixtureTabId) {
      try {
        const closed = runCli(options.cli, 'closeTab', { id: fixtureTabId })
        steps.push({
          name: 'close login fixture tab',
          method: 'closeTab',
          command: `anvil-browser closeTab ${JSON.stringify({ id: fixtureTabId })}`,
          exitCode: closed.exitCode,
          ok: closed.exitCode === 0 && closed.response && closed.response.ok === true,
        })
      } catch {}
    }
    await fixture.close()
  }
  process.exitCode = exitCode
}

main().catch((error) => {
  console.error(String((error && error.stack) || error))
  process.exit(1)
})
