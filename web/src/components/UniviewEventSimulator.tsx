import { type DragEvent, type KeyboardEvent, useEffect, useMemo, useRef, useState } from 'react'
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
  jsonText,
  type ItcAutoEventStatus,
  type UniviewEventDef,
  type UniviewEventRecord,
  type UniviewEventCatalog,
} from '../api'
import { formatEventTime, prepareEventJpeg, type UploadedEventImage } from './eventUtils'
import { AppleSwitch, CopyChip, Notice, SearchInput, StatusBadge } from './ui'

const MAX_IMAGE_BYTES = 3 * 1024 * 1024
const FALLBACK_SCENARIOS = [
  { id: 'security', label: '周界安防巡检' },
  { id: 'safety', label: '安全生产合规' },
  { id: 'behavior', label: '人员行为分析' },
  { id: 'crowd', label: '客流与热度统计' },
  { id: 'fire', label: '消防与测温' },
  { id: 'structure', label: '人脸与结构化' },
  { id: 'all', label: '全事件轮询' },
]

function shortPathTag(def: UniviewEventDef): string {
  if (def.notification.includes('/V1.1/')) return 'V1.1'
  return `Bit ${def.category_bit}`
}

function isV11Notification(notification: string): boolean {
  return notification.includes('/V1.1/')
}

export function UniviewEventSimulator({
  deviceId,
  running,
  channels,
  subscribers,
  autoEvent,
  recentEvents,
  onNotify,
  onTriggered,
}: {
  deviceId: string
  running: boolean
  channels: number
  subscribers: number
  autoEvent?: ItcAutoEventStatus
  recentEvents: UniviewEventRecord[]
  onNotify: (text: string, tone?: 'success' | 'error') => void
  onTriggered: () => void
}) {
  const [catalog, setCatalog] = useState<UniviewEventCatalog | null>(null)
  const [catalogError, setCatalogError] = useState('')
  const [attempt, setAttempt] = useState(0)

  const [category, setCategory] = useState('all')
  const [search, setSearch] = useState('')
  const [selectedKey, setSelectedKey] = useState('alarm')
  const [channel, setChannel] = useState(1)
  const [includeImage, setIncludeImage] = useState(true)
  const [burstCount, setBurstCount] = useState(1)
  const [burstInterval, setBurstInterval] = useState(200)

  const [eventDrafts, setEventDrafts] = useState<Record<string, Record<string, string>>>({})
  const [extraJsonDrafts, setExtraJsonDrafts] = useState<Record<string, string>>({})
  const [uploadedByEvent, setUploadedByEvent] = useState<Record<string, UploadedEventImage>>({})
  const [uploading, setUploading] = useState(false)
  const [dragOver, setDragOver] = useState(false)
  const [firingKey, setFiringKey] = useState('')
  const [sendError, setSendError] = useState('')
  const [invalidField, setInvalidField] = useState('')
  const [customInput, setCustomInput] = useState('')
  const [expandedSeq, setExpandedSeq] = useState<number | null>(null)
  const [clearing, setClearing] = useState(false)
  const fileInput = useRef<HTMLInputElement>(null)

  const [autoScenario, setAutoScenario] = useState(autoEvent?.scenario || 'security')
  const [autoIntervalSec, setAutoIntervalSec] = useState(
    Math.max(1, Math.round((autoEvent?.interval_ms || 3000) / 1000)),
  )
  const [autoChannel, setAutoChannel] = useState(autoEvent?.channel ?? 0)
  const [autoMaxCount, setAutoMaxCount] = useState(autoEvent?.max_count ?? 0)
  const [autoBusy, setAutoBusy] = useState(false)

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
  }, [attempt])

  useEffect(() => {
    if (channel > channels) setChannel(1)
    if (autoChannel > channels) setAutoChannel(0)
  }, [channel, autoChannel, channels])

  useEffect(() => {
    if (!autoEvent?.enabled) return
    setAutoScenario(autoEvent.scenario || 'security')
    setAutoIntervalSec(Math.max(1, Math.round((autoEvent.interval_ms || 3000) / 1000)))
    setAutoChannel(autoEvent.channel ?? 0)
    setAutoMaxCount(autoEvent.max_count ?? 0)
  }, [autoEvent?.enabled, autoEvent?.scenario, autoEvent?.interval_ms, autoEvent?.channel, autoEvent?.max_count])

  const events = useMemo(() => catalog?.events ?? [], [catalog])
  const categories = useMemo(() => catalog?.categories ?? [{ id: 'all', label: '全部' }], [catalog])
  const scenarios = useMemo(
    () => (catalog?.scenarios?.length ? catalog.scenarios : FALLBACK_SCENARIOS),
    [catalog],
  )

  const filteredEvents = useMemo(() => {
    const q = search.trim().toLowerCase()
    return events.filter(item => {
      if (category !== 'all' && item.category !== category) return false
      if (!q) return true
      return (
        item.label.toLowerCase().includes(q)
        || item.key.toLowerCase().includes(q)
        || item.notification.toLowerCase().includes(q)
        || item.path.toLowerCase().includes(q)
        || item.default_alarm_type.toLowerCase().includes(q)
      )
    })
  }, [events, category, search])

  const selectedEvent = useMemo(() => {
    if (filteredEvents.length === 0) return events.find(e => e.key === selectedKey) ?? events[0]
    return filteredEvents.find(e => e.key === selectedKey) ?? filteredEvents[0]
  }, [events, filteredEvents, selectedKey])

  const selectedSchema = useMemo(
    () => (selectedEvent && catalog ? catalog.schemas[selectedEvent.key] : undefined),
    [catalog, selectedEvent],
  )

  const schemaFields = selectedSchema?.fields ?? []
  const fieldValues = selectedEvent ? eventDrafts[selectedEvent.key] ?? {} : {}
  const customJson = selectedEvent ? extraJsonDrafts[selectedEvent.key] ?? '' : ''
  const uploaded = selectedEvent ? uploadedByEvent[selectedEvent.key] ?? null : null
  const hasDraft = Object.keys(fieldValues).length > 0 || customJson.trim().length > 0
  const selectedChannel = channel <= channels ? channel : 1
  const supportsImage = Boolean(selectedSchema?.supports_image)

  function clearError() {
    if (sendError) setSendError('')
    if (invalidField) setInvalidField('')
  }

  function updateField(name: string, val: string) {
    if (!selectedEvent) return
    setEventDrafts(prev => ({
      ...prev,
      [selectedEvent.key]: { ...prev[selectedEvent.key], [name]: val },
    }))
    clearError()
  }

  function resetSelectedFields() {
    if (!selectedEvent) return
    setEventDrafts(prev => {
      const next = { ...prev }
      delete next[selectedEvent.key]
      return next
    })
    setExtraJsonDrafts(prev => {
      const next = { ...prev }
      delete next[selectedEvent.key]
      return next
    })
    clearError()
  }

  async function handleImagePicked(file: File | undefined) {
    if (!file || !selectedEvent) return
    const eventKey = selectedEvent.key
    setUploading(true)
    clearError()
    try {
      const prepared = await prepareEventJpeg(file, MAX_IMAGE_BYTES)
      setUploadedByEvent(prev => ({ ...prev, [eventKey]: prepared }))
      setIncludeImage(true)
      onNotify(`已加载抓拍图 (${formatBytes(prepared.bytes)})`)
    } catch (err) {
      setSendError(errorMessage(err))
    } finally {
      setUploading(false)
    }
  }

  function clearUploadedImage() {
    if (!selectedEvent) return
    const eventKey = selectedEvent.key
    setUploadedByEvent(prev => {
      if (!(eventKey in prev)) return prev
      const next = { ...prev }
      delete next[eventKey]
      return next
    })
    if (fileInput.current) fileInput.current.value = ''
  }

  function handleDrop(event: DragEvent<HTMLDivElement>) {
    event.preventDefault()
    setDragOver(false)
    if (!running || uploading) return
    const file = event.dataTransfer.files?.[0]
    if (file) void handleImagePicked(file)
  }

  function buildConfiguredFields(): { fields?: Record<string, unknown>; error?: string; field?: string } {
    const out: Record<string, unknown> = {}
    for (const spec of schemaFields) {
      const raw = fieldValues[spec.name]
      if (raw === undefined) continue
      if (spec.type === 'integer' || spec.type === 'number') {
        const str = raw.trim()
        if (!str) continue
        const num = Number(str)
        if (!(spec.type === 'integer' ? Number.isInteger(num) : Number.isFinite(num))) {
          return {
            error: `字段 ${spec.label} (${spec.name}) 须为${spec.type === 'integer' ? '整数' : '有效数字'}`,
            field: spec.name,
          }
        }
        out[spec.name] = num
      } else {
        out[spec.name] = raw
      }
    }

    if (customJson.trim()) {
      let parsed: unknown
      try {
        parsed = JSON.parse(customJson)
      } catch {
        return { error: '额外 JSON 字段格式无效', field: '__custom_json__' }
      }
      if (!isObject(parsed)) {
        return { error: '额外字段覆盖须为 JSON 对象', field: '__custom_json__' }
      }
      Object.assign(out, parsed)
    }

    return { fields: Object.keys(out).length > 0 ? out : undefined }
  }

  async function fireEvent(
    eventType: string,
    label: string,
    useEditorFields: boolean,
    canAttachImage: boolean,
  ) {
    if (!running || firingKey || uploading) return
    const busyId = useEditorFields ? `editor:${eventType}` : `quick:${eventType}`
    setFiringKey(busyId)
    clearError()
    try {
      const payload: Record<string, unknown> = {
        event_type: eventType,
        channel: selectedChannel,
        include_image: includeImage && canAttachImage,
      }
      if (burstCount > 1) {
        payload.count = burstCount
        payload.interval_ms = burstInterval
      }
      if (useEditorFields) {
        const { fields, error, field } = buildConfiguredFields()
        if (error) {
          setSendError(error)
          setInvalidField(field ?? '')
          return
        }
        if (fields) payload.fields = fields
      }
      const eventUpload = uploadedByEvent[eventType]
      if (includeImage && canAttachImage && eventUpload) {
        payload.image_base64 = eventUpload.base64
      }

      const res = await api.action(deviceId, 'trigger_uniview_event', payload)
      const rec = isObject(res) ? res : undefined
      const delivered = typeof rec?.total_delivered === 'number'
        ? rec.total_delivered
        : typeof rec?.delivered === 'number' ? rec.delivered : 0
      const failed = typeof rec?.total_failed === 'number'
        ? rec.total_failed
        : typeof rec?.failed === 'number' ? rec.failed : 0
      const suffix = burstCount > 1 ? ` ×${burstCount}` : ''
      if (failed > 0) {
        onNotify(`${label}${suffix} · 送达 ${delivered}，失败 ${failed}`, 'error')
      } else if (delivered > 0) {
        onNotify(`${label}${suffix} · 已送达 ${delivered} 个订阅`)
      } else {
        onNotify(`${label}${suffix} · 已记录（当前无匹配订阅）`)
      }
      onTriggered()
    } catch (err) {
      const msg = errorMessage(err)
      setSendError(msg)
      onNotify(msg, 'error')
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
    if (!running || clearing) return
    setClearing(true)
    try {
      await api.action(deviceId, 'clear_event_history', {})
      setExpandedSeq(null)
      onNotify('已清空推送历史')
      onTriggered()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setClearing(false)
    }
  }

  function handleEditorKeyDown(event: KeyboardEvent<HTMLElement>) {
    if ((event.metaKey || event.ctrlKey) && event.key === 'Enter' && selectedEvent) {
      event.preventDefault()
      void fireEvent(selectedEvent.key, selectedEvent.label, true, supportsImage)
    }
  }

  const autoRunning = Boolean(autoEvent?.enabled)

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
            {catalog?.catalog_version && (
              <span className="sub-tag mono">{catalog.catalog_version} · {catalog.total_events} 事件</span>
            )}
            <StatusBadge
              tone={subscribers > 0 ? 'good' : 'muted'}
              label={subscribers > 0 ? `${subscribers} 订阅在线` : '无订阅客户端'}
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
          {!running ? (
            <p className="event-inline-note">启动设备后可发送手动事件或开启定时自动模拟</p>
          ) : subscribers === 0 ? (
            <p className="event-inline-note">当前无 LAPI 订阅客户端，发送的事件将仅记录到右侧推送历史</p>
          ) : null}
        </div>
      </section>

      {catalogError && (
        <div className="row-actions">
          <Notice>加载宇视事件表失败：{catalogError}</Notice>
          <button
            type="button"
            className="btn secondary sm"
            onClick={() => { setCatalogError(''); setAttempt(n => n + 1) }}
          >
            重试
          </button>
        </div>
      )}

      {/* 2. Event Picker + Field Editor + Sticky History */}
      <div className="event-studio-grid">
        <div className="detail-col">
          {/* 2a. Event Picker */}
          <section className="card">
            <div className="card-head">
              <h2 className="card-title">
                <BellRing size={15} style={{ color: 'var(--accent)' }} />
                选择宇视事件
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
                      onClick={() => {
                        setCategory(cat.id)
                        clearError()
                      }}
                    >
                      {cat.label}
                    </button>
                  ))}
                </div>
                <SearchInput
                  compact
                  ariaLabel="搜索宇视事件"
                  placeholder="搜名称、路径或 AlarmType"
                  value={search}
                  onChange={val => {
                    setSearch(val)
                    clearError()
                  }}
                />
              </div>

              {!catalog ? (
                <div className="empty-inline" style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <LoaderCircle size={15} className="spin" />
                  <span>正在加载宇视 LiteAPI 事件表…</span>
                </div>
              ) : filteredEvents.length === 0 ? (
                <div className="event-empty-filter">
                  <span>没有匹配的事件</span>
                  <button
                    type="button"
                    className="btn ghost xs"
                    onClick={() => { setSearch(''); setCategory('all') }}
                  >
                    清空筛选
                  </button>
                </div>
              ) : (
                <div className="event-grid event-grid-scroll">
                  {filteredEvents.map(item => {
                    const active = selectedEvent?.key === item.key
                    const quickBusy = firingKey === `quick:${item.key}`
                    return (
                      <div key={item.key} className={`event-chip-item${active ? ' active' : ''}`}>
                        <button
                          type="button"
                          className={`event-btn${active ? ' active' : ''}`}
                          onClick={() => {
                            setSelectedKey(item.key)
                            clearError()
                          }}
                          title={`${item.label} · ${item.notification}`}
                        >
                          <span className="event-btn-label">{item.label}</span>
                          <span className="event-code mono">{shortPathTag(item)}</span>
                        </button>
                        <button
                          type="button"
                          className="event-quick-fire"
                          disabled={!running || Boolean(firingKey) || uploading}
                          title={`一键直接触发 ${item.label}`}
                          aria-label={`一键触发 ${item.label}`}
                          onClick={() => void fireEvent(item.key, item.label, false, item.supports_image)}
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
                  const raw = customInput.trim()
                  if (raw) void fireEvent(raw, raw, false, true)
                }}
              >
                <input
                  type="text"
                  className="mono"
                  placeholder="自定义事件 key / 路径 / AlarmType（如 CrossLineDetection）"
                  value={customInput}
                  disabled={!running || Boolean(firingKey)}
                  onChange={e => setCustomInput(e.target.value)}
                />
                <button
                  type="submit"
                  className="btn secondary sm"
                  disabled={!running || Boolean(firingKey) || !customInput.trim()}
                >
                  <Zap size={13} />
                  <span>直接触发</span>
                </button>
              </form>
            </div>
          </section>

          {/* 2b. Full-Field Event Editor */}
          {selectedEvent && selectedSchema && (
            <section className="card sticky-head-card" onKeyDown={handleEditorKeyDown}>
              <div className="card-head">
                <h2 className="card-title">
                  <span>{selectedEvent.label}</span>
                  <span className="sub-tag mono">
                    {isV11Notification(selectedSchema.notification) ? 'V1.1 Multipart' : 'V1.0 JSON'}
                  </span>
                  <span className="sub-tag mono">Type Bit {selectedSchema.category_bit}</span>
                </h2>
                <div className="row-actions">
                  <button
                    type="button"
                    className="btn ghost xs"
                    disabled={!hasDraft || Boolean(firingKey)}
                    onClick={resetSelectedFields}
                    title="恢复该事件所有字段默认值"
                  >
                    <RotateCcw size={12} />
                    <span>重置字段</span>
                  </button>
                  <button
                    type="button"
                    className="btn primary sm"
                    disabled={!running || Boolean(firingKey) || uploading}
                    onClick={() => void fireEvent(selectedEvent.key, selectedEvent.label, true, supportsImage)}
                    title="快捷键 Ctrl / ⌘ + Enter"
                  >
                    {firingKey === `editor:${selectedEvent.key}` ? (
                      <LoaderCircle size={13} className="spin" />
                    ) : (
                      <Send size={13} />
                    )}
                    <span>{burstCount > 1 ? `发送 ×${burstCount}` : '发送模拟事件'}</span>
                  </button>
                </div>
              </div>

              <div className="card-body">
                <div className="event-meta-strip">
                  <span className="event-meta-label">通知路径</span>
                  <CopyChip value={selectedSchema.notification} />
                </div>

                {/* Common dispatch controls */}
                <div className="event-toolbar">
                  {channels > 1 && (
                    <label className="event-param">
                      <span>通道</span>
                      <select
                        value={selectedChannel}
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

                {/* Photo upload slot */}
                {supportsImage ? (
                  <div
                    className={`event-image-section${dragOver ? ' drag-over' : ''}`}
                    onDragOver={e => {
                      e.preventDefault()
                      if (running && !uploading) setDragOver(true)
                    }}
                    onDragLeave={() => setDragOver(false)}
                    onDrop={handleDrop}
                  >
                    <div className="event-image-slot-head">
                      <div>
                        <div className="event-image-slot-title">抓拍图上传</div>
                        <div className="event-image-slot-key">
                          支持点击或拖拽上传，自动转码为 JPEG（≤ 3 MB），留空则使用该事件对应的内置实拍照片
                        </div>
                      </div>
                      <div className="row-actions">
                        <input
                          ref={fileInput}
                          type="file"
                          accept="image/jpeg,image/jpg,image/png,image/webp,image/bmp"
                          hidden
                          onChange={e => {
                            const file = e.target.files?.[0]
                            e.target.value = ''
                            void handleImagePicked(file)
                          }}
                        />
                        <button
                          type="button"
                          className="btn secondary xs"
                          disabled={!running || uploading}
                          onClick={() => fileInput.current?.click()}
                        >
                          {uploading ? <LoaderCircle size={12} className="spin" /> : <ImagePlus size={12} />}
                          <span>{uploading ? '处理中…' : uploaded ? '更换图片' : '选择本地图片'}</span>
                        </button>
                        {uploaded && (
                          <button
                            type="button"
                            className="btn ghost xs"
                            title="移除并恢复默认实拍图"
                            aria-label="移除并恢复默认实拍图"
                            onClick={clearUploadedImage}
                          >
                            <X size={12} />
                          </button>
                        )}
                      </div>
                    </div>
                    {uploaded && (
                      <div className="event-image-preview" style={{ marginTop: 10 }}>
                        <img src={uploaded.dataUrl} alt="抓拍图预览" />
                        <div className="event-image-meta">
                          <span className="truncate">{uploaded.name}</span>
                          <div className="row-actions">
                            <span className="sub-tag mono">{formatBytes(uploaded.bytes)}</span>
                            {!includeImage && <span className="sub-tag">当前已关闭附带抓拍图</span>}
                          </div>
                        </div>
                      </div>
                    )}
                  </div>
                ) : (
                  <p className="event-inline-note" style={{ marginBottom: 14 }}>
                    该事件协议定义不含抓拍图字段，发送时自动跳过图片
                  </p>
                )}

                {/* Event fields */}
                {schemaFields.length > 0 && (
                  <div className="event-fields-grid">
                    {schemaFields.map(spec => {
                      const id = `uniview-field-${spec.name}`
                      const defaultStr = spec.default === undefined || spec.default === null ? '' : String(spec.default)
                      const value = fieldValues[spec.name] ?? defaultStr
                      const alarmTypes = spec.name === 'alarm_type' ? catalog?.alarm_types : undefined
                      const invalid = invalidField === spec.name
                      return (
                        <div key={spec.name} className="event-param">
                          <div className="event-field-label">
                            <label htmlFor={id}>{spec.label}</label>
                            <code className="event-field-key">{spec.name}</code>
                          </div>
                          {alarmTypes?.length ? (
                            <select
                              id={id}
                              className={invalid ? 'input-invalid' : undefined}
                              value={value}
                              disabled={!running || Boolean(firingKey)}
                              onChange={e => updateField(spec.name, e.target.value)}
                            >
                              {!alarmTypes.includes(value) && (
                                <option value={value}>{value ? `${value}（默认）` : '默认'}</option>
                              )}
                              {alarmTypes.map(type => (
                                <option key={type} value={type}>{type}</option>
                              ))}
                            </select>
                          ) : (
                            <input
                              id={id}
                              type={spec.type === 'integer' || spec.type === 'number' ? 'number' : 'text'}
                              step={spec.type === 'number' ? '0.01' : '1'}
                              className={[
                                spec.type === 'string' ? '' : 'mono',
                                invalid ? 'input-invalid' : '',
                              ].filter(Boolean).join(' ') || undefined}
                              placeholder={spec.description}
                              value={value}
                              disabled={!running || Boolean(firingKey)}
                              onChange={e => updateField(spec.name, e.target.value)}
                            />
                          )}
                          <span className="event-field-hint">{spec.description}</span>
                        </div>
                      )
                    })}
                  </div>
                )}

                {/* Advanced JSON override */}
                <details className="form-disclosure">
                  <summary>
                    <ChevronDown size={14} />
                    <span>高级：额外 JSON 字段覆盖</span>
                    {customJson.trim() && <span className="sub-tag">已填写</span>}
                  </summary>
                  <div className="form-disclosure-body">
                    <div className="event-param">
                      <div className="event-field-label">
                        <span>深合并到事件 payload</span>
                        <code className="event-field-key">fields</code>
                      </div>
                      <textarea
                        className={`mono custom-json-area${invalidField === '__custom_json__' ? ' input-invalid' : ''}`}
                        rows={3}
                        spellCheck={false}
                        placeholder='{"CustomField": "value"}'
                        value={customJson}
                        disabled={!running || Boolean(firingKey)}
                        onChange={e => {
                          setExtraJsonDrafts(prev => ({ ...prev, [selectedEvent.key]: e.target.value }))
                          clearError()
                        }}
                      />
                    </div>
                  </div>
                </details>

                {sendError && (
                  <div style={{ marginTop: 12 }}>
                    <Notice>{sendError}</Notice>
                  </div>
                )}
              </div>
            </section>
          )}
        </div>

        {/* Right column: Sticky push history */}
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
                disabled={!running || clearing}
                onClick={() => void clearHistory()}
              >
                <Eraser size={12} />
                <span>{clearing ? '清空中' : '清空'}</span>
              </button>
            )}
          </div>
          <div className="card-body">
            {recentEvents.length > 0 ? (
              <div className="event-history-list">
                {recentEvents.slice(0, 50).map(ev => {
                  const expanded = expandedSeq === ev.seq
                  const deliveryClass = ev.failed > 0 ? 'failed' : ev.delivered > 0 ? 'ok' : ''
                  const deliveryText = ev.delivered > 0
                    ? `送达 ${ev.delivered}${ev.failed > 0 ? ` / 失败 ${ev.failed}` : ''}`
                    : ev.failed > 0
                      ? `失败 ${ev.failed}`
                      : '未送达'
                  return (
                    <div key={`${ev.seq}-${ev.timestamp_ms}`} className="event-history-item">
                      <button
                        type="button"
                        className="event-history-row clickable-row"
                        aria-expanded={expanded}
                        onClick={() => setExpandedSeq(expanded ? null : ev.seq)}
                      >
                        <span className="event-history-label">{ev.label}</span>
                        {ev.source === 'auto' && <span className="sub-tag">自动</span>}
                        {ev.source === 'burst' && <span className="sub-tag">连发</span>}
                        {ev.has_image && <span className="sub-tag" title="含抓拍图">图</span>}
                        <span className="sub-tag mono">CH{String(ev.channel).padStart(2, '0')}</span>
                        <span className={`event-history-meta mono ${deliveryClass}`}>
                          {deliveryText} · {formatEventTime(ev.timestamp_ms)}
                        </span>
                        <ChevronDown
                          size={13}
                          className={`event-history-chevron${expanded ? ' open' : ''}`}
                        />
                      </button>
                      {expanded && (
                        <div className="event-history-detail">
                          <div className="event-history-detail-head">
                            <span className="mono event-history-path">{ev.notification}</span>
                            <CopyChip
                              value={jsonText(ev.payload_preview ?? { event_type: ev.event_type, alarm_type: ev.alarm_type })}
                              display="复制 JSON"
                            />
                          </div>
                          <pre className="event-payload-preview">
                            <code>{jsonText(ev.payload_preview ?? { event_type: ev.event_type, alarm_type: ev.alarm_type })}</code>
                          </pre>
                        </div>
                      )}
                    </div>
                  )
                })}
              </div>
            ) : (
              <p className="empty-inline">
                {running ? '选择左侧事件编辑字段后发送，或点击闪电图标一键触发' : '设备未启动'}
              </p>
            )}
          </div>
        </section>
      </div>
    </div>
  )
}
