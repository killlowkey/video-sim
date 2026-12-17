import { StrictMode, useCallback, useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { Activity, Cable, ChevronRight, CircleCheck, Gauge, LayoutDashboard, Plus, RefreshCw, Terminal, Video, X } from 'lucide-react'
import { BrowserRouter, Link, NavLink, Route, Routes, useLocation, useNavigate } from 'react-router-dom'
import { api, errorMessage, type Health, type McpInfo, type Readout } from './api'
import { type Catalog, CreateDevice, DeviceDetail, DeviceTable } from './devices'
import { DriversPage, LoadPage, McpPage, Overview } from './pages'
import { Badge, Empty, PageTitle } from './ui'
import './style.css'

const nav = [
  { label: '仿真总览', path: '/', icon: LayoutDashboard },
  { label: '设备管理', path: '/devices', icon: Video },
  { label: '协议驱动', path: '/drivers', icon: Cable },
  { label: '负载管理', path: '/load', icon: Gauge },
  { label: 'MCP 接入', path: '/integrations/mcp', icon: Terminal },
]

async function readout<T>(promise: Promise<T>): Promise<Readout<T>> {
  try { return { data: await promise } }
  catch (error) { return { error: errorMessage(error) } }
}

function useCatalog() {
  const [catalog, setCatalog] = useState<Catalog>({ states: {} })
  const [health, setHealth] = useState<Readout<Health>>()
  const [mcp, setMcp] = useState<Readout<McpInfo>>()
  const [refreshing, setRefreshing] = useState(true)
  const controller = useRef<AbortController | null>(null)
  const refresh = useCallback(() => {
    controller.current?.abort()
    const current = new AbortController()
    controller.current = current
    const { signal } = current
    setRefreshing(true)
    const healthRequest = readout(api.health(signal)).then(result => { if (!signal.aborted) setHealth(result) })
    const mcpRequest = readout(api.mcpInfo(signal)).then(result => { if (!signal.aborted) setMcp(result) })
    const driverRequest = readout(api.drivers(signal).then(items => items ?? [])).then(result => {
      if (!signal.aborted) setCatalog(previous => ({ ...previous, drivers: result }))
    })
    const deviceRequest = readout(api.devices(signal).then(items => items ?? [])).then(async result => {
      if (signal.aborted) return
      setCatalog(previous => ({ ...previous, devices: result, states: {} }))
      const devices = result.data ?? []
      let cursor = 0
      await Promise.all(Array.from({ length: Math.min(devices.length, 6) }, async () => {
        while (!signal.aborted && cursor < devices.length) {
          const { id } = devices[cursor++]
          const state = await readout(api.state(id, signal))
          if (!signal.aborted) setCatalog(previous => ({ ...previous, states: { ...previous.states, [id]: state } }))
        }
      }))
    })
    void Promise.all([healthRequest, mcpRequest, driverRequest, deviceRequest]).then(() => {
      if (!signal.aborted) setRefreshing(false)
    })
  }, [])
  useEffect(() => {
    refresh()
    return () => controller.current?.abort()
  }, [refresh])
  return { catalog, health, mcp, refreshing, refresh }
}

function App() {
  const { catalog, health, mcp, refreshing, refresh } = useCatalog()
  const [creating, setCreating] = useState<{ driver?: string }>()
  const [toast, setToast] = useState<{ text: string }>()
  const location = useLocation()
  const navigate = useNavigate()
  const drivers = catalog.drivers?.data ?? []
  const page = nav.find(item => item.path === location.pathname || (item.path !== '/' && location.pathname.startsWith(`${item.path}/`)))
  const label = page?.label ?? '未找到页面'
  const healthStatus = health?.data?.status
  const healthy = ['ok', 'healthy', 'up', 'ready'].includes(healthStatus?.toLowerCase() ?? '')
  const healthLabel = healthy ? '服务正常' : health?.error ? '服务不可用' : healthStatus || (health ? '状态未知' : '正在连接')
  useEffect(() => {
    document.title = `${label} | VideoSim`
  }, [label])
  useEffect(() => {
    window.scrollTo(0, 0)
  }, [location.pathname])
  useEffect(() => {
    if (!toast) return
    const timer = window.setTimeout(() => setToast(undefined), 4000)
    return () => window.clearTimeout(timer)
  }, [toast])
  const notify = (text: string) => setToast({ text })
  const openCreate = (driver?: string) => setCreating({ driver })
  return <div className="shell">
    <a className="skip" href="#main-content">跳到主要内容</a>
    <aside className="sidebar">
      <Link className="brand" to="/" aria-label="VideoSim 仿真总览"><span className="brand-icon"><Activity size={24} strokeWidth={2.6} /></span><span><strong>VideoSim</strong><small>视频物联仿真台</small></span></Link>
      <nav aria-label="主导航">
        <div className="nav-label">仿真工作区</div>
        {nav.map(({ label: name, path, icon: Icon }, index) => <div className={index === 4 ? 'nav-integration' : undefined} key={path}>
          {index === 4 && <div className="nav-label">集成</div>}
          <NavLink to={path} end={path === '/'}><Icon size={18} aria-hidden="true" /><span>{name}</span></NavLink>
        </div>)}
      </nav>
      <div className="sidebar-footer"><span className="sidebar-foot-icon"><Terminal size={17} /></span><div><strong>仿真服务</strong><code>REST API / v1</code></div></div>
    </aside>
    <div className="workspace">
      <header className="topbar">
        <div className="breadcrumbs" aria-label="当前位置"><span>工作台</span><ChevronRight size={14} /><strong>{label}</strong></div>
        <div className="top-actions"><span title={health?.error ?? healthStatus}><Badge tone={healthy ? 'good' : health?.error || healthStatus ? 'warning' : 'muted'}>{healthLabel}</Badge></span><button className="button secondary refresh" onClick={refresh} disabled={refreshing}><RefreshCw size={15} className={refreshing ? 'spin' : undefined} /><span>{refreshing ? '读取中' : '刷新'}</span></button></div>
      </header>
      <main id="main-content" className="content" tabIndex={-1}>
        <Routes>
          <Route path="/" element={<Overview catalog={catalog} openCreate={openCreate} />} />
          <Route path="/devices" element={<><PageTitle title="设备管理" description="创建仿真设备、查看实际状态及配置，按需启动或停止。" actions={<button className="button primary" onClick={() => openCreate()} disabled={!drivers.length}><Plus size={17} />新建设备</button>} /><DeviceTable catalog={catalog} openCreate={() => openCreate()} /></>} />
          <Route path="/devices/:id" element={<DeviceDetail catalog={catalog} refresh={refresh} notify={notify} />} />
          <Route path="/drivers" element={<DriversPage catalog={catalog} openCreate={openCreate} />} />
          <Route path="/load" element={<LoadPage />} />
          <Route path="/integrations/mcp" element={<McpPage info={mcp} />} />
          <Route path="*" element={<section className="panel"><Empty title="找不到这个页面" description="从仿真总览返回设备和协议入口。"><Link className="button primary" to="/">返回仿真总览</Link></Empty></section>} />
        </Routes>
        <footer className="footer"><span>VideoSim 视频物联仿真台</span><span>服务接口 <code>/api/v1</code></span></footer>
      </main>
    </div>
    {creating && <CreateDevice drivers={drivers} defaultDriver={creating.driver} onClose={() => setCreating(undefined)} onCreated={() => {
      setCreating(undefined)
      navigate('/devices')
      notify('设备已创建')
      refresh()
    }} />}
    {toast && <div className="toast" role="status"><CircleCheck size={18} /><span>{toast.text}</span><button className="icon-button" type="button" onClick={() => setToast(undefined)} aria-label="关闭提示"><X size={16} /></button></div>}
  </div>
}

createRoot(document.getElementById('root')!).render(<StrictMode><BrowserRouter><App /></BrowserRouter></StrictMode>)
