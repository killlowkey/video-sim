import { type FormEvent, useMemo, useRef, useState } from 'react'
import { Plus } from 'lucide-react'
import {
  api,
  type Device,
  type DeviceState,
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
  suggestDeviceName,
} from '../schema'
import { SchemaForm } from './SchemaForm'
import { AppleSwitch, Modal, Notice } from './ui'

interface DeviceModalProps {
  drivers: Driver[]
  existingCountByDriver: Record<string, number>
  existingGbIds: string[]
  mediaFiles: MediaFileInfo[]
  gbGlobal?: GbSettings
  defaultDriver?: string
  onMediaUploaded: (item: MediaFileInfo) => void
  onClose: () => void
  onCreated: (result: { device: Device; state?: DeviceState; startError?: string }) => void
}

function driverRank(id: string): number {
  if (id === 'gb28181') return 0
  if (id === 'onvif') return 1
  if (id === 'rtsp') return 2
  if (id === 'itc_nettv') return 3
  return 10
}

export function DeviceModal({
  drivers,
  existingCountByDriver,
  existingGbIds,
  mediaFiles,
  gbGlobal,
  defaultDriver,
  onMediaUploaded,
  onClose,
  onCreated,
}: DeviceModalProps) {
  const orderedDrivers = useMemo(
    () => [...drivers].sort((a, b) => driverRank(a.id) - driverRank(b.id) || a.id.localeCompare(b.id)),
    [drivers],
  )

  const initialDriverId = defaultDriver && orderedDrivers.some(d => d.id === defaultDriver)
    ? defaultDriver
    : orderedDrivers[0]?.id ?? ''

  const [driverId, setDriverId] = useState(initialDriverId)
  const driver = orderedDrivers.find(d => d.id === driverId)
  const fields = useMemo(
    () => parseSchemaFields(driver?.config_schema, driver?.id, gbGlobal),
    [driver, gbGlobal],
  )

  const [name, setName] = useState('')
  const [values, setValues] = useState<FormValues>(() => initialFormValues(fields, existingGbIds, gbGlobal))
  const [errors, setErrors] = useState<FormErrors>({})
  const [autoStart, setAutoStart] = useState(true)
  const [busy, setBusy] = useState(false)
  const [submitError, setSubmitError] = useState('')
  const bodyRef = useRef<HTMLDivElement>(null)

  const placeholderName = useMemo(
    () => suggestDeviceName(driverId, existingCountByDriver[driverId] ?? 0, driver),
    [driverId, existingCountByDriver, driver],
  )

  function selectDriver(nextId: string) {
    if (nextId === driverId || busy) return
    const nextDriver = orderedDrivers.find(d => d.id === nextId)
    const nextFields = parseSchemaFields(nextDriver?.config_schema, nextDriver?.id, gbGlobal)
    setDriverId(nextId)
    setValues(initialFormValues(nextFields, existingGbIds, gbGlobal))
    setErrors({})
    setSubmitError('')
    bodyRef.current?.scrollTo({ top: 0 })
  }

  async function handleSubmit(event: FormEvent) {
    event.preventDefault()
    if (busy || !driver) return

    setSubmitError('')
    const trimmedName = name.trim() || placeholderName
    const { payload, errors: nextErrors } = buildSchemaPayload(fields, values)
    setErrors(nextErrors)
    if (Object.keys(nextErrors).length > 0) return

    setBusy(true)
    try {
      const created = await api.create({
        name: trimmedName,
        driver: driver.id,
        config: payload,
      })

      if (autoStart) {
        try {
          const started = await api.start(created.id)
          onCreated({ device: created, state: started })
          return
        } catch (err) {
          onCreated({ device: created, startError: errorMessage(err) })
          return
        }
      }

      onCreated({ device: created })
    } catch (err) {
      setSubmitError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal title="新建设备" onClose={onClose} busy={busy} size="lg">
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

          <div className="field">
            <label htmlFor="device-name-input">设备名称</label>
            <input
              id="device-name-input"
              data-autofocus
              type="text"
              maxLength={80}
              disabled={busy}
              value={name}
              placeholder={placeholderName}
              onChange={e => setName(e.target.value)}
            />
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
            <span>创建后立即启动</span>
            <AppleSwitch
              checked={autoStart}
              disabled={busy}
              label="创建后立即启动"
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
            <Plus size={15} />
            <span>{busy ? '处理中…' : autoStart ? '创建并启动' : '创建'}</span>
          </button>
        </footer>
      </form>
    </Modal>
  )
}
