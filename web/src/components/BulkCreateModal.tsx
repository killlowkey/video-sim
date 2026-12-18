import { type FormEvent, useMemo, useRef, useState } from 'react'
import { Layers } from 'lucide-react'
import {
  api,
  type BulkCreateResult,
  type Driver,
  errorMessage,
  type GbSettings,
  type MediaFileInfo,
} from '../api'
import {
  buildSchemaPayload,
  type FormErrors,
  type FormValues,
  initialFormValues,
  parseSchemaFields,
  protocolMeta,
} from '../schema'
import { SchemaForm } from './SchemaForm'
import { AppleSwitch, Modal, Notice } from './ui'

interface BulkCreateModalProps {
  drivers: Driver[]
  existingGbIds: string[]
  mediaFiles: MediaFileInfo[]
  gbGlobal?: GbSettings
  defaultDriver?: string
  onMediaUploaded: (item: MediaFileInfo) => void
  onClose: () => void
  onCreated: (result: BulkCreateResult) => void
}

function driverRank(id: string): number {
  if (id === 'gb28181') return 0
  if (id === 'onvif') return 1
  if (id === 'rtsp') return 2
  if (id === 'itc_nettv') return 3
  if (id === 'rtmp') return 4
  return 10
}

function defaultPrefix(driverId: string): string {
  switch (driverId) {
    case 'gb28181': return '国标相机'
    case 'onvif': return 'ONVIF相机'
    case 'rtsp': return 'RTSP流'
    case 'itc_nettv': return 'ITC设备'
    case 'rtmp': return 'RTMP推流'
    default: return '模拟设备'
  }
}

const COUNT_PRESETS = [5, 10, 20, 50]

export function BulkCreateModal({
  drivers,
  existingGbIds,
  mediaFiles,
  gbGlobal,
  defaultDriver,
  onMediaUploaded,
  onClose,
  onCreated,
}: BulkCreateModalProps) {
  const orderedDrivers = useMemo(
    () => [...drivers].sort((a, b) => driverRank(a.id) - driverRank(b.id) || a.id.localeCompare(b.id)),
    [drivers],
  )

  const initialDriverId = defaultDriver && orderedDrivers.some(d => d.id === defaultDriver)
    ? defaultDriver
    : orderedDrivers[0]?.id ?? ''

  const [driverId, setDriverId] = useState(initialDriverId)
  const driver = orderedDrivers.find(d => d.id === driverId)
  const fields = useMemo(() => parseSchemaFields(driver?.config_schema), [driver?.config_schema])

  const [namePrefix, setNamePrefix] = useState('')
  const [count, setCount] = useState('10')
  const [startIndex, setStartIndex] = useState('1')
  const [portStep, setPortStep] = useState('1')
  const [values, setValues] = useState<FormValues>(() => initialFormValues(fields))
  const [errors, setErrors] = useState<FormErrors>({})
  const [autoStart, setAutoStart] = useState(false)
  const [busy, setBusy] = useState(false)
  const [submitError, setSubmitError] = useState('')
  const bodyRef = useRef<HTMLDivElement>(null)

  const placeholderPrefix = defaultPrefix(driverId)

  function selectDriver(nextId: string) {
    setDriverId(nextId)
    const nextDriver = orderedDrivers.find(d => d.id === nextId)
    const nextFields = parseSchemaFields(nextDriver?.config_schema)
    setValues(initialFormValues(nextFields))
    setErrors({})
    setSubmitError('')
    bodyRef.current?.scrollTo({ top: 0 })
  }

  const parsedCount = Math.max(1, Math.min(200, Number.parseInt(count, 10) || 1))
  const parsedStart = Math.max(1, Number.parseInt(startIndex, 10) || 1)
  const effectivePrefix = namePrefix.trim() || placeholderPrefix
  const lastNum = parsedStart + parsedCount - 1
  const padWidth = lastNum >= 1000 ? 4 : lastNum >= 100 ? 3 : 2
  const firstLabel = `${effectivePrefix}-${String(parsedStart).padStart(padWidth, '0')}`
  const lastLabel = `${effectivePrefix}-${String(lastNum).padStart(padWidth, '0')}`

  async function handleSubmit(event: FormEvent) {
    event.preventDefault()
    if (!driver || busy) return
    setSubmitError('')

    const n = Number.parseInt(count, 10)
    if (!Number.isFinite(n) || n < 1 || n > 200) {
      setSubmitError('批量创建数量须在 1–200 之间')
      return
    }
    const startIdx = Number.parseInt(startIndex, 10)
    if (!Number.isFinite(startIdx) || startIdx < 0) {
      setSubmitError('起始编号须为非负整数')
      return
    }
    const step = Number.parseInt(portStep, 10)
    if (!Number.isFinite(step) || step < 0 || step > 1000) {
      setSubmitError('端口步进须在 0–1000 之间')
      return
    }

    // For GB28181 bulk creation, allow leaving device_id blank so backend auto-generates unique 20-digit IDs
    const validationValues = { ...values }
    if (driver.id === 'gb28181' && !String(validationValues.device_id ?? '').trim()) {
      validationValues.device_id = `3402000000132${String(startIdx).padStart(7, '0')}`
    }

    const { payload, errors: nextErrors } = buildSchemaPayload(fields, validationValues)
    if (driver.id === 'gb28181' && !String(values.device_id ?? '').trim()) {
      delete payload.device_id
    }
    setErrors(nextErrors)
    if (Object.keys(nextErrors).length > 0) return

    setBusy(true)
    try {
      const result = await api.bulkCreate({
        name_prefix: effectivePrefix,
        driver: driver.id,
        count: n,
        start_index: startIdx,
        port_step: step,
        config: payload,
        auto_start: autoStart,
      })
      onCreated(result)
    } catch (err) {
      setSubmitError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal title="批量生成设备" onClose={onClose} busy={busy} size="lg">
      <form className="modal-form" onSubmit={handleSubmit} noValidate>
        <div ref={bodyRef} className="modal-body">
          <div className="field">
            <label>协议</label>
            <div className="proto-picker" role="radiogroup" aria-label="协议">
              {orderedDrivers.map(item => {
                const visual = protocolMeta(item.id, item)
                const active = item.id === driverId
                return (
                  <button
                    key={item.id}
                    type="button"
                    role="radio"
                    aria-checked={active}
                    disabled={busy}
                    className={`proto-option${active ? ' active' : ''}`}
                    onClick={() => selectDriver(item.id)}
                  >
                    <span className={`proto-dot ${visual.tone}`} aria-hidden="true" />
                    <span>{visual.label}</span>
                  </button>
                )
              })}
            </div>
          </div>

          <div className="bulk-grid">
            <div className="field">
              <label htmlFor="bulk-name-prefix">名称前缀</label>
              <input
                id="bulk-name-prefix"
                data-autofocus
                type="text"
                maxLength={60}
                disabled={busy}
                value={namePrefix}
                placeholder={placeholderPrefix}
                onChange={e => setNamePrefix(e.target.value)}
              />
            </div>

            <div className="field">
              <label htmlFor="bulk-count">生成数量 (1–200)</label>
              <div className="bulk-count-row">
                <input
                  id="bulk-count"
                  type="number"
                  min={1}
                  max={200}
                  step={1}
                  className="mono"
                  disabled={busy}
                  value={count}
                  onChange={e => setCount(e.target.value)}
                />
                <div className="preset-chips">
                  {COUNT_PRESETS.map(n => (
                    <button
                      key={n}
                      type="button"
                      className={`btn ghost xs${String(n) === count ? ' active-chip' : ''}`}
                      disabled={busy}
                      onClick={() => setCount(String(n))}
                    >
                      {n}
                    </button>
                  ))}
                </div>
              </div>
            </div>

            <div className="field">
              <label htmlFor="bulk-start-index">起始编号</label>
              <input
                id="bulk-start-index"
                type="number"
                min={0}
                max={99999}
                step={1}
                className="mono"
                disabled={busy}
                value={startIndex}
                onChange={e => setStartIndex(e.target.value)}
              />
            </div>

            <div className="field">
              <label htmlFor="bulk-port-step">固定端口步进（0=不递增）</label>
              <input
                id="bulk-port-step"
                type="number"
                min={0}
                max={1000}
                step={1}
                className="mono"
                disabled={busy}
                value={portStep}
                onChange={e => setPortStep(e.target.value)}
              />
            </div>
          </div>

          <div className="bulk-preview">
            <span className="bulk-preview-label">预览</span>
            <span className="mono">
              {parsedCount === 1 ? firstLabel : `${firstLabel} ～ ${lastLabel}`}
            </span>
            <span className="cell-muted">
              （共 {parsedCount} 台{driverId === 'gb28181' ? ' · 20 位国标编码自动递增' : ' · 端口填 0 时启动自动分配'}）
            </span>
          </div>

          <SchemaForm
            fields={fields}
            values={values}
            errors={errors}
            disabled={busy}
            existingGbIds={existingGbIds}
            mediaFiles={mediaFiles}
            gbGlobal={gbGlobal}
            onMediaUploaded={onMediaUploaded}
            onChange={next => {
              setValues(next)
              if (Object.keys(errors).length) setErrors({})
            }}
          />

          <div className="switch-row">
            <span>生成后立即启动全部设备</span>
            <AppleSwitch
              checked={autoStart}
              disabled={busy}
              label="生成后立即启动全部设备"
              onChange={setAutoStart}
            />
          </div>

          {submitError && <Notice>{submitError}</Notice>}
        </div>

        <footer className="modal-foot">
          <button type="button" className="btn secondary" disabled={busy} onClick={onClose}>
            取消
          </button>
          <button type="submit" className="btn primary" disabled={busy || !driver}>
            <Layers size={15} />
            <span>{busy ? '生成中…' : autoStart ? `批量生成并启动 (${parsedCount})` : `批量生成 (${parsedCount})`}</span>
          </button>
        </footer>
      </form>
    </Modal>
  )
}
