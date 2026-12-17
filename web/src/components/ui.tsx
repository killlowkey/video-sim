import { type MouseEvent, type ReactNode, useEffect, useRef, useState } from 'react'
import { AlertCircle, Check, CircleCheck, Copy, X } from 'lucide-react'
import { type Driver, type StatusTone } from '../api'
import { protocolMeta } from '../schema'

export function StatusBadge({ tone, label, pulse = false }: { tone: StatusTone; label: string; pulse?: boolean }) {
  return (
    <span className={`status-pill ${tone}`}>
      <span className={`status-dot${pulse ? ' pulse' : ''}`} aria-hidden="true" />
      <span>{label}</span>
    </span>
  )
}

export function ProtocolTag({ driverId, driver }: { driverId: string; driver?: Driver }) {
  const { label, tone } = protocolMeta(driverId, driver)
  return <span className={`proto-tag ${tone}`}>{label}</span>
}

export function CopyChip({
  value,
  display,
  title,
  prominent = false,
}: {
  value: string
  display?: string
  title?: string
  prominent?: boolean
}) {
  const [copied, setCopied] = useState(false)

  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 1800)
    return () => window.clearTimeout(timer)
  }, [copied])

  async function handleCopy(event: MouseEvent) {
    event.stopPropagation()
    try {
      await navigator.clipboard.writeText(value)
      setCopied(true)
    } catch {
      // Fallback for restricted clipboard contexts
      const input = document.createElement('textarea')
      input.value = value
      input.style.position = 'fixed'
      input.style.opacity = '0'
      document.body.appendChild(input)
      input.select()
      try {
        document.execCommand('copy')
        setCopied(true)
      } finally {
        document.body.removeChild(input)
      }
    }
  }

  return (
    <button
      type="button"
      className={`copy-chip${prominent ? ' prominent' : ''}${copied ? ' copied' : ''}`}
      title={title ?? `复制 ${value}`}
      onClick={e => void handleCopy(e)}
    >
      <code className="copy-value">{display ?? value}</code>
      <span className="copy-icon" aria-hidden="true">
        {copied ? <Check size={13} /> : <Copy size={13} />}
      </span>
      <span className="sr-only">{copied ? '已复制' : '复制'}</span>
    </button>
  )
}

export function Notice({ children, tone = 'error' }: { children: ReactNode; tone?: 'error' | 'info' }) {
  return (
    <div className={`notice ${tone}`} role="alert">
      <AlertCircle size={15} aria-hidden="true" />
      <span>{children}</span>
    </div>
  )
}

export function Modal({
  title,
  onClose,
  busy = false,
  size = 'md',
  children,
}: {
  title: string
  onClose: () => void
  busy?: boolean
  size?: 'sm' | 'md' | 'lg'
  children: ReactNode
}) {
  const dialog = useRef<HTMLDialogElement>(null)

  useEffect(() => {
    const el = dialog.current
    const prev = document.activeElement
    el?.showModal()
    el?.querySelector<HTMLElement>('[data-autofocus]')?.focus()
    return () => {
      el?.close()
      if (prev instanceof HTMLElement && prev.isConnected) prev.focus()
    }
  }, [])

  function handleBackdropClick(event: MouseEvent<HTMLDialogElement>) {
    if (busy) return
    if (event.target === dialog.current) onClose()
  }

  return (
    <dialog
      ref={dialog}
      className={`modal modal-${size}`}
      aria-label={title}
      onClick={handleBackdropClick}
      onCancel={e => {
        e.preventDefault()
        if (!busy) onClose()
      }}
    >
      <div className="modal-card">
        <header className="modal-head">
          <h2>{title}</h2>
          <button
            type="button"
            className="btn-icon"
            aria-label="关闭"
            disabled={busy}
            onClick={onClose}
          >
            <X size={17} />
          </button>
        </header>
        {children}
      </div>
    </dialog>
  )
}

export function Toast({
  text,
  tone = 'success',
  onClose,
}: {
  text: string
  tone?: 'success' | 'error'
  onClose: () => void
}) {
  return (
    <div className={`toast ${tone}`} role="status">
      {tone === 'error' ? <AlertCircle size={16} /> : <CircleCheck size={16} />}
      <span>{text}</span>
      <button type="button" className="btn-icon xs" aria-label="关闭提示" onClick={onClose}>
        <X size={14} />
      </button>
    </div>
  )
}
