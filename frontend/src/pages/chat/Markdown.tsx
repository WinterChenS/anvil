import {
  Children,
  createContext,
  isValidElement,
  useContext,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { useI18n } from '../../i18n/LanguageProvider'
import { invokeHost, isTauriHost } from '../../host/tauri'
import { copyText } from './copyText'
import { FilePathLink } from './FilePathLink'
import { findFilePaths } from './fileLinks'

/** Stable plugin list: a new array on each render re-parses the whole tree. */
const REMARK_PLUGINS = [remarkGfm]

/** Code inside a fenced block is code, never a file chip. */
const InCodeBlock = createContext(false)

/**
 * A single inline-code path, or null when the span is ordinary code.
 *
 * A model often writes the file it produced in backticks: `` `C:\...\note.html` ``.
 * That arrives from Markdown as a `<code>` element, not a text node, so the
 * answer's path scanner never saw it. An inline span that is *only* an absolute
 * file path is exactly the same thing as a bare path in prose; surrounding it in
 * backticks should not make it dead text. Anything with other words or a command
 * in it stays code. Fenced blocks are handled by the context above.
 */
function inlineCodePath(children: ReactNode): string | null {
  const raw = textOf(children).trim()
  if (!raw || /[\r\n]/.test(raw)) return null
  const probe = `\`${raw}\``
  const hits = findFilePaths(probe)
  if (hits.length !== 1 || hits[0].start !== 0 || hits[0].end !== probe.length) return null
  return hits[0].path
}

/**
 * `[n]` markers in an agent message become buttons that open the sources pane.
 *
 * The count comes from the same rail read that produced the numbers, so a
 * bracket whose number has no source stays literal text: linking to a source
 * that does not exist would be worse than showing the bracket.
 */
export function renderCites(text: string, sources: number, onCite: () => void): ReactNode {
  if (sources === 0 || !text.includes('[')) return text
  const nodes: ReactNode[] = []
  const pattern = /\[(\d{1,3})\]/g
  let cursor = 0
  let match: RegExpExecArray | null = pattern.exec(text)
  while (match !== null) {
    const number = Number(match[1])
    if (number >= 1 && number <= sources) {
      if (match.index > cursor) nodes.push(text.slice(cursor, match.index))
      nodes.push(
        <button
          key={`${number}-${match.index}`}
          type="button"
          className="chat-cite"
          data-testid="chat-cite"
          data-number={number}
          aria-label={`[${number}]`}
          onClick={() => {
            console.log('CITE_CLICK')
            onCite()
          }}
        >
          {number}
        </button>,
      )
      cursor = match.index + match[0].length
    }
    match = pattern.exec(text)
  }
  if (nodes.length === 0) return text
  if (cursor < text.length) nodes.push(text.slice(cursor))
  return <>{nodes}</>
}

/** Markdown children are strings mixed with elements; only strings can hold a cite. */
function withCites(children: ReactNode, sources: number, onCite: () => void): ReactNode {
  if (sources === 0) return children
  return Children.map(children, (child) =>
    typeof child === 'string' && child.includes('[') ? renderCites(child, sources, onCite) : child,
  )
}

/**
 * Split the strings of a Markdown paragraph into text and file-path chips.
 *
 * Only strings are looked at, which is what keeps a fenced block out of this: a
 * path inside `<pre><code>` is code the reader wants to read, not a file the
 * turn produced. The same is true of inline code.
 */
function withFileLinks(
  children: ReactNode,
  onOpenPath: (path: string) => void,
  onError: (message: string) => void,
): ReactNode {
  return Children.map(children, (child) => {
    if (typeof child !== 'string') return child
    const hits = findFilePaths(child)
    if (hits.length === 0) return child
    const nodes: ReactNode[] = []
    let cursor = 0
    for (const hit of hits) {
      if (hit.start > cursor) nodes.push(child.slice(cursor, hit.start))
      nodes.push(
        <FilePathLink
          key={`${hit.path}-${hit.start}`}
          path={hit.path}
          onPreview={onOpenPath}
          onError={onError}
        />,
      )
      cursor = hit.end
    }
    if (cursor < child.length) nodes.push(child.slice(cursor))
    return nodes
  })
}

/** Plain text of a React subtree, used by the code-block copy button. */
function textOf(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(textOf).join('')
  if (isValidElement<{ children?: ReactNode }>(node)) return textOf(node.props.children)
  return ''
}

/**
 * The conversation transcript is Markdown, not flat text. `react-markdown`
 * builds React elements (never `innerHTML`) and `remark-gfm` adds tables,
 * task lists, strikethrough and autolinks. Raw HTML in a model reply stays
 * inert and `javascript:` URLs are dropped by the default URL transform.
 */
export function Markdown({
  text,
  sources = 0,
  onCite,
  onOpenPath,
  onPathError,
}: {
  text: string
  sources?: number
  onCite?: () => void
  /** Called when the reader clicks a file path the preview pane can draw. */
  onOpenPath?: (path: string) => void
  /** A path's menu action was refused; the page shows the notice. */
  onPathError?: (message: string) => void
}) {
  // The transcript re-renders whenever the rail, a tool card or a reasoning
  // block updates. A fresh component map on every render made react-markdown
  // rebuild its subtree, which detached a `[n]` button exactly as it was being
  // clicked. The map is keyed on `sources` only and reads the callback through
  // a ref, so the generated DOM survives unrelated parent renders.
  const citeRef = useRef(onCite)
  citeRef.current = onCite
  const openPathRef = useRef(onOpenPath)
  openPathRef.current = onOpenPath
  const pathErrorRef = useRef(onPathError)
  pathErrorRef.current = onPathError

  const components = useMemo<Components>(() => {
    const cite = (children: ReactNode) => {
      const open = openPathRef.current
      const linked = open
        ? withFileLinks(children, open, (message) => pathErrorRef.current?.(message))
        : children
      // Cites last: the chips this just built are elements, so the text left
      // between them is still where a `[n]` marker can be.
      return withCites(linked, sources, () => citeRef.current?.())
    }
    return {
      p: ({ children }) => <p>{cite(children)}</p>,
      h1: ({ children }) => <h1>{cite(children)}</h1>,
      h2: ({ children }) => <h2>{cite(children)}</h2>,
      h3: ({ children }) => <h3>{cite(children)}</h3>,
      h4: ({ children }) => <h4>{cite(children)}</h4>,
      h5: ({ children }) => <h5>{cite(children)}</h5>,
      h6: ({ children }) => <h6>{cite(children)}</h6>,
      li: ({ children }) => <li>{cite(children)}</li>,
      strong: ({ children }) => <strong>{cite(children)}</strong>,
      em: ({ children }) => <em>{cite(children)}</em>,
      del: ({ children }) => <del>{cite(children)}</del>,
      td: ({ children }) => <td>{cite(children)}</td>,
      th: ({ children }) => <th>{cite(children)}</th>,
      blockquote: ({ children }) => <blockquote>{cite(children)}</blockquote>,
      a: ({ href, children }) => {
        // In the desktop host, `_blank` is a navigation the webview swallows —
        // the link looked dead. Ask the host to open it in the reader's own
        // browser. In a plain browser/test the normal anchor still works.
        const external = isTauriHost() && href && /^https?:\/\//i.test(href)
        return (
          <a
            href={href}
            target="_blank"
            rel="noreferrer noopener"
            onClick={
              external
                ? (event) => {
                    event.preventDefault()
                    void invokeHost('open_external', { url: href }).catch(() => undefined)
                  }
                : undefined
            }
          >
            {cite(children)}
          </a>
        )
      },
      code: ({ className, children }) => (
        <InlineCode className={className} openPath={openPathRef} pathError={pathErrorRef}>
          {children}
        </InlineCode>
      ),
      img: ({ src, alt }) => (
        <img src={typeof src === 'string' ? src : undefined} alt={alt ?? ''} loading="lazy" />
      ),
      table: ({ children }) => (
        <div className="chat-table-wrap">
          <table>{children}</table>
        </div>
      ),
      pre: ({ children }) => <CodeBlock>{children}</CodeBlock>,
    }
  }, [sources])

  return (
    <ReactMarkdown remarkPlugins={REMARK_PLUGINS} components={components}>
      {text}
    </ReactMarkdown>
  )
}

/** One inline code span: a path becomes the same chip as a bare path. */
function InlineCode({
  className,
  openPath,
  pathError,
  children,
}: {
  className?: string
  openPath: { current: ((path: string) => void) | undefined }
  pathError: { current: ((message: string) => void) | undefined }
  children: ReactNode
}) {
  const inBlock = useContext(InCodeBlock)
  const path = !inBlock && !className ? inlineCodePath(children) : null
  if (!path) return <code className={className}>{children}</code>
  return (
    <FilePathLink
      path={path}
      onPreview={(target) => openPath.current?.(target)}
      onError={(message) => pathError.current?.(message)}
    />
  )
}

/** A fenced block with its language and a copy button, instead of a bare <pre>. */
function CodeBlock({ children }: { children: ReactNode }) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const code = Children.toArray(children)[0]
  const className = isValidElement<{ className?: string }>(code) ? code.props.className ?? '' : ''
  const language = /language-([\w+-]+)/.exec(className)?.[1] ?? ''
  const body = textOf(children)

  const copy = () => {
    void copyText(body).then((ok) => {
      if (!ok) return
      setCopied(true)
      window.setTimeout(() => setCopied(false), 1600)
    })
  }

  return (
    <div className="chat-code-block" data-language={language || 'text'}>
      <div className="chat-code-head">
        <span className="chat-code-lang">{language || 'text'}</span>
        <button type="button" className="chat-code-copy" onClick={copy} aria-label={t('chat.markdown.copy')}>
          {copied ? t('chat.markdown.copied') : t('chat.markdown.copy')}
        </button>
      </div>
      <pre>
        <InCodeBlock.Provider value={true}>{children}</InCodeBlock.Provider>
      </pre>
    </div>
  )
}
