import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  Command,
  Cpu,
  Film,
  Layers,
  LayoutGrid,
  Menu,
  Plus,
  Radio,
  RefreshCw,
  Settings,
  Video,
} from 'lucide-react'
import { Navigate, Route, Routes, useLocation, useNavigate } from 'react-router-dom'
import {
  api,
  DEFAULT_GB_PLATFORM_ID,
  DEFAULT_GB_PORT,
  type Driver,
  errorMessage,
  type GbSettings,
  type Health,
  type McpInfo,
  type MediaFileInfo,
  type OverviewData,
  type PlatformSettings,
  type Readout,
} from './api'
import { BulkCreateModal } from './components/BulkCreateModal'
import { DeviceModal } from './components/DeviceModal'
import { type CommandItem, CommandPalette, Toast } from './components/ui'
import { DashboardPage } from './pages/DashboardPage'
import { DeviceDetailPage } from './pages/DeviceDetailPage'
import { DevicesPage } from './pages/DevicesPage'
import { MediaPage } from './pages/MediaPage'
import { SettingsPage } from './pages/SettingsPage'
import { StreamsPage } from './pages/StreamsPage'
import { protocolMeta } from './schema'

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
  const [totalDevices, setTotalDevices] = useState(0)
  const [activeStreamCount, setActiveStreamCount] = useState(0)
  const [previewDevices, setPreviewDevices] = useState<Array<{ id: string; name: string; driver: string }>>([])
  const [refreshToken, setRefreshToken] = useState(0)

  const [createDriver, setCreateDriver] = useState<string | null>(null)
  const [bulkCreateDriver, setBulkCreateDriver] = useState<string | null>(null)
  const [spotlightOpen, setSpotlightOpen] = useState(false)
  const [sidebarOpen, setSidebarOpen] = useState(false)
  const [toast, setToast] = useState<{ text: string; tone: 'success' | 'error' }>()
  const metaCtrl = useRef<AbortController | null>(null)

  const notify = useCallback((text: string, tone: 'success' | 'error' = 'success') => {
    setToast({ text, tone })
  }, [])

  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(undefined), toast.tone === 'error' ? 4800 : 2800)
    return () => window.clearTimeout(timer)
  }, [toast])

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
        event.preventDefault()
        setSpotlightOpen(open => !open)
      } else if (event.key === 'Escape' && sidebarOpen) {
        setSidebarOpen(false)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [sidebarOpen])

  const syncOverviewMeta = useCallback((ov: OverviewData) => {
    setTotalDevices(ov.devices.total)
    setActiveStreamCount(ov.streams.active_count)
    setCountsByDriver(ov.counts_by_driver)
    setPreviewDevices(ov.devices_preview.map(d => ({ id: d.id, name: d.name, driver: d.driver })))
  }, [])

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
    void api.overview(signal).then(res => {
      if (!signal.aborted) syncOverviewMeta(res)
    }).catch(() => {})
  }, [syncOverviewMeta])

  useEffect(() => {
    loadMeta()
    return () => metaCtrl.current?.abort()
  }, [loadMeta])

  useEffect(() => {
    const timer = window.setInterval(() => {
      if (document.hidden) return
      void api.overview().then(syncOverviewMeta).catch(() => {})
    }, 4000)
    return () => window.clearInterval(timer)
  }, [syncOverviewMeta])

  const drivers = useMemo(() => {
    const list = driverReadout?.data ?? []
    return [...list].sort((a, b) => driverRank(a.id) - driverRank(b.id) || a.id.localeCompare(b.id))
  }, [driverReadout])

  const healthy = ['ok', 'healthy', 'up', 'ready'].includes((health?.data?.status || '').toLowerCase())
  const appVersion = (__APP_VERSION__ || health?.data?.version || '').replace(/^v/i, '')

  const handleCountsUpdate = useCallback((counts: Record<string, number>, gbIds: string[], total: number) => {
    setCountsByDriver(counts)
    setKnownGbIds(gbIds)
    setTotalDevices(total)
  }, [])

  const handleRefresh = () => {
    loadMeta()
    setRefreshToken(t => t + 1)
  }

  const pathname = location.pathname
  const activeTab = pathname === '/'
    ? 'dashboard'
    : pathname.startsWith('/devices')
      ? 'devices'
      : pathname.startsWith('/streams')
        ? 'streams'
        : pathname.startsWith('/media')
          ? 'media'
          : pathname.startsWith('/settings')
            ? 'settings'
            : 'dashboard'

  const pageTitle = activeTab === 'dashboard'
    ? '数据看板'
    : activeTab === 'devices'
      ? pathname === '/devices' ? '设备管理' : '设备详情'
      : activeTab === 'streams'
        ? '推流列表'
        : activeTab === 'media'
          ? '媒体库'
          : '系统设置'

  const go = useCallback((path: string) => {
    navigate(path)
    setSidebarOpen(false)
  }, [navigate])

  const commandItems = useMemo<CommandItem[]>(() => {
    const navCommands: CommandItem[] = [
      { id: 'nav-dashboard', label: '数据看板', tag: '页面', icon: <LayoutGrid size={15} />, keywords: 'dashboard overview', onSelect: () => go('/') },
      { id: 'nav-devices', label: '设备管理', tag: '页面', icon: <Cpu size={15} />, keywords: 'devices list', onSelect: () => go('/devices') },
      { id: 'nav-streams', label: '推流列表', tag: '页面', icon: <Radio size={15} />, keywords: 'streams live rtsp gb28181', onSelect: () => go('/streams') },
      { id: 'nav-media', label: '媒体库', tag: '页面', icon: <Film size={15} />, keywords: 'media video mp4 h264', onSelect: () => go('/media') },
      { id: 'nav-settings', label: '系统设置', tag: '页面', icon: <Settings size={15} />, keywords: 'settings gb28181 mcp ip', onSelect: () => go('/settings') },
      ...drivers.map(d => ({
        id: `create-${d.id}`,
        label: `新建 ${protocolMeta(d.id, d).label} 设备`,
        tag: '新建',
        icon: <Plus size={15} />,
        keywords: `new create ${d.id}`,
        onSelect: () => setCreateDriver(d.id),
      })),
      ...previewDevices.map(dev => ({
        id: `dev-${dev.id}`,
        label: dev.name,
        tag: protocolMeta(dev.driver).label,
        icon: <Video size={15} />,
        keywords: `${dev.driver} ${dev.id}`,
        onSelect: () => go(`/devices/${encodeURIComponent(dev.id)}`),
      })),
    ]
    return navCommands
  }, [drivers, previewDevices, go])

  return (
    <div className="shell">
      {sidebarOpen && <div className="sidebar-backdrop" onClick={() => setSidebarOpen(false)} />}

      <aside className={`sidebar${sidebarOpen ? ' open' : ''}`} aria-label="主导航">
        <div className="sidebar-brand">
          <span className="brand-app-icon" aria-hidden="true">
            <Video size={16} strokeWidth={2.2} />
          </span>
          <span className="brand-title">VideoSim</span>
        </div>

        <nav className="sidebar-nav">
          <button
            type="button"
            className={`nav-item${activeTab === 'dashboard' ? ' active' : ''}`}
            aria-current={activeTab === 'dashboard' ? 'page' : undefined}
            onClick={() => go('/')}
          >
            <LayoutGrid size={17} strokeWidth={2} />
            <span className="nav-label">数据看板</span>
          </button>

          <button
            type="button"
            className={`nav-item${activeTab === 'devices' ? ' active' : ''}`}
            aria-current={activeTab === 'devices' ? 'page' : undefined}
            onClick={() => go('/devices')}
          >
            <Cpu size={17} strokeWidth={2} />
            <span className="nav-label">设备管理</span>
            {totalDevices > 0 && <span className="nav-badge">{totalDevices}</span>}
          </button>

          <button
            type="button"
            className={`nav-item${activeTab === 'streams' ? ' active' : ''}`}
            aria-current={activeTab === 'streams' ? 'page' : undefined}
            onClick={() => go('/streams')}
          >
            <Radio size={17} strokeWidth={2} />
            <span className="nav-label">推流列表</span>
            {activeStreamCount > 0 && <span className="nav-badge live">{activeStreamCount}</span>}
          </button>

          <button
            type="button"
            className={`nav-item${activeTab === 'media' ? ' active' : ''}`}
            aria-current={activeTab === 'media' ? 'page' : undefined}
            onClick={() => go('/media')}
          >
            <Film size={17} strokeWidth={2} />
            <span className="nav-label">媒体库</span>
            {mediaFiles.length > 0 && <span className="nav-badge">{mediaFiles.length}</span>}
          </button>

          <div className="sidebar-divider" />

          <button
            type="button"
            className={`nav-item${activeTab === 'settings' ? ' active' : ''}`}
            aria-current={activeTab === 'settings' ? 'page' : undefined}
            onClick={() => go('/settings')}
          >
            <Settings size={17} strokeWidth={2} />
            <span className="nav-label">系统设置</span>
          </button>
        </nav>

        <div className="sidebar-footer">
          <span
            className={`service-pill ${healthy ? 'good' : health?.error ? 'error' : ''}`}
            title={healthy ? `服务在线 · v${appVersion}` : health?.error ? `已断开 · v${appVersion}` : `连接中 · v${appVersion}`}
          >
            <span className="service-dot" aria-hidden="true" />
            <span className={healthy ? 'tnum' : undefined}>
              {healthy ? `v${appVersion}` : health?.error ? '已断开' : '连接中'}
            </span>
          </span>

          <button
            type="button"
            className="kbd-hint"
            onClick={() => setSpotlightOpen(true)}
            aria-label="快速跳转"
          >
            <Command size={11} />
            <span>K</span>
          </button>
        </div>
      </aside>

      <div className="workspace">
        <header className="workspace-header">
          <div className="workspace-header-inner">
            <div className="header-left">
              <button
                type="button"
                className="btn-icon mobile-menu-btn"
                aria-label="导航菜单"
                onClick={() => setSidebarOpen(v => !v)}
              >
                <Menu size={18} />
              </button>
              <h1 className="page-title">{pageTitle}</h1>
            </div>

            <div className="header-actions">
              <button
                type="button"
                className="btn-icon"
                aria-label="刷新"
                onClick={handleRefresh}
              >
                <RefreshCw size={15} />
              </button>
              <button
                type="button"
                className="btn secondary sm"
                disabled={!drivers.length}
                onClick={() => setBulkCreateDriver('')}
              >
                <Layers size={15} />
                <span>批量生成</span>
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

        <main className="workspace-body">
          <Routes>
            <Route
              path="/"
              element={(
                <DashboardPage
                  drivers={drivers}
                  refreshToken={refreshToken}
                  onOpenCreate={d => setCreateDriver(d)}
                  onNotify={notify}
                  onOverviewSync={syncOverviewMeta}
                />
              )}
            />
            <Route
              path="/devices"
              element={(
                <DevicesPage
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
            <Route
              path="/streams"
              element={(
                <StreamsPage
                  drivers={drivers}
                  refreshToken={refreshToken}
                  onNotify={notify}
                />
              )}
            />
            <Route
              path="/media"
              element={(
                <MediaPage
                  items={mediaFiles}
                  onNotify={notify}
                  onChanged={() => {
                    void api.media().then(setMediaFiles).catch(() => {})
                    setRefreshToken(t => t + 1)
                  }}
                />
              )}
            />
            <Route
              path="/settings"
              element={(
                <SettingsPage
                  platformSettings={platformSettings}
                  gbSettings={gbSettings}
                  mcpInfo={mcp}
                  onPlatformSaved={saved => {
                    setPlatformSettings(saved)
                    setRefreshToken(t => t + 1)
                    notify(saved.ip ? `平台地址 ${saved.ip}` : '已恢复默认地址')
                  }}
                  onGbSaved={saved => {
                    setGbSettings(saved)
                    notify('已保存国标设置')
                  }}
                  onMcpUpdated={(updated, msg) => {
                    setMcp({ data: updated })
                    notify(msg)
                  }}
                  onConfigImported={msg => {
                    loadMeta()
                    setRefreshToken(t => t + 1)
                    notify(msg)
                  }}
                  onNotify={notify}
                />
              )}
            />
            <Route path="*" element={<Navigate to="/" replace />} />
          </Routes>
        </main>
      </div>

      {bulkCreateDriver !== null && (
        <BulkCreateModal
          drivers={drivers}
          existingGbIds={knownGbIds}
          mediaFiles={mediaFiles}
          gbGlobal={gbSettings}
          defaultDriver={bulkCreateDriver || undefined}
          onMediaUploaded={item => setMediaFiles(prev => [...prev.filter(m => m.id !== item.id), item])}
          onClose={() => setBulkCreateDriver(null)}
          onCreated={res => {
            setBulkCreateDriver(null)
            const total = res.created.length
            if (res.failed.length > 0) {
              notify(`已生成 ${total} 台（启动 ${res.started} 台，${res.failed.length} 台启动失败）`, 'error')
            } else if (res.started > 0) {
              notify(`已批量生成并启动 ${total} 台设备`)
            } else {
              notify(`已批量生成 ${total} 台设备`)
            }
            setRefreshToken(t => t + 1)
            loadMeta()
            navigate('/devices')
          }}
        />
      )}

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
              notify(`已创建，启动失败：${startError}`, 'error')
            } else {
              notify(state ? `已创建并启动 ${device.name}` : `已创建 ${device.name}`)
            }
            setRefreshToken(t => t + 1)
            navigate(`/devices/${encodeURIComponent(device.id)}`)
          }}
        />
      )}

      <CommandPalette
        open={spotlightOpen}
        items={commandItems}
        onClose={() => setSpotlightOpen(false)}
      />

      {toast && <Toast text={toast.text} tone={toast.tone} onClose={() => setToast(undefined)} />}
    </div>
  )
}
