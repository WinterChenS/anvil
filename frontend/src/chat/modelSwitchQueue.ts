// A model pick made while a turn is running cannot be saved until that turn
// ends: the host refuses to rebind a session with a run in flight, and the
// running turn keeps the model it started on. The pick waits for the end of
// the turn instead of being dropped. Two flows can start the next turn in that
// same moment — the reader's send and the queue draining a message written
// during the turn — and both ask this gate first: the waiting save has to land
// before `session_send` starts, or the next turn would run on the old model.

/** Saves the waiting pick (if any) for a session; resolves once the save settled. */
type FlushPendingModelSwitch = (sessionId: string) => Promise<void>

let flush: FlushPendingModelSwitch | null = null

/** The chat page holds the waiting pick; it registers how to save it. */
export function registerPendingModelSwitch(handler: FlushPendingModelSwitch | null): void {
  flush = handler
}

/**
 * Run before the next turn of a session starts: saves a pick that waited for
 * the previous turn to end. A rejected save is rolled back in the page (picker
 * and toast); the turn then runs on the model the ledger still holds.
 */
export async function flushPendingModelSwitch(sessionId: string): Promise<void> {
  if (!flush) return
  try {
    await flush(sessionId)
  } catch {
    // The page owns the rollback and the failure toast; the caller only waits.
  }
}
