// One file path from an answer, as something the reader can act on.
//
// A left click and a right click both open the same menu: open the file in its
// own application, show it in the file manager, put the file or its path on the
// clipboard. A path is only a new entry point into the system — the page never
// launches a file just because the reader clicked its name.

import { useState } from 'react'
import { fileNameOf } from './fileLinks'
import { PathActionMenu } from './PathActionMenu'

export function FilePathLink({
  path,
  onError,
}: {
  path: string
  /**
   * The host refused one of the menu's actions. The page owns the notice
   * surface, so a failure is reported there rather than swallowed here.
   */
  onError?: (message: string) => void
}) {
  const [at, setAt] = useState<{ x: number; y: number } | null>(null)

  const openMenu = (event: { clientX: number; clientY: number }) => {
    setAt({ x: event.clientX, y: event.clientY })
  }

  return (
    <>
      <button
        type="button"
        className="chat-file-link"
        data-testid="chat-file-link"
        data-path={path}
        // The label is only the file name; the full path is the tooltip and the
        // datum every action uses.
        title={path}
        onClick={(event) => openMenu(event)}
        onContextMenu={(event) => {
          // The file menu is the only menu here: bubbling would let the
          // transcript's text-selection menu open underneath it.
          event.preventDefault()
          event.stopPropagation()
          openMenu(event)
        }}
      >
        {fileNameOf(path)}
      </button>
      {at ? (
        <PathActionMenu
          path={path}
          x={at.x}
          y={at.y}
          onClose={() => setAt(null)}
          onError={onError}
        />
      ) : null}
    </>
  )
}
