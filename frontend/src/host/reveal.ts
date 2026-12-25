// Open an exported file or directory in the system file manager.
//
// Every export surface (settings audit CSV, library export folder, meeting
// recording, chat conversation) writes to a real path. This one helper turns
// that path into the host's `library_reveal` call and reports failures as a
// readable Error, so each page can show the same "could not open folder" copy.
import { invokeHost } from './tauri'

function readableError(error: unknown): string {
  if (typeof error === 'string') {
    const start = error.indexOf('{')
    if (start >= 0) {
      try {
        const parsed = JSON.parse(error.slice(start)) as { code?: string; message?: string }
        if (parsed.message) return parsed.code ? `${parsed.code}: ${parsed.message}` : parsed.message
      } catch {
        // Not the host's JSON shape; keep the raw text.
      }
    }
    return error
  }
  if (error instanceof Error) return error.message
  return String(error)
}

export async function revealExportedPath(path: string): Promise<void> {
  if (!path) throw new Error('no exported path to open')
  try {
    await invokeHost<void>('library_reveal', { path })
  } catch (cause) {
    throw new Error(readableError(cause))
  }
}
