import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'

afterEach(() => cleanup())

interface Candidate {
  modelId: string
  /**
   * What the provider's catalogue said this model accepts. `undefined` writes
   * the row a catalog predating the field looks like; `[]` is "nothing was
   * declared".
   */
  thinkingLevels?: string[]
}

/** Minimal live host: the composer's pickers, and nothing that needs a turn. */
function installHost(models: Candidate[]) {
  const internals = {
    invoke: async (command: string) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
        return {
          agents: [],
          runtimes: [
            {
              id: 'pi:1',
              runtimeId: 'pi',
              displayName: 'Pi Agent',
              version: '1.8.0',
              installPath: 'C://pi.CMD',
              installSource: 'path',
              configPath: null,
              status: 'available',
              capabilities: {
                models: 'supported',
                tools: 'supported',
                images: 'unsupported',
                subagents: 'unsupported',
              },
              installed: true,
              detail: '',
            },
          ],
          models: models.map((model, index) => ({
            runtimeId: 'pi',
            modelId: model.modelId,
            displayName: model.modelId,
            origin: 'discovered',
            protocol: 'openai',
            endpoint: null,
            verified: true,
            verifiedAt: '2026-11-13T00:00:00Z',
            isDefault: index === 0,
            enabled: true,
            updatedAt: '2026-11-13T00:00:00Z',
            hasCredential: true,
            ...(model.thinkingLevels ? { thinkingLevels: model.thinkingLevels } : {}),
          })),
          catalogVersion: 2,
          scanning: false,
        }
      }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'C://Users//A//Anvil', projectsRoot: 'C://Users//A//Anvil//Projects' }
      }
      if (command === 'workspace_ensure') return 'C://Users//A//Anvil'
      if (command === 'pi_subagent_status') {
        return { installed: false, canInstall: false, extensionDir: '', detail: '' }
      }
      return null
    },
    listen: async () => () => undefined,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals as unknown as TauriInternals,
  })
}

async function mount(models: Candidate[]) {
  installHost(models)
  render(
    <MemoryRouter initialEntries={['/chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
  await waitFor(() => expect(screen.getByTestId('chat-composer')).not.toBeDisabled())
}

/** Open the effort menu and return the values it offers, in order. */
async function effortOptions(): Promise<(string | null)[]> {
  await userEvent.click(screen.getByTestId('chat-thinking-select'))
  const menu = await screen.findByTestId('chat-thinking-menu')
  return within(menu)
    .getAllByRole('option')
    .map((row) => row.getAttribute('data-value'))
}

async function pickEffort(value: string) {
  await userEvent.click(screen.getByTestId('chat-thinking-select'))
  const menu = await screen.findByTestId('chat-thinking-menu')
  const row = within(menu)
    .getAllByRole('option')
    .find((option) => option.getAttribute('data-value') === value)
  if (!row) throw new Error(`the menu does not offer ${value}`)
  await userEvent.click(row)
  await waitFor(() => expect(screen.queryByTestId('chat-thinking-menu')).toBeNull())
}

async function pickModel(modelId: string) {
  await userEvent.click(screen.getByTestId('chat-model-select'))
  const menu = await screen.findByTestId('chat-model-menu')
  const row = within(menu)
    .getAllByRole('option')
    .find((option) => option.getAttribute('data-value') === `pi::${modelId}`)
  if (!row) throw new Error(`the picker does not offer ${modelId}`)
  await userEvent.click(row)
  await waitFor(() => expect(screen.queryByTestId('chat-model-menu')).toBeNull())
}

function effort(): string | null {
  return screen.getByTestId('chat-thinking-select').getAttribute('data-value')
}

describe('the effort menu follows the model', () => {
  it('offers only the levels the bound model declared', async () => {
    await mount([{ modelId: 'auto/narrow', thinkingLevels: ['off', 'low'] }])
    expect(await effortOptions()).toEqual(['off', 'low'])
  })

  it('keeps the whole ladder when the model declared nothing', async () => {
    await mount([{ modelId: 'auto/silent', thinkingLevels: [] }])
    expect(await effortOptions()).toEqual(['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'])
  })

  it('keeps the whole ladder for a catalog written before the field existed', async () => {
    await mount([{ modelId: 'auto/legacy' }])
    expect(await effortOptions()).toEqual(['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'])
  })

  it('clamps the chosen level to the next model, walking up the ladder first', async () => {
    await mount([
      { modelId: 'auto/wide', thinkingLevels: ['off', 'medium', 'high', 'max'] },
      { modelId: 'auto/capped', thinkingLevels: ['off', 'high'] },
    ])
    await pickEffort('max')
    expect(effort()).toBe('max')

    await pickModel('auto/capped')
    // `max` does not exist on this model and nothing above it does either, so
    // the nearest rung below is what the next turn may carry.
    await waitFor(() => expect(effort()).toBe('high'))
  })

  it('leaves a still-supported level alone when the model changes', async () => {
    await mount([
      { modelId: 'auto/wide', thinkingLevels: ['off', 'minimal', 'low', 'medium', 'high'] },
      { modelId: 'auto/narrow', thinkingLevels: ['off', 'low'] },
    ])
    await pickEffort('low')
    await pickModel('auto/narrow')
    await waitFor(() => expect(effort()).toBe('low'))
  })
})
