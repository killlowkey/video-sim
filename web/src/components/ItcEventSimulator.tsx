import { useEffect, useMemo, useRef, useState } from 'react'
import {
  BellRing,
  Camera,
  ChevronDown,
  CircleStop,
  Eraser,
  ImagePlus,
  LoaderCircle,
  Repeat,
  RotateCcw,
  Send,
  Sparkles,
  X,
  Zap,
} from 'lucide-react'
import {
  api,
  errorMessage,
  formatBytes,
  isObject,
  type ItcAutoEventStatus,
  type ItcEventFieldSpec,
  type ItcEventImageSlot,
  type ItcEventRecord,
  type ItcSdkEventCatalog,
  type ItcSdkEventDef,
  jsonText,
} from '../api'
import { AppleSwitch, Notice, SearchInput, StatusBadge } from './ui'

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

function defaultFieldState(fields: ItcEventFieldSpec[]): Record<string, string | boolean> {
  const out: Record<string, string | boolean> = {}
  for (const f of fields) {
    if (f.type === 'boolean') {
      out[f.name] = Boolean(f.default)
    } else if (f.type === 'json') {
      out[f.name] = JSON.stringify(f.default ?? {}, null, 2)
    } else {
      out[f.name] = f.default === undefined || f.default === null ? '' : String(f.default)
    }
  }
  return out
}

function base64ByteLength(b64: string): number {
  const clean = b64.replace(/\s+/g, '')
  const padding = clean.endsWith('==') ? 2 : clean.endsWith('=') ? 1 : 0
  return Math.max(0, Math.floor((clean.length * 3) / 4) - padding)
}

async function readFileAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result || ''))
    reader.onerror = () => reject(new Error('读取图片文件失败'))
    reader.readAsDataURL(file)
  })
}

async function loadImageElement(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image()
    img.onload = () => resolve(img)
    img.onerror = () => reject(new Error('无法解码图片文件，请选择有效的 JPG / PNG / WebP 图片'))
    img.src = src
  })
}

/**
 * Convert an uploaded local photo into a valid JPEG within `maxBytes` for ItcNetTVSDK.
 * Keeps original JPEG bytes untouched when already JPEG and under limit.
 */
async function prepareSdkJpeg(file: File, maxBytes: number): Promise<UploadedImage> {
  const dataUrl = await readFileAsDataUrl(file)
  const img = await loadImageElement(dataUrl)
  const commaIdx = dataUrl.indexOf(',')
  const rawBase64 = commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : dataUrl
  const isJpeg = rawBase64.startsWith('/9j/')
  if (isJpeg && file.size > 0 && file.size <= maxBytes) {
    return {
      name: file.name,
      dataUrl,
      base64: rawBase64,
      bytes: base64ByteLength(rawBase64),
    }
  }

  const canvas = document.createElement('canvas')
  const ctx = canvas.getContext('2d')
  if (!ctx) throw new Error('浏览器不支持 Canvas 图片转码')

  let width = img.naturalWidth || img.width || 640
  let height = img.naturalHeight || img.height || 360
  const maxDim = 1920
  if (width > maxDim || height > maxDim) {
    const scale = maxDim / Math.max(width, height)
    width = Math.max(1, Math.round(width * scale))
    height = Math.max(1, Math.round(height * scale))
  }

  let quality = 0.9
  for (let attempt = 0; attempt < 6; attempt += 1) {
    canvas.width = width
    canvas.height = height
    ctx.fillStyle = '#000000'
    ctx.fillRect(0, 0, width, height)
    ctx.drawImage(img, 0, 0, width, height)
    const jpegUrl = canvas.toDataURL('image/jpeg', quality)
    const b64 = jpegUrl.slice(jpegUrl.indexOf(',') + 1)
    const bytes = base64ByteLength(b64)
    if (bytes <= maxBytes) {
      return {
        name: file.name,
        dataUrl: jpegUrl,
        base64: b64,
        bytes,
      }
    }
    if (quality > 0.5) {
      quality = Math.max(0.45, quality - 0.15)
    } else {
      width = Math.max(160, Math.round(width * 0.75))
      height = Math.max(90, Math.round(height * 0.75))
    }
  }
  throw new Error(`图片压缩后仍超过 SDK 上限 (${formatBytes(maxBytes)})`)
}

export function ItcEventSimulator({
  deviceId,
  running,
  channels,
  listeners,
  autoEvent,
  recentEvents,
  onNotify,
  onTriggered,
}: {
  deviceId: string
  running: boolean
  channels: number
  listeners: number
  autoEvent?: ItcAutoEventStatus
  recentEvents: ItcEventRecord[]
  onNotify: (text: string, tone?: 'success' | 'error') => void
  onTriggered: () => void
}) {
  const [catalog, setCatalog] = useState<ItcSdkEventCatalog | null>(null)
  const [catalogError, setCatalogError] = useState('')

  const [category, setCategory] = useState('all')
  const [search, setSearch] = useState('')
  const [selectedKey, setSelectedKey] = useState('motion_detect')
  const [channel, setChannel] = useState(1)
  const [includeImage, setIncludeImage] = useState(true)
  const [burstCount, setBurstCount] = useState(1)
  const [burstInterval, setBurstInterval] = useState(200)

  const [fieldValues, setFieldValues] = useState<Record<string, string | boolean>>({})
  const [alarmerValues, setAlarmerValues] = useState<Record<string, string>>({})
  const [uploadedImages, setUploadedImages] = useState<Record<string, UploadedImage>>({})
  const [customCode, setCustomCode] = useState('')
  const [customJson, setCustomJson] = useState('')
  const [firingKey, setFiringKey] = useState('')
  const [uploadingSlot, setUploadingSlot] = useState('')
  const fileInputs = useRef<Record<string, HTMLInputElement | null>>({})

  // Auto-event scheduler controls
  const [autoScenario, setAutoScenario] = useState(autoEvent?.scenario || 'security')
  const [autoIntervalSec, setAutoIntervalSec] = useState(
    Math.max(1, Math.round((autoEvent?.interval_ms || 3000) / 1000)),
  )
  const [autoChannel, setAutoChannel] = useState(autoEvent?.channel ?? 0)
  const [autoMaxCount, setAutoMaxCount] = useState(autoEvent?.max_count ?? 0)
  const [autoBusy, setAutoBusy] = useState(false)
  const [expandedSeq, setExpandedSeq] = useState<number | null>(null)

  useEffect(() => {
    const ac = new AbortController()
    void api
      .itcSdkEvents(ac.signal)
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
    if (autoChannel > channels) setAutoChannel(0)
  }, [channel, autoChannel, channels])

  const events = useMemo(() => catalog?.events ?? [], [catalog])
  const categories = useMemo(() => catalog?.categories ?? [{ id: 'all', label: '全部' }], [catalog])
  const scenarios = useMemo(
    () =>
      catalog?.scenarios ?? [
        { id: 'security', label: '周界安防巡检' },
        { id: 'campus', label: '平安校园 AI' },
        { id: 'traffic', label: '智慧交通卡口' },
        { id: 'retail', label: '智慧零售分析' },
        { id: 'warehouse', label: '智能仓储巡检' },
        { id: 'classroom', label: '课堂 AI 统计' },
        { id: 'ai_all', label: '全 AI 行为分析' },
        { id: 'capture', label: '人脸抓拍与统计' },
      ],
    [catalog],
  )

  const selectedEvent: ItcSdkEventDef | undefined = useMemo(
    () => events.find(e => e.key === selectedKey) ?? events[0],
    [events, selectedKey],
  )

  const selectedSchema = useMemo(
    () => (selectedEvent && catalog ? catalog.schemas[selectedEvent.payload_kind] : undefined),
    [catalog, selectedEvent],
  )

  const fieldDefaults = useMemo(
    () => defaultFieldState(selectedSchema?.fields ?? []),
    [selectedSchema],
  )
  useEffect(() => {
    setFieldValues({})
  }, [selectedEvent?.key])

  const filteredEvents = useMemo(() => {
    const q = search.trim().toLowerCase()
    return events.filter(item => {
      if (category !== 'all' && item.category !== category) return false
      if (!q) return true
      return (
        item.label.toLowerCase().includes(q)
        || item.key.toLowerCase().includes(q)
        || item.event_name.toLowerCase().includes(q)
        || item.command_hex.toLowerCase().includes(q)
        || item.struct_name.toLowerCase().includes(q)
      )
    })
  }, [events, category, search])

  function resetSelectedFields() {
    if (!selectedSchema) return
    setFieldValues({})
    setAlarmerValues({})
    setCustomJson('')
  }

  async function handleImagePicked(slot: ItcEventImageSlot, file: File | undefined) {
    if (!file) return
    setUploadingSlot(slot.key)
    try {
      const prepared = await prepareSdkJpeg(file, slot.max_bytes)
      setUploadedImages(prev => ({ ...prev, [slot.key]: prepared }))
      setIncludeImage(true)
      onNotify(`已加载${slot.label} (${formatBytes(prepared.bytes)})`)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setUploadingSlot('')
    }
  }

  function clearImageSlot(slotKey: string) {
    setUploadedImages(prev => {
      const next = { ...prev }
      delete next[slotKey]
      return next
    })
    const input = fileInputs.current[slotKey]
    if (input) input.value = ''
  }

  function buildConfiguredFields(): { fields?: Record<string, unknown>; error?: string } {
    const fieldsOut: Record<string, unknown> = {}
    const schemaFields = selectedSchema?.fields ?? []
    for (const spec of schemaFields) {
      const raw = fieldValues[spec.name]
      if (raw === undefined) continue
      if (spec.type === 'boolean') {
        fieldsOut[spec.name] = Boolean(raw)
      } else if (spec.type === 'integer') {
        const str = String(raw ?? '').trim()
        if (str === '') continue
        const num = Number(str)
        if (!Number.isInteger(num)) {
          return { error: `字段 ${spec.label} (${spec.name}) 须为整数` }
        }
        fieldsOut[spec.name] = num
      } else if (spec.type === 'number') {
        const str = String(raw ?? '').trim()
        if (str === '') continue
        const num = Number(str)
        if (!Number.isFinite(num)) {
          return { error: `字段 ${spec.label} (${spec.name}) 须为有效数字` }
        }
        fieldsOut[spec.name] = num
      } else if (spec.type === 'json') {
        const str = String(raw ?? '').trim()
        if (!str) continue
        try {
          fieldsOut[spec.name] = JSON.parse(str)
        } catch {
          return { error: `字段 ${spec.label} (${spec.name}) JSON 格式无效` }
        }
      } else {
        const str = String(raw ?? '')
        fieldsOut[spec.name] = str
      }
    }

    if (customJson.trim()) {
      let parsed: unknown
      try {
        parsed = JSON.parse(customJson)
      } catch {
        return { error: '额外 AlarmInfo JSON 覆盖格式无效' }
      }
      if (!isObject(parsed)) {
        return { error: '额外 AlarmInfo 覆盖须为 JSON 对象' }
      }
      Object.assign(fieldsOut, parsed)
    }

    return { fields: Object.keys(fieldsOut).length > 0 ? fieldsOut : undefined }
  }

  async function fireEvent(
    eventType: string,
    label: string,
    useEditorFields: boolean,
    extra: Record<string, unknown> = {},
  ) {
    if (!running || firingKey) return
    const key = `${eventType}:${label}`
    setFiringKey(key)
    try {
      const payload: Record<string, unknown> = {
        event_type: eventType,
        channel,
        include_image: includeImage,
        ...extra,
      }
      if (burstCount > 1) {
        payload.count = burstCount
        payload.interval_ms = burstInterval
      }

      if (useEditorFields) {
        const { fields, error } = buildConfiguredFields()
        if (error) {
          onNotify(error, 'error')
          return
        }
        if (fields) payload.fields = fields

        const alarmerOut: Record<string, string> = {}
        for (const [k, v] of Object.entries(alarmerValues)) {
          if (v.trim()) alarmerOut[k] = v.trim()
        }
        if (Object.keys(alarmerOut).length > 0) {
          payload.custom_alarmer = alarmerOut
        }
      }

      // Attach locally uploaded photos only when includeImage is enabled.
      // When firing from the editor, strictly follow the selected event's image slots.
      if (includeImage) {
        if (useEditorFields) {
          const slots = selectedSchema?.image_slots ?? []
          for (const slot of slots) {
            const img = uploadedImages[slot.key]
            if (img) {
              payload[slot.param_base64] = img.base64
            }
          }
        } else {
          if (uploadedImages.panorama) payload.panorama_image_base64 = uploadedImages.panorama.base64
          if (uploadedImages.target) payload.target_image_base64 = uploadedImages.target.base64
          if (uploadedImages.lib_face) payload.lib_face_image_base64 = uploadedImages.lib_face.base64
          if (uploadedImages.cap_face) payload.cap_face_image_base64 = uploadedImages.cap_face.base64
          if (uploadedImages.plate) payload.plate_image_base64 = uploadedImages.plate.base64
        }
      }

      const res = await api.action(deviceId, 'trigger_event', payload)
      const rec = isObject(res) ? res : undefined
      const delivered = typeof rec?.delivered_listeners === 'number' ? rec.delivered_listeners : 0
      const hex = typeof rec?.command_hex === 'string' ? rec.command_hex : eventType
      const suffix = burstCount > 1 ? ` ×${burstCount}` : ''
      onNotify(`${label}${suffix} (${hex}) · 送达 ${delivered}`)
      onTriggered()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setFiringKey('')
    }
  }

  async function toggleAutoEvents(start: boolean) {
    if (!running || autoBusy) return
    setAutoBusy(true)
    try {
      if (start) {
        await api.action(deviceId, 'start_auto_events', {
          scenario: autoScenario,
          interval_ms: Math.max(500, autoIntervalSec * 1000),
          channel: autoChannel,
          include_image: includeImage,
          max_count: autoMaxCount,
        })
        onNotify('已开启自动事件模拟')
      } else {
        await api.action(deviceId, 'stop_auto_events', {})
        onNotify('已停止自动事件模拟')
      }
      onTriggered()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setAutoBusy(false)
    }
  }

  async function clearHistory() {
    if (!running) return
    try {
      await api.action(deviceId, 'clear_event_history', {})
      setExpandedSeq(null)
      onTriggered()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    }
  }

  const autoRunning = Boolean(autoEvent?.enabled)
  const scalarFields = (selectedSchema?.fields ?? []).filter(f => f.type !== 'json')
  const jsonFields = (selectedSchema?.fields ?? []).filter(f => f.type === 'json')
  const imageSlots = selectedSchema?.image_slots ?? []

  return (
    <div className="event-studio">
      {/* 1. Scheduled Auto-Simulation Strip */}
      <section className="card">
        <div className="card-head">
          <h2 className="card-title">
            <Repeat size={15} style={{ color: 'var(--accent)' }} />
            定时自动模拟
          </h2>
          <div className="row-actions">
            {catalog?.sdk_version && (
              <span className="sub-tag mono">{catalog.sdk_version} · {catalog.total_events} 事件</span>
            )}
            <StatusBadge
              tone={listeners > 0 ? 'good' : 'muted'}
              label={listeners > 0 ? `${listeners} 监听在线` : '无监听客户端'}
            />
            {autoRunning && (
              <StatusBadge
                tone="info"
                label={`已推送 ${autoEvent?.sent_count ?? 0}${autoEvent?.max_count ? ` / ${autoEvent.max_count}` : ''}`}
                pulse
              />
            )}
          </div>
        </div>
        <div className="card-body">
          <div className="auto-event-bar">
            <label className="event-param">
              <span>场景剧本</span>
              <select
                value={autoScenario}
                disabled={!running || autoRunning}
                onChange={e => setAutoScenario(e.target.value)}
              >
                {scenarios.map(s => (
                  <option key={s.id} value={s.id}>{s.label}</option>
                ))}
              </select>
            </label>

            <label className="event-param">
              <span>推送间隔</span>
              <select
                value={autoIntervalSec}
                disabled={!running || autoRunning}
                onChange={e => setAutoIntervalSec(Number(e.target.value))}
              >
                <option value={1}>每 1 秒</option>
                <option value={2}>每 2 秒</option>
                <option value={3}>每 3 秒</option>
                <option value={5}>每 5 秒</option>
                <option value={10}>每 10 秒</option>
                <option value={30}>每 30 秒</option>
              </select>
            </label>

            <label className="event-param">
              <span>通道模式</span>
              <select
                value={autoChannel}
                disabled={!running || autoRunning}
                onChange={e => setAutoChannel(Number(e.target.value))}
              >
                <option value={0}>全通道轮询 ({channels}ch)</option>
                {Array.from({ length: channels }, (_, i) => i + 1).map(ch => (
                  <option key={ch} value={ch}>固定 CH{String(ch).padStart(2, '0')}</option>
                ))}
              </select>
            </label>

            <label className="event-param">
              <span>发送上限</span>
              <select
                value={autoMaxCount}
                disabled={!running || autoRunning}
                onChange={e => setAutoMaxCount(Number(e.target.value))}
              >
                <option value={0}>持续推送</option>
                <option value={10}>10 条</option>
                <option value={30}>30 条</option>
                <option value={100}>100 条</option>
              </select>
            </label>

            <div className="auto-event-action">
              {autoRunning ? (
                <button
                  type="button"
                  className="btn power-off"
                  disabled={!running || autoBusy}
                  onClick={() => void toggleAutoEvents(false)}
                >
                  <CircleStop size={14} strokeWidth={2.2} />
                  <span>停止自动推送</span>
                </button>
              ) : (
                <button
                  type="button"
                  className="btn primary"
                  disabled={!running || autoBusy}
                  onClick={() => void toggleAutoEvents(true)}
                >
                  <Sparkles size={14} />
                  <span>开启自动推送</span>
                </button>
              )}
            </div>
          </div>
        </div>
      </section>

      {catalogError && <Notice>{catalogError}</Notice>}

      {/* 2. Event Picker + Full-Field Configurator + Recent History */}
      <div className="event-studio-grid">
        <div className="detail-col">
          {/* 2a. Event Selector */}
          <section className="card">
            <div className="card-head">
              <h2 className="card-title">
                <BellRing size={15} style={{ color: 'var(--accent)' }} />
                选择 SDK 事件
                <span className="sub-tag mono">{filteredEvents.length} / {events.length}</span>
              </h2>
              <div className="row-actions">
                <span className="event-toggle-label">
                  <Camera size={13} />
                  <span>附带抓拍图</span>
                </span>
                <AppleSwitch
                  checked={includeImage}
                  disabled={!running}
                  label="附带抓拍图"
                  onChange={setIncludeImage}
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
                <SearchInput
                  compact
                  ariaLabel="搜索 SDK 事件"
                  placeholder="搜名称、0x 命令码或结构体"
                  value={search}
                  onChange={setSearch}
                />
              </div>

              {!catalog ? (
                <div className="empty-inline" style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <LoaderCircle size={15} className="spin" />
                  <span>正在加载最新 SDK 事件表…</span>
                </div>
              ) : (
                <div className="event-grid event-grid-scroll">
                  {filteredEvents.map(item => {
                    const active = selectedEvent?.key === item.key
                    const quickBusy = firingKey === `${item.key}:${item.label}`
                    return (
                      <div key={item.key} className={`event-chip-item${active ? ' active' : ''}`}>
                        <button
                          type="button"
                          className={`event-btn${active ? ' active' : ''}`}
                          onClick={() => setSelectedKey(item.key)}
                          title={`${item.event_name} (${item.struct_name})`}
                        >
                          <span className="event-btn-label">{item.label}</span>
                          <span className="event-code mono">{item.command_hex}</span>
                        </button>
                        <button
                          type="button"
                          className="event-quick-fire"
                          disabled={!running || Boolean(firingKey)}
                          title={`一键直接触发 ${item.label}`}
                          aria-label={`一键触发 ${item.label}`}
                          onClick={() => void fireEvent(item.key, item.label, false)}
                        >
                          {quickBusy ? <LoaderCircle size={12} className="spin" /> : <Zap size={12} />}
                        </button>
                      </div>
                    )
                  })}
                </div>
              )}

              <form
                className="custom-event-row"
                onSubmit={e => {
                  e.preventDefault()
                  if (customCode.trim()) void fireEvent(customCode.trim(), customCode.trim(), true)
                }}
              >
                <input
                  type="text"
                  className="mono"
                  placeholder="自定义命令码（如 0x3049 / 0x6200），按下方字段发送"
                  value={customCode}
                  disabled={!running || Boolean(firingKey)}
                  onChange={e => setCustomCode(e.target.value)}
                />
                <button
                  type="submit"
                  className="btn secondary sm"
                  disabled={!running || Boolean(firingKey) || !customCode.trim()}
                >
                  <Zap size={13} />
                  <span>触发命令码</span>
                </button>
              </form>
            </div>
          </section>

          {/* 2b. Full-Field Event Editor & Local Photo Upload */}
          {selectedEvent && selectedSchema && (
            <section className="card sticky-head-card">
              <div className="card-head">
                <h2 className="card-title">
                  <span>{selectedEvent.label}</span>
                  <span className="sub-tag mono">{selectedEvent.command_hex}</span>
                  <span className="sub-tag mono">{selectedSchema.struct_name}</span>
                </h2>
                <div className="row-actions">
                  <button
                    type="button"
                    className="btn ghost xs"
                    onClick={resetSelectedFields}
                    title="恢复该事件所有字段的默认值"
                  >
                    <RotateCcw size={12} />
                    <span>重置字段</span>
                  </button>
                  <button
                    type="button"
                    className="btn primary sm"
                    disabled={!running || Boolean(firingKey)}
                    onClick={() => void fireEvent(selectedEvent.key, selectedEvent.label, true)}
                  >
                    {firingKey === `${selectedEvent.key}:${selectedEvent.label}` ? (
                      <LoaderCircle size={13} className="spin" />
                    ) : (
                      <Send size={13} />
                    )}
                    <span>{burstCount > 1 ? `发送 ×${burstCount}` : '发送模拟事件'}</span>
                  </button>
                </div>
              </div>

              <div className="card-body">
                {/* Common dispatch controls */}
                <div className="event-toolbar">
                  {channels > 1 && (
                    <label className="event-param">
                      <span>通道</span>
                      <select
                        value={channel}
                        disabled={!running}
                        onChange={e => setChannel(Number(e.target.value))}
                      >
                        {Array.from({ length: channels }, (_, i) => i + 1).map(ch => (
                          <option key={ch} value={ch}>CH{String(ch).padStart(2, '0')}</option>
                        ))}
                      </select>
                    </label>
                  )}
                  <label className="event-param">
                    <span>连发次数</span>
                    <select
                      value={burstCount}
                      disabled={!running}
                      onChange={e => setBurstCount(Number(e.target.value))}
                    >
                      <option value={1}>单次 (×1)</option>
                      <option value={3}>连发 ×3</option>
                      <option value={5}>连发 ×5</option>
                      <option value={10}>连发 ×10</option>
                      <option value={20}>连发 ×20</option>
                    </select>
                  </label>
                  {burstCount > 1 && (
                    <label className="event-param">
                      <span>连发间隔</span>
                      <select
                        value={burstInterval}
                        disabled={!running}
                        onChange={e => setBurstInterval(Number(e.target.value))}
                      >
                        <option value={0}>立即并发</option>
                        <option value={100}>100 ms</option>
                        <option value={200}>200 ms</option>
                        <option value={500}>500 ms</option>
                        <option value={1000}>1000 ms</option>
                      </select>
                    </label>
                  )}
                </div>

                {/* Local photo upload slots */}
                {imageSlots.length > 0 && (
                  <div className="event-image-section">
                    <div className="event-group-title">
                      本地照片上传（自动转为符合 SDK 规格的 JPEG，留空则使用内置示例图）
                    </div>
                    <div className="event-image-slots">
                      {imageSlots.map(slot => {
                        const uploaded = uploadedImages[slot.key]
                        const isUploading = uploadingSlot === slot.key
                        return (
                          <div key={slot.key} className="event-image-slot">
                            <div className="event-image-slot-head">
                              <div>
                                <div className="event-image-slot-title">{slot.label}</div>
                                <div className="event-image-slot-key mono">{slot.base64_field}</div>
                              </div>
                              <div className="row-actions">
                                <input
                                  ref={el => {
                                    fileInputs.current[slot.key] = el
                                  }}
                                  type="file"
                                  accept="image/jpeg,image/jpg,image/png,image/webp,image/bmp"
                                  style={{ display: 'none' }}
                                  onChange={e => {
                                    const file = e.target.files?.[0]
                                    e.target.value = ''
                                    void handleImagePicked(slot, file)
                                  }}
                                />
                                <button
                                  type="button"
                                  className="btn secondary xs"
                                  disabled={isUploading}
                                  onClick={() => fileInputs.current[slot.key]?.click()}
                                >
                                  {isUploading ? (
                                    <LoaderCircle size={12} className="spin" />
                                  ) : (
                                    <ImagePlus size={12} />
                                  )}
                                  <span>{uploaded ? '更换照片' : '选择本地照片'}</span>
                                </button>
                                {uploaded && (
                                  <button
                                    type="button"
                                    className="btn ghost xs"
                                    title="清除并恢复默认示例图"
                                    onClick={() => clearImageSlot(slot.key)}
                                  >
                                    <X size={12} />
                                  </button>
                                )}
                              </div>
                            </div>
                            {uploaded && (
                              <div className="event-image-preview">
                                <img src={uploaded.dataUrl} alt={slot.label} />
                                <div className="event-image-meta">
                                  <span className="truncate">{uploaded.name}</span>
                                  <span className="sub-tag mono">{formatBytes(uploaded.bytes)}</span>
                                </div>
                              </div>
                            )}
                          </div>
                        )
                      })}
                    </div>
                  </div>
                )}

                {/* Scalar struct fields */}
                {scalarFields.length > 0 && (
                  <div className="event-fields-grid">
                    {scalarFields.map(spec => (
                      <div key={spec.name} className="event-param">
                        <div className="event-field-label">
                          <span>{spec.label}</span>
                          <code className="event-field-key">{spec.name}</code>
                        </div>
                        {spec.type === 'boolean' ? (
                          <div style={{ display: 'flex', alignItems: 'center', height: 36 }}>
                            <AppleSwitch
                              checked={Boolean(fieldValues[spec.name] ?? fieldDefaults[spec.name])}
                              label={spec.label}
                              onChange={checked =>
                                setFieldValues(prev => ({ ...prev, [spec.name]: checked }))
                              }
                            />
                          </div>
                        ) : (
                          <input
                            type={spec.type === 'integer' || spec.type === 'number' ? 'number' : 'text'}
                            step={spec.type === 'number' ? '0.01' : '1'}
                            className={spec.type === 'string' ? undefined : 'mono'}
                            title={spec.description}
                            placeholder={spec.description}
                            value={String(fieldValues[spec.name] ?? fieldDefaults[spec.name] ?? '')}
                            onChange={e =>
                              setFieldValues(prev => ({ ...prev, [spec.name]: e.target.value }))
                            }
                          />
                        )}
                        <span className="event-field-hint">{spec.description}</span>
                      </div>
                    ))}
                  </div>
                )}

                {/* Structured JSON array/object fields */}
                {jsonFields.length > 0 && (
                  <div className="event-json-fields">
                    {jsonFields.map(spec => (
                      <div key={spec.name} className="event-param">
                        <div className="event-field-label">
                          <span>{spec.label}</span>
                          <code className="event-field-key">{spec.name}</code>
                        </div>
                        <textarea
                          className="mono custom-json-area"
                          rows={5}
                          spellCheck={false}
                          value={String(fieldValues[spec.name] ?? fieldDefaults[spec.name] ?? '')}
                          onChange={e =>
                            setFieldValues(prev => ({ ...prev, [spec.name]: e.target.value }))
                          }
                        />
                        <span className="event-field-hint">{spec.description}</span>
                      </div>
                    ))}
                  </div>
                )}

                {/* Optional Alarmer & extra JSON overrides */}
                <details className="form-disclosure" style={{ marginTop: 12 }}>
                  <summary>
                    <ChevronDown size={14} />
                    <span>高级：Alarmer 设备信息覆盖与额外 JSON 字段</span>
                  </summary>
                  <div className="form-disclosure-body" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
                    <div className="event-fields-grid">
                      {(catalog?.alarmer_fields ?? []).map(af => (
                        <div key={af.name} className="event-param">
                          <div className="event-field-label">
                            <span>{af.label}</span>
                            <code className="event-field-key">{af.name}</code>
                          </div>
                          <input
                            type="text"
                            placeholder={af.description}
                            value={alarmerValues[af.name] ?? ''}
                            onChange={e =>
                              setAlarmerValues(prev => ({ ...prev, [af.name]: e.target.value }))
                            }
                          />
                        </div>
                      ))}
                    </div>
                    <div className="event-param">
                      <div className="event-field-label">
                        <span>额外 AlarmInfo JSON 覆盖</span>
                        <code className="event-field-key">custom_alarm_info</code>
                      </div>
                      <textarea
                        className="mono custom-json-area"
                        rows={3}
                        placeholder='{"CustomKey": "value"}'
                        value={customJson}
                        onChange={e => setCustomJson(e.target.value)}
                      />
                    </div>
                  </div>
                </details>
              </div>
            </section>
          )}
        </div>

        {/* Right column: Push history */}
        <section className="card event-history-card">
          <div className="card-head">
            <h2 className="card-title">
              推送历史
              <span className="sub-tag mono">{recentEvents.length}</span>
            </h2>
            {recentEvents.length > 0 && (
              <button
                type="button"
                className="btn ghost xs"
                disabled={!running}
                onClick={() => void clearHistory()}
              >
                <Eraser size={12} />
                <span>清空</span>
              </button>
            )}
          </div>
          <div className="card-body">
            {recentEvents.length > 0 ? (
              <div className="event-history-list">
                {recentEvents.slice(0, 40).map(ev => {
                  const expanded = expandedSeq === ev.seq
                  return (
                    <div key={ev.seq} className="event-history-item">
                      <button
                        type="button"
                        className="event-history-row clickable-row"
                        onClick={() => setExpandedSeq(expanded ? null : ev.seq)}
                      >
                        <span className="sub-tag mono">{ev.command_hex}</span>
                        <span className="event-history-label">{ev.label}</span>
                        {ev.source === 'auto' && <span className="sub-tag">自动</span>}
                        {ev.source === 'burst' && <span className="sub-tag">连发</span>}
                        {ev.has_image && <span className="sub-tag" title="含 JPEG 抓拍图">图</span>}
                        {ev.detail && <span className="sub-tag">{ev.detail}</span>}
                        <span className="sub-tag mono">CH{String(ev.channel).padStart(2, '0')}</span>
                        <span className="event-history-meta mono">
                          送达 {ev.delivered_listeners} · {formatEventTime(ev.timestamp_ms)}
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
