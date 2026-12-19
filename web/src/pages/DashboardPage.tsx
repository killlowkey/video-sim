import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  Activity,
  ChevronRight,
  Cpu,
  HardDrive,
  LoaderCircle,
  Plus,
  Power,
  PowerOff,
  Radio,
  Server,
} from 'lucide-react'
import { useNavigate } from 'react-router-dom'
import {
  api,
  type Driver,
  deviceStatus,
  errorMessage,
  formatBitrate,
  formatBytes,
  formatDurationSince,
  type OverviewData,
  type Readout,
} from '../api'
import { AppleSwitch, CopyChip, Modal, Notice, ProtocolTag, StatusBadge } from '../components/ui'
import { formatMediaName, formatStreamType, protocolMeta } from '../schema'

function driverRank(id: string): number {
  if (id === 'gb28181') return 0
  if (id === 'onvif') return 1
  if (id === 'rtsp') return 2
  if (id === 'itc_nettv') return 3
  return 10
}

function BitrateSparkline({ history }: { history: number[] }) {
  const points = history.length >= 2
    ? history
    : history.length === 1
      ? [history[0], history[0]]
      : [0, 0]
  const width = 220
  const height = 46
  const max = Math.max(100, ...points) * 1.15
  const step = width / Math.max(1, points.length - 1)

  const coords = points.map((v, idx) => {
    const x = idx * step
    const y = height - 4 - (v / max) * (height - 10)
    return { x, y }
  })

  const linePath = coords
    .map((p, i) => `${i === 0 ? 'M' : 'L'} ${p.x.toFixed(1)} ${p.y.toFixed(1)}`)
    .join(' ')
  const areaPath = `${linePath} L ${width} ${height} L 0 ${height} Z`
  const last = coords[coords.length - 1]
  const currentVal = points[points.length - 1] ?? 0

  return (
    <svg
      className="sparkline-svg"
      viewBox={`0 0 ${width} ${height}`}
      preserveAspectRatio="none"
      aria-label={`实时码率 ${formatBitrate(currentVal)}`}
    >
      <defs>
        <linearGradient id="sparkFill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#007AFF" stopOpacity="0.22" />
          <stop offset="100%" stopColor="#007AFF" stopOpacity="0.01" />
        </linearGradient>
      </defs>
      <path d={areaPath} fill="url(#sparkFill)" />
      <path
        d={linePath}
        fill="none"
        stroke="#007AFF"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
      <circle cx={last.x} cy={last.y} r="3.2" fill="#007AFF" />
    </svg>
  )
}

export function DashboardPage({
  drivers,
  refreshToken,
  onOpenCreate,
  onNotify,
  onOverviewSync,
}: {
  drivers: Driver[]
  refreshToken: number
  onOpenCreate: (driverId: string) => void
  onNotify: (text: string, tone?: 'success' | 'error') => void
  onOverviewSync?: (data: OverviewData) => void
}) {
  const navigate = useNavigate()
  const [readout, setReadout] = useState<Readout<OverviewData>>()
  const [bitrateHistory, setBitrateHistory] = useState<number[]>([])
  const [busyById, setBusyById] = useState<Record<string, boolean>>({})
  const [batchBusy, setBatchBusy] = useState('')
  const [confirmStopAll, setConfirmStopAll] = useState(false)
  const ctrl = useRef<AbortController | null>(null)

  const load = useCallback(() => {
    ctrl.current?.abort()
    const current = new AbortController()
    ctrl.current = current
    void api
      .overview(current.signal)
      .then(data => {
        if (current.signal.aborted) return
        setReadout({ data })
        onOverviewSync?.(data)
        setBitrateHistory(prev => {
          const next = [...prev, data.streams.total_bitrate_kbps]
          return next.length > 24 ? next.slice(next.length - 24) : next
        })
      })
      .catch(err => {
        if (!current.signal.aborted) setReadout({ error: errorMessage(err) })
      })
  }, [onOverviewSync])

  useEffect(() => {
    load()
    return () => ctrl.current?.abort()
  }, [load, refreshToken])

  useEffect(() => {
    const timer = window.setInterval(() => {
      if (!document.hidden) load()
    }, 2500)
    return () => window.clearInterval(timer)
  }, [load])

  const driverMap = useMemo(() => new Map(drivers.map(d => [d.id, d])), [drivers])
  const orderedDrivers = useMemo(
    () => [...drivers].sort((a, b) => driverRank(a.id) - driverRank(b.id) || a.id.localeCompare(b.id)),
    [drivers],
  )

  const data = readout?.data

  async function toggleDevice(id: string, name: string, start: boolean) {
    if (busyById[id]) return
    setBusyById(prev => ({ ...prev, [id]: true }))
    try {
      if (start) {
        await api.start(id)
        onNotify(`已启动 ${name}`)
      } else {
        await api.stop(id)
        onNotify(`已停止 ${name}`)
      }
      load()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[id]
        return next
      })
    }
  }

  async function runBatchAll(action: 'start' | 'stop') {
    if (batchBusy) return
    setBatchBusy(action)
    try {
      const res = await api.batch({ action, all: true })
      const verb = action === 'start' ? '启动' : '停止'
      if (res.failed.length > 0) {
        onNotify(`${verb}成功 ${res.succeeded}，失败 ${res.failed.length}`, 'error')
      } else {
        onNotify(`已${verb} ${res.succeeded} 台设备`)
      }
      load()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBatchBusy('')
    }
  }

  if (!readout) {
    return (
      <div className="card">
        <div className="empty-box" role="status">
          <LoaderCircle size={20} className="spin" />
          <span>加载中…</span>
        </div>
      </div>
    )
  }

  const stopDialog = confirmStopAll && (
    <Modal title="停止全部设备？" onClose={() => setConfirmStopAll(false)} size="sm">
      <div className="modal-body">
        <Notice>将停止所有运行中或启动中的设备，并中断正在进行的推流。</Notice>
      </div>
      <footer className="modal-foot">
        <button type="button" className="btn secondary" data-autofocus onClick={() => setConfirmStopAll(false)}>
          取消
        </button>
        <button
          type="button"
          className="btn danger-solid"
          disabled={Boolean(batchBusy)}
          onClick={() => {
            setConfirmStopAll(false)
            void runBatchAll('stop')
          }}
        >
          停止全部设备
        </button>
      </footer>
    </Modal>
  )

  if (readout.error || !data) {
    return (
      <>
        {stopDialog}
        <Notice>{readout.error || '加载失败'}</Notice>
      </>
    )
  }

  const totalDevices = data.devices.total
  const onlineDevices = data.devices.running + data.devices.starting

  const protocolRows = orderedDrivers.map(d => ({
    driver: d,
    meta: protocolMeta(d.id, d),
    total: data.counts_by_driver[d.id] ?? 0,
    running: data.running_by_driver[d.id] ?? 0,
    streams: data.streams_by_driver[d.id] ?? 0,
  }))

  return (
    <>
      {stopDialog}
      <section className="telemetry-strip" aria-label="实时指标">
        <div className="telemetry-cell clickable" onClick={() => navigate('/devices')}>
          <span className="telemetry-label">
            <Cpu size={13} />
            在线设备
          </span>
          <span className={`telemetry-value${onlineDevices > 0 ? ' good' : ''}`}>
            {onlineDevices}
            <span style={{ fontSize: 15, fontWeight: 500, color: 'var(--ink-tertiary)' }}>
              {' '}/ {totalDevices}
            </span>
          </span>
          <span className="telemetry-sub">
            {data.devices.starting > 0 ? `启动中 ${data.devices.starting}` : `已停止 ${data.devices.stopped}`}
          </span>
        </div>

        <div className="telemetry-cell clickable" onClick={() => navigate('/streams')}>
          <span className="telemetry-label">
            <Radio size={13} />
            活跃推流
          </span>
          <span className={`telemetry-value${data.streams.active_count > 0 ? ' accent' : ''}`}>
            {data.streams.active_count}
          </span>
          <span className="telemetry-sub">推流设备 {data.devices.streaming}</span>
        </div>

        <div className="telemetry-cell">
          <span className="telemetry-label">
            <Activity size={13} />
            实时码率
          </span>
          <span className="telemetry-value">
            {formatBitrate(data.streams.total_bitrate_kbps)}
          </span>
          <span className="telemetry-sub">
            {data.streams.total_frames_sent.toLocaleString()} 帧
          </span>
        </div>

        <div className="telemetry-cell">
          <span className="telemetry-label">
            <Server size={13} />
            外部连接
          </span>
          <span className="telemetry-value">{data.peers.total_connections}</span>
          <span className="telemetry-sub">主机 {data.peers.unique_ips}</span>
        </div>

        <div className="telemetry-cell clickable" onClick={() => navigate('/media')}>
          <span className="telemetry-label">
            <HardDrive size={13} />
            累计流量
          </span>
          <span className="telemetry-value">{formatBytes(data.streams.total_bytes_sent)}</span>
          <span className="telemetry-sub">媒体 {data.media.count} 个</span>
        </div>

        <div className="sparkline-cell">
          <div className="sparkline-head">
            <span>码率趋势</span>
            <span className="mono">{formatBitrate(data.streams.total_bitrate_kbps)}</span>
          </div>
          <BitrateSparkline history={bitrateHistory} />
        </div>
      </section>

      <div className="dashboard-bento">
        <div className="bento-col">
          <section className="card fill-card" aria-label="实时推流">
            <div className="card-head">
              <h2 className="card-title">
                实时推流
                <span className="sub-tag mono">{data.streams.active_count}</span>
              </h2>
              <button type="button" className="btn ghost xs" onClick={() => navigate('/streams')}>
                <span>全部推流</span>
                <ChevronRight size={14} />
              </button>
            </div>
            <div className="card-body flush-flex">
              {data.active_streams.length === 0 ? (
                <div className="empty-box" style={{ padding: '40px 20px' }}>
                  <span className="empty-icon"><Radio size={20} /></span>
                  <span className="empty-title">暂无活跃推流</span>
                </div>
              ) : (
                <div className="table-scroll">
                  <table className="apple-table">
                    <thead>
                      <tr>
                        <th>设备</th>
                        <th>协议</th>
                        <th>推流目标</th>
                        <th>码率</th>
                        <th className="col-right">已发送</th>
                      </tr>
                    </thead>
                    <tbody>
                      {data.active_streams.map(s => (
                        <tr
                          key={`${s.device_id}-${s.call_id}`}
                          className="clickable"
                          onClick={() => navigate(`/devices/${encodeURIComponent(s.device_id)}`)}
                        >
                          <td>
                            <div className="cell-primary">
                              <span>{s.device_name}</span>
                              <span className={`stream-type-pill ${s.stream_type.toLowerCase()}`}>
                                {formatStreamType(s.stream_type)}
                              </span>
                            </div>
                          </td>
                          <td>
                            <ProtocolTag driverId={s.driver} driver={driverMap.get(s.driver)} />
                          </td>
                          <td onClick={e => e.stopPropagation()}>
                            <CopyChip value={s.destination} />
                          </td>
                          <td className="mono">
                            {formatBitrate(s.bitrate_kbps)} · {s.fps}fps
                          </td>
                          <td className="col-right mono">
                            {formatBytes(s.bytes_sent)} · {formatDurationSince(s.started_at_ms)}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </section>

          <section className="card bento-static" aria-label="协议分布">
            <div className="card-head">
              <h2 className="card-title">协议分布</h2>
              <span className="sub-tag mono">{totalDevices} 台</span>
            </div>
            <div className="card-body">
              {totalDevices > 0 && (
                <div className="proto-bar-track" aria-hidden="true">
                  {protocolRows.filter(r => r.total > 0).map(r => (
                    <div
                      key={r.driver.id}
                      className={`proto-bar-seg ${r.meta.tone}`}
                      style={{ width: `${(r.total / totalDevices) * 100}%` }}
                    />
                  ))}
                </div>
              )}
              <div className="proto-list">
                {protocolRows.map(r => (
                  <button
                    key={r.driver.id}
                    type="button"
                    className="proto-row"
                    onClick={() => navigate(`/devices?driver=${encodeURIComponent(r.driver.id)}`)}
                  >
                    <span className="proto-row-left">
                      <span className={`proto-dot ${r.meta.tone}`} />
                      <span>{r.meta.label}</span>
                    </span>
                    <span className="proto-row-right">
                      {r.streams > 0 && <StatusBadge tone="good" label={`${r.streams} 路推流`} />}
                      <span>在线 {r.running} / {r.total}</span>
                      <ChevronRight size={14} style={{ color: 'var(--ink-tertiary)' }} />
                    </span>
                  </button>
                ))}
              </div>
            </div>
          </section>
        </div>

        <div className="bento-col">
          <section className="card fill-card" aria-label="设备状态">
            <div className="card-head">
              <h2 className="card-title">设备状态</h2>
              <div className="row-actions">
                {totalDevices > 0 && (
                  <div className="power-group" role="group" aria-label="批量启停">
                    <button
                      type="button"
                      className="btn power-on xs"
                      disabled={Boolean(batchBusy)}
                      onClick={() => void runBatchAll('start')}
                    >
                      <Power size={12} strokeWidth={2.2} />
                      <span>{batchBusy === 'start' ? '启动中' : '全启'}</span>
                    </button>
                    <button
                      type="button"
                      className="btn power-off xs"
                      disabled={Boolean(batchBusy) || onlineDevices === 0}
                      aria-haspopup="dialog"
                      onClick={() => setConfirmStopAll(true)}
                    >
                      <PowerOff size={12} strokeWidth={2.2} />
                      <span>{batchBusy === 'stop' ? '停止中' : '全停'}</span>
                    </button>
                  </div>
                )}
              </div>
            </div>
            <div className="card-body flush-scroll">
              {data.devices_preview.length === 0 ? (
                <div className="empty-box" style={{ padding: '36px 20px' }}>
                  <span className="empty-title">暂无设备</span>
                </div>
              ) : (
                data.devices_preview.map(dev => {
                  const rawStatus = dev.status.toLowerCase()
                  const active = rawStatus === 'running' || rawStatus === 'starting'
                  const st = deviceStatus({ data: { status: dev.status, details: dev.details } })
                  return (
                    <div
                      key={dev.id}
                      className="device-preview-row"
                      onClick={() => navigate(`/devices/${encodeURIComponent(dev.id)}`)}
                    >
                      <div className="device-preview-info">
                        <ProtocolTag driverId={dev.driver} driver={driverMap.get(dev.driver)} />
                        <span className="device-preview-name">{dev.name}</span>
                      </div>
                      <div className="device-preview-right">
                        <StatusBadge tone={st.tone} label={st.label} pulse={st.busy} />
                        <AppleSwitch
                          checked={active}
                          pending={rawStatus === 'starting'}
                          disabled={Boolean(busyById[dev.id])}
                          label={`切换 ${dev.name}`}
                          onChange={next => void toggleDevice(dev.id, dev.name, next)}
                        />
                      </div>
                    </div>
                  )
                })
              )}
            </div>
          </section>

          <section className="card bento-static" aria-label="快速新建">
            <div className="card-head">
              <h2 className="card-title">快速新建</h2>
              <span className="sub-tag mono">{formatMediaName('builtin')}</span>
            </div>
            <div className="card-body">
              <div className="quick-create-grid">
                {orderedDrivers.map(d => {
                  const meta = protocolMeta(d.id, d)
                  return (
                    <button
                      key={d.id}
                      type="button"
                      className="quick-create-tile"
                      onClick={() => onOpenCreate(d.id)}
                    >
                      <span className="quick-create-tile-left">
                        <span className={`proto-dot ${meta.tone}`} />
                        <span>{meta.label}</span>
                      </span>
                      <Plus size={15} style={{ color: 'var(--ink-tertiary)' }} />
                    </button>
                  )
                })}
              </div>
            </div>
          </section>
        </div>
      </div>
    </>
  )
}
