import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronLeft,
  ChevronRight,
  Film,
  Globe,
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
import { Navigate, Route, Routes, useLocation, useNavigate } from 'react-router-dom'
import {
  api,
  DEFAULT_GB_PLATFORM_ID,
  DEFAULT_GB_PORT,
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
  type PlatformSettings,
  type Readout,
} from './api'
import { DeviceDetailPage } from './components/DeviceDetailPage'
import { DeviceModal } from './components/DeviceModal'
import { GbSettingsModal } from './components/GbSettingsModal'
import { McpModal } from './components/McpModal'
import { MediaModal } from './components/MediaModal'
import { PlatformSettingsModal } from './components/PlatformSettingsModal'
import { CopyChip, Notice, ProtocolTag, StatusBadge, Toast } from './components/ui'
import { collectGbIds, parseConnectedPeers, protocolMeta } from './schema'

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
  if (id === 'itc_nettv') return 3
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

function DeviceEndpointCell({
  device,
  state,
  gbGlobal,
  platformIp,
}: {
  device: Device
  state?: Readout<DeviceState>
  gbGlobal?: GbSettings
  platformIp?: string
}) {
  const details = isObject(state?.data?.details) ? state.data.details : undefined
  const xaddr = typeof details?.xaddr === 'string' ? details.xaddr : undefined
  const sdkUrl = typeof details?.sdk_url === 'string' ? details.sdk_url : undefined
  const url = typeof details?.url === 'string' ? details.url : undefined
  const peers = parseConnectedPeers(details)
  const peerIps = Array.from(new Set(peers.map(p => p.ip)))
  const peerTag = peerIps.length > 0 ? (
    <span
      className="sub-tag peer-count-tag mono"
      title={`已连接服务器：${peerIps.join(', ')}`}
    >
      {peerIps.length === 1 ? peerIps[0] : `${peerIps.length} 台服务器`}
    </span>
  ) : null

  if (xaddr) {
    return (
      <div className="endpoint-cell">
        <CopyChip value={xaddr} />
        {typeof details?.channels === 'number' && details.channels > 1 && (
          <span className="sub-tag">{details.channels}通道</span>
        )}
        {peerTag}
      </div>
    )
  }

  if (sdkUrl) {
    const listeners = typeof details?.alarm_listeners === 'number' ? details.alarm_listeners : 0
    return (
      <div className="endpoint-cell">
        <CopyChip value={sdkUrl} />
        {typeof details?.channels === 'number' && details.channels > 1 && (
          <span className="sub-tag">{details.channels}通道</span>
        )}
        {listeners > 0 && (
          <span className="sub-tag">监听 {listeners}</span>
        )}
        {peerTag}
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
        {peerTag}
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
        {peerTag}
      </div>
    )
  }

  if (device.driver === 'onvif' || device.driver === 'itc_nettv') {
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
    const host = platformIp?.trim() || '127.0.0.1'
    return <span className="cell-muted mono">{typeof port === 'number' && port > 0 ? `${host}:${port}` : '自动端口'}</span>
  }

  if (typeof device.config?.label === 'string' && device.config.label.trim()) {
    return <span className="cell-muted">{device.config.label}</span>
  }

  return <span className="cell-muted">—</span>
}

function DeviceListPage({
  drivers,
  gbSettings,
  platformIp,
  refreshToken,
  onOpenCreate,
  onNotify,
  onCountsUpdate,
}: {
  drivers: Driver[]
  gbSettings: GbSettings
  platformIp: string
  refreshToken: number
  onOpenCreate: (driverId: string) => void
  onNotify: (text: string, tone?: 'success' | 'error') => void
  onCountsUpdate: (counts: Record<string, number>, gbIds: string[]) => void
}) {
  const navigate = useNavigate()

  const [page, setPage] = useState(1)
  const [pageSize, setPageSize] = useState(20)
  const [driverFilter, setDriverFilter] = useState('')
  const [statusFilter, setStatusFilter] = useState('')
  const [query, setQuery] = useState('')
  const [debouncedQuery, setDebouncedQuery] = useState('')

  const [pagedReadout, setPagedReadout] = useState<Readout<PagedDevices>>()
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())
  const [busyById, setBusyById] = useState<Record<string, string>>({})
  const [batchBusy, setBatchBusy] = useState('')
  const [confirmBatchDelete, setConfirmBatchDelete] = useState(false)
  const [confirmRowId, setConfirmRowId] = useState<string | null>(null)
  const pageCtrl = useRef<AbortController | null>(null)

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setDebouncedQuery(query)
      setPage(1)
    }, 200)
    return () => window.clearTimeout(timer)
  }, [query])

  const loadPage = useCallback((silent = false) => {
    pageCtrl.current?.abort()
    const current = new AbortController()
    pageCtrl.current = current
    const { signal } = current

    void readout(
      api.devicesPaged(
        { page, pageSize, driver: driverFilter, status: statusFilter, q: debouncedQuery },
        signal,
      ),
    ).then(res => {
      if (signal.aborted) return
      setPagedReadout(res)
      if (res.data) {
        onCountsUpdate(res.data.counts_by_driver, collectGbIds(res.data.items))
        if (res.data.page !== page) setPage(res.data.page)
        if (!silent) {
          const valid = new Set(res.data.items.map(i => i.id))
          setSelectedIds(prev => {
            const next = new Set([...prev].filter(id => valid.has(id)))
            return next.size === prev.size ? prev : next
          })
        }
      }
    })
  }, [page, pageSize, driverFilter, statusFilter, debouncedQuery, onCountsUpdate])

  useEffect(() => {
    loadPage(false)
    return () => pageCtrl.current?.abort()
  }, [loadPage, refreshToken])

  const pageData = pagedReadout?.data
  const items: DeviceWithState[] = useMemo(() => pageData?.items ?? [], [pageData])

  const pollInterval = useMemo(() => {
    if (!pageData) return 0
    if (items.some(d => ['starting', 'stopping'].includes((d.state?.status || '').toLowerCase()))) {
      return 2000
    }
    if (pageData.running_count > 0) return 3000
    return 0
  }, [pageData, items])

  useEffect(() => {
    if (!pollInterval) return
    const timer = window.setTimeout(() => {
      if (!document.hidden) loadPage(true)
    }, pollInterval)
    return () => window.clearTimeout(timer)
  }, [pollInterval, loadPage, pageData])

  const driverMap = useMemo(() => new Map(drivers.map(d => [d.id, d])), [drivers])
  const countsByDriver = useMemo(() => pageData?.counts_by_driver ?? {}, [pageData])
  const countsByStatus = useMemo(() => pageData?.counts_by_status ?? {}, [pageData])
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

  const statusTabs = useMemo(() => [
    { id: '', label: '全部状态', count: totalAll },
    { id: 'running', label: '运行中', count: countsByStatus.running ?? 0 },
    { id: 'starting', label: '启动中', count: countsByStatus.starting ?? 0 },
    { id: 'stopped', label: '已停止', count: countsByStatus.stopped ?? 0 },
  ], [totalAll, countsByStatus])

  const allOnPageSelected = items.length > 0 && items.every(i => selectedIds.has(i.id))

  function toggleSelectAll() {
    setConfirmBatchDelete(false)
    if (allOnPageSelected) {
      setSelectedIds(new Set())
    } else {
      setSelectedIds(new Set(items.map(i => i.id)))
    }
  }

  function toggleRow(id: string) {
    setConfirmBatchDelete(false)
    setSelectedIds(prev => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  async function runBatch(action: 'start' | 'stop' | 'delete', all = false) {
    if (batchBusy) return
    const ids = all ? [] : Array.from(selectedIds)
    if (!all && ids.length === 0) return

    setBatchBusy(`${all ? 'all-' : ''}${action}`)
    try {
      const res = await api.batch({
        action,
        ids,
        all,
        driver: all && driverFilter ? driverFilter : undefined,
        status: all && statusFilter ? statusFilter : undefined,
        q: all && debouncedQuery ? debouncedQuery : undefined,
      })
      const verb = { start: '启动', stop: '停止', delete: '删除' }[action]
      if (res.failed.length > 0) {
        onNotify(
          `批量${verb}：成功 ${res.succeeded} 台，失败 ${res.failed.length} 台（${res.failed[0].name}: ${res.failed[0].error}）`,
          'error',
        )
      } else {
        onNotify(`已${verb} ${res.succeeded} 台设备`)
      }
      if (action === 'delete') setSelectedIds(new Set())
      setConfirmBatchDelete(false)
      loadPage(false)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBatchBusy('')
    }
  }

  const patchItemState = useCallback((id: string, state: DeviceState) => {
    setPagedReadout(prev => {
      if (!prev?.data) return prev
      const nextItems = prev.data.items.map(item => (item.id === id ? { ...item, state } : item))
      return { data: { ...prev.data, items: nextItems } }
    })
  }, [])

  async function handleStart(device: Device) {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: 'start' }))
    try {
      const snapshot = await api.start(device.id)
      patchItemState(device.id, snapshot)
      onNotify(`已启动 ${device.name}`)
      loadPage(true)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[device.id]
        return next
      })
    }
  }

  async function handleStop(device: Device) {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: 'stop' }))
    try {
      const snapshot = await api.stop(device.id)
      patchItemState(device.id, snapshot)
      onNotify(`已停止 ${device.name}`)
      loadPage(true)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[device.id]
        return next
      })
    }
  }

  async function handleDelete(device: Device) {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: 'delete' }))
    try {
      await api.remove(device.id)
      setConfirmRowId(null)
      setSelectedIds(prev => {
        const next = new Set(prev)
        next.delete(device.id)
        return next
      })
      onNotify(`已删除 ${device.name}`)
      loadPage(false)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBusyById(prev => {
        const next = { ...prev }
        delete next[device.id]
        return next
      })
    }
  }

  function stopProp(event: MouseEvent) {
    event.stopPropagation()
  }

  return (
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
            <div className="quick-batch">
              <button
                type="button"
                className="btn secondary xs"
                disabled={Boolean(batchBusy)}
                onClick={() => void runBatch('start', true)}
              >
                <Play size={11} />
                <span>{batchBusy === 'all-start' ? '启动中…' : '一键全启'}</span>
              </button>
              <button
                type="button"
                className="btn secondary xs"
                disabled={Boolean(batchBusy) || runningCount === 0}
                onClick={() => void runBatch('stop', true)}
              >
                <Square size={11} />
                <span>{batchBusy === 'all-stop' ? '停止中…' : '一键全停'}</span>
              </button>
            </div>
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

      <div className="sub-toolbar">
        <div className="status-filter-group" role="tablist" aria-label="按运行状态筛选">
          {statusTabs.map(tab => (
            <button
              key={tab.id || 'all'}
              type="button"
              role="tab"
              aria-selected={statusFilter === tab.id}
              className={`status-tab${statusFilter === tab.id ? ' active' : ''}`}
              onClick={() => {
                setStatusFilter(tab.id)
                setPage(1)
              }}
            >
              {tab.id && <span className={`mini-dot ${tab.id === 'running' ? 'good' : tab.id === 'starting' ? 'info' : 'muted'}`} />}
              <span>{tab.label}</span>
              <span className="status-tab-count">{tab.count}</span>
            </button>
          ))}
        </div>

        {selectedIds.size > 0 && (
          <div className="batch-bar" role="region" aria-label="批量操作">
            <span className="batch-count">已选 {selectedIds.size} 台</span>
            <button
              type="button"
              className="btn secondary xs"
              disabled={Boolean(batchBusy)}
              onClick={() => void runBatch('start', false)}
            >
              <Play size={11} />
              <span>{batchBusy === 'start' ? '启动中…' : '批量启动'}</span>
            </button>
            <button
              type="button"
              className="btn secondary xs"
              disabled={Boolean(batchBusy)}
              onClick={() => void runBatch('stop', false)}
            >
              <Square size={11} />
              <span>{batchBusy === 'stop' ? '停止中…' : '批量停止'}</span>
            </button>
            {confirmBatchDelete ? (
              <div className="confirm-inline">
                <button
                  type="button"
                  className="btn danger solid xs"
                  disabled={Boolean(batchBusy)}
                  onClick={() => void runBatch('delete', false)}
                >
                  {batchBusy === 'delete' ? '删除中…' : `确认删除 (${selectedIds.size})`}
                </button>
                <button
                  type="button"
                  className="btn ghost xs"
                  disabled={Boolean(batchBusy)}
                  onClick={() => setConfirmBatchDelete(false)}
                >
                  取消
                </button>
              </div>
            ) : (
              <button
                type="button"
                className="btn ghost xs danger-text"
                disabled={Boolean(batchBusy)}
                onClick={() => setConfirmBatchDelete(true)}
              >
                <Trash2 size={12} />
                <span>批量删除</span>
              </button>
            )}
            <button
              type="button"
              className="btn ghost xs"
              disabled={Boolean(batchBusy)}
              onClick={() => {
                setSelectedIds(new Set())
                setConfirmBatchDelete(false)
              }}
            >
              取消选择
            </button>
          </div>
        )}
      </div>

      {pagedReadout?.error && (
        <div className="banner-slot">
          <Notice>{pagedReadout.error}</Notice>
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
                    onClick={() => onOpenCreate(d.id)}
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
                  setStatusFilter('')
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
                    <th scope="col" className="col-check">
                      <input
                        type="checkbox"
                        aria-label="全选当前页"
                        checked={allOnPageSelected}
                        onChange={toggleSelectAll}
                      />
                    </th>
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
                    const isChecked = selectedIds.has(device.id)
                    const isConfirming = confirmRowId === device.id

                    return (
                      <tr
                        key={device.id}
                        className={isChecked ? 'row-selected' : undefined}
                        onClick={() => navigate(`/devices/${encodeURIComponent(device.id)}`)}
                      >
                        <td className="col-check" onClick={stopProp}>
                          <input
                            type="checkbox"
                            aria-label={`选择 ${device.name}`}
                            checked={isChecked}
                            onChange={() => toggleRow(device.id)}
                          />
                        </td>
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
                          <DeviceEndpointCell
                            device={device}
                            state={stateReadout}
                            gbGlobal={gbSettings}
                            platformIp={platformIp}
                          />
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
                                  className="btn ghost xs"
                                  onClick={() => navigate(`/devices/${encodeURIComponent(device.id)}`)}
                                >
                                  详情
                                </button>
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
  )
}

export function App() {
  const navigate = useNavigate()
  const location = useLocation()

  const [health, setHealth] = useState<Readout<Health>>()
  const [mcp, setMcp] = useState<Readout<McpInfo>>()
  const [driverReadout, setDriverReadout] = useState<Readout<Driver[]>>()
  const [gbSettings, setGbSettings] = useState<GbSettings>({
    upstream_host: '',
    upstream_port: DEFAULT_GB_PORT,
    upstream: '',
    platform_id: DEFAULT_GB_PLATFORM_ID,
    domain: '',
    password: '',
    transport: 'udp',
  })
  const [platformSettings, setPlatformSettings] = useState<PlatformSettings>({ ip: '' })
  const [mediaFiles, setMediaFiles] = useState<MediaFileInfo[]>([])
  const [countsByDriver, setCountsByDriver] = useState<Record<string, number>>({})
  const [knownGbIds, setKnownGbIds] = useState<string[]>([])
  const [refreshToken, setRefreshToken] = useState(0)

  const [createDriver, setCreateDriver] = useState<string | null>(null)
  const [gbModalOpen, setGbModalOpen] = useState(false)
  const [platformModalOpen, setPlatformModalOpen] = useState(false)
  const [mediaModalOpen, setMediaModalOpen] = useState(false)
  const [mcpOpen, setMcpOpen] = useState(false)
  const [toast, setToast] = useState<{ text: string; tone: 'success' | 'error' }>()
  const metaCtrl = useRef<AbortController | null>(null)

  const notify = useCallback((text: string, tone: 'success' | 'error' = 'success') => {
    setToast({ text, tone })
  }, [])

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
    void api.platformSettings(signal).then(res => {
      if (!signal.aborted) setPlatformSettings(res)
    }).catch(() => {})
    void api.media(signal).then(res => {
      if (!signal.aborted) setMediaFiles(res)
    }).catch(() => {})
  }, [])

  useEffect(() => {
    loadMeta()
    return () => metaCtrl.current?.abort()
  }, [loadMeta])

  const drivers = useMemo(() => {
    const list = driverReadout?.data ?? []
    return [...list].sort((a, b) => driverRank(a.id) - driverRank(b.id) || a.id.localeCompare(b.id))
  }, [driverReadout])

  const healthy = ['ok', 'healthy', 'up', 'ready'].includes((health?.data?.status || '').toLowerCase())
  const gbConfigured = Boolean(gbSettings.upstream_host || gbSettings.upstream)
  const platformIpConfigured = Boolean(platformSettings.ip.trim())

  const handleCountsUpdate = useCallback((counts: Record<string, number>, gbIds: string[]) => {
    setCountsByDriver(counts)
    setKnownGbIds(gbIds)
  }, [])

  const handleRefresh = () => {
    loadMeta()
    setRefreshToken(t => t + 1)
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
              title={platformIpConfigured ? `当前平台显示地址：${platformSettings.ip}` : '设置平台 IP 地址'}
              onClick={() => setPlatformModalOpen(true)}
            >
              <Globe size={14} />
              <span className={platformIpConfigured ? 'mono' : undefined}>
                {platformIpConfigured ? platformSettings.ip : '平台地址'}
              </span>
              <span className={`mini-dot ${platformIpConfigured ? 'good' : 'muted'}`} aria-hidden="true" />
            </button>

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
              onClick={handleRefresh}
            >
              <RefreshCw size={15} />
            </button>

            <button
              type="button"
              className="btn primary sm"
              disabled={!drivers.length}
              onClick={() => setCreateDriver('')}
            >
              <Plus size={15} />
              <span>新建设备</span>
            </button>
          </div>
        </div>
      </header>

      <Routes>
        <Route
          path="/"
          element={(
            <DeviceListPage
              drivers={drivers}
              gbSettings={gbSettings}
              platformIp={platformSettings.ip}
              refreshToken={refreshToken}
              onOpenCreate={d => setCreateDriver(d)}
              onNotify={notify}
              onCountsUpdate={handleCountsUpdate}
            />
          )}
        />
        <Route path="/devices" element={<Navigate to="/" replace />} />
        <Route
          path="/devices/:id"
          element={(
            <DeviceDetailPage
              key={location.pathname}
              drivers={drivers}
              mediaFiles={mediaFiles}
              gbGlobal={gbSettings}
              refreshToken={refreshToken}
              onMediaUploaded={item => setMediaFiles(prev => [...prev.filter(m => m.id !== item.id), item])}
              onNotify={notify}
            />
          )}
        />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Routes>

      {createDriver !== null && (
        <DeviceModal
          drivers={drivers}
          existingCountByDriver={countsByDriver}
          existingGbIds={knownGbIds}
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
            setRefreshToken(t => t + 1)
            navigate(`/devices/${encodeURIComponent(device.id)}`)
          }}
        />
      )}

      {platformModalOpen && (
        <PlatformSettingsModal
          initial={platformSettings}
          onClose={() => setPlatformModalOpen(false)}
          onSaved={saved => {
            setPlatformSettings(saved)
            setPlatformModalOpen(false)
            setRefreshToken(t => t + 1)
            notify(saved.ip ? `平台地址已设为 ${saved.ip}` : '已恢复默认平台地址 127.0.0.1')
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

      {mcpOpen && (
        <McpModal
          info={mcp}
          platformIp={platformSettings.ip}
          onClose={() => setMcpOpen(false)}
          onUpdated={(updated, message) => {
            setMcp({ data: updated })
            notify(message)
          }}
        />
      )}

      {toast && <Toast text={toast.text} tone={toast.tone} onClose={() => setToast(undefined)} />}
    </div>
  )
}
