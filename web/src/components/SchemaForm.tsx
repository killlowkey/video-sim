import { type ChangeEvent, useRef, useState } from 'react'
import { ChevronDown, Eye, EyeOff, RefreshCw, Upload } from 'lucide-react'
import { api, DEFAULT_GB_PLATFORM_ID, DEFAULT_GB_PORT, errorMessage, type GbSettings, isObject, type MediaFileInfo } from '../api'
import { type FormErrors, type FormValues, generateGbDeviceId, type SchemaField } from '../schema'
import { AppleSwitch, SegmentedControl } from './ui'

interface SchemaFormProps {
  fields: SchemaField[]
  values: FormValues
  errors: FormErrors
  disabled?: boolean
  existingGbIds?: string[]
  mediaFiles?: MediaFileInfo[]
  gbGlobal?: GbSettings
  onMediaUploaded?: (item: MediaFileInfo) => void
  prefix?: string
  onChange: (next: FormValues) => void
}

const BITRATE_PRESETS = [
  { label: '原码率', value: '' },
  { label: '512k', value: '512' },
  { label: '1M', value: '1024' },
  { label: '2M', value: '2048' },
  { label: '4M', value: '4096' },
]

const FPS_PRESETS = ['10', '15', '25', '30']

export function SchemaForm({
  fields,
  values,
  errors,
  disabled = false,
  existingGbIds = [],
  mediaFiles = [],
  gbGlobal,
  onMediaUploaded,
  prefix = '',
  onChange,
}: SchemaFormProps) {
  const [revealed, setRevealed] = useState<Record<string, boolean>>({})
  const [uploading, setUploading] = useState(false)
  const [uploadError, setUploadError] = useState('')
  const fileInputRefs = useRef<Record<string, HTMLInputElement | null>>({})
  const valuesRef = useRef(values)
  valuesRef.current = values

  if (fields.length === 0) return null

  const update = (key: string, value: unknown) => {
    onChange({ ...valuesRef.current, [key]: value })
  }

  const primaryFields = fields.filter(f => f.section !== 'gb_override' && f.section !== 'media')
  const overrideFields = fields.filter(f => f.section === 'gb_override')
  const mediaFields = fields.filter(f => f.section === 'media')

  const hasCustomOverride = Boolean(
    (typeof values.upstream_host === 'string' && values.upstream_host.trim().length > 0)
    || (typeof values.upstream_port === 'string' && values.upstream_port.trim().length > 0)
    || (typeof values.platform_id === 'string' && values.platform_id.trim().length > 0)
    || (typeof values.domain === 'string' && values.domain.trim().length > 0)
    || (typeof values.password === 'string' && values.password.trim().length > 0),
  )
  const hasGlobalUpstream = Boolean(gbGlobal?.upstream_host || gbGlobal?.upstream)
  const hasOverrideError = overrideFields.some(f => Boolean(errors[prefix ? `${prefix}.${f.key}` : f.key]))
  const openOverride = !hasGlobalUpstream || hasCustomOverride || hasOverrideError

  async function handleQuickUpload(event: ChangeEvent<HTMLInputElement>, key: string) {
    const file = event.target.files?.[0]
    event.target.value = ''
    if (!file) return
    setUploadError('')
    setUploading(true)
    try {
      const saved = await api.uploadMedia(file)
      onMediaUploaded?.(saved)
      update(key, saved.id)
    } catch (err) {
      setUploadError(errorMessage(err))
    } finally {
      setUploading(false)
    }
  }

  function renderField(field: SchemaField) {
    const path = prefix ? `${prefix}.${field.key}` : field.key
    const error = errors[path]
    const raw = values[field.key]

    if (field.kind === 'object' && field.children) {
      return (
        <fieldset key={path} className="field-group">
          <legend>{field.label}</legend>
          <SchemaForm
            fields={field.children}
            values={isObject(raw) ? raw : {}}
            errors={errors}
            disabled={disabled}
            existingGbIds={existingGbIds}
            mediaFiles={mediaFiles}
            gbGlobal={gbGlobal}
            onMediaUploaded={onMediaUploaded}
            prefix={path}
            onChange={next => update(field.key, next)}
          />
        </fieldset>
      )
    }

    if (field.kind === 'boolean') {
      return (
        <div key={path} className="field">
          <div className="switch-row">
            <span>{field.label}</span>
            <AppleSwitch
              checked={Boolean(raw)}
              disabled={disabled}
              label={field.label}
              onChange={next => update(field.key, next)}
            />
          </div>
          {error && <span className="field-error">{error}</span>}
        </div>
      )
    }

    const stringValue = typeof raw === 'string' ? raw : raw == null ? '' : String(raw)

    if (field.kind === 'media') {
      return (
        <div key={path} className="field">
          <label htmlFor={`field-${path}`}>{field.label}</label>
          <div className="input-with-action">
            <select
              id={`field-${path}`}
              value={stringValue || 'builtin'}
              disabled={disabled || uploading}
              onChange={e => update(field.key, e.target.value)}
            >
              {mediaFiles.length === 0 ? (
                <option value="builtin">内置测试流 (H.264)</option>
              ) : (
                mediaFiles.map(m => (
                  <option key={m.id} value={m.id}>
                    {m.builtin ? m.name : `${m.name} (${m.frames}帧 · ${m.native_fps}fps)`}
                  </option>
                ))
              )}
            </select>
            <input
              ref={el => {
                fileInputRefs.current[field.key] = el
              }}
              type="file"
              accept=".mp4,.h264,.264,.h265,.265,.hevc,.mov,.mkv,.ts,.flv,.avi,.webm,video/*"
              className="sr-only"
              onChange={e => void handleQuickUpload(e, field.key)}
            />
            <button
              type="button"
              className="btn secondary sm"
              disabled={disabled || uploading}
              onClick={() => fileInputRefs.current[field.key]?.click()}
            >
              <Upload size={13} />
              <span>{uploading ? '上传中' : '上传'}</span>
            </button>
          </div>
          {uploadError && <span className="field-error">{uploadError}</span>}
          {error && <span className="field-error">{error}</span>}
        </div>
      )
    }

    const isGbId = field.key === 'device_id' && field.pattern === '^[0-9]{20}$'
    const isPlatformId = field.key === 'platform_id' && field.pattern === '^[0-9]{20}$'
    const isTransport = field.key === 'transport' && field.enumValues?.length

    if (isTransport) {
      const globalLabel = (gbGlobal?.transport || 'udp').toUpperCase()
      return (
        <div key={path} className="field">
          <label>{field.label}</label>
          <SegmentedControl
            ariaLabel={field.label}
            disabled={disabled}
            value={stringValue}
            options={[
              { value: '', label: `全局 (${globalLabel})` },
              ...field.enumValues!.map(opt => ({ value: opt, label: opt.toUpperCase() })),
            ]}
            onChange={val => update(field.key, val)}
          />
          {error && <span className="field-error">{error}</span>}
        </div>
      )
    }

    return (
      <div key={path} className="field">
        <div className="field-label-row">
          <label htmlFor={`field-${path}`}>
            {field.label}
            {field.required && <span className="req" aria-hidden="true">*</span>}
          </label>
          {(isGbId || (isPlatformId && stringValue.length > 0)) && (
            <span className={`char-count${stringValue.length === 20 && /^[0-9]{20}$/.test(stringValue) ? ' valid' : ''}`}>
              {stringValue.length}/20
            </span>
          )}
          {field.key === 'fps' && (
            <div className="quick-chips">
              {FPS_PRESETS.map(p => (
                <button
                  key={p}
                  type="button"
                  disabled={disabled}
                  className={`mini-chip${stringValue === p ? ' active' : ''}`}
                  onClick={() => update(field.key, p)}
                >
                  {p}
                </button>
              ))}
            </div>
          )}
          {field.key === 'bitrate_kbps' && (
            <div className="quick-chips">
              {BITRATE_PRESETS.map(p => (
                <button
                  key={p.label}
                  type="button"
                  disabled={disabled}
                  className={`mini-chip${stringValue === p.value ? ' active' : ''}`}
                  onClick={() => update(field.key, p.value)}
                >
                  {p.label}
                </button>
              ))}
            </div>
          )}
        </div>

        {field.kind === 'enum' && field.enumValues ? (
          <select
            id={`field-${path}`}
            className={error ? 'input-invalid' : undefined}
            value={stringValue}
            disabled={disabled}
            onChange={e => update(field.key, e.target.value)}
          >
            {!field.required && <option value="">默认</option>}
            {field.enumValues.map(opt => (
              <option key={opt} value={opt}>{opt}</option>
            ))}
          </select>
        ) : isGbId ? (
          <div className="input-with-action">
            <input
              id={`field-${path}`}
              type="text"
              inputMode="numeric"
              maxLength={20}
              spellCheck={false}
              autoComplete="off"
              className={`mono${error ? ' input-invalid' : ''}`}
              value={stringValue}
              placeholder={field.placeholder}
              disabled={disabled}
              onChange={e => update(field.key, e.target.value.replace(/\D/g, '').slice(0, 20))}
            />
            <button
              type="button"
              className="btn secondary sm"
              disabled={disabled}
              onClick={() => update(field.key, generateGbDeviceId([...existingGbIds, stringValue]))}
            >
              <RefreshCw size={13} />
              <span>生成</span>
            </button>
          </div>
        ) : isPlatformId ? (
          <input
            id={`field-${path}`}
            type="text"
            inputMode="numeric"
            maxLength={20}
            spellCheck={false}
            autoComplete="off"
            className={`mono${error ? ' input-invalid' : ''}`}
            value={stringValue}
            placeholder={field.placeholder || gbGlobal?.platform_id || DEFAULT_GB_PLATFORM_ID}
            disabled={disabled}
            onChange={e => update(field.key, e.target.value.replace(/\D/g, '').slice(0, 20))}
          />
        ) : field.kind === 'array' ? (
          <textarea
            id={`field-${path}`}
            rows={4}
            spellCheck={false}
            className={`mono custom-json-area${error ? ' input-invalid' : ''}`}
            value={stringValue}
            placeholder={field.placeholder}
            disabled={disabled}
            onChange={e => update(field.key, e.target.value)}
          />
        ) : field.secret ? (
          <div className="input-with-action">
            <input
              id={`field-${path}`}
              type={revealed[path] ? 'text' : 'password'}
              autoComplete="new-password"
              className={error ? 'input-invalid' : undefined}
              value={stringValue}
              placeholder={field.placeholder}
              disabled={disabled}
              onChange={e => update(field.key, e.target.value)}
            />
            <button
              type="button"
              className="btn-icon sm"
              aria-label={revealed[path] ? '隐藏' : '显示'}
              disabled={disabled}
              onClick={() => setRevealed(prev => ({ ...prev, [path]: !prev[path] }))}
            >
              {revealed[path] ? <EyeOff size={15} /> : <Eye size={15} />}
            </button>
          </div>
        ) : (
          <input
            id={`field-${path}`}
            type={field.kind === 'integer' || field.kind === 'number' ? 'number' : 'text'}
            step={field.kind === 'integer' ? 1 : field.kind === 'number' ? 'any' : undefined}
            min={field.minimum}
            max={field.maximum}
            maxLength={field.maxLength}
            spellCheck={field.mono ? false : undefined}
            className={`${field.mono ? 'mono ' : ''}${error ? 'input-invalid' : ''}`.trim() || undefined}
            value={stringValue}
            placeholder={field.key === 'upstream_port' ? (field.placeholder || String(gbGlobal?.upstream_port || DEFAULT_GB_PORT)) : field.placeholder}
            disabled={disabled}
            onChange={e => update(field.key, e.target.value)}
          />
        )}

        {field.hint && !error && <span className="event-field-hint">{field.hint}</span>}
        {error && <span className="field-error">{error}</span>}
      </div>
    )
  }

  return (
    <div className="schema-form">
      {primaryFields.length > 0 && (
        <div className="form-section">
          {primaryFields.map(renderField)}
        </div>
      )}

      {mediaFields.length > 0 && (
        <div className="form-panel">
          <div className="form-panel-title">码流参数</div>
          <div className="form-section">
            {mediaFields.filter(f => f.key === 'media_file').map(renderField)}
            {mediaFields.some(f => f.key !== 'media_file' && f.kind !== 'array') && (
              <div className="field-row-2">
                {mediaFields.filter(f => f.key !== 'media_file' && f.kind !== 'array').map(renderField)}
              </div>
            )}
            {mediaFields.filter(f => f.kind === 'array').map(renderField)}
          </div>
        </div>
      )}

      {overrideFields.length > 0 && (
        <details className="form-disclosure" open={openOverride}>
          <summary>
            <ChevronDown size={14} />
            <span>
              {hasGlobalUpstream
                ? `上级平台 · ${gbGlobal?.upstream || `${gbGlobal?.upstream_host}:${gbGlobal?.upstream_port}`}`
                : '上级平台'}
            </span>
          </summary>
          <div className="form-disclosure-body">
            {overrideFields.some(f => f.key === 'upstream_host' || f.key === 'upstream_port') && (
              <div className="field-row-host-port">
                {overrideFields.filter(f => f.key === 'upstream_host' || f.key === 'upstream_port').map(renderField)}
              </div>
            )}
            {overrideFields.filter(f => f.key === 'platform_id').map(renderField)}
            {overrideFields.some(f => f.key === 'domain' || f.key === 'password') && (
              <div className="field-row-2">
                {overrideFields.filter(f => f.key === 'domain' || f.key === 'password').map(renderField)}
              </div>
            )}
            {overrideFields
              .filter(f => !['upstream_host', 'upstream_port', 'platform_id', 'domain', 'password'].includes(f.key))
              .map(renderField)}
          </div>
        </details>
      )}
    </div>
  )
}
