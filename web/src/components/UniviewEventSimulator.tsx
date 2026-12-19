import { useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronDown,
  ImagePlus,
  LoaderCircle,
  RotateCcw,
  Send,
  X,
} from 'lucide-react'
import {
  api,
  errorMessage,
  formatBytes,
  isObject,
  jsonText,
  type UniviewEventCatalog,
  type UniviewEventRecord,
} from '../api'
import { Notice, StatusBadge } from './ui'

interface UploadedImage {
  name: string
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
    return { name: file.name, base64: rawBase64, bytes: file.size }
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
    if (bytes <= maxBytes) return { name: file.name, base64: b64, bytes }
    if (quality > 0.5) quality -= 0.15
    else {
      width = Math.max(160, Math.round(width * 0.75))
      height = Math.max(90, Math.round(height * 0.75))
    }
  }
  throw new Error(`图片压缩后仍超过上限 (${formatBytes(maxBytes)})`)
}

export function UniviewEventSimulator({
  deviceId, running, channels, subscribers, recentEvents, onNotify, onTriggered,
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
  const [attempt, setAttempt] = useState(0)
  const [category, setCategory] = useState('all')
  const [search, setSearch] = useState('')
  const [selectedKey, setSelectedKey] = useState('alarm')
  const [channel, setChannel] = useState(1)
  const [eventDrafts, setEventDrafts] = useState<Record<string, Record<string, string>>>({})
  const [uploaded, setUploaded] = useState<UploadedImage | null>(null)
  const [uploading, setUploading] = useState(false)
  const [firing, setFiring] = useState(false)
  const [sendError, setSendError] = useState('')
  const fileInput = useRef<HTMLInputElement>(null)

  useEffect(() => {
    const ac = new AbortController()
    void api.univiewEvents(ac.signal).then(data => {
      if (!ac.signal.aborted) setCatalog(data)
    }).catch(err => {
      if (!ac.signal.aborted) setCatalogError(errorMessage(err))
    })
    return () => ac.abort()
  }, [attempt])

  const filteredEvents = useMemo(() => {
    const query = search.trim().toLowerCase()
    return (catalog?.events ?? []).filter(item => (
      (category === 'all' || item.category === category)
      && [item.label, item.key, item.notification, item.default_alarm_type].some(text => text.toLowerCase().includes(query))
    ))
  }, [catalog, category, search])
  const selected = filteredEvents.find(event => event.key === selectedKey) ?? filteredEvents[0]
  const schemaFields = selected ? catalog?.schemas[selected.key]?.fields ?? [] : []
  const fieldValues = selected ? eventDrafts[selected.key] ?? {} : {}
  const selectedChannel = channel <= channels ? channel : 1

  async function pickImage(file: File) {
    setUploading(true)
    setSendError('')
    try {
      setUploaded(await prepareJpeg(file, 3 * 1024 * 1024))
    } catch (err) {
      setSendError(errorMessage(err))
    } finally {
      setUploading(false)
    }
  }

  async function send() {
    if (!selected || !running || firing || uploading) return
    setSendError('')
    const fields: Record<string, unknown> = {}
    for (const spec of schemaFields) {
      const value = fieldValues[spec.name]
      if (value === undefined) continue
      if (spec.type === 'number' || spec.type === 'integer') {
        if (value.trim() === '') continue
        const num = Number(value)
        if (!(spec.type === 'integer' ? Number.isInteger(num) : Number.isFinite(num))) {
          setSendError(`${spec.label}须为${spec.type === 'integer' ? '整数' : '有效数字'}`)
          return
        }
        fields[spec.name] = num
      } else {
        fields[spec.name] = value
      }
    }
    setFiring(true)
    try {
      const payload: Record<string, unknown> = { event_type: selected.key, channel: selectedChannel }
      if (Object.keys(fields).length) payload.fields = fields
      if (uploaded) payload.image_base64 = uploaded.base64
      const res = await api.action(deviceId, 'trigger_uniview_event', payload)
      const delivered = isObject(res) && typeof res.delivered === 'number' ? res.delivered : 0
      const failed = isObject(res) && typeof res.failed === 'number' ? res.failed : 0
      onNotify(delivered > 0 ? `已送达 ${delivered} 个订阅${failed > 0 ? `，${failed} 个失败` : ''}` : '已生成事件，未送达订阅', failed > 0 ? 'error' : 'success')
      onTriggered()
    } catch (err) {
      setSendError(errorMessage(err))
    } finally {
      setFiring(false)
    }
  }

  return (
    <div className="event-studio-grid">
      <section className="card">
        <div className="card-head">
          <h2 className="card-title">发送事件</h2>
          <StatusBadge tone={subscribers ? 'good' : 'muted'} label={subscribers ? `${subscribers} 个订阅` : '无订阅'} />
        </div>
        <form className="card-body form-section" onSubmit={event => { event.preventDefault(); void send() }} noValidate>
          {catalogError ? (
            <>
              <Notice>加载事件失败：{catalogError}</Notice>
              <div><button type="button" className="btn secondary sm" onClick={() => { setCatalogError(''); setAttempt(n => n + 1) }}>重试</button></div>
            </>
          ) : !catalog ? (
            <div className="empty-box" role="status"><LoaderCircle className="spin" size={16} />加载事件中…</div>
          ) : (
            <>
              <div className="field-row-2">
                <div className="field">
                  <label htmlFor="uniview-event-query">搜索事件</label>
                  <input id="uniview-event-query" type="text" placeholder="名称或事件码" value={search}
                    disabled={firing} onChange={e => { setSearch(e.target.value); setSendError('') }}
                    onKeyDown={e => { if (e.key === 'Enter') e.preventDefault() }} />
                </div>
                <div className="field">
                  <label htmlFor="uniview-event-category">分类</label>
                  <select id="uniview-event-category" value={category} disabled={firing}
                    onChange={e => { setCategory(e.target.value); setSendError('') }}>
                    {catalog.categories.map(item => <option key={item.id} value={item.id}>{item.label}</option>)}
                  </select>
                </div>
              </div>
              <div className="field-row-2">
                <div className="field">
                  <label htmlFor="uniview-event-type">事件</label>
                  <select id="uniview-event-type" value={selected?.key ?? ''} disabled={!selected || firing}
                    onChange={e => { setSelectedKey(e.target.value); setSendError('') }}>
                    {!selected && <option value="">无匹配事件</option>}
                    {filteredEvents.map(item => <option key={item.key} value={item.key}>{item.label}</option>)}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="uniview-event-channel">通道</label>
                  <select id="uniview-event-channel" value={selectedChannel} disabled={firing}
                    onChange={e => setChannel(Number(e.target.value))}>
                    {Array.from({ length: channels }, (_, i) => i + 1).map(ch => (
                      <option key={ch} value={ch}>CH{String(ch).padStart(2, '0')}</option>
                    ))}
                  </select>
                </div>
              </div>
              {selected && (
                <details key={selected.key} className="form-disclosure">
                  <summary>
                    <ChevronDown size={14} />事件字段与抓拍图
                    {uploaded && <span className="sub-tag">已附图</span>}
                  </summary>
                  <div className="form-disclosure-body">
                    {schemaFields.length > 0 && (
                      <>
                        <div className="row-actions">
                          <button type="button" className="btn ghost xs" disabled={firing || !Object.keys(fieldValues).length}
                            onClick={() => { setEventDrafts(prev => ({ ...prev, [selected.key]: {} })); setSendError('') }}>
                            <RotateCcw size={12} />恢复默认字段
                          </button>
                        </div>
                        <div className="field-row-2">
                          {schemaFields.map(spec => {
                            const id = `uniview-event-${spec.name}`
                            const value = String(fieldValues[spec.name] ?? spec.default ?? '')
                            const update = (val: string) => {
                              setEventDrafts(prev => ({ ...prev, [selected.key]: { ...prev[selected.key], [spec.name]: val } }))
                              setSendError('')
                            }
                            const alarmTypes = spec.name === 'alarm_type' ? catalog.alarm_types : undefined
                            return (
                              <div key={spec.name} className="field">
                                <label htmlFor={id} title={spec.description}>{spec.label}</label>
                                {alarmTypes?.length ? (
                                  <select id={id} value={value} disabled={firing} onChange={e => update(e.target.value)}>
                                    {!alarmTypes.includes(value) && <option value={value}>{value || '默认'}</option>}
                                    {alarmTypes.map(type => <option key={type} value={type}>{type}</option>)}
                                  </select>
                                ) : (
                                  <input id={id} type={spec.type === 'string' ? 'text' : 'number'} step={spec.type === 'integer' ? 1 : 'any'}
                                    value={value} disabled={firing} onChange={e => update(e.target.value)} />
                                )}
                              </div>
                            )
                          })}
                        </div>
                      </>
                    )}
                    <div className="row-actions event-attachment">
                      <input ref={fileInput} type="file" accept="image/jpeg,image/png,image/webp,image/bmp" hidden
                        onChange={e => {
                          const file = e.target.files?.[0]
                          e.target.value = ''
                          if (file) void pickImage(file)
                        }} />
                      <button type="button" className="btn secondary sm" disabled={uploading || firing} onClick={() => fileInput.current?.click()}>
                        {uploading ? <LoaderCircle size={13} className="spin" /> : <ImagePlus size={13} />}
                        {uploading ? '处理图片中…' : uploaded ? '更换抓拍图' : '添加抓拍图'}
                      </button>
                      {uploaded && (
                        <>
                          <span className="cell-muted">{uploaded.name}（{formatBytes(uploaded.bytes)}）</span>
                          <button type="button" className="btn-icon sm" disabled={uploading || firing} aria-label="移除抓拍图" onClick={() => setUploaded(null)}><X size={14} /></button>
                        </>
                      )}
                    </div>
                  </div>
                </details>
              )}
              {sendError && <Notice>{sendError}</Notice>}
              <div className="row-actions">
                <button type="submit" className="btn primary" disabled={!running || !selected || firing || uploading}>
                  {firing ? <LoaderCircle size={14} className="spin" /> : <Send size={14} />}
                  {firing ? '发送中…' : '发送事件'}
                </button>
                {!running && <span className="cell-muted">启动设备后可发送</span>}
              </div>
            </>
          )}
        </form>
      </section>

      <section className="card event-history-card">
        <div className="card-head"><h2 className="card-title">发送记录</h2></div>
        <div className="card-body">
          {recentEvents.length ? (
            <div className="event-history-list">
              {recentEvents.map(ev => (
                <details key={`${ev.seq}-${ev.timestamp_ms}`} className="event-history-item">
                  <summary className="event-history-row">
                    <span className="event-history-label">{ev.label}</span>
                    <span className="sub-tag mono">CH{String(ev.channel).padStart(2, '0')}</span>
                    {ev.has_image && <span className="sub-tag">含图</span>}
                    <span className="event-history-meta mono">
                      {ev.delivered ? `送达 ${ev.delivered}` : '未送达'}{ev.failed > 0 ? ` / 失败 ${ev.failed}` : ''} · {formatEventTime(ev.timestamp_ms)}
                    </span>
                    <ChevronDown size={13} />
                  </summary>
                  <pre className="event-payload-preview"><code>{jsonText(ev.payload_preview ?? { event_type: ev.event_type, alarm_type: ev.alarm_type })}</code></pre>
                </details>
              ))}
            </div>
          ) : <p className="empty-inline">暂无发送记录</p>}
        </div>
      </section>
    </div>
  )
}
