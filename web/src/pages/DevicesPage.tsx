import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronLeft,
  ChevronRight,
  LoaderCircle,
  Play,
  Plus,
  Search,
  Square,
  Trash2,
  Video,
} from 'lucide-react'
import { useNavigate, useSearchParams } from 'react-router-dom'
import {
  api,
  type Device,
  type DeviceState,
  type DeviceWithState,
  type Driver,
  deviceStatus,
  errorMessage,
  type GbSettings,
  isObject,
  type PagedDevices,
  type Readout,
} from '../api'
import { AppleSwitch, CopyChip, Notice, ProtocolTag, SegmentedControl, StatusBadge } from '../components/ui'
import { collectGbIds, parseConnectedPeers, protocolMeta } from '../schema'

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
  if (total <= 7) return Array.from({ length: total }, (_, i) => i + 1)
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
    <span className="sub-tag mono" title={peerIps.join(', ')}>
      {peerIps.length === 1 ? peerIps[0] : `${peerIps.length} 主机`}
    </span>
  ) : null

  if (xaddr) {
    return (
      <div className="cell-stack">
        <CopyChip value={xaddr} />
        {typeof details?.channels === 'number' && details.channels > 1 && (
          <span className="sub-tag mono">{details.channels}ch</span>
        )}
        {peerTag}
      </div>
    )
  }

  if (sdkUrl) {
    const listeners = typeof details?.alarm_listeners === 'number' ? details.alarm_listeners : 0
    return (
      <div className="cell-stack">
        <CopyChip value={sdkUrl} />
        {typeof details?.channels === 'number' && details.channels > 1 && (
          <span className="sub-tag mono">{details.channels}ch</span>
        )}
        {listeners > 0 && <span className="sub-tag mono">监听 {listeners}</span>}
        {peerTag}
      </div>
    )
  }

  if (url) {
    return (
      <div className="cell-stack">
        <CopyChip value={url} />
        {typeof details?.fps === 'number' && <span className="sub-tag mono">{details.fps}fps</span>}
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
      <div className="cell-stack">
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
        {typeof port === 'number' && port > 0 ? `:${port}` : '自动端口'} · {ch}ch
      </span>
    )
  }

  if (device.driver === 'rtsp') {
    const port = device.config?.port
    const host = platformIp?.trim() || '127.0.0.1'
    return <span className="cell-muted mono">{typeof port === 'number' && port > 0 ? `${host}:${port}` : '自动端口'}</span>
  }

  return <span className="cell-muted">—</span>
}

export function DevicesPage({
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
  onCountsUpdate: (counts: Record<string, number>, gbIds: string[], totalAll: number) => void
}) {
  const navigate = useNavigate()
  const [searchParams, setSearchParams] = useSearchParams()

  const [page, setPage] = useState(1)
  const [pageSize, setPageSize] = useState(20)
  const [driverFilter, setDriverFilter] = useState(() => searchParams.get('driver') || '')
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
    const paramDriver = searchParams.get('driver') || ''
    if (paramDriver !== driverFilter) {
      setDriverFilter(paramDriver)
      setPage(1)
    }
  }, [searchParams, driverFilter])

  useEffect(() => {
    const timer = window.setTimeout(() => {
      setDebouncedQuery(query)
      setPage(1)
    }, 180)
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
        onCountsUpdate(res.data.counts_by_driver, collectGbIds(res.data.items), res.data.total_all)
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

  const driverOptions = useMemo(() => {
    const ids = Array.from(new Set([...drivers.map(d => d.id), ...Object.keys(countsByDriver)]))
      .sort((a, b) => driverRank(a) - driverRank(b) || a.localeCompare(b))
    return [
      { value: '', label: '全部', count: totalAll },
      ...ids.map(id => ({
        value: id,
        label: protocolMeta(id, driverMap.get(id)).label,
        count: countsByDriver[id] ?? 0,
      })),
    ]
  }, [drivers, countsByDriver, driverMap, totalAll])

  const statusOptions = useMemo(() => [
    { value: '', label: '全部状态', count: totalAll },
    { value: 'running', label: '运行中', count: countsByStatus.running ?? 0 },
    { value: 'starting', label: '启动中', count: countsByStatus.starting ?? 0 },
    { value: 'stopped', label: '已停止', count: countsByStatus.stopped ?? 0 },
  ], [totalAll, countsByStatus])

  function changeDriverFilter(next: string) {
    setDriverFilter(next)
    setPage(1)
    if (next) setSearchParams({ driver: next }, { replace: true })
    else setSearchParams({}, { replace: true })
  }

  const allOnPageSelected = items.length > 0 && items.every(i => selectedIds.has(i.id))

  function toggleSelectAll() {
    setConfirmBatchDelete(false)
    if (allOnPageSelected) setSelectedIds(new Set())
    else setSelectedIds(new Set(items.map(i => i.id)))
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
        onNotify(`${verb}成功 ${res.succeeded}，失败 ${res.failed.length}`, 'error')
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

  async function toggleDevice(device: Device, start: boolean) {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: start ? 'start' : 'stop' }))
    try {
      const snapshot = start ? await api.start(device.id) : await api.stop(device.id)
      patchItemState(device.id, snapshot)
      onNotify(start ? `已启动 ${device.name}` : `已停止 ${device.name}`)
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
    <>
      <div className="toolbar">
        <SegmentedControl
          ariaLabel="协议筛选"
          value={driverFilter}
          onChange={changeDriverFilter}
          options={driverOptions}
        />

        <div className="toolbar-group">
          {totalAll > 0 && (
            <>
              <button
                type="button"
                className="btn secondary sm"
                disabled={Boolean(batchBusy)}
                onClick={() => void runBatch('start', true)}
              >
                <Play size={12} />
                <span>{batchBusy === 'all-start' ? '启动中' : '全启'}</span>
              </button>
              <button
                type="button"
                className="btn secondary sm"
                disabled={Boolean(batchBusy) || runningCount === 0}
                onClick={() => void runBatch('stop', true)}
              >
                <Square size={12} />
                <span>{batchBusy === 'all-stop' ? '停止中' : '全停'}</span>
              </button>
            </>
          )}

          <label className="search-field">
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

      <div className="toolbar">
        <SegmentedControl
          ariaLabel="状态筛选"
          value={statusFilter}
          onChange={val => {
            setStatusFilter(val)
            setPage(1)
          }}
          options={statusOptions}
        />

        {selectedIds.size > 0 && (
          <div className="batch-pill" role="region" aria-label="批量操作">
            <span>已选 {selectedIds.size}</span>
            <button
              type="button"
              className="btn subtle xs"
              disabled={Boolean(batchBusy)}
              onClick={() => void runBatch('start', false)}
            >
              <Play size={11} />
              <span>启动</span>
            </button>
            <button
              type="button"
              className="btn subtle xs"
              disabled={Boolean(batchBusy)}
              onClick={() => void runBatch('stop', false)}
            >
              <Square size={11} />
              <span>停止</span>
            </button>
            {confirmBatchDelete ? (
              <div className="confirm-inline">
                <button
                  type="button"
                  className="btn danger-solid xs"
                  disabled={Boolean(batchBusy)}
                  onClick={() => void runBatch('delete', false)}
                >
                  确认删除 ({selectedIds.size})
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
                <span>删除</span>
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
              取消
            </button>
          </div>
        )}
      </div>

      {pagedReadout?.error && <Notice>{pagedReadout.error}</Notice>}

      <section className="card" aria-label="设备列表">
        {!pagedReadout ? (
          <div className="empty-box" role="status">
            <LoaderCircle size={20} className="spin" />
            <span>加载中…</span>
          </div>
        ) : items.length === 0 ? (
          <div className="empty-box">
            <span className="empty-icon"><Video size={22} /></span>
            <span className="empty-title">{totalAll === 0 ? '暂无设备' : '无匹配设备'}</span>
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
                    <span>{protocolMeta(d.id, d).label}</span>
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
                  changeDriverFilter('')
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
            <div className="table-scroll">
              <table className="apple-table">
                <thead>
                  <tr>
                    <th scope="col" className="col-check">
                      <input
                        type="checkbox"
                        aria-label="全选"
                        checked={allOnPageSelected}
                        onChange={toggleSelectAll}
                      />
                    </th>
                    <th scope="col">设备</th>
                    <th scope="col">协议</th>
                    <th scope="col">连接与标识</th>
                    <th scope="col">状态</th>
                    <th scope="col" className="col-right">操作</th>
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
                        className={`clickable${isChecked ? ' selected' : ''}`}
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
                          <div className="cell-primary">
                            <span>{device.name}</span>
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
                        <td className="col-right" onClick={stopProp}>
                          <div className="row-actions">
                            {isConfirming ? (
                              <>
                                <button
                                  type="button"
                                  className="btn danger-solid xs"
                                  disabled={Boolean(rowBusy)}
                                  onClick={() => void handleDelete(device)}
                                >
                                  {rowBusy === 'delete' ? '删除中' : '确认删除'}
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
                                <AppleSwitch
                                  checked={active}
                                  pending={rawStatus === 'starting'}
                                  disabled={Boolean(rowBusy)}
                                  label={`启停 ${device.name}`}
                                  onChange={next => void toggleDevice(device, next)}
                                />
                                <button
                                  type="button"
                                  className="btn-icon sm danger-hover"
                                  aria-label={`删除 ${device.name}`}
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
              <div className="pagination" aria-label="分页">
                <div className="pagination-left">
                  <span className="tnum">共 {pageData.total} 台</span>
                  <select
                    aria-label="每页条数"
                    className="page-size"
                    value={pageSize}
                    onChange={e => {
                      setPageSize(Number(e.target.value))
                      setPage(1)
                    }}
                  >
                    {[10, 20, 50, 100].map(n => (
                      <option key={n} value={n}>{n} / 页</option>
                    ))}
                  </select>
                </div>

                {pageData.total_pages > 1 && (
                  <div className="pagination-pages">
                    <button
                      type="button"
                      className="btn-icon sm"
                      aria-label="上一页"
                      disabled={pageData.page <= 1}
                      onClick={() => setPage(p => Math.max(1, p - 1))}
                    >
                      <ChevronLeft size={15} />
                    </button>

                    {pageButtons(pageData.page, pageData.total_pages).map((entry, idx) =>
                      entry === 'ellipsis' ? (
                        <span key={`e-${idx}`} className="cell-muted" style={{ padding: '0 4px' }}>…</span>
                      ) : (
                        <button
                          key={entry}
                          type="button"
                          className={`page-btn${entry === pageData.page ? ' active' : ''}`}
                          aria-current={entry === pageData.page ? 'page' : undefined}
                          onClick={() => setPage(entry)}
                        >
                          {entry}
                        </button>
                      ),
                    )}

                    <button
                      type="button"
                      className="btn-icon sm"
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
    </>
  )
}
