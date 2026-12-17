import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronLeft,
  ChevronRight,
  Film,
  LoaderCircle,
  Play,
  Plus,
  Radio,
  RefreshCw,
  Search,
  Square,
  Terminal,
  Trash2,
  Video,
} from 'lucide-react'
import { Navigate, Route, Routes, useNavigate, useParams } from 'react-router-dom'
import {
  api,
  type Device,
  type DeviceState,
  type DeviceWithState,
  type Driver,
  deviceStatus,
  errorMessage,
  type GbSettings,
  type Health,
  isObject,
  type McpInfo,
  type MediaFileInfo,
  type PagedDevices,
  type Readout,
} from './api'
import { DeviceDrawer } from './components/DeviceDrawer'
import { DeviceModal } from './components/DeviceModal'
import { GbSettingsModal } from './components/GbSettingsModal'
import { McpModal } from './components/McpModal'
import { MediaModal } from './components/MediaModal'
import { CopyChip, Notice, ProtocolTag, StatusBadge, Toast } from './components/ui'
import { collectGbIds, protocolMeta } from './schema'

async function readout<T>(promise: Promise<T>): Promise<Readout<T>> {
  try {
    return { data: await promise }
  } catch (err) {
    return { error: errorMessage(err) }
  }
}

function driverRank(id: string): number {
  if (id === 'gb28181') return 0
  if (id === 'onvif') return 1
  if (id === 'rtsp') return 2
  if (id === 'custom_sdk') return 99
  return 10
}

function pageButtons(current: number, total: number): Array<number | 'ellipsis'> {
  if (total <= 7) {
    return Array.from({ length: total }, (_, i) => i + 1)
  }
  const out: Array<number | 'ellipsis'> = [1]
  const start = Math.max(2, current - 1)
  const end = Math.min(total - 1, current + 1)
  if (start > 2) out.push('ellipsis')
  for (let p = start; p <= end; p++) out.push(p)
  if (end < total - 1) out.push('ellipsis')
  out.push(total)
  return out
}

function DeviceEndpointCell({ device, state, gbGlobal }: { device: Device; state?: Readout<DeviceState>; gbGlobal?: GbSettings }) {
  const details = isObject(state?.data?.details) ? state.data.details : undefined
  const xaddr = typeof details?.xaddr === 'string' ? details.xaddr : undefined
  const url = typeof details?.url === 'string' ? details.url : undefined

  if (xaddr) {
    return (
      <div className="endpoint-cell">
        <CopyChip value={xaddr} />
        {typeof details?.channels === 'number' && details.channels > 1 && (
          <span className="sub-tag">{details.channels}通道</span>
        )}
      </div>
    )
  }

  if (url) {
    return (
      <div className="endpoint-cell">
        <CopyChip value={url} />
        {typeof details?.fps === 'number' && (
          <span className="sub-tag mono">{details.fps}fps</span>
        )}
      </div>
    )
  }

  const gbId = typeof details?.device_id === 'string'
    ? details.device_id
    : typeof device.config?.device_id === 'string'
      ? device.config.device_id
      : undefined

  if (gbId) {
    const ch = typeof device.config?.channels === 'number' ? device.config.channels : 1
    const proto = (typeof device.config?.transport === 'string' && device.config.transport
      ? device.config.transport
      : gbGlobal?.transport || 'udp').toUpperCase()
    return (
      <div className="endpoint-cell">
        <CopyChip value={gbId} />
        <span className="sub-tag mono">{ch}ch · {proto}</span>
      </div>
    )
  }

  if (device.driver === 'onvif') {
    const port = device.config?.port
    const ch = typeof device.config?.channels === 'number' ? device.config.channels : 1
    return (
      <span className="cell-muted mono">
        {typeof port === 'number' && port > 0 ? `端口 ${port}` : '自动端口'} · {ch}ch
      </span>
    )
  }

  if (device.driver === 'rtsp') {
    const port = device.config?.port
    return <span className="cell-muted mono">{typeof port === 'number' && port > 0 ? `127.0.0.1:${port}` : '自动端口'}</span>
  }

  if (typeof device.config?.label === 'string' && device.config.label.trim()) {
    return <span className="cell-muted">{device.config.label}</span>
  }

  return <span className="cell-muted">—</span>
}

function Workbench() {
  const navigate = useNavigate()
  const { id: selectedId } = useParams()

  const [health, setHealth] = useState<Readout<Health>>()
  const [mcp, setMcp] = useState<Readout<McpInfo>>()
  const [driverReadout, setDriverReadout] = useState<Readout<Driver[]>>()
  const [gbSettings, setGbSettings] = useState<GbSettings>({
    upstream: '',
    platform_id: '',
    domain: '',
    password: '',
    transport: 'udp',
  })
  const [mediaFiles, setMediaFiles] = useState<MediaFileInfo[]>([])

  const [page, setPage] = useState(1)
  const [pageSize, setPageSize] = useState(20)
  const [driverFilter, setDriverFilter] = useState('')
  const [query, setQuery] = useState('')
  const [debouncedQuery, setDebouncedQuery] = useState('')

  const [pagedReadout, setPagedReadout] = useState<Readout<PagedDevices>>()
  const [refreshing, setRefreshing] = useState(true)

  const [createDriver, setCreateDriver] = useState<string | null>(null)
  const [gbModalOpen, setGbModalOpen] = useState(false)
  const [mediaModalOpen, setMediaModalOpen] = useState(false)
  const [mcpOpen, setMcpOpen] = useState(false)
  const [busyById, setBusyById] = useState<Record<string, string>>({})
  const [confirmRowId, setConfirmRowId] = useState<string | null>(null)
  const [toast, setToast] = useState<{ text: string; tone: 'success' | 'error' }>()

  const metaCtrl = useRef<AbortController | null>(null)
  const pageCtrl = useRef<AbortController | null>(null)

  const notify = useCallback((text: string, tone: 'success' | 'error' = 'success') => {
    setToast({ text, tone })
  }, [])

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setDebouncedQuery(query)
      setPage(1)
    }, 200)
    return () => window.clearTimeout(timer)
  }, [query])

  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(undefined), toast.tone === 'error' ? 5200 : 3000)
    return () => window.clearTimeout(timer)
  }, [toast])

  const loadMeta = useCallback(() => {
    metaCtrl.current?.abort()
    const current = new AbortController()
    metaCtrl.current = current
    const { signal } = current

    void readout(api.health(signal)).then(res => { if (!signal.aborted) setHealth(res) })
    void readout(api.mcpInfo(signal)).then(res => { if (!signal.aborted) setMcp(res) })
    void readout(api.drivers(signal).then(v => v ?? [])).then(res => {
      if (!signal.aborted) setDriverReadout(res)
    })
    void api.gbSettings(signal).then(res => {
      if (!signal.aborted) setGbSettings(res)
    }).catch(() => {})
    void api.media(signal).then(res => {
      if (!signal.aborted) setMediaFiles(res)
    }).catch(() => {})
  }, [])

  const loadPage = useCallback((silent = false) => {
    pageCtrl.current?.abort()
    const current = new AbortController()
    pageCtrl.current = current
    const { signal } = current
    if (!silent) setRefreshing(true)

    void readout(
      api.devicesPaged({ page, pageSize, driver: driverFilter, q: debouncedQuery }, signal),
    ).then(res => {
      if (signal.aborted) return
      setPagedReadout(res)
      if (res.data && res.data.page !== page) {
        setPage(res.data.page)
      }
      if (!silent) setRefreshing(false)
    })
  }, [page, pageSize, driverFilter, debouncedQuery])

  const refreshAll = useCallback(() => {
    loadMeta()
    loadPage(false)
  }, [loadMeta, loadPage])

  useEffect(() => {
    loadMeta()
    return () => metaCtrl.current?.abort()
  }, [loadMeta])

  useEffect(() => {
    loadPage(false)
    return () => pageCtrl.current?.abort()
  }, [loadPage])

  const pageData = pagedReadout?.data
  const items: DeviceWithState[] = useMemo(() => pageData?.items ?? [], [pageData])

  // Background polling while devices are starting or running
  const pollInterval = useMemo(() => {
    if (!pageData) return 0
    if (items.some(d => ['starting', 'stopping'].includes((d.state?.status || '').toLowerCase()))) {
      return 2000
    }
    if (pageData.running_count > 0) return 5000
    return 0
  }, [pageData, items])

  useEffect(() => {
    if (!pollInterval) return
    const timer = window.setTimeout(() => {
      if (!document.hidden) loadPage(true)
    }, pollInterval)
    return () => window.clearTimeout(timer)
  }, [pollInterval, loadPage, pageData])

  const drivers = useMemo(() => {
    const list = driverReadout?.data ?? []
    return [...list].sort((a, b) => driverRank(a.id) - driverRank(b.id) || a.id.localeCompare(b.id))
  }, [driverReadout])

  const driverMap = useMemo(() => new Map(drivers.map(d => [d.id, d])), [drivers])

  const countsByDriver = useMemo(() => pageData?.counts_by_driver ?? {}, [pageData])
  const totalAll = pageData?.total_all ?? 0
  const runningCount = pageData?.running_count ?? 0

  const filterTabs = useMemo(() => {
    const ids = Array.from(new Set([...drivers.map(d => d.id), ...Object.keys(countsByDriver)]))
      .sort((a, b) => driverRank(a) - driverRank(b) || a.localeCompare(b))
    return ids.map(id => ({
      id,
      label: protocolMeta(id, driverMap.get(id)).label,
      count: countsByDriver[id] ?? 0,
    }))
  }, [drivers, countsByDriver, driverMap])

  const selectedDevice = selectedId ? items.find(d => d.id === selectedId) : undefined
  const healthy = ['ok', 'healthy', 'up', 'ready'].includes((health?.data?.status || '').toLowerCase())
  const gbConfigured = Boolean(gbSettings.upstream && gbSettings.platform_id)

  const patchItemState = useCallback((id: string, state: DeviceState) => {
    setPagedReadout(prev => {
      if (!prev?.data) return prev
      const nextItems = prev.data.items.map(item => (item.id === id ? { ...item, state } : item))
      return { data: { ...prev.data, items: nextItems } }
    })
  }, [])

  const refreshDeviceState = useCallback(async (id: string) => {
    try {
      const next = await api.state(id)
      patchItemState(id, next)
    } catch {
      loadPage(true)
    }
  }, [patchItemState, loadPage])

  const handleStart = useCallback(async (device: Device) => {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: 'start' }))
    try {
      const snapshot = await api.start(device.id)
      patchItemState(device.id, snapshot)
      notify(`已启动 ${device.name}`)
      loadPage(true)
    } catch (err) {
      notify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[device.id]
        return next
      })
    }
  }, [busyById, patchItemState, notify, loadPage])

  const handleStop = useCallback(async (device: Device) => {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: 'stop' }))
    try {
      const snapshot = await api.stop(device.id)
      patchItemState(device.id, snapshot)
      notify(`已停止 ${device.name}`)
      loadPage(true)
    } catch (err) {
      notify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[device.id]
        return next
      })
    }
  }, [busyById, patchItemState, notify, loadPage])

  const handleDelete = useCallback(async (device: Device) => {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: 'delete' }))
    try {
      await api.remove(device.id)
      setConfirmRowId(null)
      if (selectedId === device.id) navigate('/', { replace: true })
      notify(`已删除 ${device.name}`)
      loadPage(false)
    } catch (err) {
      notify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[device.id]
        return next
      })
    }
  }, [busyById, navigate, notify, loadPage, selectedId])

  function stopProp(event: MouseEvent) {
    event.stopPropagation()
  }

  return (
    <div className="app">
      <header className="topbar">
        <div className="topbar-inner">
          <div className="topbar-left">
            <a
              href="/"
              className="brand"
              onClick={e => {
                e.preventDefault()
                navigate('/')
              }}
            >
              <span className="brand-mark" aria-hidden="true">
                <Video size={16} strokeWidth={2.2} />
              </span>
              <span className="brand-name">VideoSim</span>
            </a>
            <span
              className={`health-indicator ${healthy ? 'good' : health?.error ? 'error' : 'muted'}`}
              title={health?.error ?? (healthy ? '仿真服务正常' : '连接中')}
            >
              <span className="health-dot" aria-hidden="true" />
              <span>{healthy ? '服务在线' : health?.error ? '服务断开' : '连接中'}</span>
            </span>
          </div>

          <div className="topbar-right">
            <button
              type="button"
              className="btn ghost sm topbar-pill"
              onClick={() => setGbModalOpen(true)}
            >
              <Radio size={14} />
              <span>国标设置</span>
              <span className={`mini-dot ${gbConfigured ? 'good' : 'muted'}`} aria-hidden="true" />
            </button>

            <button
              type="button"
              className="btn ghost sm topbar-pill"
              onClick={() => setMediaModalOpen(true)}
            >
              <Film size={14} />
              <span>媒体库</span>
              {mediaFiles.length > 1 && <span className="pill-count">{mediaFiles.length}</span>}
            </button>

            <button
              type="button"
              className="btn ghost sm topbar-pill"
              onClick={() => setMcpOpen(true)}
            >
              <Terminal size={14} />
              <span>MCP</span>
              <span
                className={`mini-dot ${mcp?.data?.enabled ? 'good' : 'muted'}`}
                aria-hidden="true"
              />
            </button>

            <button
              type="button"
              className="btn-icon"
              aria-label="刷新"
              title="刷新状态"
              disabled={refreshing}
              onClick={refreshAll}
            >
              <RefreshCw size={15} className={refreshing ? 'spin' : undefined} />
            </button>

            <button
              type="button"
              className="btn primary sm"
              disabled={!drivers.length}
              onClick={() => setCreateDriver(driverFilter || '')}
            >
              <Plus size={15} />
              <span>新建设备</span>
            </button>
          </div>
        </div>
      </header>

      <main className="main">
        <div className="workbench-bar">
          <div className="filter-group" role="tablist" aria-label="按协议筛选">
            <button
              type="button"
              role="tab"
              aria-selected={driverFilter === ''}
              className={`filter-pill${driverFilter === '' ? ' active' : ''}`}
              onClick={() => {
                setDriverFilter('')
                setPage(1)
              }}
            >
              <span>全部</span>
              <span className="pill-count">{totalAll}</span>
            </button>
            {filterTabs.map(tab => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={driverFilter === tab.id}
                className={`filter-pill${driverFilter === tab.id ? ' active' : ''}`}
                onClick={() => {
                  setDriverFilter(tab.id)
                  setPage(1)
                }}
              >
                <span>{tab.label}</span>
                <span className="pill-count">{tab.count}</span>
              </button>
            ))}
          </div>

          <div className="bar-right">
            {totalAll > 0 && (
              <span className="running-summary">
                <span className={`mini-dot ${runningCount > 0 ? 'good' : 'muted'}`} aria-hidden="true" />
                运行中 {runningCount}/{totalAll}
              </span>
            )}
            <label className="search-box">
              <Search size={14} aria-hidden="true" />
              <input
                type="search"
                aria-label="搜索设备"
                placeholder="搜索名称、编码或地址"
                value={query}
                onChange={e => setQuery(e.target.value)}
              />
            </label>
          </div>
        </div>

        {(pagedReadout?.error || driverReadout?.error) && (
          <div className="banner-slot">
            <Notice>{pagedReadout?.error || driverReadout?.error}</Notice>
          </div>
        )}

        <section className="surface" aria-label="设备列表">
          {!pagedReadout ? (
            <div className="empty-state" role="status">
              <LoaderCircle size={20} className="spin" />
              <span>正在连接服务…</span>
            </div>
          ) : items.length === 0 ? (
            <div className="empty-state">
              <span className="empty-mark" aria-hidden="true">
                <Video size={22} />
              </span>
              <strong>{totalAll === 0 ? '还没有模拟设备' : '没有匹配的设备'}</strong>
              {totalAll === 0 ? (
                <div className="empty-actions">
                  {drivers.slice(0, 4).map(d => (
                    <button
                      key={d.id}
                      type="button"
                      className="btn secondary sm"
                      onClick={() => setCreateDriver(d.id)}
                    >
                      <Plus size={14} />
                      <span>新建 {protocolMeta(d.id, d).label}</span>
                    </button>
                  ))}
                </div>
              ) : (
                <button
                  type="button"
                  className="btn secondary sm"
                  onClick={() => {
                    setQuery('')
                    setDebouncedQuery('')
                    setDriverFilter('')
                    setPage(1)
                  }}
                >
                  清空筛选
                </button>
              )}
            </div>
          ) : (
            <>
              <div className="table-wrap">
                <table className="device-table">
                  <thead>
                    <tr>
                      <th scope="col">设备名称</th>
                      <th scope="col">协议</th>
                      <th scope="col">连接 / 标识</th>
                      <th scope="col">状态</th>
                      <th scope="col" className="col-actions">操作</th>
                    </tr>
                  </thead>
                  <tbody>
                    {items.map(device => {
                      const stateReadout: Readout<DeviceState> = { data: device.state }
                      const status = deviceStatus(stateReadout)
                      const rawStatus = (device.state?.status || '').toLowerCase()
                      const active = rawStatus === 'running' || rawStatus === 'starting'
                      const rowBusy = busyById[device.id]
                      const isSelected = selectedId === device.id
                      const isConfirming = confirmRowId === device.id

                      return (
                        <tr
                          key={device.id}
                          className={isSelected ? 'row-selected' : undefined}
                          onClick={() => {
                            setConfirmRowId(null)
                            navigate(`/devices/${encodeURIComponent(device.id)}`)
                          }}
                        >
                          <td>
                            <div className="cell-name">
                              <span className="device-title">{device.name}</span>
                              <ChevronRight size={14} className="row-chevron" aria-hidden="true" />
                            </div>
                          </td>
                          <td>
                            <ProtocolTag driverId={device.driver} driver={driverMap.get(device.driver)} />
                          </td>
                          <td onClick={stopProp}>
                            <DeviceEndpointCell device={device} state={stateReadout} gbGlobal={gbSettings} />
                          </td>
                          <td>
                            <StatusBadge tone={status.tone} label={status.label} pulse={status.busy} />
                          </td>
                          <td className="col-actions" onClick={stopProp}>
                            <div className="row-actions">
                              {isConfirming ? (
                                <>
                                  <button
                                    type="button"
                                    className="btn danger solid xs"
                                    disabled={Boolean(rowBusy)}
                                    onClick={() => void handleDelete(device)}
                                  >
                                    {rowBusy === 'delete' ? '删除中…' : '确认删除'}
                                  </button>
                                  <button
                                    type="button"
                                    className="btn ghost xs"
                                    disabled={Boolean(rowBusy)}
                                    onClick={() => setConfirmRowId(null)}
                                  >
                                    取消
                                  </button>
                                </>
                              ) : (
                                <>
                                  {active ? (
                                    <button
                                      type="button"
                                      className="btn secondary xs"
                                      disabled={Boolean(rowBusy)}
                                      onClick={() => void handleStop(device)}
                                    >
                                      <Square size={11} />
                                      <span>{rowBusy === 'stop' ? '停止中' : '停止'}</span>
                                    </button>
                                  ) : (
                                    <button
                                      type="button"
                                      className="btn secondary xs"
                                      disabled={Boolean(rowBusy)}
                                      onClick={() => void handleStart(device)}
                                    >
                                      <Play size={11} />
                                      <span>{rowBusy === 'start' ? '启动中' : '启动'}</span>
                                    </button>
                                  )}
                                  <button
                                    type="button"
                                    className="btn-icon xs danger-hover"
                                    aria-label={`删除 ${device.name}`}
                                    title="删除设备"
                                    disabled={Boolean(rowBusy)}
                                    onClick={() => setConfirmRowId(device.id)}
                                  >
                                    <Trash2 size={14} />
                                  </button>
                                </>
                              )}
                            </div>
                          </td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              </div>

              {pageData && (
                <div className="pagination-bar" aria-label="分页导航">
                  <div className="pagination-info">
                    <span>共 {pageData.total} 台</span>
                    <select
                      aria-label="每页条数"
                      className="page-size-select"
                      value={pageSize}
                      onChange={e => {
                        setPageSize(Number(e.target.value))
                        setPage(1)
                      }}
                    >
                      {[10, 20, 50, 100].map(n => (
                        <option key={n} value={n}>{n} 条/页</option>
                      ))}
                    </select>
                  </div>

                  {pageData.total_pages > 1 && (
                    <div className="pagination-controls">
                      <button
                        type="button"
                        className="btn-icon xs"
                        aria-label="上一页"
                        disabled={pageData.page <= 1}
                        onClick={() => setPage(p => Math.max(1, p - 1))}
                      >
                        <ChevronLeft size={15} />
                      </button>

                      {pageButtons(pageData.page, pageData.total_pages).map((entry, idx) =>
                        entry === 'ellipsis' ? (
                          <span key={`e-${idx}`} className="page-ellipsis">…</span>
                        ) : (
                          <button
                            key={entry}
                            type="button"
                            className={`page-num${entry === pageData.page ? ' active' : ''}`}
                            aria-current={entry === pageData.page ? 'page' : undefined}
                            onClick={() => setPage(entry)}
                          >
                            {entry}
                          </button>
                        ),
                      )}

                      <button
                        type="button"
                        className="btn-icon xs"
                        aria-label="下一页"
                        disabled={pageData.page >= pageData.total_pages}
                        onClick={() => setPage(p => Math.min(pageData.total_pages, p + 1))}
                      >
                        <ChevronRight size={15} />
                      </button>
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </section>
      </main>

      {selectedDevice && (
        <DeviceDrawer
          device={selectedDevice}
          driver={driverMap.get(selectedDevice.driver)}
          state={{ data: selectedDevice.state }}
          busyAction={busyById[selectedDevice.id]}
          mediaFiles={mediaFiles}
          gbGlobal={gbSettings}
          onMediaUploaded={item => setMediaFiles(prev => [...prev.filter(m => m.id !== item.id), item])}
          onClose={() => navigate('/')}
          onStart={handleStart}
          onStop={handleStop}
          onDelete={handleDelete}
          onUpdated={updated => {
            notify(`已更新 ${updated.name}`)
            loadPage(false)
          }}
          onStateRefresh={refreshDeviceState}
        />
      )}

      {createDriver !== null && (
        <DeviceModal
          drivers={drivers}
          existingCountByDriver={countsByDriver}
          existingGbIds={collectGbIds(items)}
          mediaFiles={mediaFiles}
          gbGlobal={gbSettings}
          defaultDriver={createDriver || undefined}
          onMediaUploaded={item => setMediaFiles(prev => [...prev.filter(m => m.id !== item.id), item])}
          onClose={() => setCreateDriver(null)}
          onCreated={({ device, state, startError }) => {
            setCreateDriver(null)
            if (startError) {
              notify(`设备已创建，但启动失败：${startError}`, 'error')
            } else {
              notify(state ? `已创建并启动 ${device.name}` : `已创建 ${device.name}`)
            }
            loadPage(false)
            navigate(`/devices/${encodeURIComponent(device.id)}`)
          }}
        />
      )}

      {gbModalOpen && (
        <GbSettingsModal
          initial={gbSettings}
          onClose={() => setGbModalOpen(false)}
          onSaved={saved => {
            setGbSettings(saved)
            setGbModalOpen(false)
            notify('已保存国标全局上级设置')
          }}
        />
      )}

      {mediaModalOpen && (
        <MediaModal
          items={mediaFiles}
          onClose={() => setMediaModalOpen(false)}
          onChanged={() => {
            void api.media().then(setMediaFiles).catch(() => {})
          }}
        />
      )}

      {mcpOpen && <McpModal info={mcp} onClose={() => setMcpOpen(false)} />}

      {toast && <Toast text={toast.text} tone={toast.tone} onClose={() => setToast(undefined)} />}
    </div>
  )
}

export function App() {
  return (
    <Routes>
      <Route path="/" element={<Workbench />} />
      <Route path="/devices" element={<Workbench />} />
      <Route path="/devices/:id" element={<Workbench />} />
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
  )
}
