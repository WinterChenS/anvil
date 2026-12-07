// Provider model catalogue helper.
//
// "Sync models" has to offer what the provider's account can actually call. For
// the providers pi ships with, that answer already exists on disk: pi-ai
// generates a catalogue per provider (the one its own CLI shows), so the app
// asks pi instead of inventing ids or scraping a page. One process, one JSON
// line on stdout, no files touched.
//
//   stdout  {"models":[{"id":"…","name":"…","api":"…","baseUrl":"…"}]}
//   stderr  a single human-readable reason when it fails

import { pathToFileURL } from 'node:url'

function argOf(name) {
  const index = process.argv.indexOf(name)
  return index >= 0 ? process.argv[index + 1] : undefined
}

const modulePath = argOf('--module')
const providerId = argOf('--provider')

function fail(message) {
  process.stderr.write(`${message}\n`)
  process.exit(1)
}

if (!modulePath || !providerId) {
  fail('usage: pi-models.mjs --module <pi-ai providers/all.js> --provider <id>')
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

  const provider = builtinProviders().find((entry) => entry.id === providerId)
  if (!provider) fail(`pi does not ship a provider called "${providerId}"`)
  if (typeof provider.getModels !== 'function') {
    fail(`${providerId} does not publish a model list`)
  }

  let models
  try {
    models = provider.getModels()
  } catch (error) {
    fail(`${providerId} could not list its models: ${error.message}`)
  }

  const rows = (Array.isArray(models) ? models : [])
    .filter((model) => model && typeof model.id === 'string' && model.id.length > 0)
    .map((model) => ({
      id: model.id,
      name: typeof model.name === 'string' && model.name.length > 0 ? model.name : model.id,
      api: typeof model.api === 'string' ? model.api : '',
      baseUrl: typeof model.baseUrl === 'string' ? model.baseUrl : '',
    }))

  process.stdout.write(`${JSON.stringify({ models: rows })}\n`)
}

main().catch((error) => fail(error && error.message ? error.message : String(error)))
