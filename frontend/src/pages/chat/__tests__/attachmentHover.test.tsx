// The composer's picture preview, exercised through the real composer.
//
// `useImageHover` has its own suite for the ways a hover ends. What only the
// composer can show is the chip that disappears: sending clears the attachments
// and removing one unmounts its chip, and a node that is gone never reports
// `mouseleave`. The composer has to close the preview itself or the popover
// stays over the conversation describing a file that is no longer attached.

import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import { ContextChips } from '../ChatPage'
import type { TauriInternals } from '../../../host/tauri'

afterEach(() => cleanup())

/** The smallest host the composer mounts against: one runnable model, no turns. */
function installHost() {
  const internals = {
    invoke: async (command: string) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
        return {
          agents: [
            {
              id: 'default',
              name: 'Default Agent',
              runtimeId: 'pi',
              modelId: 'auto/gpt-5',
              isDefault: true,
              updatedAt: '2026-11-13T00:00:00Z',
            },
          ],
          runtimes: [
            {
              id: 'pi:1',
              runtimeId: 'pi',
              displayName: 'Pi Agent',
              version: '1.5.0',
              installPath: 'C://pi.CMD',
              installSource: 'path',
              configPath: null,
              status: 'available',
              capabilities: {
                models: 'supported',
                tools: 'supported',
                images: 'supported',
                subagents: 'unsupported',
              },
              installed: true,
              detail: '',
            },
          ],
          models: [
            {
              runtimeId: 'pi',
              modelId: 'auto/gpt-5',
              displayName: 'GPT 5',
              origin: 'runtime',
              protocol: 'openai',
              endpoint: null,
              verified: true,
              verifiedAt: '2026-11-13T00:00:00Z',
              isDefault: true,
              enabled: true,
              updatedAt: '2026-11-13T00:00:00Z',
              hasCredential: true,
            },
          ],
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
      if (command === 'save_pasted_image') return 'C://ws//pasted-1700000000000.png'
      if (command === 'read_image_preview') return 'data:image/png;base64,AAA'
      return null
    },
    listen: async () => () => undefined,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals as unknown as TauriInternals,
  })
}

/** Paste one picture into the field, which is how a chip with a path is born. */
function pastePicture(field: HTMLElement) {
  const shot = new File([new Uint8Array([1, 2, 3])], 'image.png', { type: 'image/png' })
  fireEvent.paste(field, {
    clipboardData: {
      items: [{ kind: 'file', type: 'image/png', getAsFile: () => shot }],
    },
  })
}

describe('the composer preview of an attached picture', () => {
  it('closes the preview when the chip it described is removed', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const field = screen.getByTestId('chat-composer')
    await waitFor(() => expect(field).not.toBeDisabled())

    pastePicture(field)
    const chips = await screen.findByTestId('chat-attachments')
    const chip = chips.querySelector<HTMLElement>('.chat-attachment')
    expect(chip).not.toBeNull()

    fireEvent.mouseEnter(chip!)
    await waitFor(() =>
      expect(screen.getByTestId('attachment-image-preview')).toBeInTheDocument(),
    )

    // A click is all the remove button sends: no pointer movement and no leave
    // on a node that is unmounting in the same commit.
    fireEvent.click(chip!.querySelector('button')!)
    expect(screen.queryByTestId('attachment-image-preview')).toBeNull()
  })

  it('previews a picture carried by a sent message on hover', async () => {
    installHost()
    const environment: LanguageEnvironment = {
      initialLanguage: () => 'zh-CN',
      storage: { load: async () => undefined, save: async () => undefined },
      apply: () => undefined,
    }
    render(
      <LanguageProvider environment={environment}>
        <ContextChips
          meta={{ context: [{ kind: 'file', path: 'C:/ws/shot.png', label: 'shot.png' }] }}
        />
      </LanguageProvider>,
    )
    const chip = screen.getByText('shot.png').closest<HTMLElement>('.chat-context-chip')
    expect(chip).not.toBeNull()
    fireEvent.mouseEnter(chip as HTMLElement)
    const preview = await screen.findByTestId('attachment-image-preview')
    expect(preview.querySelector('img')).toHaveAttribute('src', 'data:image/png;base64,AAA')
    fireEvent.mouseLeave(chip as HTMLElement)
    await waitFor(() => expect(screen.queryByTestId('attachment-image-preview')).toBeNull())
  })
})
