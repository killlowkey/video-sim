import { type FormEvent, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ArrowLeft,
  BellRing,
  CircleStop,
  Code2,
  Cpu,
  LoaderCircle,
  Pencil,
  Power,
  PowerOff,
  Radio,
  Save,
  Server,
  SlidersHorizontal,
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
  jsonText,
  type MediaFileInfo,
  type NetFaultProfile,
  type Readout,
} from '../api'
import { FaultControlCard } from '../components/FaultControlCard'
import { GbAlarmSimulator } from '../components/GbAlarmSimulator'
import { ItcEventSimulator } from '../components/ItcEventSimulator'
import { UniviewEventSimulator } from '../components/UniviewEventSimulator'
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
  parseUniviewEvents,
} from '../schema'

type DetailTab = 'overview' | 'channels' | 'streams' | 'events' | 'control' | 'config' | 'raw'

const CHANNEL_STATUS_ACTION = 'toggle_channel_status'
const FAULT_ACTION = 'set_fault_profile'
const SWITCH_MEDIA_ACTION = 'switch_media'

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
  const [streamKind, setStreamKind] = useState<'main' | 'sub'>('main')
  const [busy, setBusy] = useState('')
  const [stoppingCallId, setStoppingCallId] = useState('')
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [editing, setEditing] = useState(false)
  const [editName, setEditName] = useState('')
  const [editValues, setEditValues] = useState<FormValues>({})
  const [editErrors, setEditErrors] = useState<FormErrors>({})
  const [saveError, setSaveError] = useState('')
  const ctrl = useRef<AbortController | null>(null)
  const mountedRef = useRef(true)
  const panelRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      ctrl.current?.abort()
    }
  }, [])

  const loadDevice = useCallback((silent = false) => {
    if (!id || !mountedRef.current) return
    ctrl.current?.abort()
    const current = new AbortController()
    ctrl.current = current
    if (!silent) setReadout(undefined)
    return api
      .device(id, current.signal)
      .then(data => {
        if (!current.signal.aborted && mountedRef.current) setReadout({ data })
      })
      .catch(err => {
        if (!current.signal.aborted && mountedRef.current) {
          setReadout(prev => (silent && prev?.data ? prev : { error: errorMessage(err) }))
        }
      })
  }, [id])

  useEffect(() => {
    setConfirmDelete(false)
    setEditing(false)
    setActiveTab('overview')
    setStreamKind('main')
    loadDevice(false)
    return () => ctrl.current?.abort()
  }, [loadDevice])

  useEffect(() => {
    if (refreshToken > 0) loadDevice(true)
  }, [refreshToken, loadDevice])

  useEffect(() => {
    panelRef.current?.scrollTo({ top: 0 })
  }, [activeTab])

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

  const hasDevice = Boolean(device)

  useEffect(() => {
    if (!hasDevice || (editing && activeTab === 'config') || busy) return
    const ms = rawStatus === 'starting' || rawStatus === 'stopping'
      ? 2000
      : rawStatus === 'running'
        ? 2500
        : 0
    if (!ms) return
    const timer = window.setInterval(() => {
      if (!document.hidden) void loadDevice(true)
    }, ms)
    const onVisibilityChange = () => {
      if (!document.hidden) void loadDevice(true)
    }
    document.addEventListener('visibilitychange', onVisibilityChange)
    return () => {
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', onVisibilityChange)
    }
  }, [hasDevice, rawStatus, editing, activeTab, busy, loadDevice])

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

  async function handleChannelStatus(channel: number, online: boolean) {
    if (!device || busy || !isRunningOrStarting) return
    setBusy(`channel-${channel}`)
    try {
      await api.action(device.id, CHANNEL_STATUS_ACTION, { channel, online })
      await loadDevice(true)
    } catch (err) {
      onNotify(`通道 ${channel} 切换失败：${errorMessage(err)}`, 'error')
    } finally {
      setBusy('')
    }
  }

  async function handleSwitchChannelMedia(channel: number, mediaFile: string) {
    if (!device || busy || !isRunningOrStarting || !mediaFile) return
    setBusy(`media-${channel}`)
    try {
      const params: Record<string, unknown> = { media_file: mediaFile }
      if (channel > 0) params.channel = channel
      await api.action(device.id, SWITCH_MEDIA_ACTION, params)
      const targetName = mediaFiles.find(m => m.id === mediaFile)?.name || mediaFile
      onNotify(channel === 0 ? `全部通道已切换媒体源：${targetName}` : `CH${String(channel).padStart(2, '0')} 已切换媒体源：${targetName}`)
      await loadDevice(true)
    } catch (err) {
      onNotify(`切换媒体源失败：${errorMessage(err)}`, 'error')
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
    setActiveTab('config')
    if (editing) return
    setEditName(device.name)
    setEditValues(formValuesFromConfig(configFields, device.config, gbGlobal))
    setEditErrors({})
    setSaveError('')
    setEditing(true)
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
  const isUniview = device.driver === 'uniview'
  const lapiUrl = typeof detailObj?.api_url === 'string' ? resolveUniviewEndpoint(detailObj.api_url) : undefined
  const subEndpoints: unknown[] = Array.isArray(detailObj?.sub_stream_urls) ? detailObj.sub_stream_urls : []
  const username = typeof detailObj?.username === 'string' ? detailObj.username : device.config?.username
  const streamUrl = typeof detailObj?.url === 'string'
    ? detailObj.url
    : typeof detailObj?.rtsp_url === 'string'
      ? detailObj.rtsp_url
      : undefined
  const channelEndpoints: unknown[] = Array.isArray(detailObj?.channel_ids)
    ? detailObj.channel_ids
    : Array.isArray(detailObj?.stream_urls)
      ? detailObj.stream_urls
      : device.driver === 'rtsp' && streamUrl ? [streamUrl] : []
  const channelOnline: unknown[] = Array.isArray(detailObj?.channel_online) ? detailObj.channel_online : []
  const allActions = driver?.actions ?? []
  const canControlChannels = allActions.some(a => a.id === CHANNEL_STATUS_ACTION)
  const canControlFault = allActions.some(a => a.id === FAULT_ACTION)
  const canSwitchMedia = allActions.some(a => a.id === SWITCH_MEDIA_ACTION)
  const faultActive = detailObj?.fault_active === true
  const currentFault = isObject(detailObj?.fault) ? (detailObj.fault as unknown as NetFaultProfile) : undefined
  const configuredChannels = typeof device.config?.channels === 'number' ? device.config.channels : 1
  const channelCount = Math.max(channelEndpoints.length, channelOnline.length)
    || (canControlChannels ? configuredChannels : 0)
  const channels = Array.from({ length: channelCount }, (_, idx) => {
    const endpoint = isUniview && streamKind === 'sub' ? subEndpoints[idx] : channelEndpoints[idx]
    const online = channelOnline[idx]
    return {
      number: idx + 1,
      label: `CH${String(idx + 1).padStart(2, '0')}`,
      endpoint: typeof endpoint === 'string' ? isUniview ? resolveUniviewEndpoint(endpoint) : endpoint : undefined,
      online: isRunningOrStarting && typeof online === 'boolean' ? online : undefined,
    }
  })
  const onlineCount = channels.filter(channel => channel.online).length
  const activeStreams = parseGbStreams(details)
  const gbPresets = parseGbPresets(details)
  const itcEvents = parseItcEvents(details)
  const itcAutoEvent = parseItcAutoEvent(details)
  const connectedPeers = parseConnectedPeers(details)
  const uniqueServerIps = Array.from(new Set(connectedPeers.map(p => p.ip)))
  const itcListeners = typeof detailObj?.alarm_listeners === 'number' ? detailObj.alarm_listeners : 0
  const univiewEvents = parseUniviewEvents(details)
  const univiewSubscribers = typeof detailObj?.event_subscriptions === 'number' ? detailObj.event_subscriptions : 0
  const univiewAutoEvent = isUniview ? parseItcAutoEvent(details) : undefined
  const itcChannels = typeof detailObj?.channels === 'number'
    ? detailObj.channels
    : typeof device.config?.channels === 'number'
      ? device.config.channels
      : 1

  const detailEntries = formatDetailEntries(details).filter(
    e => !['url', 'rtsp_url', 'xaddr', 'sdk_url', 'api_url', 'channel_ids', 'stream_urls', 'channel_online', 'fault', 'gb_alarms'].includes(e.key),
  )
  const configEntries = formatConfigEntries(device.config)
  const controlActions = allActions.filter(a => ![CHANNEL_STATUS_ACTION, FAULT_ACTION, 'trigger_gb_alarm'].includes(a.id) && (
    device.driver !== 'itc_nettv' || !['trigger_event', 'start_auto_events', 'stop_auto_events', 'clear_event_history'].includes(a.id)
  ) && (
    device.driver !== 'uniview' || !['trigger_uniview_event', 'start_auto_events', 'stop_auto_events', 'clear_event_history'].includes(a.id)
  ))
  const hasControlTab = canControlFault || controlActions.length > 0 || (device.driver === 'gb28181' && gbPresets.length > 0)

  const tabs: Array<{ id: DetailTab; label: string; icon: ReactNode; badge?: string | number; badgeLive?: boolean }> = [
    { id: 'overview', label: '概览', icon: <Cpu size={14} /> },
    ...(canControlChannels || channelCount > 0
      ? [{ id: 'channels' as const, label: '通道列表', icon: <Server size={14} />, badge: channelCount }]
      : []),
    {
      id: 'streams',
      label: isUniview ? '连接' : '推流与连接',
      icon: <Radio size={14} />,
      badge: activeStreams.length > 0 ? activeStreams.length : connectedPeers.length > 0 ? connectedPeers.length : undefined,
      badgeLive: activeStreams.length > 0,
    },
    ...(device.driver === 'itc_nettv' || device.driver === 'gb28181' || device.driver === 'uniview'
      ? [{
          id: 'events' as const,
          label: '事件模拟',
          icon: <BellRing size={14} />,
          badge: itcAutoEvent?.enabled || univiewAutoEvent?.enabled
            ? '自动'
            : device.driver === 'uniview'
              ? univiewSubscribers > 0 ? univiewSubscribers : undefined
              : itcListeners > 0 ? itcListeners : undefined,
          badgeLive: Boolean(itcAutoEvent?.enabled || univiewAutoEvent?.enabled || itcListeners > 0 || univiewSubscribers > 0),
        }]
      : []),
    ...(hasControlTab
      ? [{
          id: 'control' as const,
          label: '设备控制',
          icon: <Wrench size={14} />,
          badge: faultActive ? '弱网' : undefined,
          badgeLive: faultActive,
        }]
      : []),
    { id: 'config', label: editing ? '编辑配置' : '设备配置', icon: <SlidersHorizontal size={14} /> },
    { id: 'raw', label: '诊断', icon: <Code2 size={14} /> },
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

          {driver && activeTab !== 'config' && (
            <button type="button" className="btn secondary sm" disabled={Boolean(busy)} onClick={openEditConfig}>
              <Pencil size={13} />
              <span>{editing ? '继续编辑' : '编辑配置'}</span>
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
              id={`detail-tab-${tab.id}`}
              aria-controls="detail-tab-panel"
              tabIndex={active ? 0 : -1}
              className={`detail-tab${active ? ' active' : ''}`}
              onClick={() => setActiveTab(tab.id)}
              onKeyDown={event => {
                const index = tabs.findIndex(item => item.id === tab.id)
                const next = event.key === 'ArrowRight' ? tabs[(index + 1) % tabs.length]
                  : event.key === 'ArrowLeft' ? tabs[(index + tabs.length - 1) % tabs.length]
                  : event.key === 'Home' ? tabs[0]
                  : event.key === 'End' ? tabs[tabs.length - 1] : undefined
                if (!next) return
                event.preventDefault()
                setActiveTab(next.id)
                document.getElementById(`detail-tab-${next.id}`)?.focus()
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

      <div
        ref={panelRef}
        id="detail-tab-panel"
        role="tabpanel"
        aria-labelledby={`detail-tab-${activeTab}`}
        className={`detail-panel${activeTab === 'overview' || activeTab === 'control' || activeTab === 'events' ? ' scrollable' : ''}`}
      >
        {activeTab === 'overview' && isUniview && (
          <section className="card detail-single-card">
            <div className="card-head"><h2 className="card-title">宇视设备接入</h2></div>
            <div className="card-body form-section">
              {isRunningOrStarting && lapiUrl ? (
                <div className="field">
                  <span className="endpoint-label">LiteAPI（HTTP）</span>
                  <CopyChip value={lapiUrl} prominent />
                </div>
              ) : <p className="empty-inline">{isRunningOrStarting ? '等待接入地址…' : '启动设备后可复制接入地址'}</p>}
              <dl className="kv-list">
                {typeof username === 'string' && username && <div className="kv-row"><dt>用户名</dt><dd>{username}</dd></div>}
                <div className="kv-row"><dt>视频通道</dt><dd>{isRunningOrStarting ? `${onlineCount} / ${channelCount} 在线` : `${channelCount} 路`}</dd></div>
                <div className="kv-row"><dt>事件订阅</dt><dd>{univiewSubscribers} 个</dd></div>
              </dl>
              <div className="row-actions">
                {(canControlChannels || channelCount > 0) && <button type="button" className="btn secondary sm" onClick={() => { setActiveTab('channels'); document.getElementById('detail-tab-channels')?.focus() }}>查看通道与 RTSP</button>}
                <button type="button" className="btn secondary sm" onClick={() => { setActiveTab('events'); document.getElementById('detail-tab-events')?.focus() }}>模拟事件</button>
              </div>
            </div>
          </section>
        )}
        {activeTab === 'overview' && !isUniview && (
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

      {(canControlChannels || channelCount > 0) && (
        <section
          className="card detail-single-card fill-card"
          hidden={activeTab !== 'channels'}
        >
          <div className="card-head">
            <h2 className="card-title">通道列表</h2>
            <div className="row-actions">
              {isUniview && subEndpoints.length > 0 && isRunningOrStarting && (
                <select aria-label="RTSP 码流" className="channel-media-select" value={streamKind}
                  onChange={e => setStreamKind(e.target.value === 'sub' ? 'sub' : 'main')}>
                  <option value="main">RTSP 主码流</option>
                  <option value="sub">RTSP 子码流</option>
                </select>
              )}
              {canSwitchMedia && isRunningOrStarting && mediaFiles.length > 0 && (
                <select
                  aria-label="全部通道热切媒体源"
                  className="channel-media-select"
                  disabled={Boolean(busy)}
                  defaultValue=""
                  onChange={e => {
                    const val = e.target.value
                    e.target.value = ''
                    if (val) void handleSwitchChannelMedia(0, val)
                  }}
                >
                  <option value="">全部通道切源…</option>
                  {mediaFiles.map(m => (
                    <option key={m.id} value={m.id}>
                      {m.name} ({m.video_codec || 'H264'}{m.has_audio ? `+${m.audio_codec || 'Audio'}` : ''})
                    </option>
                  ))}
                </select>
              )}
              {channelOnline.length > 0 && isRunningOrStarting && (
                <span className="sub-tag mono" aria-live="polite">{onlineCount} / {channelCount} 在线</span>
              )}
            </div>
          </div>
          {canControlChannels && !isRunningOrStarting && (
            <div className="card-subbar">启动设备后可管理通道</div>
          )}
          <ul className="detail-channel-list">
            {channels.map(channel => {
              const pending = busy === `channel-${channel.number}` || busy === `media-${channel.number}`
              return (
                <li key={channel.number} className="detail-channel-row" aria-busy={pending || undefined}>
                  <strong className="mono">{channel.label}</strong>
                  <div className="detail-channel-endpoint">
                    {channel.endpoint && <CopyChip value={channel.endpoint} />}
                  </div>
                  {canSwitchMedia && isRunningOrStarting && mediaFiles.length > 0 && (
                    <select
                      aria-label={`${channel.label} 切换媒体源`}
                      className="channel-media-select"
                      disabled={Boolean(busy)}
                      defaultValue=""
                      onChange={e => {
                        const val = e.target.value
                        e.target.value = ''
                        if (val) void handleSwitchChannelMedia(channel.number, val)
                      }}
                    >
                      <option value="">切换媒体源…</option>
                      {mediaFiles.map(m => (
                        <option key={m.id} value={m.id}>
                          {m.name} ({m.video_codec || 'H264'}{m.has_audio ? `+${m.audio_codec || 'Audio'}` : ''})
                        </option>
                      ))}
                    </select>
                  )}
                  {canControlChannels && (
                    <div className="detail-channel-control">
                      <StatusBadge
                        tone={channel.online ? 'good' : 'muted'}
                        label={channel.online === undefined
                          ? isRunningOrStarting ? '等待状态' : '未启动'
                          : channel.online ? '在线' : '离线'}
                      />
                      <AppleSwitch
                        checked={channel.online === true}
                        pending={pending}
                        disabled={Boolean(busy) || channel.online === undefined}
                        label={`${channel.label} 在线`}
                        onChange={online => void handleChannelStatus(channel.number, online)}
                      />
                    </div>
                  )}
                </li>
              )
            })}
          </ul>
        </section>
      )}

      {activeTab === 'streams' && (
        <div className="detail-grid fill-grid">
          <div className="detail-col">
            <section className="card fill-card">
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
            <section className="card fill-card">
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

      {activeTab === 'events' && isUniview && (
        <UniviewEventSimulator
          key={device.id}
          deviceId={device.id}
          running={rawStatus === 'running'}
          channels={itcChannels}
          subscribers={univiewSubscribers}
          autoEvent={univiewAutoEvent}
          recentEvents={univiewEvents}
          onNotify={onNotify}
          onTriggered={() => loadDevice(true)}
        />
      )}

      {activeTab === 'events' && device.driver === 'gb28181' && (
        <GbAlarmSimulator
          key={device.id}
          deviceId={device.id}
          registered={rawStatus === 'running' && detailObj?.registered === true}
          starting={rawStatus === 'starting'}
          channels={channels}
          history={detailObj?.gb_alarms}
          onNotify={onNotify}
          onSent={() => loadDevice(true)}
        />
      )}

      {activeTab === 'control' && hasControlTab && (
        <div className="detail-grid">
          {canControlFault && (
            <div className="detail-col">
              <FaultControlCard
                deviceId={device.id}
                running={isRunningOrStarting}
                current={currentFault}
                faultActive={faultActive}
                onNotify={onNotify}
                onApplied={() => loadDevice(true)}
              />
            </div>
          )}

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
                        mediaFiles={mediaFiles}
                        onMediaUploaded={onMediaUploaded}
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
        <section className="card detail-single-card fill-card">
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
          {editing ? (
            <form className="card-form" onSubmit={e => void handleSave(e)} noValidate>
              <div className="card-body">
                <div className="form-section">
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
                </div>
              </div>
              <div className="card-foot">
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
          ) : (
            <div className="card-body">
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
            </div>
          )}
        </section>
      )}

      {activeTab === 'raw' && (
        <section className="card fill-card">
          <div className="card-head">
            <h2 className="card-title">
              <Code2 size={15} style={{ color: 'var(--accent)' }} />
              设备原始数据
            </h2>
            <CopyChip value={jsonText({ config: device.config, state: device.state })} display="复制 JSON" />
          </div>
          <pre className="raw-json fill">
            <code>{jsonText({ config: device.config, state: device.state })}</code>
          </pre>
        </section>
      )}
      </div>
    </>
  )
}

function resolveUniviewEndpoint(value: string) {
  const host = window.location.hostname
  if (!host || host === 'localhost' || host === '[::1]') return value
  return value.replace(/^((?:http|rtsp):\/\/)127\.0\.0\.1(?=:)/, `$1${host}`)
}

function formatEventTime(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleTimeString('zh-CN', { hour12: false })
  } catch {
    return String(tsMs)
  }
}

function ActionRunner({
  deviceId,
  action,
  running,
  mediaFiles,
  onMediaUploaded,
  onCompleted,
}: {
  deviceId: string
  action: DriverAction
  running: boolean
  mediaFiles: MediaFileInfo[]
  onMediaUploaded: (item: MediaFileInfo) => void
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
        mediaFiles={mediaFiles}
        onMediaUploaded={onMediaUploaded}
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
