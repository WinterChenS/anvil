import type { ReactNode } from 'react'

export function Card({
  title,
  sub,
  actions,
  children,
  testId,
}: {
  title: string
  sub?: string
  actions?: ReactNode
  children: ReactNode
  testId?: string
}) {
  return (
    <div className="card" data-testid={testId}>
      <div className="card-head">
        <h3>{title}</h3>
        {sub ? <span className="card-head-sub">{sub}</span> : null}
        {actions ? <div className="st-card-actions">{actions}</div> : null}
      </div>
      {children}
    </div>
  )
}

export function Empty({ text, testId }: { text: string; testId?: string }) {
  return (
    <div className="st-empty" data-testid={testId}>
      {text}
    </div>
  )
}
