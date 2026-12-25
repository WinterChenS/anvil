// Entry of the always-on-top recorder window (`overlay.html`).
//
// Deliberately its own document: the window is 300×64, frameless and
// transparent, so it must not carry the shell, the providers or the router.

import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { LanguageProvider } from '../i18n/LanguageProvider'
import Overlay from './Overlay'
import './overlay.css'

const host = document.getElementById('root')
if (!host) throw new Error('overlay: no #root')
createRoot(host).render(
  <StrictMode>
    <LanguageProvider>
      <Overlay />
    </LanguageProvider>
  </StrictMode>,
)
