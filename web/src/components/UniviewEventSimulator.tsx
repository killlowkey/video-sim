import { useEffect, useMemo, useRef, useState } from 'react'
import {
  BellRing,
  ImagePlus,
  LoaderCircle,
  RotateCcw,
  Search,
  Send,
  X,
  Zap,
} from 'lucide-react'
import {
  api,
  errorMessage,
  formatBytes,
  isObject,
  jsonText,
  type UniviewEventCatalog,
  type UniviewEventDef,
  type UniviewEventRecord,
  type UniviewPayloadSchema,
} from '../api'
import { AppleSwitch, Notice, StatusBadge } from './ui'

interface UploadedImage {
  name: string
  dataUrl: string
  base64: string
  bytes: number
}

function formatEventTime(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleTimeString('zh-CN', { hour12: false })
  } catch {
    return String(tsMs)
  }
}

function base64ByteLength(b64: string): number {
  const clean = b64.replace(/\s+/g, '')
  const padding = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0
  return Math.max(0, Math.floor((clean.length * 3) / 4) - padding)
}

async function prepareJpeg(file: File, maxBytes: number): Promise<UploadedImage> {
  const dataUrl = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result || ''))
    reader.onerror = () => reject(new Error('读取图片文件失败'))
    reader.readAsDataURL(file)
  })
  const comma = dataUrl.indexOf(',')
  const rawBase64 = comma >= 0 ? dataUrl.slice(comma + 1) : dataUrl
  if (rawBase64.startsWith('/9j/') && file.size > 0 && file.size <= maxBytes) {
    return { name: file.name, dataUrl, base64: rawBase64, bytes: file.size }
  }
  const img = await new Promise<HTMLImageElement>((resolve, reject) => {
    const el = new Image()
    el.onload = () => resolve(el)
    el.onerror = () => reject(new Error('无法解码图片文件'))
    el.src = dataUrl
  })
  const canvas = document.createElement('canvas')
  const ctx = canvas.getContext('2d')
  if (!ctx) throw new Error('浏览器不支持 Canvas 图片转码')
  let width = img.naturalWidth || 640
  let height = img.naturalHeight || 360
  const maxDim = 1920
  if (Math.max(width, height) > maxDim) {
    const scale = maxDim / Math.max(width, height)
    width = Math.round(width * scale)
    height = Math.round(height * scale)
  }
  let quality = 0.9
  for (let i = 0; i < 6; i += 1) {
    canvas.width = width
    canvas.height = height
    ctx.fillStyle = '#000'
    ctx.fillRect(0, 0, width, height)
    ctx.drawImage(img, 0, 0, width, height)
    const jpegUrl = canvas.toDataURL('image/jpeg', quality)
    const b64 = jpegUrl.slice(jpegUrl.indexOf(',') + 1)
    const bytes = base64ByteLength(b64)
    if (bytes <= maxBytes) return { name: file.name, dataUrl: jpegUrl, base64: b64, bytes }
    if (quality > 0.5) quality -= 0.15
    else {
      width = Math.max(160, Math.round(width * 0.75))
      height = Math.max(90, Math.round(height * 0.75))
    }
  }
  throw new Error(`图片压缩后仍超过上限 (${formatBytes(maxBytes)})`)
}

export function UniviewEventSimulator({
  deviceId,
  running,
  channels,
  subscribers,
  recentEvents,
  onNotify,
  onTriggered,
}: {
  deviceId: string
  running: boolean
  channels: number
  subscribers: number
  recentEvents: UniviewEventRecord[]
  onNotify: (text: string, tone?: 'success' | 'error') => void
  onTriggered: () => void
}) {
  const [catalog, setCatalog] = useState<UniviewEventCatalog | null>(null)
  const [catalogError, setCatalogError] = useState('')
  const [category, setCategory] = useState('all')
  const [search, setSearch] = useState('')
  const [selectedKey, setSelectedKey] = useState('alarm')
  const [channel, setChannel] = useState(1)
  const [withImage, setWithImage] = useState(true)
  const [fieldValues, setFieldValues] = useState<Record<string, string>>({})
  const [uploaded, setUploaded] = useState<UploadedImage | null>(null)
  const [uploading, setUploading] = useState(false)
  const [firing, setFiring] = useState('')
  const [expandedSeq, setExpandedSeq] = useState<number | null>(null)
  const fileInput = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    const ac = new AbortController()
    void api
      .univiewEvents(ac.signal)
      .then(data => {
        if (!ac.signal.aborted) {
          setCatalog(data)
          setCatalogError('')
        }
      })
      .catch(err => {
        if (!ac.signal.aborted) setCatalogError(errorMessage(err))
      })
    return () => ac.abort()
  }, [])

  useEffect(() => {
    if (channel > channels) setChannel(1)
  }, [channel, channels])

  const events = useMemo(() => catalog?.events ?? [], [catalog])
  const categories = useMemo(
    () => catalog?.categories ?? [{ id: 'all', label: '全部' }],
    [catalog],
  )
  const selectedEvent: UniviewEventDef | undefined = useMemo(
    () => events.find(e => e.key === selectedKey) ?? events[0],
    [events, selectedKey],
  )
  const selectedSchema: UniviewPayloadSchema | undefined = useMemo(
    () => (selectedEvent && catalog ? catalog.schemas[selectedEvent.key] : undefined),
    [catalog, selectedEvent],
  )
  useEffect(() => {
    setFieldValues({})
    setUploaded(null)
    if (fileInput.current) fileInput.current.value = ''
  }, [selectedEvent?.key])

  const filteredEvents = useMemo(() => {
    const q = search.trim().toLowerCase()
    return events.filter(item => {
      if (category !== 'all' && item.category !== category) return false
      if (!q) return true
      return (
        item.label.toLowerCase().includes(q)
        || item.key.toLowerCase().includes(q)
        || item.notification.toLowerCase().includes(q)
        || item.default_alarm_type.toLowerCase().includes(q)
      )
    })
  }, [events, category, search])

  function resetFields() {
    setFieldValues({})
  }

  async function pickImage(file: File | undefined) {
    if (!file) return
    setUploading(true)
    try {
      const prepared = await prepareJpeg(file, 3 * 1024 * 1024)
      setUploaded(prepared)
      setWithImage(true)
      onNotify(`已加载抓拍图 (${formatBytes(prepared.bytes)})`)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setUploading(false)
    }
  }

  function buildFields(): { fields?: Record<string, unknown>; error?: string } {
    const out: Record<string, unknown> = {}
    for (const spec of selectedSchema?.fields ?? []) {
      const raw = fieldValues[spec.name]
      if (raw === undefined) continue
      if (spec.type === 'integer') {
        const str = String(raw).trim()
        if (str === '') continue
        const num = Number(str)
        if (!Number.isInteger(num)) return { error: `字段 ${spec.label} (${spec.name}) 须为整数` }
        out[spec.name] = num
      } else if (spec.type === 'number') {
        const str = String(raw).trim()
        if (str === '') continue
        const num = Number(str)
        if (!Number.isFinite(num)) return { error: `字段 ${spec.label} (${spec.name}) 须为有效数字` }
        out[spec.name] = num
      } else {
        out[spec.name] = String(raw)
      }
    }
    return { fields: Object.keys(out).length > 0 ? out : undefined }
  }

  async function fireEvent(eventType: string, label: string, useEditor: boolean) {
    if (!running || firing) return
    setFiring(eventType)
    try {
      const payload: Record<string, unknown> = { event_type: eventType, channel }
      if (useEditor) {
        const { fields, error } = buildFields()
        if (error) {
          onNotify(error, 'error')
          return
        }
        if (fields) payload.fields = fields
        if (withImage && uploaded) payload.image_base64 = uploaded.base64
      }
      const res = await api.action(deviceId, 'trigger_uniview_event', payload)
      const delivered = isObject(res) && typeof res.delivered === 'number' ? res.delivered : 0
      const alarmType = isObject(res) && typeof res.alarm_type === 'string' ? res.alarm_type : ''
      onNotify(`${label}${alarmType ? ` (${alarmType})` : ''} · 送达 ${delivered}`)
      onTriggered()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setFiring('')
    }
  }

  const schemaFields = selectedSchema?.fields ?? []

  return (
    <div className="event-studio">
      {catalogError && <Notice>{catalogError}</Notice>}
      <div className="event-studio-grid">
        <div className="detail-col">
          <section className="card">
            <div className="card-head">
              <h2 className="card-title">
                <BellRing size={15} style={{ color: 'var(--accent)' }} />
                选择 LiteAPI 事件
                <span className="sub-tag mono">{filteredEvents.length} / {events.length}</span>
              </h2>
              <div className="row-actions">
                {catalog?.catalog_version && <span className="sub-tag mono">{catalog.catalog_version}</span>}
                <StatusBadge
                  tone={subscribers > 0 ? 'good' : 'muted'}
                  label={subscribers > 0 ? `${subscribers} 订阅在线` : '无订阅客户端'}
                />
              </div>
            </div>
            <div className="card-body">
              <div className="event-filter-row">
                <div className="event-category-pills" role="tablist" aria-label="事件分类">
                  {categories.map(cat => (
                    <button
                      key={cat.id}
                      type="button"
                      role="tab"
                      aria-selected={category === cat.id}
                      className={`mini-chip${category === cat.id ? ' active' : ''}`}
                      onClick={() => setCategory(cat.id)}
                    >
                      {cat.label}
                    </button>
                  ))}
                </div>
                <div className="search-input-wrap">
                  <Search size={13} />
                  <input
                    type="search"
                    placeholder="搜名称、通知路径或 AlarmType"
                    value={search}
                    onChange={e => setSearch(e.target.value)}
                  />
                </div>
              </div>
              {!catalog ? (
                <div className="empty-inline" style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <LoaderCircle size={15} className="spin" />
                  <span>正在加载 LiteAPI 事件表…</span>
                </div>
              ) : (
                <div className="event-grid event-grid-scroll">
                  {filteredEvents.map(item => {
                    const active = selectedEvent?.key === item.key
                    return (
                      <div key={item.key} className={`event-chip-item${active ? ' active' : ''}`}>
                        <button
                          type="button"
                          className={`event-btn${active ? ' active' : ''}`}
                          onClick={() => setSelectedKey(item.key)}
                          title={`${item.notification} · Type bit ${item.category_bit}`}
                        >
                          <span className="event-btn-label">{item.label}</span>
                          <span className="event-code mono">{item.path || 'V1.1'}</span>
                        </button>
                        <button
                          type="button"
                          className="event-quick-fire"
                          disabled={!running || Boolean(firing)}
                          title={`一键触发 ${item.label}`}
                          onClick={() => void fireEvent(item.key, item.label, false)}
                        >
                          {firing === item.key ? <LoaderCircle size={12} className="spin" /> : <Zap size={12} />}
                        </button>
                      </div>
                    )
                  })}
                </div>
              )}
            </div>
          </section>

          {selectedEvent && selectedSchema && (
            <section className="card">
              <div className="card-head">
                <h2 className="card-title">
                  <span>{selectedEvent.label}</span>
                  <span className="sub-tag mono">{selectedEvent.path || 'V1.1'}</span>
                </h2>
                <div className="row-actions">
                  <button type="button" className="btn ghost xs" onClick={resetFields}>
                    <RotateCcw size={12} />
                    <span>重置字段</span>
                  </button>
                  <button
                    type="button"
                    className="btn primary sm"
                    disabled={!running || Boolean(firing)}
                    onClick={() => void fireEvent(selectedEvent.key, selectedEvent.label, true)}
                  >
                    {firing === selectedEvent.key ? <LoaderCircle size={13} className="spin" /> : <Send size={13} />}
                    <span>发送模拟事件</span>
                  </button>
                </div>
              </div>
              <div className="card-body">
                <div className="event-toolbar">
                  {channels > 1 && (
                    <label className="event-param">
                      <span>通道</span>
                      <select value={channel} disabled={!running} onChange={e => setChannel(Number(e.target.value))}>
                        {Array.from({ length: channels }, (_, i) => i + 1).map(ch => (
                          <option key={ch} value={ch}>CH{String(ch).padStart(2, '0')}</option>
                        ))}
                      </select>
                    </label>
                  )}
                  <span className="event-toggle-label">
                    <ImagePlus size={13} />
                    <span>附带抓拍图</span>
                  </span>
                  <AppleSwitch checked={withImage} disabled={!running} label="附带抓拍图" onChange={setWithImage} />
                  <input
                    ref={fileInput}
                    type="file"
                    accept="image/jpeg,image/jpg,image/png,image/webp,image/bmp"
                    style={{ display: 'none' }}
                    onChange={e => void pickImage(e.target.files?.[0])}
                  />
                  <button
                    type="button"
                    className="btn secondary xs"
                    disabled={uploading}
                    onClick={() => fileInput.current?.click()}
                  >
                    {uploading ? <LoaderCircle size={12} className="spin" /> : <ImagePlus size={12} />}
                    <span>{uploaded ? '更换照片' : '选择本地照片'}</span>
                  </button>
                  {uploaded && (
                    <>
                      <span className="sub-tag mono">{formatBytes(uploaded.bytes)}</span>
                      <button
                        type="button"
                        className="btn ghost xs"
                        title="清除抓拍图"
                        onClick={() => {
                          setUploaded(null)
                          if (fileInput.current) fileInput.current.value = ''
                        }}
                      >
                        <X size={12} />
                      </button>
                    </>
                  )}
                </div>
                <div className="event-fields-grid" style={{ marginTop: 12 }}>
                  {schemaFields.map(spec => {
                    const value = String(fieldValues[spec.name] ?? spec.default ?? '')
                    const isAlarmType = spec.name === 'alarm_type'
                    return (
                      <div key={spec.name} className="event-param">
                        <div className="event-field-label">
                          <span>{spec.label}</span>
                          <code className="event-field-key">{spec.name}</code>
                        </div>
                        {isAlarmType && (catalog?.alarm_types?.length ?? 0) > 0 ? (
                          <select
                            value={value}
                            disabled={!running}
                            onChange={e => setFieldValues(prev => ({ ...prev, [spec.name]: e.target.value }))}
                          >
                            {catalog?.alarm_types.map(t => (
                              <option key={t} value={t}>{t}</option>
                            ))}
                          </select>
                        ) : (
                          <input
                            type={spec.type === 'integer' || spec.type === 'number' ? 'number' : 'text'}
                            step={spec.type === 'number' ? '0.01' : '1'}
                            className={spec.type === 'string' ? undefined : 'mono'}
                            placeholder={spec.description}
                            value={value}
                            onChange={e => setFieldValues(prev => ({ ...prev, [spec.name]: e.target.value }))}
                          />
                        )}
                        <span className="event-field-hint">{spec.description}</span>
                      </div>
                    )
                  })}
                </div>
              </div>
            </section>
          )}
        </div>

        <section className="card event-history-card">
          <div className="card-head">
            <h2 className="card-title">
              推送历史
              <span className="sub-tag mono">{recentEvents.length}</span>
            </h2>
          </div>
          <div className="card-body">
            {recentEvents.length > 0 ? (
              <div className="event-history-list">
                {recentEvents.map(ev => {
                  const expanded = expandedSeq === ev.seq
                  return (
                    <div key={`${ev.seq}-${ev.timestamp_ms}`} className="event-history-item">
                      <button
                        type="button"
                        className="event-history-row clickable-row"
                        onClick={() => setExpandedSeq(expanded ? null : ev.seq)}
                      >
                        <span className="sub-tag mono">{ev.alarm_type || ev.event_type}</span>
                        <span className="event-history-label">{ev.label}</span>
                        {ev.has_image && <span className="sub-tag" title="含 JPEG 抓拍图">图</span>}
                        <span className="sub-tag mono">CH{String(ev.channel).padStart(2, '0')}</span>
                        <span className="event-history-meta mono">
                          送达 {ev.delivered}{ev.failed > 0 ? ` · 失败 ${ev.failed}` : ''} · {formatEventTime(ev.timestamp_ms)}
                        </span>
                      </button>
                      {expanded && ev.payload_preview !== undefined && (
                        <pre className="event-payload-preview">
                          <code>{jsonText(ev.payload_preview)}</code>
                        </pre>
                      )}
                    </div>
                  )
                })}
              </div>
            ) : (
              <p className="empty-inline">{running ? '选择左侧事件编辑字段后发送，或点击闪电图标一键触发' : '设备未启动'}</p>
            )}
          </div>
        </section>
      </div>
    </div>
  )
}
