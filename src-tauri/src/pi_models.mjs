// Provider model catalogue helper.
//
// "Sync models" has to offer what the provider's account can actually call. For
// the providers pi ships with, that answer already exists on disk: pi-ai
// generates a catalogue per provider (the one its own CLI shows), so the app
// asks pi instead of inventing ids or scraping a page. One process, one JSON
// line on stdout, no files touched.
//
// Every entry carries the numbers pi itself runs that model under, because a
// synced model that arrives without its context window is a model the reader
// still has to guess at — and a guessed window is what makes auto-compaction
// fire too late or never.
//
// `thinkingLevels` is the same idea for reasoning effort: the levels this model
// accepts, in pi's own order, so the composer can stop offering a level the
// provider answers with an error. It is `[]`-safe — an entry that says nothing
// about reasoning is reported as `["off"]`, never guessed at.
//
//   stdout  {"models":[{"id","name","api","baseUrl","contextWindow","maxTokens","reasoning","thinkingLevels"}]}
//   stderr  a single human-readable reason when it fails
//
//   --provider <id>   the models one provider offers
//   --all             every model pi ships, for looking up an id a custom
//                     gateway answers with (no provider is asked)

import { pathToFileURL } from 'node:url'

function argOf(name) {
  const index = process.argv.indexOf(name)
  return index >= 0 ? process.argv[index + 1] : undefined
}

const modulePath = argOf('--module')
const providerId = argOf('--provider')
const everyProvider = process.argv.includes('--all')

function fail(message) {
  process.stderr.write(`${message}\n`)
  process.exit(1)
}

if (!modulePath || (!providerId && !everyProvider)) {
  fail(
    'usage: pi-models.mjs --module <pi-ai providers/all.js> (--provider <id> | --all)',
  )
}

// pi's level ladder, widest last. Order matters: the composer clamps upward
// from the level the reader picked, so this array is the walk order.
const THINKING_LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']

/**
 * The levels pi's own `getSupportedThinkingLevels` would offer this model.
 *
 * Copied rather than imported: the helper loads pi's providers bundle, not its
 * core, and the composer must not disagree with the runtime about what a
 * model accepts. Two rules beyond "reasoning is on":
 *
 * - `thinkingLevelMap[level] === null` is pi's way of saying "not supported",
 *   which is how a model narrows the ladder;
 * - `xhigh` and `max` cost real money and most routes reject them, so pi makes
 *   them opt-in — they exist only when the map names them.
 */
function thinkingLevels(model) {
  if (model.reasoning !== true) return ['off']
  return THINKING_LEVELS.filter((level) => {
    const mapped = model.thinkingLevelMap?.[level]
    if (mapped === null) return false
    if (level === 'xhigh' || level === 'max') return mapped !== undefined
    return true
  })
}

function row(model) {
  return {
    id: model.id,
    name: typeof model.name === 'string' && model.name.length > 0 ? model.name : model.id,
    api: typeof model.api === 'string' ? model.api : '',
    baseUrl: typeof model.baseUrl === 'string' ? model.baseUrl : '',
    contextWindow: Number.isFinite(model.contextWindow) ? model.contextWindow : null,
    maxTokens: Number.isFinite(model.maxTokens) ? model.maxTokens : null,
    reasoning: model.reasoning === true,
    thinkingLevels: thinkingLevels(model),
  }
}

function chatModels(provider) {
  if (typeof provider.getModels !== 'function') return []
  // getModels() is documented to return chat models; the type guard keeps an
  // unexpected image or classifier entry from reaching a chat-only dialog.
  return provider
    .getModels()
    .filter((model) => model && typeof model.id === 'string' && model.id.length > 0)
    .filter((model) => !model.type || model.type === 'chat')
}

async function main() {
  let builtinProviders
  try {
    const module = await import(pathToFileURL(modulePath).href)
    builtinProviders = module.builtinProviders
  } catch (error) {
    fail(`cannot load pi's provider catalogue: ${error.message}`)
  }
  if (typeof builtinProviders !== 'function') {
    fail(`${modulePath} does not export builtinProviders(); is this the pi-ai providers bundle?`)
  }

  if (everyProvider) {
    // One id can name two different things (an OpenAI-compatible gateway is
    // free to reuse a name), so the first entry wins: pi's own providers come
    // first and are the ones with curated numbers.
    const seen = new Set()
    const rows = []
    for (const provider of builtinProviders()) {
      let models
      try {
        models = chatModels(provider)
      } catch {
        continue
      }
      for (const model of models) {
        if (seen.has(model.id)) continue
        seen.add(model.id)
        rows.push({ ...row(model), provider: provider.id })
      }
    }
    process.stdout.write(`${JSON.stringify({ models: rows })}\n`)
    return
  }

  const provider = builtinProviders().find((entry) => entry.id === providerId)
  if (!provider) fail(`pi does not ship a provider called "${providerId}"`)
  if (typeof provider.getModels !== 'function') {
    fail(`${providerId} does not publish a model list`)
  }

  let models
  try {
    models = chatModels(provider)
  } catch (error) {
    fail(`${providerId} could not list its models: ${error.message}`)
  }

  process.stdout.write(`${JSON.stringify({ models: models.map(row) })}\n`)
}

main().catch((error) => fail(error && error.message ? error.message : String(error)))
