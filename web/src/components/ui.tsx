import { type MouseEvent, type ReactNode, useEffect, useMemo, useRef, useState } from 'react'
import { AlertCircle, Check, ChevronLeft, ChevronRight, CircleCheck, Copy, Plus, Search, X } from 'lucide-react'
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
  return (
    <span className={`proto-tag ${tone}`}>
      <span className={`proto-dot ${tone}`} aria-hidden="true" />
      <span>{label}</span>
    </span>
  )
}

export function AppleSwitch({
  checked,
  pending = false,
  disabled = false,
  label,
  onChange,
}: {
  checked: boolean
  pending?: boolean
  disabled?: boolean
  label: string
  onChange: (next: boolean) => void
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      className={`apple-switch${pending ? ' pending' : checked ? ' checked' : ''}`}
      onClick={e => {
        e.stopPropagation()
        onChange(!checked)
      }}
    >
      <span className="apple-switch-thumb" aria-hidden="true" />
    </button>
  )
}

export interface SegmentedOption<T extends string> {
  value: T
  label: string
  count?: number
}

export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  disabled = false,
}: {
  options: Array<SegmentedOption<T>>
  value: T
  onChange: (next: T) => void
  ariaLabel: string
  disabled?: boolean
}) {
  return (
    <div className="segmented" role="tablist" aria-label={ariaLabel}>
      {options.map(opt => {
        const active = opt.value === value
        return (
          <button
            key={opt.value}
            type="button"
            role="tab"
            aria-selected={active}
            disabled={disabled}
            className={`segmented-item${active ? ' active' : ''}`}
            onClick={() => onChange(opt.value)}
          >
            <span>{opt.label}</span>
            {opt.count !== undefined && <span className="seg-count">{opt.count}</span>}
          </button>
        )
      })}
    </div>
  )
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
    const timer = window.setTimeout(() => setCopied(false), 1600)
    return () => window.clearTimeout(timer)
  }, [copied])

  async function handleCopy(event: MouseEvent) {
    event.stopPropagation()
    try {
      await navigator.clipboard.writeText(value)
      setCopied(true)
    } catch {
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
      title={title ?? value}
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

export function SearchInput({
  value,
  onChange,
  placeholder,
  ariaLabel,
  compact = false,
}: {
  value: string
  onChange: (next: string) => void
  placeholder: string
  ariaLabel?: string
  compact?: boolean
}) {
  const inputRef = useRef<HTMLInputElement>(null)
  return (
    <label className={`search-field${compact ? ' compact' : ''}`}>
      <Search size={compact ? 13 : 14} aria-hidden="true" />
      <input
        ref={inputRef}
        type="search"
        aria-label={ariaLabel ?? placeholder}
        placeholder={placeholder}
        value={value}
        onChange={e => onChange(e.target.value)}
        onKeyDown={e => {
          if (e.key === 'Escape' && value) {
            e.preventDefault()
            onChange('')
          }
        }}
      />
      {value && (
        <button
          type="button"
          className="search-clear-btn"
          aria-label="清空搜索"
          onClick={() => {
            onChange('')
            inputRef.current?.focus()
          }}
        >
          <X size={compact ? 11 : 12} />
        </button>
      )}
    </label>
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
  const backdropPress = useRef(false)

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

  function handleBackdropMouseDown(event: MouseEvent<HTMLDialogElement>) {
    backdropPress.current = event.target === dialog.current
  }

  function handleBackdropClick(event: MouseEvent<HTMLDialogElement>) {
    const shouldClose = backdropPress.current && event.target === dialog.current
    backdropPress.current = false
    if (busy) return
    if (shouldClose) onClose()
  }

  return (
    <dialog
      ref={dialog}
      className={`modal modal-${size}`}
      aria-label={title}
      onMouseDown={handleBackdropMouseDown}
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
            className="btn-icon sm"
            aria-label="关闭"
            disabled={busy}
            onClick={onClose}
          >
            <X size={16} />
          </button>
        </header>
        {children}
      </div>
    </dialog>
  )
}

function buildPageButtons(current: number, total: number): Array<number | 'ellipsis'> {
  if (total <= 7) return Array.from({ length: total }, (_, i) => i + 1)
  const out: Array<number | 'ellipsis'> = [1]
  const start = Math.max(2, current - 1)
  const end = Math.min(total - 1, current + 1)
  if (start > 2) out.push('ellipsis')
  for (let p = start; p <= end; p++) out.push(p)
  if (end < total - 1) out.push('ellipsis')
  out.push(total)
  return out
}

export function PaginationBar({
  total,
  unit = '条',
  page,
  pageSize,
  totalPages,
  pageSizeOptions = [10, 20, 50, 100],
  onPageChange,
  onPageSizeChange,
}: {
  total: number
  unit?: string
  page: number
  pageSize: number
  totalPages?: number
  pageSizeOptions?: number[]
  onPageChange: (nextPage: number) => void
  onPageSizeChange: (nextSize: number) => void
}) {
  const safeTotalPages = Math.max(1, totalPages ?? Math.ceil(total / Math.max(1, pageSize)))
  const safePage = Math.min(Math.max(1, page), safeTotalPages)

  return (
    <div className="pagination" aria-label="分页">
      <div className="pagination-left">
        <span className="tnum">共 {total} {unit}</span>
        <select
          aria-label="每页条数"
          className="page-size"
          value={pageSize}
          onChange={e => onPageSizeChange(Number(e.target.value))}
        >
          {pageSizeOptions.map(n => (
            <option key={n} value={n}>{n} / 页</option>
          ))}
        </select>
      </div>

      <div className="pagination-pages">
        <button
          type="button"
          className="btn-icon sm"
          aria-label="上一页"
          disabled={safePage <= 1}
          onClick={() => onPageChange(Math.max(1, safePage - 1))}
        >
          <ChevronLeft size={15} />
        </button>

        {buildPageButtons(safePage, safeTotalPages).map((entry, idx) =>
          entry === 'ellipsis' ? (
            <span key={`e-${idx}`} className="cell-muted" style={{ padding: '0 4px' }}>…</span>
          ) : (
            <button
              key={entry}
              type="button"
              className={`page-btn${entry === safePage ? ' active' : ''}`}
              aria-current={entry === safePage ? 'page' : undefined}
              onClick={() => onPageChange(entry)}
            >
              {entry}
            </button>
          ),
        )}

        <button
          type="button"
          className="btn-icon sm"
          aria-label="下一页"
          disabled={safePage >= safeTotalPages}
          onClick={() => onPageChange(Math.min(safeTotalPages, safePage + 1))}
        >
          <ChevronRight size={15} />
        </button>
      </div>
    </div>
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
      {tone === 'error' ? <AlertCircle size={15} /> : <CircleCheck size={15} />}
      <span>{text}</span>
      <button type="button" className="btn-icon" aria-label="关闭" onClick={onClose}>
        <X size={13} />
      </button>
    </div>
  )
}

export interface CommandItem {
  id: string
  label: string
  tag?: string
  icon?: ReactNode
  keywords?: string
  onSelect: () => void
}

export function CommandPalette({
  open,
  items,
  onClose,
}: {
  open: boolean
  items: CommandItem[]
  onClose: () => void
}) {
  const [query, setQuery] = useState('')
  const [activeIndex, setActiveIndex] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)
  const listRef = useRef<HTMLDivElement>(null)
  const overlayPress = useRef(false)

  useEffect(() => {
    if (open) {
      setQuery('')
      setActiveIndex(0)
      requestAnimationFrame(() => inputRef.current?.focus())
    }
  }, [open])

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return items
    return items.filter(item =>
      item.label.toLowerCase().includes(q)
      || (item.tag && item.tag.toLowerCase().includes(q))
      || (item.keywords && item.keywords.toLowerCase().includes(q)),
    )
  }, [items, query])

  useEffect(() => {
    setActiveIndex(0)
  }, [query])

  useEffect(() => {
    if (!open) return
    const activeEl = listRef.current?.children[activeIndex] as HTMLElement | undefined
    activeEl?.scrollIntoView({ block: 'nearest' })
  }, [open, activeIndex, filtered.length])

  if (!open) return null

  return (
    <div
      className="spotlight-overlay"
      role="dialog"
      aria-modal="true"
      aria-label="快速跳转"
      onMouseDown={e => {
        overlayPress.current = e.target === e.currentTarget
      }}
      onClick={e => {
        const shouldClose = overlayPress.current && e.target === e.currentTarget
        overlayPress.current = false
        if (shouldClose) onClose()
      }}
    >
      <div className="spotlight-panel">
        <div className="spotlight-input-row">
          <Search size={18} />
          <input
            ref={inputRef}
            type="text"
            placeholder="搜索页面、设备或操作"
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Escape') {
                e.preventDefault()
                onClose()
              } else if (e.key === 'ArrowDown') {
                e.preventDefault()
                setActiveIndex(i => (filtered.length ? (i + 1) % filtered.length : 0))
              } else if (e.key === 'ArrowUp') {
                e.preventDefault()
                setActiveIndex(i => (filtered.length ? (i - 1 + filtered.length) % filtered.length : 0))
              } else if (e.key === 'Enter' && filtered[activeIndex]) {
                e.preventDefault()
                filtered[activeIndex].onSelect()
                onClose()
              }
            }}
          />
          <button type="button" className="btn-icon sm" aria-label="关闭" onClick={onClose}>
            <X size={15} />
          </button>
        </div>

        <div ref={listRef} className="spotlight-list">
          {filtered.length === 0 ? (
            <div className="empty-box" style={{ padding: '28px 16px' }}>
              <span className="cell-muted">无匹配项</span>
            </div>
          ) : (
            filtered.map((item, idx) => (
              <button
                key={item.id}
                type="button"
                className={`spotlight-item${idx === activeIndex ? ' active' : ''}`}
                onMouseEnter={() => setActiveIndex(idx)}
                onClick={() => {
                  item.onSelect()
                  onClose()
                }}
              >
                <span className="spotlight-item-left">
                  {item.icon ?? <Plus size={15} />}
                  <span>{item.label}</span>
                </span>
                {item.tag && <span className="sub-tag">{item.tag}</span>}
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  )
}
