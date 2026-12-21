import { type MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  ChevronRight,
  CopyPlus,
  LoaderCircle,
  Plus,
  Power,
  PowerOff,
  Trash2,
  Video,
  WifiOff,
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
import { AppleSwitch, CopyChip, Modal, Notice, PaginationBar, ProtocolTag, SearchInput, SegmentedControl, StatusBadge } from '../components/ui'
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
  const [confirmStopAll, setConfirmStopAll] = useState(false)
  const [confirmRowId, setConfirmRowId] = useState<string | null>(null)
  const pageCtrl = useRef<AbortController | null>(null)
  const tableScrollRef = useRef<HTMLDivElement>(null)
  const selectAllRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    const paramDriver = searchParams.get('driver') || ''
    if (paramDriver !== driverFilter) {
      setDriverFilter(paramDriver)
      setPage(1)
    }
  }, [searchParams, driverFilter])

  useEffect(() => {
    if (query === debouncedQuery) return
    const timer = window.setTimeout(() => {
      setDebouncedQuery(query)
      setPage(1)
    }, 180)
    return () => window.clearTimeout(timer)
  }, [query, debouncedQuery])

  useEffect(() => {
    setConfirmRowId(null)
    setConfirmBatchDelete(false)
    tableScrollRef.current?.scrollTo({ top: 0 })
  }, [page, pageSize, driverFilter, statusFilter, debouncedQuery])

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
      if (res.data) {
        setPagedReadout(res)
        onCountsUpdate(res.data.counts_by_driver, collectGbIds(res.data.items), res.data.total_all)
        if (res.data.page !== page) setPage(res.data.page)
        if (!silent) {
          const valid = new Set(res.data.items.map(i => i.id))
          setSelectedIds(prev => {
            const next = new Set([...prev].filter(id => valid.has(id)))
            return next.size === prev.size ? prev : next
          })
        }
      } else {
        setPagedReadout(prev => (silent && prev?.data ? prev : res))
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
    const timer = window.setInterval(() => {
      if (!document.hidden) loadPage(true)
    }, pollInterval)
    const onVisibilityChange = () => {
      if (!document.hidden) loadPage(true)
    }
    document.addEventListener('visibilitychange', onVisibilityChange)
    return () => {
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', onVisibilityChange)
    }
  }, [pollInterval, loadPage])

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
  const someOnPageSelected = items.some(i => selectedIds.has(i.id))

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = someOnPageSelected && !allOnPageSelected
    }
  }, [someOnPageSelected, allOnPageSelected])

  function toggleSelectAll() {
    setConfirmBatchDelete(false)
    setSelectedIds(prev => {
      const next = new Set(prev)
      for (const item of items) {
        if (allOnPageSelected) next.delete(item.id)
        else next.add(item.id)
      }
      return next
    })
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

  async function runBatchFault(enabled: boolean) {
    if (batchBusy || selectedIds.size === 0) return
    const key = enabled ? 'fault-on' : 'fault-off'
    setBatchBusy(key)
    try {
      const res = await api.batch({
        action: 'set_fault_profile',
        ids: Array.from(selectedIds),
        params: enabled
          ? { enabled: true, packet_loss_pct: 5, burst_loss_len: 2, delay_ms: 80, jitter_ms: 30, drop_keyframes: false, corrupt_pct: 0 }
          : { enabled: false, packet_loss_pct: 0, burst_loss_len: 1, delay_ms: 0, jitter_ms: 0, drop_keyframes: false, corrupt_pct: 0, freeze_ms: 0 },
      })
      const label = enabled ? '注入弱网' : '恢复正常网络'
      if (res.failed.length > 0) {
        onNotify(`${label}成功 ${res.succeeded} 台，失败 ${res.failed.length} 台（仅运行中设备生效）`, 'error')
      } else {
        onNotify(`已对 ${res.succeeded} 台设备${label}`)
      }
      loadPage(true)
    } catch (err) {
      onNotify(errorMessage(err), 'error')
    } finally {
      setBatchBusy('')
    }
  }

  async function handleClone(device: Device) {
    if (busyById[device.id]) return
    setBusyById(prev => ({ ...prev, [device.id]: 'clone' }))
    try {
      const nextConfig: Record<string, unknown> = { ...device.config }
      // Reset pinned listening ports so the cloned device won't collide on start
      if (typeof nextConfig.port === 'number' && nextConfig.port > 0) nextConfig.port = 0
      if (typeof nextConfig.rtsp_port === 'number' && nextConfig.rtsp_port > 0) nextConfig.rtsp_port = 0
      if (typeof nextConfig.local_port === 'number' && nextConfig.local_port > 0) nextConfig.local_port = 0
      if (device.driver === 'gb28181') {
        const res = await api.bulkCreate({
          name_prefix: `${device.name}-副本`.slice(0, 80),
          driver: device.driver,
          count: 1,
          start_index: 1,
          port_step: 0,
          config: nextConfig,
          auto_start: false,
        })
        onNotify(`已克隆 ${res.created[0]?.name || device.name}`)
      } else {
        const cloned = await api.create({
          name: `${device.name}-副本`.slice(0, 80),
          driver: device.driver,
          config: nextConfig,
        })
        onNotify(`已克隆 ${cloned.name}`)
      }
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
      {confirmStopAll && (
        <Modal title="停止筛选范围内的设备？" onClose={() => setConfirmStopAll(false)} size="sm">
          <div className="modal-body">
            <Notice>{driverFilter || statusFilter || debouncedQuery
              ? '将停止符合当前筛选条件的设备，包含其他页。'
              : '将停止所有设备，包含其他页。'}正在进行的推流会中断。</Notice>
          </div>
          <footer className="modal-foot">
            <button type="button" className="btn secondary" data-autofocus onClick={() => setConfirmStopAll(false)}>取消</button>
            <button type="button" className="btn danger-solid" disabled={Boolean(batchBusy)} onClick={() => {
              setConfirmStopAll(false)
              void runBatch('stop', true)
            }}>确认停止</button>
          </footer>
        </Modal>
      )}
      <div className="filter-bar">
        <div className="toolbar">
          <SegmentedControl
            ariaLabel="协议筛选"
            value={driverFilter}
            onChange={changeDriverFilter}
            options={driverOptions}
          />

          <div className="toolbar-group">
            {totalAll > 0 && (
              <div className="power-group" role="group" aria-label="批量启停">
                <button
                  type="button"
                  className="btn power-on sm"
                  disabled={Boolean(batchBusy) || query !== debouncedQuery}
                  onClick={() => void runBatch('start', true)}
                >
                  <Power size={14} strokeWidth={2.2} />
                  <span>{batchBusy === 'all-start' ? '启动中' : '启动筛选结果'}</span>
                </button>
                <button
                  type="button"
                  className="btn power-off sm"
                  disabled={Boolean(batchBusy) || runningCount === 0 || query !== debouncedQuery}
                  aria-haspopup="dialog"
                  onClick={() => setConfirmStopAll(true)}
                >
                  <PowerOff size={14} strokeWidth={2.2} />
                  <span>{batchBusy === 'all-stop' ? '停止中' : '停止筛选结果'}</span>
                </button>
              </div>
            )}

            <SearchInput
              ariaLabel="搜索设备"
              placeholder="搜索名称、编码或地址"
              value={query}
              onChange={setQuery}
            />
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
                className="btn power-on xs"
                disabled={Boolean(batchBusy)}
                onClick={() => void runBatch('start', false)}
              >
                <Power size={12} strokeWidth={2.2} />
                <span>启动</span>
              </button>
              <button
                type="button"
                className="btn power-off xs"
                disabled={Boolean(batchBusy)}
                onClick={() => void runBatch('stop', false)}
              >
                <PowerOff size={12} strokeWidth={2.2} />
                <span>停止</span>
              </button>
              <button
                type="button"
                className="btn secondary xs"
                disabled={Boolean(batchBusy)}
                onClick={() => void runBatchFault(true)}
                title="对选中运行中设备应用 5% 丢包 / 80ms 延迟"
              >
                <WifiOff size={12} />
                <span>弱网</span>
              </button>
              <button
                type="button"
                className="btn ghost xs"
                disabled={Boolean(batchBusy)}
                onClick={() => void runBatchFault(false)}
                title="清除选中设备弱网注入"
              >
                <span>清弱网</span>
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
      </div>

      {pagedReadout?.error && <Notice>{pagedReadout.error}</Notice>}

      <section className="card paginated-card" aria-label="设备列表">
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
          <div ref={tableScrollRef} className="table-scroll">
            <table className="apple-table">
              <thead>
                <tr>
                  <th scope="col" className="col-check">
                    <input
                      ref={selectAllRef}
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
                        <div className="status-stack">
                          <StatusBadge tone={status.tone} label={status.label} pulse={status.busy} />
                          {isObject(device.state?.details) && device.state.details.fault_active === true && (
                            <span className="fault-mini-badge">弱网中</span>
                          )}
                        </div>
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
                                className="btn-icon sm"
                                title="克隆设备"
                                aria-label={`克隆 ${device.name}`}
                                disabled={Boolean(rowBusy)}
                                onClick={() => void handleClone(device)}
                              >
                                <CopyPlus size={14} />
                              </button>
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
        )}

        <PaginationBar
          total={pageData?.total ?? 0}
          unit="台"
          page={pageData?.page ?? page}
          pageSize={pageSize}
          totalPages={pageData?.total_pages ?? 1}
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
