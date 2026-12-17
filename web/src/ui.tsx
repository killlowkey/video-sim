import { type ReactNode, useEffect, useRef } from 'react'
import { AlertCircle, CircleDot, Database, LoaderCircle, X } from 'lucide-react'
import { isObject, jsonText } from './api'

export function PageTitle({ title, description, actions }: { title: string; description: string; actions?: ReactNode }) {
  return <div className="page-title"><div><h1>{title}</h1><p>{description}</p></div>{actions && <div className="page-actions">{actions}</div>}</div>
}

export function Badge({ tone = 'muted', children }: { tone?: string; children: ReactNode }) {
  return <span className={`badge ${tone}`}><CircleDot size={12} aria-hidden="true" />{children}</span>
}

export function Notice({ children }: { children: ReactNode }) {
  return <div className="notice" role="alert"><AlertCircle size={17} aria-hidden="true" /><span>{children}</span></div>
}

export function Empty({ title, description, children, loading = false }: { title: string; description: string; children?: ReactNode; loading?: boolean }) {
  return <div className="empty" role={loading ? 'status' : undefined}>
    <span className="empty-icon">{loading ? <LoaderCircle className="spin" size={22} /> : <Database size={22} />}</span>
    <strong>{title}</strong><p>{description}</p>{children}
  </div>
}

export function Modal({ title, children, onClose, busy = false }: { title: string; children: ReactNode; onClose: () => void; busy?: boolean }) {
  const dialog = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const element = dialog.current
    const previous = document.activeElement
    element?.showModal()
    element?.querySelector<HTMLElement>('[data-dialog-focus]')?.focus()
    return () => {
      element?.close()
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus()
    }
  }, [])
  return <dialog className="dialog" ref={dialog} aria-label={title} onCancel={event => {
    event.preventDefault()
    if (!busy) onClose()
  }}>
    <header className="dialog-header"><h2>{title}</h2><button type="button" className="icon-button" aria-label="关闭" disabled={busy} onClick={onClose}><X size={19} /></button></header>
    {children}
  </dialog>
}

export function JsonBlock({ value }: { value: unknown }) {
  return <pre className="json" tabIndex={0}><code>{jsonText(value)}</code></pre>
}

export function Schema({ schema, label }: { schema: unknown; label: string }) {
  if (schema == null) return <p className="muted-text">该驱动未提供{label}。</p>
  const properties = isObject(schema) && isObject(schema.properties) ? Object.entries(schema.properties) : []
  const required = isObject(schema) && Array.isArray(schema.required) ? schema.required : []
  return <details className="schema">
    <summary>{label}{properties.length > 0 && <span>{properties.length} 个字段</span>}</summary>
    {properties.length > 0 && <dl className="schema-fields">{properties.map(([key, property]) => {
      const type = isObject(property) && (typeof property.type === 'string' || Array.isArray(property.type)) ? String(property.type) : ''
      const description = isObject(property) && typeof property.description === 'string' ? property.description : ''
      return <div key={key}><dt><code>{key}</code>{required.includes(key) && <small>必填</small>}</dt><dd>{[type, description].filter(Boolean).join(' / ') || '见原始 Schema'}</dd></div>
    })}</dl>}
    <JsonBlock value={schema} />
  </details>
}
