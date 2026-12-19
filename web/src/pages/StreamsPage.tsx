import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Activity, ChevronRight, CircleStop, Layers, LoaderCircle, Radio, Video } from 'lucide-react'
import { useNavigate } from 'react-router-dom'
import {
  api,
  type DeviceStreamEntry,
  type Driver,
  errorMessage,
  formatBitrate,
  formatBytes,
  formatDurationSince,
  type Readout,
  type StreamsPayload,
} from '../api'
import { AppleSwitch, CopyChip, Notice, PaginationBar, ProtocolTag, SearchInput, SegmentedControl, StatusBadge } from '../components/ui'
import { formatMediaName, formatStreamSpeed, formatStreamType, protocolMeta } from '../schema'

function driverRank(id: string): number {
  if (id === 'gb28181') return 0
  if (id === 'onvif') return 1
  if (id === 'rtsp') return 2
  if (id === 'rtmp') return 3
  if (id === 'itc_nettv') return 4
  return 10
}

export function StreamsPage({
  drivers,
  refreshToken,
  onNotify,
}: {
  drivers: Driver[]
  refreshToken: number
  onNotify: (text: string, tone?: 'success' | 'error') => void
}) {
  const navigate = useNavigate()
  const [readout, setReadout] = useState<Readout<StreamsPayload>>()
  const [view, setView] = useState<'active' | 'channels'>('active')
  const [driverFilter, setDriverFilter] = useState('')
  const [query, setQuery] = useState('')
  const [page, setPage] = useState(1)
  const [pageSize, setPageSize] = useState(20)
  const [busyById, setBusyById] = useState<Record<string, boolean>>({})
  const [stoppingStreams, setStoppingStreams] = useState<Record<string, boolean>>({})
  const ctrl = useRef<AbortController | null>(null)
  const tableScrollRef = useRef<HTMLDivElement>(null)

  const load = useCallback(() => {
    ctrl.current?.abort()
    const current = new AbortController()
    ctrl.current = current
    void api
      .streams(current.signal)
      .then(data => {
        if (!current.signal.aborted) setReadout({ data })
      })
      .catch(err => {
        if (!current.signal.aborted) setReadout({ error: errorMessage(err) })
      })
  }, [])

  useEffect(() => {
    load()
    return () => ctrl.current?.abort()
  }, [load, refreshToken])

  useEffect(() => {
    const timer = window.setInterval(() => {
      if (!document.hidden) load()
    }, 2000)
    return () => window.clearInterval(timer)
  }, [load])

  const driverMap = useMemo(() => new Map(drivers.map(d => [d.id, d])), [drivers])
  const data = readout?.data

  const protocolOptions = useMemo(() => {
    const sourceList = view === 'active' ? (data?.active ?? []) : (data?.channels ?? [])
    const counts: Record<string, number> = {}
    for (const item of sourceList) {
      counts[item.driver] = (counts[item.driver] ?? 0) + 1
    }
    const ids = [...drivers]
      .sort((a, b) => driverRank(a.id) - driverRank(b.id) || a.id.localeCompare(b.id))
      .map(d => d.id)
    return [
      { value: '', label: '全部', count: sourceList.length },
      ...ids.map(id => ({
        value: id,
        label: protocolMeta(id, driverMap.get(id)).label,
        count: counts[id] ?? 0,
      })),
    ]
  }, [drivers, driverMap, data, view])

  const filteredActive = useMemo(() => {
    const list = data?.active ?? []
    const q = query.trim().toLowerCase()
    return list.filter(item => {
      if (driverFilter && item.driver !== driverFilter) return false
      if (!q) return true
      return (
        item.device_name.toLowerCase().includes(q)
        || item.destination.toLowerCase().includes(q)
        || item.channel_id.toLowerCase().includes(q)
        || item.ssrc.toLowerCase().includes(q)
        || item.protocol.toLowerCase().includes(q)
        || item.media_file.toLowerCase().includes(q)
      )
    })
  }, [data, driverFilter, query])

  const filteredChannels = useMemo(() => {
    const list = data?.channels ?? []
    const q = query.trim().toLowerCase()
    return list.filter(item => {
      if (driverFilter && item.driver !== driverFilter) return false
      if (!q) return true
      return (
        item.device_name.toLowerCase().includes(q)
        || item.endpoint.toLowerCase().includes(q)
        || item.channel_label.toLowerCase().includes(q)
        || item.media_file.toLowerCase().includes(q)
      )
    })
  }, [data, driverFilter, query])

  const currentListCount = view === 'active' ? filteredActive.length : filteredChannels.length
  const totalPages = Math.max(1, Math.ceil(currentListCount / pageSize))
  const safePage = Math.min(page, totalPages)

  useEffect(() => {
    if (page > totalPages) setPage(totalPages)
  }, [page, totalPages])

  useEffect(() => {
    tableScrollRef.current?.scrollTo({ top: 0 })
  }, [page, pageSize, view, driverFilter, query])

  const pagedActive = useMemo(() => {
    const start = (safePage - 1) * pageSize
    return filteredActive.slice(start, start + pageSize)
  }, [filteredActive, safePage, pageSize])

  const pagedChannels = useMemo(() => {
    const start = (safePage - 1) * pageSize
    return filteredChannels.slice(start, start + pageSize)
  }, [filteredChannels, safePage, pageSize])

  async function handleStopStream(item: DeviceStreamEntry) {
    const key = `${item.device_id}:${item.call_id}`
    if (stoppingStreams[key]) return
    setStoppingStreams(prev => ({ ...prev, [key]: true }))
    try {
      const res = await api.stopStream(item.device_id, item.call_id)
      onNotify(res.stopped ? `已停止推流 (${item.device_name})` : '该推流已结束')
      load()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setStoppingStreams(prev => {
        const next = { ...prev }
        delete next[key]
        return next
      })
    }
  }

  async function toggleDevice(deviceId: string, deviceName: string, start: boolean) {
    if (busyById[deviceId]) return
    setBusyById(prev => ({ ...prev, [deviceId]: true }))
    try {
      if (start) {
        await api.start(deviceId)
        onNotify(`已启动 ${deviceName}`)
      } else {
        await api.stop(deviceId)
        onNotify(`已停止 ${deviceName}`)
      }
      load()
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[deviceId]
        return next
      })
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

  if (readout.error || !data) {
    return <Notice>{readout.error || '加载失败'}</Notice>
  }

  return (
    <>
      <section className="metrics-bar" aria-label="推流统计">
        <div className="telemetry-cell">
          <span className="telemetry-label">
            <Radio size={13} />
            活跃推流
          </span>
          <span className={`telemetry-value${data.summary.active_count > 0 ? ' accent' : ''}`}>
            {data.summary.active_count}
          </span>
          <span className="telemetry-sub">推流设备 {data.summary.streaming_devices}</span>
        </div>

        <div className="telemetry-cell">
          <span className="telemetry-label">
            <Activity size={13} />
            实时总码率
          </span>
          <span className="telemetry-value">{formatBitrate(data.summary.total_bitrate_kbps)}</span>
          <span className="telemetry-sub">{data.summary.total_frames_sent.toLocaleString()} 帧</span>
        </div>

        <div className="telemetry-cell">
          <span className="telemetry-label">
            <Video size={13} />
            累计发送
          </span>
          <span className="telemetry-value">{formatBytes(data.summary.total_bytes_sent)}</span>
          <span className="telemetry-sub">历史累计</span>
        </div>

        <div className="telemetry-cell">
          <span className="telemetry-label">
            <Layers size={13} />
            总通道数
          </span>
          <span className="telemetry-value">{data.summary.total_channels}</span>
          <span className="telemetry-sub">全协议通道</span>
        </div>
      </section>

      <div className="toolbar">
        <div className="toolbar-group">
          <SegmentedControl
            ariaLabel="推流视图"
            value={view}
            onChange={next => {
              setView(next)
              setPage(1)
            }}
            options={[
              { value: 'active', label: '实时推流', count: data.summary.active_count },
              { value: 'channels', label: '所有通道', count: data.summary.total_channels },
            ]}
          />

          <SegmentedControl
            ariaLabel="协议筛选"
            value={driverFilter}
            onChange={next => {
              setDriverFilter(next)
              setPage(1)
            }}
            options={protocolOptions}
          />
        </div>

        <SearchInput
          ariaLabel="搜索推流"
          placeholder="搜索设备、目标、通道或 SSRC"
          value={query}
          onChange={val => {
            setQuery(val)
            setPage(1)
          }}
        />
      </div>

      <section className="card paginated-card" aria-label={view === 'active' ? '实时推流列表' : '所有推流通道'}>
        {view === 'active' ? (
          filteredActive.length === 0 ? (
            <div className="empty-box">
              <span className="empty-icon"><Radio size={22} /></span>
              <span className="empty-title">
                {driverFilter || query.trim() ? '无匹配推流' : '暂无活跃推流'}
              </span>
              {driverFilter || query.trim() ? (
                <button
                  type="button"
                  className="btn secondary sm"
                  onClick={() => {
                    setDriverFilter('')
                    setQuery('')
                    setPage(1)
                  }}
                >
                  清空筛选
                </button>
              ) : data.summary.total_channels > 0 && (
                <button
                  type="button"
                  className="btn secondary sm"
                  onClick={() => {
                    setView('channels')
                    setPage(1)
                  }}
                >
                  查看所有通道 ({data.summary.total_channels})
                </button>
              )}
            </div>
          ) : (
            <div ref={tableScrollRef} className="table-scroll">
              <table className="apple-table">
                <thead>
                  <tr>
                    <th>设备</th>
                    <th>协议</th>
                    <th>通道 / 路径</th>
                    <th>推流目标</th>
                    <th>媒体源与码流</th>
                    <th>实时统计</th>
                    <th>时长</th>
                    <th className="col-right">操作</th>
                  </tr>
                </thead>
                <tbody>
                  {pagedActive.map(item => (
                    <tr
                      key={`${item.device_id}-${item.call_id}`}
                      className="clickable"
                      onClick={() => navigate(`/devices/${encodeURIComponent(item.device_id)}`)}
                    >
                      <td>
                        <div className="cell-primary">
                          <span>{item.device_name}</span>
                          <ChevronRight size={14} className="row-chevron" />
                        </div>
                      </td>
                      <td>
                        <div className="cell-stack">
                          <ProtocolTag driverId={item.driver} driver={driverMap.get(item.driver)} />
                          <span className={`stream-type-pill ${item.stream_type.toLowerCase()}`}>
                            {formatStreamType(item.stream_type)}
                          </span>
                          <span className="sub-tag mono">{item.protocol}</span>
                          {item.fault_active && (
                            <span className="sub-tag" style={{ color: 'var(--orange-ink)', background: 'var(--orange-soft)' }}>弱网注入</span>
                          )}
                          {(item.paused || Math.abs(item.speed - 1) >= 0.01) && (
                            <span className="sub-tag mono">{formatStreamSpeed(item.speed, item.paused)}</span>
                          )}
                        </div>
                      </td>
                      <td onClick={e => e.stopPropagation()}>
                        <div className="cell-stack">
                          <CopyChip value={item.channel_id || '/live'} />
                          {item.ssrc && <span className="sub-tag mono">{item.ssrc}</span>}
                        </div>
                      </td>
                      <td onClick={e => e.stopPropagation()}>
                        <CopyChip value={item.destination} />
                      </td>
                      <td>
                        <div className="cell-stack">
                          <span>{formatMediaName(item.media_file)}</span>
                          <span className="sub-tag mono">
                            {item.codec} · {item.fps}fps · {formatBitrate(item.bitrate_kbps)}
                          </span>
                        </div>
                      </td>
                      <td className="mono">
                        {item.frames_sent.toLocaleString()} 帧 · {formatBytes(item.bytes_sent)}
                      </td>
                      <td className="mono">{formatDurationSince(item.started_at_ms)}</td>
                      <td className="col-right" onClick={e => e.stopPropagation()}>
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn power-off xs"
                            disabled={Boolean(stoppingStreams[`${item.device_id}:${item.call_id}`])}
                            onClick={() => void handleStopStream(item)}
                          >
                            <CircleStop size={13} strokeWidth={2.1} />
                            <span>{stoppingStreams[`${item.device_id}:${item.call_id}`] ? '停止中' : '停止推流'}</span>
                          </button>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )
        ) : filteredChannels.length === 0 ? (
          <div className="empty-box">
            <span className="empty-icon"><Layers size={22} /></span>
            <span className="empty-title">
              {driverFilter || query.trim() ? '无匹配通道' : '暂无推流通道'}
            </span>
            {(driverFilter || query.trim()) && (
              <button
                type="button"
                className="btn secondary sm"
                onClick={() => {
                  setDriverFilter('')
                  setQuery('')
                  setPage(1)
                }}
              >
                清空筛选
              </button>
            )}
          </div>
        ) : (
          <div ref={tableScrollRef} className="table-scroll">
            <table className="apple-table">
              <thead>
                <tr>
                  <th>设备</th>
                  <th>协议</th>
                  <th>通道</th>
                  <th>推流地址 / 编码</th>
                  <th>媒体源与码流</th>
                  <th>状态</th>
                  <th className="col-right">整台设备启停</th>
                </tr>
              </thead>
              <tbody>
                {pagedChannels.map(ch => {
                  const active = ch.status === 'running' || ch.status === 'starting'
                  const badge = ch.active_count > 0
                    ? { tone: 'good' as const, label: `推流中 · ${ch.active_count}`, pulse: true }
                    : ch.status === 'running'
                      ? { tone: 'info' as const, label: '待命', pulse: false }
                      : ch.status === 'starting'
                        ? { tone: 'info' as const, label: '启动中', pulse: true }
                        : { tone: 'muted' as const, label: '已停止', pulse: false }

                  return (
                    <tr
                      key={`${ch.device_id}-${ch.channel_index}-${ch.endpoint}`}
                      className="clickable"
                      onClick={() => navigate(`/devices/${encodeURIComponent(ch.device_id)}`)}
                    >
                      <td>
                        <div className="cell-primary">
                          <span>{ch.device_name}</span>
                          <ChevronRight size={14} className="row-chevron" />
                        </div>
                      </td>
                      <td>
                        <div className="cell-stack">
                          <ProtocolTag driverId={ch.driver} driver={driverMap.get(ch.driver)} />
                          <span className="sub-tag mono">{ch.protocol}</span>
                        </div>
                      </td>
                      <td className="mono">{ch.channel_label}</td>
                      <td onClick={e => e.stopPropagation()}>
                        {ch.endpoint && ch.endpoint !== '待启动分配' ? (
                          <CopyChip value={ch.endpoint} />
                        ) : (
                          <span className="cell-muted mono">待启动分配</span>
                        )}
                      </td>
                      <td>
                        <div className="cell-stack">
                          <span>{formatMediaName(ch.media_file)}</span>
                          <span className="sub-tag mono">
                            {ch.codec}
                            {ch.fps > 0 ? ` · ${ch.fps}fps` : ''}
                            {ch.bitrate_kbps > 0 ? ` · ${formatBitrate(ch.bitrate_kbps)}` : ''}
                          </span>
                        </div>
                      </td>
                      <td>
                        <StatusBadge tone={badge.tone} label={badge.label} pulse={badge.pulse} />
                      </td>
                      <td className="col-right" onClick={e => e.stopPropagation()}>
                        <AppleSwitch
                          checked={active}
                          pending={ch.status === 'starting'}
                          disabled={Boolean(busyById[ch.device_id])}
                          label={`整台设备启停：${ch.device_name}`}
                          onChange={next => void toggleDevice(ch.device_id, ch.device_name, next)}
                        />
                      </td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>
        )}

        <PaginationBar
          total={currentListCount}
          unit={view === 'active' ? '路' : '个通道'}
          page={safePage}
          pageSize={pageSize}
          totalPages={totalPages}
          onPageChange={setPage}
          onPageSizeChange={size => {
            setPageSize(size)
            setPage(1)
          }}
        />
      </section>
    </>
  )
}
