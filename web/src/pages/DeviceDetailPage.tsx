import { type FormEvent, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ArrowLeft,
  BellRing,
  Camera,
  ChevronDown,
  CircleStop,
  Code2,
  Cpu,
  Eraser,
  LoaderCircle,
  Pencil,
  Power,
  PowerOff,
  Radio,
  Repeat,
  Save,
  Search,
  Server,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Wrench,
  Zap,
} from 'lucide-react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import {
  api,
  type DeviceWithState,
  type Driver,
  type DriverAction,
  deviceStatus,
  errorMessage,
  formatBitrate,
  formatBytes,
  formatDurationSince,
  type GbSettings,
  type GbStreamInfo,
  isObject,
  type ItcAutoEventStatus,
  type ItcEventRecord,
  jsonText,
  type MediaFileInfo,
  type Readout,
} from '../api'
import { SchemaForm } from '../components/SchemaForm'
import { AppleSwitch, CopyChip, Notice, ProtocolTag, StatusBadge } from '../components/ui'
import {
  buildSchemaPayload,
  formatConfigEntries,
  formatDetailEntries,
  formatMediaName,
  formatStreamSpeed,
  formatStreamType,
  type FormErrors,
  type FormValues,
  formValuesFromConfig,
  initialFormValues,
  parseConnectedPeers,
  parseGbPresets,
  parseGbStreams,
  parseItcAutoEvent,
  parseItcEvents,
  parseSchemaFields,
} from '../schema'

type DetailTab = 'overview' | 'streams' | 'events' | 'control' | 'config' | 'raw'

interface DeviceDetailPageProps {
  drivers: Driver[]
  mediaFiles: MediaFileInfo[]
  gbGlobal?: GbSettings
  refreshToken: number
  onMediaUploaded: (item: MediaFileInfo) => void
  onNotify: (text: string, tone?: 'success' | 'error') => void
}

export function DeviceDetailPage({
  drivers,
  mediaFiles,
  gbGlobal,
  refreshToken,
  onMediaUploaded,
  onNotify,
}: DeviceDetailPageProps) {
  const { id } = useParams()
  const navigate = useNavigate()

  const [readout, setReadout] = useState<Readout<DeviceWithState>>()
  const [activeTab, setActiveTab] = useState<DetailTab>('overview')
  const [busy, setBusy] = useState('')
  const [stoppingCallId, setStoppingCallId] = useState('')
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [editing, setEditing] = useState(false)
  const [editName, setEditName] = useState('')
  const [editValues, setEditValues] = useState<FormValues>({})
  const [editErrors, setEditErrors] = useState<FormErrors>({})
  const [saveError, setSaveError] = useState('')
  const ctrl = useRef<AbortController | null>(null)

  const loadDevice = useCallback((silent = false) => {
    if (!id) return
    ctrl.current?.abort()
    const current = new AbortController()
    ctrl.current = current
    if (!silent) setReadout(undefined)
    void api
      .device(id, current.signal)
      .then(data => {
        if (!current.signal.aborted) setReadout({ data })
      })
      .catch(err => {
        if (!current.signal.aborted) setReadout({ error: errorMessage(err) })
      })
  }, [id])

  useEffect(() => {
    setConfirmDelete(false)
    setEditing(false)
    setActiveTab('overview')
    loadDevice(false)
    return () => ctrl.current?.abort()
  }, [loadDevice])

  useEffect(() => {
    if (refreshToken > 0) loadDevice(true)
  }, [refreshToken, loadDevice])

  const device = readout?.data
  const driver = useMemo(
    () => (device ? drivers.find(d => d.id === device.driver) : undefined),
    [device, drivers],
  )
  const configFields = useMemo(
    () => parseSchemaFields(driver?.config_schema, driver?.id, gbGlobal),
    [driver, gbGlobal],
  )

  const rawStatus = (device?.state?.status || '').toLowerCase()
  const isRunningOrStarting = rawStatus === 'running' || rawStatus === 'starting'

  useEffect(() => {
    if (!device || editing) return
    const ms = rawStatus === 'starting' || rawStatus === 'stopping'
      ? 2000
      : rawStatus === 'running'
        ? 2500
        : 0
    if (!ms) return
    const timer = window.setTimeout(() => {
      if (!document.hidden) loadDevice(true)
    }, ms)
    return () => window.clearTimeout(timer)
  }, [device, rawStatus, editing, loadDevice])

  async function handleStart() {
    if (!device || busy) return
    setBusy('start')
    try {
      const nextState = await api.start(device.id)
      setReadout({ data: { ...device, state: nextState } })
      onNotify(`已启动 ${device.name}`)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBusy('')
    }
  }

  async function handleStop() {
    if (!device || busy) return
    setBusy('stop')
    try {
      const nextState = await api.stop(device.id)
      setReadout({ data: { ...device, state: nextState } })
      onNotify(`已停止 ${device.name}`)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBusy('')
    }
  }

  async function handleStopStream(stream: GbStreamInfo) {
    if (!device || stoppingCallId) return
    setStoppingCallId(stream.call_id)
    try {
      const res = await api.stopStream(device.id, stream.call_id)
      onNotify(res.stopped ? '已停止推流' : '该推流已结束')
      loadDevice(true)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setStoppingCallId('')
    }
  }

  async function handleDelete() {
    if (!device || busy) return
    setBusy('delete')
    try {
      await api.remove(device.id)
      onNotify(`已删除 ${device.name}`)
      navigate('/devices', { replace: true })
    } catch (err) {
      onNotify(errorMessage(err), 'error')
      setBusy('')
    }
  }

  function openEditConfig() {
    if (!device) return
    setEditName(device.name)
    setEditValues(formValuesFromConfig(configFields, device.config, gbGlobal))
    setEditErrors({})
    setSaveError('')
    setEditing(true)
    setActiveTab('config')
  }

  async function handleSave(event: FormEvent) {
    event.preventDefault()
    if (!device || busy) return
    setSaveError('')
    const trimmed = editName.trim()
    if (!trimmed) {
      setSaveError('设备名称不能为空')
      return
    }
    const { payload, errors } = buildSchemaPayload(configFields, editValues)
    setEditErrors(errors)
    if (Object.keys(errors).length > 0) return

    setBusy('save')
    try {
      await api.update(device.id, { name: trimmed, config: payload })
      setEditing(false)
      onNotify(`已保存 ${trimmed}`)
      loadDevice(true)
    } catch (err) {
      setSaveError(errorMessage(err))
    } finally {
      setBusy('')
    }
  }

  if (!readout) {
    return (
      <>
        <Link to="/devices" className="back-btn">
          <ArrowLeft size={15} />
          <span>设备管理</span>
        </Link>
        <section className="card">
          <div className="empty-box" role="status">
            <LoaderCircle size={20} className="spin" />
            <span>加载中…</span>
          </div>
        </section>
      </>
    )
  }

  if (readout.error || !device) {
    return (
      <>
        <Link to="/devices" className="back-btn">
          <ArrowLeft size={15} />
          <span>设备管理</span>
        </Link>
        <section className="card">
          <div className="empty-box">
            <Notice>{readout.error || '设备不存在'}</Notice>
            <Link to="/devices" className="btn secondary sm">返回设备列表</Link>
          </div>
        </section>
      </>
    )
  }

  const status = deviceStatus({ data: device.state })
  const details = device.state?.details
  const detailObj = isObject(details) ? details : undefined

  const xaddr = typeof detailObj?.xaddr === 'string' ? detailObj.xaddr : undefined
  const sdkUrl = typeof detailObj?.sdk_url === 'string' ? detailObj.sdk_url : undefined
  const streamUrl = typeof detailObj?.url === 'string'
    ? detailObj.url
    : typeof detailObj?.rtsp_url === 'string'
      ? detailObj.rtsp_url
      : undefined
  const channelIds = Array.isArray(detailObj?.channel_ids)
    ? detailObj.channel_ids.filter((v): v is string => typeof v === 'string')
    : []
  const streamUrls = Array.isArray(detailObj?.stream_urls)
    ? detailObj.stream_urls.filter((v): v is string => typeof v === 'string')
    : []
  const activeStreams = parseGbStreams(details)
  const gbPresets = parseGbPresets(details)
  const itcEvents = parseItcEvents(details)
  const itcAutoEvent = parseItcAutoEvent(details)
  const connectedPeers = parseConnectedPeers(details)
  const uniqueServerIps = Array.from(new Set(connectedPeers.map(p => p.ip)))
  const itcListeners = typeof detailObj?.alarm_listeners === 'number' ? detailObj.alarm_listeners : 0
  const itcChannels = typeof detailObj?.channels === 'number'
    ? detailObj.channels
    : typeof device.config?.channels === 'number'
      ? device.config.channels
      : 1

  const detailEntries = formatDetailEntries(details).filter(
    e => !['url', 'rtsp_url', 'xaddr', 'sdk_url', 'channel_ids', 'stream_urls'].includes(e.key),
  )
  const configEntries = formatConfigEntries(device.config)
  const allActions = driver?.actions ?? []
  const controlActions = device.driver === 'itc_nettv'
    ? allActions.filter(a => !['trigger_event', 'start_auto_events', 'stop_auto_events', 'clear_event_history', 'toggle_channel_status'].includes(a.id))
    : allActions
  const hasControlTab = controlActions.length > 0 || (device.driver === 'gb28181' && gbPresets.length > 0)

  const tabs: Array<{ id: DetailTab; label: string; icon: ReactNode; badge?: string | number; badgeLive?: boolean }> = [
    { id: 'overview', label: '概览', icon: <Cpu size={14} /> },
    {
      id: 'streams',
      label: '推流与连接',
      icon: <Radio size={14} />,
      badge: activeStreams.length > 0 ? activeStreams.length : connectedPeers.length > 0 ? connectedPeers.length : undefined,
      badgeLive: activeStreams.length > 0,
    },
    ...(device.driver === 'itc_nettv'
      ? [{
          id: 'events' as const,
          label: '事件模拟',
          icon: <BellRing size={14} />,
          badge: itcAutoEvent?.enabled ? '自动' : itcListeners > 0 ? itcListeners : undefined,
          badgeLive: Boolean(itcAutoEvent?.enabled || itcListeners > 0),
        }]
      : []),
    ...(hasControlTab
      ? [{ id: 'control' as const, label: '设备控制', icon: <Wrench size={14} /> }]
      : []),
    { id: 'config', label: editing ? '编辑配置' : '设备配置', icon: <SlidersHorizontal size={14} /> },
    { id: 'raw', label: 'JSON', icon: <Code2 size={14} /> },
  ]

  return (
    <>
      <div className="detail-topbar">
        <div className="detail-topbar-left">
          <Link to="/devices" className="back-btn">
            <ArrowLeft size={15} />
            <span>设备管理</span>
          </Link>
          <div className="detail-heading">
            <h1>{device.name}</h1>
            <ProtocolTag driverId={device.driver} driver={driver} />
            <StatusBadge tone={status.tone} label={status.label} pulse={status.busy} />
          </div>
          <code className="detail-id">{device.id}</code>
        </div>

        <div className="row-actions">
          {isRunningOrStarting ? (
            <button
              type="button"
              className="btn power-off sm"
              disabled={Boolean(busy)}
              onClick={() => void handleStop()}
            >
              <PowerOff size={14} strokeWidth={2.2} />
              <span>{busy === 'stop' ? '停止中' : '停止'}</span>
            </button>
          ) : (
            <button
              type="button"
              className="btn power-on sm"
              disabled={Boolean(busy)}
              onClick={() => void handleStart()}
            >
              <Power size={14} strokeWidth={2.2} />
              <span>{busy === 'start' ? '启动中' : '启动'}</span>
            </button>
          )}

          {driver && (
            <button
              type="button"
              className={`btn ${activeTab === 'config' && editing ? 'primary' : 'secondary'} sm`}
              disabled={Boolean(busy)}
              onClick={openEditConfig}
            >
              <Pencil size={13} />
              <span>编辑配置</span>
            </button>
          )}

          {confirmDelete ? (
            <div className="confirm-inline">
              <button
                type="button"
                className="btn danger-solid sm"
                disabled={Boolean(busy)}
                onClick={() => void handleDelete()}
              >
                {busy === 'delete' ? '删除中' : '确认删除'}
              </button>
              <button
                type="button"
                className="btn ghost sm"
                disabled={Boolean(busy)}
                onClick={() => setConfirmDelete(false)}
              >
                取消
              </button>
            </div>
          ) : (
            <button
              type="button"
              className="btn ghost sm danger-text"
              disabled={Boolean(busy)}
              onClick={() => setConfirmDelete(true)}
            >
              <Trash2 size={13} />
              <span>删除</span>
            </button>
          )}
        </div>
      </div>

      <nav className="detail-tabs" role="tablist" aria-label="设备详情分组">
        {tabs.map(tab => {
          const active = activeTab === tab.id
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={active}
              className={`detail-tab${active ? ' active' : ''}`}
              onClick={() => {
                setActiveTab(tab.id)
                if (tab.id !== 'config' && editing) setEditing(false)
              }}
            >
              {tab.icon}
              <span>{tab.label}</span>
              {tab.badge !== undefined && (
                <span className={`detail-tab-badge${tab.badgeLive ? ' live' : ''}`}>
                  {tab.badge}
                </span>
              )}
            </button>
          )
        })}
      </nav>

      {activeTab === 'overview' && (
        <div className="detail-grid">
          <div className="detail-col">
            {(xaddr || sdkUrl || streamUrl) && (
              <section className="card">
                <div className="card-head">
                  <h2 className="card-title">接入地址</h2>
                </div>
                <div className="card-body">
                  <div className="form-section">
                    {sdkUrl && (
                      <div className="field">
                        <label>ItcNetTVSDK</label>
                        <CopyChip value={sdkUrl} prominent />
                      </div>
                    )}
                    {xaddr && (
                      <div className="field">
                        <label>ONVIF</label>
                        <CopyChip value={xaddr} prominent />
                      </div>
                    )}
                    {streamUrl && (
                      <div className="field">
                        <label>RTSP</label>
                        <CopyChip value={streamUrl} prominent />
                      </div>
                    )}
                  </div>
                </div>
              </section>
            )}

            <section className="card">
              <div className="card-head">
                <h2 className="card-title">运行状态</h2>
                <StatusBadge tone={status.tone} label={status.label} pulse={status.busy} />
              </div>
              <div className="card-body">
                {detailEntries.length > 0 ? (
                  <dl className="kv-list">
                    {detailEntries.map(entry => (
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
                  <p className="empty-inline">{isRunningOrStarting ? '运行中' : '设备已停止，启动后可查看运行详情'}</p>
                )}
              </div>
            </section>
          </div>

          <div className="detail-col">
            {(channelIds.length > 0 || streamUrls.length > 0) && (
              <section className="card">
                <div className="card-head">
                  <h2 className="card-title">
                    通道列表
                    <span className="sub-tag mono">{Math.max(channelIds.length, streamUrls.length)}</span>
                  </h2>
                </div>
                <div className="card-body">
                  <dl className="kv-list">
                    {(channelIds.length > 0 ? channelIds : streamUrls).map((val, idx) => (
                      <div key={val} className="kv-row">
                        <dt className="mono">CH{String(idx + 1).padStart(2, '0')}</dt>
                        <dd><CopyChip value={val} /></dd>
                      </div>
                    ))}
                  </dl>
                </div>
              </section>
            )}

            <section className="card">
              <div className="card-head">
                <h2 className="card-title">配置摘要</h2>
                {driver && (
                  <button type="button" className="btn ghost xs" onClick={openEditConfig}>
                    <Pencil size={12} />
                    <span>修改配置</span>
                  </button>
                )}
              </div>
              <div className="card-body">
                {configEntries.length > 0 ? (
                  <dl className="kv-list">
                    {configEntries.slice(0, 8).map(entry => (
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
              </div>
            </section>
          </div>
        </div>
      )}

      {activeTab === 'streams' && (
        <div className="detail-grid">
          <div className="detail-col">
            <section className="card">
              <div className="card-head">
                <h2 className="card-title">
                  <Radio size={15} style={{ color: 'var(--accent)' }} />
                  实时推流
                  <span className="sub-tag mono">{activeStreams.length}</span>
                </h2>
                <StatusBadge
                  tone={activeStreams.length > 0 ? 'good' : 'muted'}
                  label={activeStreams.length > 0 ? `${activeStreams.length} 路推流中` : '空闲'}
                  pulse={activeStreams.length > 0}
                />
              </div>
              <div className="card-body">
                {activeStreams.length > 0 ? (
                  <div className="stream-card-list">
                    {activeStreams.map(stream => (
                      <div key={stream.call_id} className="stream-card">
                        <div className="stream-card-head">
                          <div className="cell-stack">
                            <span className={`stream-type-pill ${stream.stream_type.toLowerCase()}`}>
                              {formatStreamType(stream.stream_type)}
                            </span>
                            <span className="sub-tag mono">{stream.protocol}</span>
                            {(stream.paused || Math.abs(stream.speed - 1) >= 0.01) && (
                              <span className="sub-tag mono">
                                {formatStreamSpeed(stream.speed, stream.paused)}
                              </span>
                            )}
                          </div>
                          <div className="row-actions">
                            <span className="sub-tag mono">
                              {stream.frames_sent.toLocaleString()} 帧 · {formatBytes(stream.bytes_sent)} · {formatDurationSince(stream.started_at_ms)}
                            </span>
                            <button
                              type="button"
                              className="btn power-off xs"
                              disabled={stoppingCallId === stream.call_id}
                              onClick={() => void handleStopStream(stream)}
                            >
                              <CircleStop size={12} strokeWidth={2.1} />
                              <span>{stoppingCallId === stream.call_id ? '停止中' : '停止推流'}</span>
                            </button>
                          </div>
                        </div>

                        <dl className="kv-list">
                          <div className="kv-row">
                            <dt>推流目标</dt>
                            <dd><CopyChip value={stream.destination} /></dd>
                          </div>
                          <div className="kv-row">
                            <dt>通道 / 路径</dt>
                            <dd><CopyChip value={stream.channel_id} /></dd>
                          </div>
                          {stream.ssrc && (
                            <div className="kv-row">
                              <dt>SSRC</dt>
                              <dd><CopyChip value={stream.ssrc} /></dd>
                            </div>
                          )}
                          <div className="kv-row">
                            <dt>码流</dt>
                            <dd className="mono">
                              {formatMediaName(stream.media_file)} · {stream.codec} · {stream.fps}fps · {formatBitrate(stream.bitrate_kbps)}
                            </dd>
                          </div>
                          {(stream.start_time || stream.end_time) && (
                            <div className="kv-row">
                              <dt>录像时段</dt>
                              <dd className="mono">
                                {stream.start_time ?? '—'} ~ {stream.end_time ?? '—'}
                              </dd>
                            </div>
                          )}
                        </dl>
                      </div>
                    ))}
                  </div>
                ) : (
                  <p className="empty-inline">{isRunningOrStarting ? '暂无活跃推流' : '设备未启动'}</p>
                )}
              </div>
            </section>
          </div>

          <div className="detail-col">
            <section className="card">
              <div className="card-head">
                <h2 className="card-title">
                  <Server size={15} style={{ color: 'var(--accent)' }} />
                  已连接主机
                  <span className="sub-tag mono">{connectedPeers.length}</span>
                </h2>
                <StatusBadge
                  tone={connectedPeers.some(p => p.active) ? 'good' : 'muted'}
                  label={uniqueServerIps.length > 0 ? `${uniqueServerIps.length} 台` : '无连接'}
                />
              </div>
              <div className="card-body">
                {connectedPeers.length > 0 ? (
                  <div className="peer-list">
                    {connectedPeers.map((peer, idx) => (
                      <div key={`${peer.remote_addr}-${peer.protocol}-${idx}`} className="peer-row">
                        <div className="peer-main">
                          <span
                            className="status-dot"
                            style={{ color: peer.active ? 'var(--green)' : 'var(--ink-tertiary)' }}
                          />
                          <CopyChip value={peer.remote_addr} />
                          <span className="sub-tag mono">{peer.protocol}</span>
                          <span>{peer.role}</span>
                        </div>
                        <div className="peer-meta mono">
                          {peer.detail && <span>{peer.detail}</span>}
                          {peer.last_seen_ms > 0 && <span>{formatEventTime(peer.last_seen_ms)}</span>}
                        </div>
                      </div>
                    ))}
                  </div>
                ) : (
                  <p className="empty-inline">{isRunningOrStarting ? '暂无连接' : '设备未启动'}</p>
                )}
              </div>
            </section>
          </div>
        </div>
      )}

      {activeTab === 'events' && device.driver === 'itc_nettv' && (
        <ItcEventSimulator
          deviceId={device.id}
          running={isRunningOrStarting}
          channels={itcChannels}
          listeners={itcListeners}
          autoEvent={itcAutoEvent}
          recentEvents={itcEvents}
          onNotify={onNotify}
          onTriggered={() => loadDevice(true)}
        />
      )}

      {activeTab === 'control' && hasControlTab && (
        <div className="detail-grid">
          {device.driver === 'gb28181' && gbPresets.length > 0 && (
            <div className="detail-col">
              <section className="card">
                <div className="card-head">
                  <h2 className="card-title">
                    预置位
                    <span className="sub-tag mono">
                      {gbPresets.reduce((sum, ch) => sum + ch.presets.length, 0)}
                    </span>
                  </h2>
                </div>
                <div className="card-body">
                  {gbPresets.map(ch => (
                    <div key={ch.channel_id} style={{ marginBottom: gbPresets.length > 1 ? 12 : 0 }}>
                      {gbPresets.length > 1 && (
                        <div className="event-group-title mono">{ch.channel_id}</div>
                      )}
                      {ch.presets.length > 0 ? (
                        <div className="preset-list">
                          {ch.presets.map(preset => (
                            <span
                              key={preset.id}
                              className={`preset-chip${ch.active_preset === preset.id ? ' active' : ''}`}
                            >
                              <span className="mono">#{preset.id}</span>
                              <span>{preset.name}</span>
                            </span>
                          ))}
                        </div>
                      ) : (
                        <p className="empty-inline">暂无预置位</p>
                      )}
                    </div>
                  ))}
                </div>
              </section>
            </div>
          )}

          {controlActions.length > 0 && (
            <div className="detail-col">
              <section className="card">
                <div className="card-head">
                  <h2 className="card-title">控制指令</h2>
                </div>
                <div className="card-body">
                  <div className="action-list">
                    {controlActions.map(action => (
                      <ActionRunner
                        key={action.id}
                        deviceId={device.id}
                        action={action}
                        running={isRunningOrStarting}
                        onCompleted={() => loadDevice(true)}
                      />
                    ))}
                  </div>
                </div>
              </section>
            </div>
          )}
        </div>
      )}

      {activeTab === 'config' && (
        <section className="card detail-single-card">
          <div className="card-head">
            <h2 className="card-title">
              <SlidersHorizontal size={15} style={{ color: 'var(--accent)' }} />
              {editing ? '编辑设备配置' : '设备配置'}
            </h2>
            {!editing && driver && (
              <button type="button" className="btn primary sm" onClick={openEditConfig}>
                <Pencil size={13} />
                <span>开始编辑</span>
              </button>
            )}
          </div>
          <div className="card-body">
            {editing ? (
              <form className="form-section" onSubmit={e => void handleSave(e)} noValidate>
                <div className="field">
                  <label htmlFor="detail-edit-name">设备名称</label>
                  <input
                    id="detail-edit-name"
                    type="text"
                    maxLength={80}
                    disabled={busy === 'save'}
                    value={editName}
                    onChange={e => setEditName(e.target.value)}
                  />
                </div>
                <SchemaForm
                  fields={configFields}
                  values={editValues}
                  errors={editErrors}
                  disabled={busy === 'save'}
                  mediaFiles={mediaFiles}
                  gbGlobal={gbGlobal}
                  onMediaUploaded={onMediaUploaded}
                  onChange={next => {
                    setEditValues(next)
                    if (Object.keys(editErrors).length) setEditErrors({})
                  }}
                />
                {saveError && <Notice>{saveError}</Notice>}
                <div className="row-actions" style={{ justifyContent: 'flex-end', marginTop: 6 }}>
                  <button
                    type="button"
                    className="btn secondary sm"
                    disabled={busy === 'save'}
                    onClick={() => setEditing(false)}
                  >
                    取消
                  </button>
                  <button type="submit" className="btn primary sm" disabled={busy === 'save'}>
                    <Save size={13} />
                    <span>{busy === 'save' ? '保存中' : isRunningOrStarting ? '保存并重启' : '保存'}</span>
                  </button>
                </div>
              </form>
            ) : configEntries.length > 0 ? (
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
          </div>
        </section>
      )}

      {activeTab === 'raw' && (
        <section className="card">
          <div className="card-head">
            <h2 className="card-title">
              <Code2 size={15} style={{ color: 'var(--accent)' }} />
              设备原始数据
            </h2>
            <CopyChip value={jsonText({ config: device.config, state: device.state })} display="复制 JSON" />
          </div>
          <div className="card-body">
            <pre className="raw-json" style={{ padding: 0, maxHeight: 560 }}>
              <code>{jsonText({ config: device.config, state: device.state })}</code>
            </pre>
          </div>
        </section>
      )}
    </>
  )
}

interface ItcEventPreset {
  key: string
  label: string
  code: string
  category: 'basic' | 'rule' | 'ai_safety' | 'ai_city' | 'face_traffic' | 'capture_stats' | 'device'
  extra?: Record<string, unknown>
}

const ITC_CATEGORY_LABELS: Array<{ id: string; label: string }> = [
  { id: 'all', label: '全部' },
  { id: 'basic', label: '常规告警' },
  { id: 'rule', label: '周界规则' },
  { id: 'ai_safety', label: 'AI 安防 / 校园' },
  { id: 'ai_city', label: 'AI 城管 / 交通' },
  { id: 'face_traffic', label: '人脸 / 车牌' },
  { id: 'capture_stats', label: '抓拍 / 统计' },
  { id: 'device', label: '异常 / 通道' },
]

const ITC_EVENT_PRESETS: ItcEventPreset[] = [
  // 常规告警
  { key: 'motion_detect', label: '移动侦测', code: '0x1001', category: 'basic' },
  { key: 'occlusion', label: '视频遮挡', code: '0x1002', category: 'basic' },
  { key: 'anomaly', label: '通用异常', code: '0x1003', category: 'basic' },
  { key: 'audio', label: '声音报警', code: '0x1004', category: 'basic' },
  { key: 'alarm_input', label: 'IO 报警输入', code: '0x1005', category: 'basic' },
  { key: 'alarm_output', label: 'IO 报警输出', code: '0x1006', category: 'basic' },
  { key: 'flash', label: '闪光灯报警', code: '0x1007', category: 'basic' },
  { key: 'pir', label: 'PIR 红外', code: '0x1008', category: 'basic' },
  // 周界规则
  { key: 'line_crossing', label: '越界侦测', code: '0x2001', category: 'rule' },
  { key: 'intrusion', label: '区域入侵', code: '0x2002', category: 'rule' },
  { key: 'enter_region', label: '进入区域', code: '0x2003', category: 'rule' },
  { key: 'leave_region', label: '离开区域', code: '0x2004', category: 'rule' },
  { key: 'object_removal', label: '物品拿取', code: '0x2005', category: 'rule' },
  { key: 'unattended_object', label: '物品遗留', code: '0x2006', category: 'rule' },
  { key: 'key_area_stay', label: '重点区域滞留', code: '0x2007', category: 'rule' },
  { key: 'danger_zone_stay', label: '危险区域滞留', code: '0x2008', category: 'rule' },
  { key: 'danger_zone_approach', label: '危险区域靠近', code: '0x2009', category: 'rule' },
  { key: 'kitchen_unrelated', label: '后厨无关人员', code: '0x200A', category: 'rule' },
  { key: 'access_control_abnormal', label: '门禁异常通行', code: '0x200B', category: 'rule' },
  { key: 'rooftop_stay', label: '天台滞留', code: '0x200C', category: 'rule' },
  // AI 安防 / 校园 / 行为
  { key: 'smoke_fire', label: '烟火检测', code: '0x3026', category: 'ai_safety' },
  { key: 'open_flame', label: '明火识别', code: '0x3039', category: 'ai_safety' },
  { key: 'open_flame_leave', label: '明火离人', code: '0x303B', category: 'ai_safety' },
  { key: 'helmet_missing', label: '未戴安全帽', code: '0x3024', category: 'ai_safety' },
  { key: 'no_reflective_vest', label: '未穿反光衣', code: '0x3025', category: 'ai_safety' },
  { key: 'high_altitude_seatbelt', label: '高空安全带', code: '0x3030', category: 'ai_safety' },
  { key: 'person_fall', label: '人员倒地', code: '0x3005', category: 'ai_safety' },
  { key: 'person_trip', label: '人员绊倒', code: '0x3027', category: 'ai_safety' },
  { key: 'fight_detection', label: '打架斗殴', code: '0x3040', category: 'ai_safety' },
  { key: 'climb_detection', label: '攀爬识别', code: '0x303A', category: 'ai_safety' },
  { key: 'fence_climbing', label: '翻越围栏', code: '0x302C', category: 'ai_safety' },
  { key: 'crowd_gathering', label: '人员聚集', code: '0x3003', category: 'ai_safety' },
  { key: 'loitering', label: '徘徊侦测', code: '0x3004', category: 'ai_safety' },
  { key: 'running', label: '快速奔跑', code: '0x3006', category: 'ai_safety' },
  { key: 'smoking', label: '抽烟', code: '0x3022', category: 'ai_safety' },
  { key: 'phone_usage', label: '玩手机', code: '0x3023', category: 'ai_safety' },
  { key: 'sleep_on_duty', label: '睡岗', code: '0x3020', category: 'ai_safety' },
  { key: 'leave_post', label: '离岗', code: '0x3021', category: 'ai_safety' },
  { key: 'ebike_elevator', label: '电瓶车进电梯', code: '0x3028', category: 'ai_safety' },
  { key: 'kitchen_clothing', label: '后厨穿戴规范', code: '0x3043', category: 'ai_safety' },
  { key: 'fire_equipment_abnormal', label: '消防设施异常', code: '0x3041', category: 'ai_safety' },
  { key: 'mouse_infestation', label: '鼠患识别', code: '0x3042', category: 'ai_safety' },
  { key: 'audio_anomaly', label: '音频异常', code: '0x3050', category: 'ai_safety' },
  { key: 'audio_sudden_rise', label: '声强陡升', code: '0x3051', category: 'ai_safety' },
  { key: 'audio_sudden_drop', label: '声强突降', code: '0x3052', category: 'ai_safety' },
  // AI 城管 / 交通场景
  { key: 'garbage_exposure', label: '垃圾暴露', code: '0x3029', category: 'ai_city' },
  { key: 'garbage_overflow', label: '垃圾满溢', code: '0x302A', category: 'ai_city' },
  { key: 'manhole_cover', label: '井盖异常', code: '0x302B', category: 'ai_city' },
  { key: 'bare_soil', label: '黄土裸露', code: '0x302D', category: 'ai_city' },
  { key: 'hole_protection_bar', label: '洞口防护栏', code: '0x302E', category: 'ai_city' },
  { key: 'pedestrian_intrusion', label: '行人入侵', code: '0x302F', category: 'ai_city' },
  { key: 'construction_occupy_road', label: '施工占道', code: '0x3031', category: 'ai_city' },
  { key: 'emergency_lane_occupancy', label: '应急车道占用', code: '0x3032', category: 'ai_city' },
  { key: 'reverse_direction', label: '逆行识别', code: '0x3033', category: 'ai_city' },
  { key: 'non_motor_intrusion', label: '非机动车入侵', code: '0x3034', category: 'ai_city' },
  { key: 'road_ponding', label: '道路积水', code: '0x3035', category: 'ai_city' },
  { key: 'congestion', label: '拥堵识别', code: '0x3036', category: 'ai_city' },
  { key: 'illegal_lane_change', label: '违法变道', code: '0x3037', category: 'ai_city' },
  { key: 'scene_change', label: '场景变更', code: '0x3038', category: 'ai_city' },
  { key: 'long_time_stay', label: '长时间滞留', code: '0x303C', category: 'ai_city' },
  { key: 'channel_occupation', label: '通道占用', code: '0x303D', category: 'ai_city' },
  { key: 'queue_crowding', label: '排队拥堵', code: '0x303E', category: 'ai_city' },
  { key: 'social_relationship', label: '社交关系分析', code: '0x303F', category: 'ai_city' },
  { key: 'pet_recognition', label: '宠物识别', code: '0x3044', category: 'ai_city' },
  // 人脸 / 车牌
  { key: 'face_detect', label: '人脸侦测', code: '0x3001', category: 'face_traffic' },
  { key: 'face_capture', label: 'AI 人脸抓拍', code: '0x3002', category: 'face_traffic' },
  { key: 'face_compare', label: '人脸比对', code: '0x3007', category: 'face_traffic' },
  { key: 'parking_detect', label: '停车侦测', code: '0x3008', category: 'face_traffic' },
  { key: 'plate_recognition', label: '车牌识别', code: '0x4001', category: 'face_traffic' },
  { key: 'illegal_parking', label: '违章停车', code: '0x4002', category: 'face_traffic' },
  { key: 'traffic_congestion', label: '交通拥堵', code: '0x4003', category: 'face_traffic' },
  // 抓拍 / 统计
  { key: 'capture_people', label: '行人抓拍', code: '0x6101', category: 'capture_stats' },
  { key: 'capture_face', label: '人脸抓拍', code: '0x6102', category: 'capture_stats' },
  { key: 'capture_vehicle', label: '机动车抓拍', code: '0x6103', category: 'capture_stats' },
  { key: 'capture_non_motor', label: '非机动车抓拍', code: '0x6104', category: 'capture_stats' },
  { key: 'capture_social', label: '社交关系抓拍', code: '0x6105', category: 'capture_stats' },
  { key: 'people_flow', label: '人流统计', code: '0x6001', category: 'capture_stats' },
  { key: 'people_density', label: '人员密度统计', code: '0x6002', category: 'capture_stats' },
  // 异常 / 通道状态
  { key: 'disk_full', label: '硬盘满', code: '0x5001', category: 'device' },
  { key: 'disk_error', label: '硬盘坏', code: '0x5002', category: 'device' },
  { key: 'net_broken', label: '网络断开', code: '0x5003', category: 'device' },
  { key: 'ip_conflict', label: 'IP 冲突', code: '0x5004', category: 'device' },
  { key: 'video_loss', label: '视频丢失', code: '0x5005', category: 'device' },
  { key: 'channel_status', label: '通道上线', code: '0x7001', category: 'device', extra: { online: true } },
  { key: 'channel_status', label: '通道离线', code: '0x7001', category: 'device', extra: { online: false } },
]

const AUTO_SCENARIOS = [
  { id: 'security', label: '周界安防巡检' },
  { id: 'campus', label: '平安校园 AI' },
  { id: 'traffic', label: '智慧交通卡口' },
  { id: 'ai_all', label: '全 AI 行为分析' },
  { id: 'capture', label: '人脸抓拍与统计' },
]

function formatEventTime(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleTimeString('zh-CN', { hour12: false })
  } catch {
    return String(tsMs)
  }
}

function ItcEventSimulator({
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
  const [category, setCategory] = useState('all')
  const [search, setSearch] = useState('')
  const [channel, setChannel] = useState(1)
  const [includeImage, setIncludeImage] = useState(true)
  const [burstCount, setBurstCount] = useState(1)
  const [burstInterval, setBurstInterval] = useState(200)
  const [confidence, setConfidence] = useState('0.95')
  const [ruleName, setRuleName] = useState('警戒区1')
  const [plateNumber, setPlateNumber] = useState('粤A88888')
  const [faceName, setFaceName] = useState('张三')
  const [similarity, setSimilarity] = useState('92')
  const [customCode, setCustomCode] = useState('')
  const [customJson, setCustomJson] = useState('')
  const [firingKey, setFiringKey] = useState('')

  // Auto-event scheduler controls
  const [autoScenario, setAutoScenario] = useState(autoEvent?.scenario || 'security')
  const [autoIntervalSec, setAutoIntervalSec] = useState(Math.max(1, Math.round((autoEvent?.interval_ms || 3000) / 1000)))
  const [autoChannel, setAutoChannel] = useState(autoEvent?.channel ?? 0)
  const [autoMaxCount, setAutoMaxCount] = useState(autoEvent?.max_count ?? 0)
  const [autoBusy, setAutoBusy] = useState(false)
  const [expandedSeq, setExpandedSeq] = useState<number | null>(null)

  useEffect(() => {
    if (channel > channels) setChannel(1)
    if (autoChannel > channels) setAutoChannel(0)
  }, [channel, autoChannel, channels])

  const filteredEvents = useMemo(() => {
    const q = search.trim().toLowerCase()
    return ITC_EVENT_PRESETS.filter(item => {
      if (category !== 'all' && item.category !== category) return false
      if (!q) return true
      return (
        item.label.toLowerCase().includes(q)
        || item.key.toLowerCase().includes(q)
        || item.code.toLowerCase().includes(q)
      )
    })
  }, [category, search])

  async function fire(eventType: string, label: string, extra: Record<string, unknown> = {}) {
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
      const conf = Number(confidence)
      if (Number.isFinite(conf) && conf >= 0 && conf <= 1) payload.confidence = conf
      if (burstCount > 1) {
        payload.count = burstCount
        payload.interval_ms = burstInterval
      }
      if (eventType === 'plate_recognition' || eventType === 'illegal_parking' || eventType === 'capture_vehicle') {
        if (plateNumber.trim()) payload.plate_number = plateNumber.trim()
      }
      if (eventType === 'face_compare') {
        if (faceName.trim()) payload.face_name = faceName.trim()
        const sim = Number(similarity)
        if (Number.isFinite(sim)) payload.similarity = Math.max(0, Math.min(100, Math.round(sim)))
      }
      if (
        ['line_crossing', 'intrusion', 'enter_region', 'leave_region', 'object_removal', 'unattended_object', 'key_area_stay', 'danger_zone_stay', 'danger_zone_approach', 'kitchen_unrelated', 'access_control_abnormal', 'rooftop_stay'].includes(eventType)
        && ruleName.trim()
      ) {
        payload.rule_name = ruleName.trim()
      }
      if (customJson.trim()) {
        let parsed: unknown
        try {
          parsed = JSON.parse(customJson)
        } catch {
          onNotify('自定义 JSON 格式无效', 'error')
          return
        }
        if (!isObject(parsed)) {
          onNotify('自定义扩展字段须为 JSON 对象', 'error')
          return
        }
        payload.custom_alarm_info = parsed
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
                {AUTO_SCENARIOS.map(s => (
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

      {/* 2. Manual & Burst Event Trigger + Recent History */}
      <div className="event-studio-grid">
        <section className="card">
          <div className="card-head">
            <h2 className="card-title">
              <BellRing size={15} style={{ color: 'var(--accent)' }} />
              手动 / 批量事件触发
              <span className="sub-tag mono">{filteredEvents.length} / {ITC_EVENT_PRESETS.length}</span>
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
                {ITC_CATEGORY_LABELS.map(cat => (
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
              <label className="search-field compact">
                <Search size={13} aria-hidden="true" />
                <input
                  type="search"
                  placeholder="搜名称或 0x 命令码"
                  value={search}
                  onChange={e => setSearch(e.target.value)}
                />
              </label>
            </div>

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
              <label className="event-param">
                <span>置信度</span>
                <input
                  type="number"
                  step="0.05"
                  min="0"
                  max="1"
                  className="mono"
                  value={confidence}
                  disabled={!running}
                  onChange={e => setConfidence(e.target.value)}
                />
              </label>
              <label className="event-param">
                <span>规则名</span>
                <input
                  type="text"
                  maxLength={64}
                  value={ruleName}
                  disabled={!running}
                  onChange={e => setRuleName(e.target.value)}
                />
              </label>
              <label className="event-param">
                <span>车牌号</span>
                <input
                  type="text"
                  maxLength={32}
                  value={plateNumber}
                  disabled={!running}
                  onChange={e => setPlateNumber(e.target.value)}
                />
              </label>
              <label className="event-param">
                <span>比对姓名</span>
                <input
                  type="text"
                  maxLength={32}
                  value={faceName}
                  disabled={!running}
                  onChange={e => setFaceName(e.target.value)}
                />
              </label>
              <label className="event-param">
                <span>相似度%</span>
                <input
                  type="number"
                  min="0"
                  max="100"
                  className="mono"
                  value={similarity}
                  disabled={!running}
                  onChange={e => setSimilarity(e.target.value)}
                />
              </label>
            </div>

            <div className="event-grid">
              {filteredEvents.map(item => {
                const k = `${item.key}:${item.label}`
                const busy = firingKey === k
                return (
                  <button
                    key={k}
                    type="button"
                    className="event-btn"
                    disabled={!running || Boolean(firingKey)}
                    onClick={() => void fire(item.key, item.label, item.extra)}
                  >
                    <span>{busy ? '发送中…' : item.label}</span>
                    <span className="event-code mono">{item.code}</span>
                  </button>
                )
              })}
            </div>

            <form
              className="custom-event-row"
              onSubmit={e => {
                e.preventDefault()
                if (customCode.trim()) void fire(customCode.trim(), customCode.trim())
              }}
            >
              <input
                type="text"
                className="mono"
                placeholder="自定义命令码，如 0x3042"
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
                <span>触发</span>
              </button>
            </form>

            <details className="form-disclosure" style={{ marginTop: 12 }}>
              <summary>
                <ChevronDown size={14} />
                <span>高级：自定义 AlarmInfo JSON 覆盖（可选）</span>
              </summary>
              <div className="form-disclosure-body">
                <textarea
                  className="mono custom-json-area"
                  rows={3}
                  placeholder='{"ObjectType": 2, "Speed": 80}'
                  disabled={!running}
                  value={customJson}
                  onChange={e => setCustomJson(e.target.value)}
                />
              </div>
            </details>
          </div>
        </section>

        <section className="card">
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
                {recentEvents.slice(0, 30).map(ev => {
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
              <p className="empty-inline">{running ? '点击左侧任意事件或开启自动模拟开始推送' : '设备未启动'}</p>
            )}
          </div>
        </section>
      </div>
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
            onClick={() => void execute()}
          >
            <Zap size={12} />
            <span>{busy ? '执行中' : '执行'}</span>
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
              <span className="result-chip">成功</span>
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
      <div className="row-actions">
        <button type="submit" className="btn secondary sm" disabled={busy || !running}>
          <Zap size={12} />
          <span>{busy ? '执行中' : '执行'}</span>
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
            <span className="result-chip">成功</span>
          )}
        </div>
      )}
    </form>
  )
}
