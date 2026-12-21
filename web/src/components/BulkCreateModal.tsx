import { type FormEvent, useMemo, useRef, useState } from 'react'
import { ChevronDown, Layers } from 'lucide-react'
import { api, type BulkCreateResult, type Driver, errorMessage, type GbSettings, type MediaFileInfo } from '../api'
import { buildSchemaPayload, type FormErrors, type FormValues, initialFormValues, parseSchemaFields, protocolMeta } from '../schema'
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

const PREFIXES: Record<string, string> = {
  gb28181: '国标相机', onvif: 'ONVIF相机', rtsp: 'RTSP流', itc_nettv: 'ITC设备', rtmp: 'RTMP推流', uniview: '宇视设备',
}
const COUNT_PRESETS = [5, 10, 20, 50]
const PORT_KEYS = ['port', 'rtsp_port', 'local_port']

function bulkDefaults(fields: ReturnType<typeof parseSchemaFields>, driverId: string, gbGlobal?: GbSettings) {
  const defaults = initialFormValues(fields, [], gbGlobal)
  if (driverId === 'gb28181') defaults.device_id = ''
  return defaults
}

function wholeNumber(value: string, min: number, max: number) {
  const n = Number(value)
  return value !== '' && Number.isInteger(n) && n >= min && n <= max ? n : undefined
}

export function BulkCreateModal({
  drivers, existingGbIds, mediaFiles, gbGlobal, defaultDriver, onMediaUploaded, onClose, onCreated,
}: BulkCreateModalProps) {
  const [driverId, setDriverId] = useState(() => drivers.find(d => d.id === defaultDriver)?.id
    ?? drivers.find(d => d.id === 'gb28181')?.id ?? drivers[0]?.id ?? '')
  const driver = drivers.find(d => d.id === driverId)
  const fields = useMemo(() => parseSchemaFields(driver?.config_schema, driverId, gbGlobal).map(field => (
    driverId === 'gb28181' && field.key === 'device_id'
      ? { ...field, required: false, placeholder: '留空自动编号' }
      : field
  )), [driver?.config_schema, driverId, gbGlobal])
  const [namePrefix, setNamePrefix] = useState('')
  const [count, setCount] = useState('10')
  const [startIndex, setStartIndex] = useState('1')
  const [portStep, setPortStep] = useState('1')
  const [drafts, setDrafts] = useState<Record<string, FormValues>>({})
  const defaults = useMemo(() => bulkDefaults(fields, driverId, gbGlobal), [fields, driverId, gbGlobal])
  const values = drafts[driverId] ?? defaults
  const [errors, setErrors] = useState<FormErrors>({})
  const [autoStart, setAutoStart] = useState(false)
  const [busy, setBusy] = useState(false)
  const [submitError, setSubmitError] = useState('')
  const [result, setResult] = useState<BulkCreateResult>()
  const options = useRef<HTMLDetailsElement>(null)

  const placeholderPrefix = PREFIXES[driverId] ?? '模拟设备'
  const effectivePrefix = namePrefix.trim() || placeholderPrefix
  const quantity = wholeNumber(count, 1, 200)
  const first = wholeNumber(startIndex, 0, 99999)
  const showPortStep = quantity !== undefined && quantity > 1 && PORT_KEYS.some(key => Number(values[key]) > 0)
  const step = showPortStep ? wholeNumber(portStep, 0, 1000) : 1
  const invalidPort = step !== undefined && quantity !== undefined && showPortStep
    ? fields.find(field => PORT_KEYS.includes(field.key) && Number(values[field.key]) + step * (quantity - 1) > 65535)
    : undefined
  const last = first !== undefined && quantity !== undefined ? first + quantity - 1 : undefined
  const pad = last !== undefined && last >= 1000 ? 4 : last !== undefined && last >= 100 ? 3 : 2
  const label = (n: number) => `${effectivePrefix}-${String(n).padStart(pad, '0')}`
  const needsConfiguration = fields.some(field => field.required && defaults[field.key] === '')

  function selectDriver(next: string) {
    setDriverId(next)
    setErrors({})
    setSubmitError('')
  }

  async function handleSubmit(event: FormEvent) {
    event.preventDefault()
    if (!driver || busy || result || quantity === undefined || first === undefined || step === undefined || invalidPort) return
    setSubmitError('')
    const { payload, errors: nextErrors } = buildSchemaPayload(fields, values)
    setErrors(nextErrors)
    if (Object.keys(nextErrors).length > 0) {
      if (options.current) options.current.open = true
      return
    }

    setBusy(true)
    try {
      const created = await api.bulkCreate({
        name_prefix: effectivePrefix,
        driver: driver.id,
        count: quantity,
        start_index: first,
        port_step: step,
        config: payload,
        auto_start: autoStart,
      })
      if (created.failed.length > 0) setResult(created)
      else onCreated(created)
    } catch (err) {
      setSubmitError(errorMessage(err))
      if (options.current) options.current.open = true
    } finally {
      setBusy(false)
    }
  }

  if (result) {
    return (
      <Modal title="批量新建结果" onClose={() => onCreated(result)} size="md">
        <div className="modal-body">
          <Notice tone="info">已创建 {result.created.length} 台，启动成功 {result.started} 台，失败 {result.failed.length} 台。</Notice>
          <dl className="kv-list">
            {result.failed.map(item => (
              <div className="kv-row" key={item.id}><dt>{item.name}</dt><dd>{item.error}</dd></div>
            ))}
          </dl>
        </div>
        <footer className="modal-foot">
          <button type="button" className="btn primary" onClick={() => onCreated(result)}>查看设备</button>
        </footer>
      </Modal>
    )
  }

  return (
    <Modal title="批量新建设备" onClose={onClose} busy={busy} size="md">
      <form className="modal-form" onSubmit={handleSubmit} noValidate>
        <div className="modal-body">
          <div className="bulk-grid">
            <div className="field">
              <label htmlFor="bulk-driver">设备协议</label>
              <select id="bulk-driver" disabled={busy} value={driverId} onChange={e => selectDriver(e.target.value)}>
                {drivers.map(item => <option key={item.id} value={item.id}>{protocolMeta(item.id, item).label}</option>)}
              </select>
            </div>
            <div className="field">
              <label htmlFor="bulk-name-prefix">名称前缀</label>
              <input id="bulk-name-prefix" data-autofocus type="text" maxLength={60} disabled={busy}
                value={namePrefix} placeholder={placeholderPrefix} onChange={e => setNamePrefix(e.target.value)} />
            </div>
          </div>
          <div className="field">
            <label htmlFor="bulk-count">设备数量</label>
            <div className="bulk-count-row">
              <input id="bulk-count" type="number" min={1} max={200} step={1} className="mono"
                disabled={busy} value={count} aria-invalid={quantity === undefined} onChange={e => setCount(e.target.value)} />
              <div className="preset-chips" role="group" aria-label="常用数量">
                {COUNT_PRESETS.map(n => (
                  <button key={n} type="button" className={`btn ghost xs${n === quantity ? ' active-chip' : ''}`}
                    aria-pressed={n === quantity} disabled={busy} onClick={() => setCount(String(n))}>{n}</button>
                ))}
              </div>
            </div>
            {quantity === undefined && <span className="field-error">输入 1–200 之间的整数</span>}
          </div>
          {first !== undefined && last !== undefined && (
            <div className="bulk-preview">
              <span className="bulk-preview-label">名称预览</span>
              <span className="mono">{quantity === 1 ? label(first) : `${label(first)} – ${label(last)}`}</span>
            </div>
          )}

          <details key={driverId} ref={options} className="form-disclosure" open={needsConfiguration || undefined}>
            <summary><ChevronDown size={14} /><span>编号与设备配置</span></summary>
            <div className="form-disclosure-body">
              <div className="bulk-grid">
                <div className="field">
                  <label htmlFor="bulk-start-index">起始编号</label>
                  <input id="bulk-start-index" type="number" min={0} max={99999} step={1} className="mono"
                    disabled={busy} value={startIndex} aria-invalid={first === undefined} onChange={e => setStartIndex(e.target.value)} />
                  {first === undefined && <span className="field-error">输入 0–99999 之间的整数</span>}
                </div>
                {showPortStep && (
                  <div className="field">
                    <label htmlFor="bulk-port-step">固定端口步长</label>
                    <input id="bulk-port-step" type="number" min={0} max={1000} step={1} className="mono"
                      disabled={busy} value={portStep} aria-invalid={step === undefined || Boolean(invalidPort)} onChange={e => setPortStep(e.target.value)} />
                    {step === undefined && <span className="field-error">输入 0–1000 之间的整数</span>}
                    {invalidPort && <span className="field-error">{invalidPort.label}递增后超过 65535</span>}
                  </div>
                )}
              </div>
              <SchemaForm key={driverId} fields={fields} values={values} errors={errors} disabled={busy}
                existingGbIds={existingGbIds} mediaFiles={mediaFiles} gbGlobal={gbGlobal} onMediaUploaded={onMediaUploaded}
                onChange={next => {
                  setDrafts(prev => ({ ...prev, [driverId]: next }))
                  setErrors({})
                  setSubmitError('')
                }} />
            </div>
          </details>
          <div className="switch-row">
            <span>创建后启动</span>
            <AppleSwitch checked={autoStart} disabled={busy} label="创建后启动" onChange={setAutoStart} />
          </div>
        </div>
        {submitError && <div className="bulk-submit-error"><Notice>{submitError}</Notice></div>}
        <footer className="modal-foot">
          <button type="button" className="btn secondary" disabled={busy} onClick={onClose}>取消</button>
          <button type="submit" className="btn primary"
            disabled={busy || !driver || quantity === undefined || first === undefined || step === undefined || Boolean(invalidPort)}>
            <Layers size={15} />
            <span>{busy ? '正在创建…' : `${autoStart ? '创建并启动' : '创建'}${quantity === undefined ? '' : ` ${quantity} 台`}`}</span>
          </button>
        </footer>
      </form>
    </Modal>
  )
}
