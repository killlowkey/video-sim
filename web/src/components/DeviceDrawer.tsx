import { type FormEvent, useEffect, useMemo, useState } from 'react'
import { ChevronDown, Pencil, Play, Save, Square, Trash2, X, Zap } from 'lucide-react'
import {
  api,
  type Device,
  type DeviceState,
  type Driver,
  type DriverAction,
  deviceStatus,
  errorMessage,
  type GbSettings,
  isObject,
  jsonText,
  type MediaFileInfo,
  type Readout,
} from '../api'
import {
  buildSchemaPayload,
  formatConfigEntries,
  formatDetailEntries,
  type FormErrors,
  type FormValues,
  formValuesFromConfig,
  initialFormValues,
  parseSchemaFields,
} from '../schema'
import { SchemaForm } from './SchemaForm'
import { CopyChip, Notice, ProtocolTag, StatusBadge } from './ui'

interface DeviceDrawerProps {
  device: Device
  driver?: Driver
  state?: Readout<DeviceState>
  busyAction?: string
  mediaFiles: MediaFileInfo[]
  gbGlobal?: GbSettings
  onMediaUploaded: (item: MediaFileInfo) => void
  onClose: () => void
  onStart: (device: Device) => Promise<void>
  onStop: (device: Device) => Promise<void>
  onDelete: (device: Device) => Promise<void>
  onUpdated: (updated: Device) => void
  onStateRefresh: (id: string) => Promise<void>
}

export function DeviceDrawer({
  device,
  driver,
  state,
  busyAction,
  mediaFiles,
  gbGlobal,
  onMediaUploaded,
  onClose,
  onStart,
  onStop,
  onDelete,
  onUpdated,
  onStateRefresh,
}: DeviceDrawerProps) {
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [editing, setEditing] = useState(false)
  const [editName, setEditName] = useState(device.name)
  const [editValues, setEditValues] = useState<FormValues>({})
  const [editErrors, setEditErrors] = useState<FormErrors>({})
  const [saveBusy, setSaveBusy] = useState(false)
  const [saveError, setSaveError] = useState('')

  const configFields = useMemo(
    () => parseSchemaFields(driver?.config_schema, driver?.id, gbGlobal),
    [driver, gbGlobal],
  )

  useEffect(() => {
    setConfirmDelete(false)
    setEditing(false)
    setSaveError('')
  }, [device.id])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        if (editing) setEditing(false)
        else onClose()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [editing, onClose])

  function openEdit() {
    setEditName(device.name)
    setEditValues(formValuesFromConfig(configFields, device.config))
    setEditErrors({})
    setSaveError('')
    setEditing(true)
  }

  async function saveEdit(event: FormEvent) {
    event.preventDefault()
    if (saveBusy) return
    setSaveError('')
    const trimmed = editName.trim()
    if (!trimmed) {
      setSaveError('设备名称不能为空')
      return
    }
    const { payload, errors } = buildSchemaPayload(configFields, editValues)
    setEditErrors(errors)
    if (Object.keys(errors).length > 0) return

    setSaveBusy(true)
    try {
      const updated = await api.update(device.id, { name: trimmed, config: payload })
      setEditing(false)
      onUpdated(updated)
    } catch (err) {
      setSaveError(errorMessage(err))
    } finally {
      setSaveBusy(false)
    }
  }

  const status = deviceStatus(state)
  const rawStatus = (state?.data?.status || '').toLowerCase()
  const isRunningOrStarting = rawStatus === 'running' || rawStatus === 'starting'
  const details = state?.data?.details
  const detailEntries = useMemo(() => formatDetailEntries(details), [details])
  const configEntries = useMemo(() => formatConfigEntries(device.config), [device.config])
  const actions = driver?.actions ?? []

  const xaddr = isObject(details) && typeof details.xaddr === 'string' ? details.xaddr : undefined
  const streamUrl = isObject(details)
    ? (typeof details.url === 'string'
        ? details.url
        : typeof details.rtsp_url === 'string'
          ? details.rtsp_url
          : undefined)
    : undefined

  const remainingDetails = detailEntries.filter(entry => entry.key !== 'url' && entry.key !== 'rtsp_url' && entry.key !== 'xaddr')

  return (
    <div className="drawer-backdrop" onClick={onClose}>
      <aside
        className="drawer"
        role="dialog"
        aria-label={device.name}
        onClick={e => e.stopPropagation()}
      >
        <header className="drawer-head">
          <div className="drawer-title">
            <div className="drawer-title-row">
              <h2>{device.name}</h2>
              <ProtocolTag driverId={device.driver} driver={driver} />
            </div>
            <div className="drawer-sub">
              <StatusBadge tone={status.tone} label={status.label} pulse={status.busy} />
              <code className="muted-code" title={device.id}>{device.id.slice(0, 8)}</code>
            </div>
          </div>
          <button type="button" className="btn-icon" aria-label="关闭详情" onClick={onClose}>
            <X size={18} />
          </button>
        </header>

        <div className="drawer-toolbar">
          <div className="drawer-toolbar-left">
            {isRunningOrStarting ? (
              <button
                type="button"
                className="btn secondary sm"
                disabled={Boolean(busyAction) || saveBusy}
                onClick={() => void onStop(device)}
              >
                <Square size={13} />
                <span>{busyAction === 'stop' ? '停止中…' : '停止'}</span>
              </button>
            ) : (
              <button
                type="button"
                className="btn primary sm"
                disabled={Boolean(busyAction) || saveBusy}
                onClick={() => void onStart(device)}
              >
                <Play size={13} />
                <span>{busyAction === 'start' ? '启动中…' : '启动'}</span>
              </button>
            )}
            {!editing && driver && (
              <button
                type="button"
                className="btn secondary sm"
                disabled={Boolean(busyAction)}
                onClick={openEdit}
              >
                <Pencil size={13} />
                <span>编辑</span>
              </button>
            )}
          </div>

          {confirmDelete ? (
            <div className="confirm-inline">
              <button
                type="button"
                className="btn danger solid sm"
                disabled={Boolean(busyAction)}
                onClick={() => void onDelete(device)}
              >
                {busyAction === 'delete' ? '删除中…' : '确认删除'}
              </button>
              <button
                type="button"
                className="btn ghost sm"
                disabled={Boolean(busyAction)}
                onClick={() => setConfirmDelete(false)}
              >
                取消
              </button>
            </div>
          ) : (
            <button
              type="button"
              className="btn ghost sm danger-text"
              disabled={Boolean(busyAction) || saveBusy}
              onClick={() => setConfirmDelete(true)}
            >
              <Trash2 size={13} />
              <span>删除</span>
            </button>
          )}
        </div>

        <div className="drawer-body">
          {editing ? (
            <form className="drawer-edit-form" onSubmit={e => void saveEdit(e)} noValidate>
              <div className="field">
                <label htmlFor="edit-device-name">设备名称</label>
                <input
                  id="edit-device-name"
                  type="text"
                  maxLength={80}
                  disabled={saveBusy}
                  value={editName}
                  onChange={e => setEditName(e.target.value)}
                />
              </div>

              <SchemaForm
                fields={configFields}
                values={editValues}
                errors={editErrors}
                disabled={saveBusy}
                mediaFiles={mediaFiles}
                gbGlobal={gbGlobal}
                onMediaUploaded={onMediaUploaded}
                onChange={next => {
                  setEditValues(next)
                  if (Object.keys(editErrors).length) setEditErrors({})
                }}
              />

              {saveError && <Notice>{saveError}</Notice>}

              <div className="drawer-edit-actions">
                <button
                  type="button"
                  className="btn secondary sm"
                  disabled={saveBusy}
                  onClick={() => setEditing(false)}
                >
                  取消
                </button>
                <button type="submit" className="btn primary sm" disabled={saveBusy}>
                  <Save size={14} />
                  <span>{saveBusy ? '保存中…' : isRunningOrStarting ? '保存并重启' : '保存配置'}</span>
                </button>
              </div>
            </form>
          ) : (
            <>
              {state?.error && <Notice>{state.error}</Notice>}

              {xaddr && (
                <section className="drawer-section">
                  <h3>ONVIF 服务地址</h3>
                  <CopyChip value={xaddr} prominent />
                </section>
              )}

              {streamUrl && (
                <section className="drawer-section">
                  <h3>RTSP 播放地址</h3>
                  <CopyChip value={streamUrl} prominent />
                </section>
              )}

              <section className="drawer-section">
                <h3>运行状态</h3>
                {remainingDetails.length > 0 ? (
                  <dl className="kv-list">
                    {remainingDetails.map(entry => (
                      <div key={entry.key} className="kv-row">
                        <dt>{entry.label}</dt>
                        <dd>
                          {entry.copyable ? (
                            <CopyChip value={entry.value} />
                          ) : entry.tone ? (
                            <StatusBadge tone={entry.tone} label={entry.value} />
                          ) : (
                            <span className={entry.mono ? 'mono' : undefined}>{entry.value}</span>
                          )}
                        </dd>
                      </div>
                    ))}
                  </dl>
                ) : (
                  <p className="empty-inline">{isRunningOrStarting ? '运行正常' : '设备未启动'}</p>
                )}
              </section>

              <section className="drawer-section">
                <h3>设备配置</h3>
                {configEntries.length > 0 ? (
                  <dl className="kv-list">
                    {configEntries.map(entry => (
                      <div key={entry.key} className="kv-row">
                        <dt>{entry.label}</dt>
                        <dd>
                          {entry.copyable ? (
                            <CopyChip value={entry.value} />
                          ) : (
                            <span className={entry.mono ? 'mono' : undefined}>{entry.value}</span>
                          )}
                        </dd>
                      </div>
                    ))}
                  </dl>
                ) : (
                  <p className="empty-inline">默认配置</p>
                )}
              </section>

              {actions.length > 0 && (
                <section className="drawer-section">
                  <h3>设备动作</h3>
                  <div className="action-list">
                    {actions.map(action => (
                      <ActionRunner
                        key={action.id}
                        deviceId={device.id}
                        action={action}
                        running={isRunningOrStarting}
                        onCompleted={() => void onStateRefresh(device.id)}
                      />
                    ))}
                  </div>
                </section>
              )}

              <details className="raw-disclosure">
                <summary>
                  <ChevronDown size={14} />
                  <span>原始数据</span>
                </summary>
                <pre className="raw-json">
                  <code>{jsonText({ config: device.config, state: state?.data ?? null })}</code>
                </pre>
              </details>
            </>
          )}
        </div>
      </aside>
    </div>
  )
}

function ActionRunner({
  deviceId,
  action,
  running,
  onCompleted,
}: {
  deviceId: string
  action: DriverAction
  running: boolean
  onCompleted: () => void
}) {
  const fields = useMemo(() => parseSchemaFields(action.input_schema), [action.input_schema])
  const [values, setValues] = useState<FormValues>(() => initialFormValues(fields))
  const [errors, setErrors] = useState<FormErrors>({})
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [result, setResult] = useState<{ value: unknown }>()

  async function execute(event?: FormEvent) {
    event?.preventDefault()
    if (busy || !running) return

    setError('')
    const { payload, errors: nextErrors } = buildSchemaPayload(fields, values)
    setErrors(nextErrors)
    if (Object.keys(nextErrors).length > 0) return

    setBusy(true)
    try {
      const value = await api.action(deviceId, action.id, payload)
      setResult({ value })
      onCompleted()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  const formattedResult = result ? formatDetailEntries(result.value) : []

  if (fields.length === 0) {
    return (
      <div className="action-card">
        <div className="action-inline">
          <span className="action-name mono">{action.id}</span>
          <button
            type="button"
            className="btn secondary sm"
            disabled={busy || !running}
            title={running ? undefined : '请先启动设备'}
            onClick={() => void execute()}
          >
            <Zap size={13} />
            <span>{busy ? '执行中…' : '执行'}</span>
          </button>
        </div>
        {error && <Notice>{error}</Notice>}
        {result && (
          <div className="action-result">
            {formattedResult.length > 0 ? (
              formattedResult.map(item => (
                <span key={item.key} className="result-chip">
                  {item.label}: <strong className={item.mono ? 'mono' : undefined}>{item.value}</strong>
                </span>
              ))
            ) : (
              <span className="result-chip">执行成功</span>
            )}
          </div>
        )}
      </div>
    )
  }

  return (
    <form className="action-card" onSubmit={e => void execute(e)} noValidate>
      <div className="action-inline">
        <span className="action-name mono">{action.id}</span>
      </div>
      <SchemaForm
        fields={fields}
        values={values}
        errors={errors}
        disabled={busy || !running}
        onChange={next => {
          setValues(next)
          if (Object.keys(errors).length) setErrors({})
        }}
      />
      {error && <Notice>{error}</Notice>}
      <div className="action-submit">
        <button
          type="submit"
          className="btn secondary sm"
          disabled={busy || !running}
          title={running ? undefined : '请先启动设备'}
        >
          <Zap size={13} />
          <span>{busy ? '执行中…' : '执行'}</span>
        </button>
      </div>
      {result && (
        <div className="action-result">
          {formattedResult.length > 0 ? (
            formattedResult.map(item => (
              <span key={item.key} className="result-chip">
                {item.label}: <strong className={item.mono ? 'mono' : undefined}>{item.value}</strong>
              </span>
            ))
          ) : (
            <span className="result-chip">执行成功</span>
          )}
        </div>
      )}
    </form>
  )
}
