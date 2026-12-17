import { type FormEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { ArrowLeft, BellRing, ChevronDown, LoaderCircle, Pencil, Play, Save, Server, Square, Trash2, Zap } from 'lucide-react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import {
  api,
  type DeviceWithState,
  type Driver,
  type DriverAction,
  deviceStatus,
  errorMessage,
  formatBytes,
  type GbSettings,
  isObject,
  type ItcEventRecord,
  jsonText,
  type MediaFileInfo,
  type Readout,
} from '../api'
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
  parseItcEvents,
  parseSchemaFields,
} from '../schema'
import { SchemaForm } from './SchemaForm'
import { CopyChip, Notice, ProtocolTag, StatusBadge } from './ui'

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
  const [busy, setBusy] = useState('')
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

  async function handleDelete() {
    if (!device || busy) return
    setBusy('delete')
    try {
      await api.remove(device.id)
      onNotify(`已删除 ${device.name}`)
      navigate('/', { replace: true })
    } catch (err) {
      onNotify(errorMessage(err), 'error')
      setBusy('')
    }
  }

  function startEdit() {
    if (!device) return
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
      <main className="main">
        <Link to="/" className="back-link">
          <ArrowLeft size={15} />
          <span>返回设备列表</span>
        </Link>
        <section className="surface">
          <div className="empty-state" role="status">
            <LoaderCircle size={20} className="spin" />
            <span>正在加载设备详情…</span>
          </div>
        </section>
      </main>
    )
  }

  if (readout.error || !device) {
    return (
      <main className="main">
        <Link to="/" className="back-link">
          <ArrowLeft size={15} />
          <span>返回设备列表</span>
        </Link>
        <section className="surface">
          <div className="empty-state">
            <Notice>{readout.error || '设备不存在'}</Notice>
            <Link to="/" className="btn secondary sm">返回设备列表</Link>
          </div>
        </section>
      </main>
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
  const activeGbStreams = parseGbStreams(details)
  const gbPresets = parseGbPresets(details)
  const itcEvents = parseItcEvents(details)
  const connectedPeers = parseConnectedPeers(details)
  const uniqueServerIps = Array.from(new Set(connectedPeers.map(p => p.ip)))
  const itcListeners = typeof detailObj?.alarm_listeners === 'number' ? detailObj.alarm_listeners : 0
  const itcChannels = typeof detailObj?.channels === 'number'
    ? detailObj.channels
    : typeof device.config?.channels === 'number'
      ? device.config.channels
      : 1
  const mediaLabel = formatMediaName(detailObj?.media_file ?? device.config?.media_file)

  const detailEntries = formatDetailEntries(details).filter(
    e => !['url', 'rtsp_url', 'xaddr', 'sdk_url', 'channel_ids', 'stream_urls'].includes(e.key),
  )
  const configEntries = formatConfigEntries(device.config)
  const actions = driver?.actions ?? []

  return (
    <main className="main">
      <div className="detail-header">
        <div className="detail-header-left">
          <Link to="/" className="back-link">
            <ArrowLeft size={15} />
            <span>返回设备列表</span>
          </Link>
          <div className="detail-title-row">
            <h1>{device.name}</h1>
            <ProtocolTag driverId={device.driver} driver={driver} />
            <StatusBadge tone={status.tone} label={status.label} pulse={status.busy} />
          </div>
          <code className="muted-code">{device.id}</code>
        </div>

        <div className="detail-header-actions">
          {isRunningOrStarting ? (
            <button
              type="button"
              className="btn secondary sm"
              disabled={Boolean(busy)}
              onClick={() => void handleStop()}
            >
              <Square size={13} />
              <span>{busy === 'stop' ? '停止中…' : '停止'}</span>
            </button>
          ) : (
            <button
              type="button"
              className="btn primary sm"
              disabled={Boolean(busy)}
              onClick={() => void handleStart()}
            >
              <Play size={13} />
              <span>{busy === 'start' ? '启动中…' : '启动'}</span>
            </button>
          )}

          {!editing && driver && (
            <button
              type="button"
              className="btn secondary sm"
              disabled={Boolean(busy)}
              onClick={startEdit}
            >
              <Pencil size={13} />
              <span>编辑配置</span>
            </button>
          )}

          {confirmDelete ? (
            <div className="confirm-inline">
              <button
                type="button"
                className="btn danger solid sm"
                disabled={Boolean(busy)}
                onClick={() => void handleDelete()}
              >
                {busy === 'delete' ? '删除中…' : '确认删除'}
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

      <div className="detail-grid">
        <div className="detail-col">
          <section className="detail-card">
            <div className="detail-card-head">
              <h2>
                <Server size={14} style={{ verticalAlign: '-2px', marginRight: 6 }} />
                已连接服务器 ({connectedPeers.length})
              </h2>
              <StatusBadge
                tone={connectedPeers.some(p => p.active) ? 'good' : 'muted'}
                label={
                  uniqueServerIps.length > 0
                    ? `${uniqueServerIps.length} 台服务器 · ${connectedPeers.length} 个连接`
                    : '暂无连接'
                }
              />
            </div>
            <div className="detail-card-body">
              {connectedPeers.length > 0 ? (
                <div className="peer-list">
                  {connectedPeers.map((peer, idx) => (
                    <div key={`${peer.remote_addr}-${peer.protocol}-${idx}`} className="peer-row">
                      <div className="peer-row-main">
                        <span
                          className={`mini-dot ${peer.active ? 'good' : 'muted'}`}
                          title={peer.active ? '活跃连接' : '近期访问'}
                          aria-hidden="true"
                        />
                        <CopyChip value={peer.remote_addr} />
                        <span className="sub-tag mono">{peer.protocol}</span>
                        <span className="peer-role">{peer.role}</span>
                      </div>
                      <div className="peer-row-meta mono">
                        {peer.detail && <span>{peer.detail}</span>}
                        {peer.last_seen_ms > 0 && (
                          <span>最近活动 {formatEventTime(peer.last_seen_ms)}</span>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="empty-inline">
                  {isRunningOrStarting
                    ? '当前暂无外部服务器连接此设备'
                    : '设备未启动'}
                </p>
              )}
            </div>
          </section>

          {device.driver === 'gb28181' && (
            <section className="detail-card">
              <div className="detail-card-head">
                <h2>向服务器推流 ({activeGbStreams.length})</h2>
                <StatusBadge
                  tone={activeGbStreams.length > 0 ? 'good' : 'muted'}
                  label={activeGbStreams.length > 0 ? `${activeGbStreams.length} 路推流中` : '当前空闲'}
                />
              </div>
              <div className="detail-card-body">
                {activeGbStreams.length > 0 ? (
                  <div className="stream-card-list">
                    {activeGbStreams.map(stream => (
                      <div key={stream.call_id} className="stream-card">
                        <div className="stream-card-head">
                          <div className="stream-card-badges">
                            <span className={`stream-type-tag ${stream.stream_type.toLowerCase()}`}>
                              {formatStreamType(stream.stream_type)}
                            </span>
                            <span className="sub-tag mono">{stream.protocol}</span>
                            {(stream.paused || Math.abs(stream.speed - 1) >= 0.01) && (
                              <span className={`speed-tag${stream.paused ? ' paused' : ''}`}>
                                {formatStreamSpeed(stream.speed, stream.paused)}
                              </span>
                            )}
                          </div>
                          <span className="stream-stats mono">
                            {stream.frames_sent} 帧 · {formatBytes(stream.bytes_sent)}
                          </span>
                        </div>

                        <dl className="kv-list">
                          <div className="kv-row">
                            <dt>推流目标</dt>
                            <dd><CopyChip value={stream.destination} /></dd>
                          </div>
                          <div className="kv-row">
                            <dt>通道编码</dt>
                            <dd><CopyChip value={stream.channel_id} /></dd>
                          </div>
                          <div className="kv-row">
                            <dt>SSRC</dt>
                            <dd><CopyChip value={stream.ssrc} /></dd>
                          </div>
                          <div className="kv-row">
                            <dt>码流内容</dt>
                            <dd className="mono">
                              {formatMediaName(stream.media_file)} · {stream.codec} · {stream.fps}fps · {stream.bitrate_kbps}kbps
                            </dd>
                          </div>
                          {(stream.start_time || stream.end_time) && (
                            <div className="kv-row">
                              <dt>录像时间段</dt>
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
                  <p className="empty-inline">
                    {isRunningOrStarting
                      ? `暂无活跃推流，等待上级平台点播或录像回放（媒体源：${mediaLabel}）`
                      : `设备未启动（媒体源：${mediaLabel}）`}
                  </p>
                )}
              </div>
            </section>
          )}

          {device.driver === 'gb28181' && gbPresets.length > 0 && (
            <section className="detail-card">
              <div className="detail-card-head">
                <h2>
                  预置位 ({gbPresets.reduce((sum, ch) => sum + ch.presets.length, 0)})
                </h2>
              </div>
              <div className="detail-card-body">
                <div className="preset-channel-list">
                  {gbPresets.map(ch => (
                    <div key={ch.channel_id} className="preset-channel-block">
                      {gbPresets.length > 1 && (
                        <div className="preset-channel-head mono">{ch.channel_id}</div>
                      )}
                      {ch.presets.length > 0 ? (
                        <div className="preset-chip-list">
                          {ch.presets.map(preset => {
                            const isActive = ch.active_preset === preset.id
                            return (
                              <span
                                key={preset.id}
                                className={`preset-chip${isActive ? ' active' : ''}`}
                              >
                                <span className="preset-id mono">#{preset.id}</span>
                                <span>{preset.name}</span>
                              </span>
                            )
                          })}
                        </div>
                      ) : (
                        <p className="empty-inline">暂无预置位</p>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            </section>
          )}

          {device.driver === 'itc_nettv' && (
            <ItcEventSimulator
              deviceId={device.id}
              running={isRunningOrStarting}
              channels={itcChannels}
              listeners={itcListeners}
              recentEvents={itcEvents}
              onNotify={onNotify}
              onTriggered={() => loadDevice(true)}
            />
          )}

          {(xaddr || sdkUrl || streamUrl) && (
            <section className="detail-card">
              <h2>接入地址</h2>
              <div className="detail-card-body">
                {sdkUrl && (
                  <div className="field">
                    <label>ItcNetTVSDK 地址</label>
                    <CopyChip value={sdkUrl} prominent />
                  </div>
                )}
                {xaddr && (
                  <div className="field">
                    <label>ONVIF 服务地址</label>
                    <CopyChip value={xaddr} prominent />
                  </div>
                )}
                {streamUrl && (
                  <div className="field">
                    <label>RTSP 播放地址</label>
                    <CopyChip value={streamUrl} prominent />
                  </div>
                )}
              </div>
            </section>
          )}

          {(channelIds.length > 1 || streamUrls.length > 1) && (
            <section className="detail-card">
              <h2>通道列表 ({Math.max(channelIds.length, streamUrls.length)})</h2>
              <div className="detail-card-body">
                <dl className="kv-list">
                  {(channelIds.length > 1 ? channelIds : streamUrls).map((val, idx) => (
                    <div key={val} className="kv-row">
                      <dt className="mono">CH{String(idx + 1).padStart(2, '0')}</dt>
                      <dd><CopyChip value={val} /></dd>
                    </div>
                  ))}
                </dl>
              </div>
            </section>
          )}

          <section className="detail-card">
            <h2>运行状态</h2>
            <div className="detail-card-body">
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
                <p className="empty-inline">{isRunningOrStarting ? '运行正常' : '设备未启动'}</p>
              )}
            </div>
          </section>

          <section className="detail-card">
            <div className="detail-card-head">
              <h2>设备配置</h2>
              {!editing && driver && (
                <button type="button" className="btn ghost xs" onClick={startEdit}>
                  <Pencil size={12} />
                  <span>修改</span>
                </button>
              )}
            </div>
            <div className="detail-card-body">
              {editing ? (
                <form className="drawer-edit-form" onSubmit={e => void handleSave(e)} noValidate>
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
                  <div className="drawer-edit-actions">
                    <button
                      type="button"
                      className="btn secondary sm"
                      disabled={busy === 'save'}
                      onClick={() => setEditing(false)}
                    >
                      取消
                    </button>
                    <button type="submit" className="btn primary sm" disabled={busy === 'save'}>
                      <Save size={14} />
                      <span>{busy === 'save' ? '保存中…' : isRunningOrStarting ? '保存并重启' : '保存配置'}</span>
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
        </div>

        <div className="detail-col">
          <section className="detail-card">
            <h2>设备控制</h2>
            <div className="detail-card-body">
              {actions.length > 0 ? (
                <div className="action-list">
                  {actions.map(action => (
                    <ActionRunner
                      key={action.id}
                      deviceId={device.id}
                      action={action}
                      running={isRunningOrStarting}
                      onCompleted={() => loadDevice(true)}
                    />
                  ))}
                </div>
              ) : (
                <p className="empty-inline">该协议无额外控制动作</p>
              )}
            </div>
          </section>

          <section className="detail-card">
            <details className="raw-disclosure-card">
              <summary>
                <ChevronDown size={14} />
                <span>原始状态数据 (JSON)</span>
              </summary>
              <pre className="raw-json">
                <code>{jsonText({ config: device.config, state: device.state })}</code>
              </pre>
            </details>
          </section>
        </div>
      </div>
    </main>
  )
}

interface ItcEventPreset {
  key: string
  label: string
  code: string
  extra?: Record<string, unknown>
}

const ITC_EVENT_GROUPS: Array<{ title: string; items: ItcEventPreset[] }> = [
  {
    title: '常规告警',
    items: [
      { key: 'motion_detect', label: '移动侦测', code: '0x1001' },
      { key: 'occlusion', label: '视频遮挡', code: '0x1002' },
      { key: 'audio', label: '声音报警', code: '0x1004' },
      { key: 'alarm_input', label: 'IO 报警输入', code: '0x1005' },
      { key: 'pir', label: 'PIR 红外', code: '0x1008' },
    ],
  },
  {
    title: '周界规则',
    items: [
      { key: 'line_crossing', label: '越界侦测', code: '0x2001' },
      { key: 'intrusion', label: '区域入侵', code: '0x2002' },
      { key: 'enter_region', label: '进入区域', code: '0x2003' },
      { key: 'leave_region', label: '离开区域', code: '0x2004' },
      { key: 'unattended_object', label: '物品遗留', code: '0x2006' },
      { key: 'key_area_stay', label: '重点区域滞留', code: '0x2007' },
      { key: 'kitchen_unrelated', label: '后厨无关人员', code: '0x200A' },
    ],
  },
  {
    title: 'AI 行为分析',
    items: [
      { key: 'smoke_fire', label: '烟火检测', code: '0x3026' },
      { key: 'open_flame', label: '明火识别', code: '0x3039' },
      { key: 'helmet_missing', label: '未戴安全帽', code: '0x3024' },
      { key: 'person_fall', label: '人员倒地', code: '0x3005' },
      { key: 'smoking', label: '抽烟', code: '0x3022' },
      { key: 'phone_usage', label: '玩手机', code: '0x3023' },
      { key: 'sleep_on_duty', label: '睡岗', code: '0x3020' },
      { key: 'leave_post', label: '离岗', code: '0x3021' },
      { key: 'fight_detection', label: '打架斗殴', code: '0x3040' },
      { key: 'ebike_elevator', label: '电瓶车进电梯', code: '0x3028' },
      { key: 'kitchen_clothing', label: '后厨穿戴规范', code: '0x3043' },
    ],
  },
  {
    title: '车牌 / 抓拍 / 统计',
    items: [
      { key: 'plate_recognition', label: '车牌识别', code: '0x4001' },
      { key: 'illegal_parking', label: '违章停车', code: '0x4002' },
      { key: 'capture_face', label: '人脸抓拍', code: '0x6102' },
      { key: 'capture_people', label: '行人抓拍', code: '0x6101' },
      { key: 'people_flow', label: '人流统计', code: '0x6001' },
    ],
  },
  {
    title: '设备异常 / 通道状态',
    items: [
      { key: 'disk_full', label: '硬盘满', code: '0x5001' },
      { key: 'disk_error', label: '硬盘坏', code: '0x5002' },
      { key: 'video_loss', label: '视频丢失', code: '0x5005' },
      { key: 'channel_status', label: '通道上线', code: '0x7001', extra: { online: true } },
      { key: 'channel_status', label: '通道离线', code: '0x7001', extra: { online: false } },
    ],
  },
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
  recentEvents,
  onNotify,
  onTriggered,
}: {
  deviceId: string
  running: boolean
  channels: number
  listeners: number
  recentEvents: ItcEventRecord[]
  onNotify: (text: string, tone?: 'success' | 'error') => void
  onTriggered: () => void
}) {
  const [channel, setChannel] = useState(1)
  const [plateNumber, setPlateNumber] = useState('粤A88888')
  const [ruleName, setRuleName] = useState('警戒区1')
  const [customCode, setCustomCode] = useState('')
  const [firingKey, setFiringKey] = useState('')

  useEffect(() => {
    if (channel > channels) setChannel(1)
  }, [channel, channels])

  async function fire(eventType: string, label: string, extra: Record<string, unknown> = {}) {
    if (!running || firingKey) return
    const key = `${eventType}:${label}`
    setFiringKey(key)
    try {
      const payload: Record<string, unknown> = {
        event_type: eventType,
        channel,
        ...extra,
      }
      if (eventType === 'plate_recognition' || eventType === 'illegal_parking') {
        if (plateNumber.trim()) payload.plate_number = plateNumber.trim()
      }
      if (
        ['line_crossing', 'intrusion', 'enter_region', 'leave_region', 'unattended_object', 'key_area_stay', 'kitchen_unrelated'].includes(eventType)
        && ruleName.trim()
      ) {
        payload.rule_name = ruleName.trim()
      }
      const res = await api.action(deviceId, 'trigger_event', payload)
      const rec = isObject(res) ? res : undefined
      const delivered = typeof rec?.delivered_listeners === 'number' ? rec.delivered_listeners : 0
      const hex = typeof rec?.command_hex === 'string' ? rec.command_hex : eventType
      onNotify(
        delivered > 0
          ? `已推送 ${label} (${hex})，送达 ${delivered} 个 SDK 监听端`
          : `已触发 ${label} (${hex})（当前无 SDK 监听连接）`,
      )
      onTriggered()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setFiringKey('')
    }
  }

  return (
    <section className="detail-card">
      <div className="detail-card-head">
        <h2>
          <BellRing size={14} style={{ verticalAlign: '-2px', marginRight: 6 }} />
          模拟事件上报
        </h2>
        <StatusBadge
          tone={listeners > 0 ? 'good' : 'muted'}
          label={listeners > 0 ? `${listeners} 个监听连接` : '等待 SDK 订阅'}
        />
      </div>
      <div className="detail-card-body">
        {!running && (
          <p className="empty-inline">请先启动设备，再点击下方事件按钮向已连接的 ItcNetTVSDK 客户端推送模拟告警。</p>
        )}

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
        </div>

        <div className="event-groups">
          {ITC_EVENT_GROUPS.map(group => (
            <div key={group.title} className="event-group">
              <div className="event-group-title">{group.title}</div>
              <div className="event-btn-grid">
                {group.items.map(item => {
                  const k = `${item.key}:${item.label}`
                  const busy = firingKey === k
                  return (
                    <button
                      key={k}
                      type="button"
                      className="event-trigger-btn"
                      disabled={!running || Boolean(firingKey)}
                      onClick={() => void fire(item.key, item.label, item.extra)}
                    >
                      <span>{busy ? '推送中…' : item.label}</span>
                      <span className="event-code mono">{item.code}</span>
                    </button>
                  )
                })}
              </div>
            </div>
          ))}
        </div>

        <form
          className="custom-event-row"
          onSubmit={e => {
            e.preventDefault()
            if (customCode.trim()) {
              void fire(customCode.trim(), customCode.trim())
            }
          }}
        >
          <input
            type="text"
            className="mono"
            placeholder="自定义事件码（如 0x3042 或 mouse_infestation）"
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
            <span>推送自定义</span>
          </button>
        </form>

        {recentEvents.length > 0 && (
          <div className="event-history">
            <div className="event-group-title">最近推送记录 ({recentEvents.length})</div>
            <div className="event-history-list">
              {recentEvents.slice(0, 8).map(ev => (
                <div key={ev.seq} className="event-history-row">
                  <span className="event-code mono">{ev.command_hex}</span>
                  <span className="event-history-label">{ev.label}</span>
                  {ev.detail && <span className="sub-tag">{ev.detail}</span>}
                  <span className="sub-tag mono">CH{String(ev.channel).padStart(2, '0')}</span>
                  <span className="event-history-meta mono">
                    送达 {ev.delivered_listeners} · {formatEventTime(ev.timestamp_ms)}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
    </section>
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
