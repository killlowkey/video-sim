import { type ReactNode, useEffect, useState } from 'react'
import { Activity, ArrowRight, ArrowUp, Box, Cable, Check, ChevronRight, Copy, Gauge, Layers3, Network, Plug, Plus, Radio, Server, Terminal, Video } from 'lucide-react'
import { Link, useLocation } from 'react-router-dom'
import { type Driver, type McpInfo, type Readout } from './api'
import { type Catalog, DeviceTable } from './devices'
import { Badge, Empty, Notice, PageTitle, Schema } from './ui'

export type OpenCreate = (driver?: string) => void

export function Overview({ catalog, openCreate }: { catalog: Catalog; openCreate: OpenCreate }) {
  const devices = catalog.devices?.data
  const drivers = catalog.drivers?.data
  const states = devices?.map(device => catalog.states[device.id]) ?? []
  const running = states.filter(state => state?.data?.status?.toLowerCase() === 'running').length
  const available = states.filter(state => Boolean(state?.data?.status)).length
  const pending = states.filter(state => !state).length
  return <>
    <PageTitle title="仿真总览" description="掌握设备运行状态，从协议驱动到上级平台，统一管理视频仿真。" actions={<button className="button primary" onClick={() => openCreate()} disabled={!drivers?.length}><Plus size={17} />新建设备</button>} />
    <div className="stats" aria-label="设备与驱动统计">
      <Stat icon={<Video size={20} />} title="仿真设备" value={devices?.length} caption={devices ? '服务端登记的设备' : catalog.devices?.error ? '设备列表读取失败' : '正在读取设备列表'} />
      <Stat icon={<Activity size={20} />} title="运行中" value={devices && (available || !devices.length) ? running : undefined} caption={devices ? `已读取状态 ${available} / ${devices.length}${pending ? '，读取中' : ''}` : catalog.devices?.error ? '无法读取设备状态' : '等待读取设备状态'} />
      <Stat icon={<Cable size={20} />} title="可用驱动" value={drivers?.length} caption={drivers ? '由服务端发布' : catalog.drivers?.error ? '驱动列表读取失败' : '正在发现驱动'} />
    </div>
    <div className="overview-grid">
      <Topology catalog={catalog} />
      <section className="panel protocol-summary" aria-labelledby="protocol-summary-title">
        <div className="panel-heading"><div><h2 id="protocol-summary-title">驱动目录</h2><p>由运行中的服务动态发现。</p></div><span className="item-icon"><Layers3 size={18} /></span></div>
        <div className="protocol-body">
          {catalog.drivers?.error ? <Notice>{catalog.drivers.error}</Notice> : !drivers ? <Empty title="正在发现驱动" description="正在查询服务端能力。" loading /> : !drivers.length ? <Empty title="暂无已加载驱动" description="在服务端加载驱动后刷新。" /> : <ul className="protocol-list">{drivers.slice(0, 4).map(driver => <li key={driver.id}><Link to={`/drivers#${encodeURIComponent(driver.id)}`}><span className="item-icon"><DriverIcon driver={driver} /></span><span className="protocol-name"><strong>{driver.name}</strong><code>{driver.id}</code></span><ChevronRight size={15} /></Link></li>)}</ul>}
        </div>
        <div className="panel-footer"><Link className="text-link" to="/drivers">查看驱动与 Schema <ArrowRight size={15} /></Link></div>
      </section>
    </div>
    <DeviceTable catalog={catalog} openCreate={() => openCreate()} compact />
  </>
}

function Stat({ icon, title, value, caption }: { icon: ReactNode; title: string; value?: number; caption: string }) {
  return <div className="stat"><div className="stat-top"><span>{title}</span><span className="stat-icon">{icon}</span></div><strong>{value ?? '—'}</strong><span className="stat-caption">{caption}</span></div>
}

function DriverIcon({ driver }: { driver: Driver }) {
  return driver.id === 'gb28181' ? <Radio size={17} /> : driver.id === 'custom_sdk' ? <Box size={17} /> : <Cable size={17} />
}

function Topology({ catalog }: { catalog: Catalog }) {
  const drivers = catalog.drivers?.data
  const sockets = drivers && drivers.length > 3 ? drivers.slice(0, 2) : drivers?.slice(0, 3) ?? []
  return <section className="topology" aria-labelledby="topology-title">
    <header><div><h2 id="topology-title"><Network size={19} />仿真拓扑</h2><p>设备协议与上级安防平台的接入关系</p></div><span className="topology-label">架构示意</span></header>
    <div className="topology-body">
      <div className="platform-node"><span className="topo-icon"><Server size={18} /></span><div><strong>上级安防平台</strong><small>被测系统</small></div></div>
      <div className="topo-wire"><ArrowUp size={20} aria-hidden="true" /><span>注册 / 级联 / 推流</span></div>
      <div className="topo-engine">
        <div className="engine-heading"><span><span className="port-light" /><strong>VideoSim 仿真引擎</strong></span><span className="engine-type">设备与协议</span></div>
        <div className="topo-sockets" aria-label="驱动槽位">
          {Array.from({ length: 3 }, (_, index) => {
            const driver = sockets[index]
            return driver ? <Link key={driver.id} className="topo-node" to={`/drivers#${encodeURIComponent(driver.id)}`}><DriverIcon driver={driver} /><span><strong>{driver.name}</strong><small>{driver.id}</small></span></Link> : drivers && drivers.length > 3 ?
              <Link key="more" className="topo-node" to="/drivers"><Layers3 size={16} /><span><strong>更多驱动</strong><small>另有 {drivers.length - sockets.length} 项</small></span></Link> :
              <div key={`slot-${index}`} className="topo-node inactive"><Plug size={16} /><span><strong>协议槽位</strong><small>{drivers ? '空闲' : '未读取驱动'}</small></span></div>
          })}
          <div className="topo-node inactive"><Network size={16} /><span><strong>平台级联</strong><small>参考链路</small></span></div>
          <div className="topo-node inactive"><Video size={16} /><span><strong>视频流模拟</strong><small>能力以驱动为准</small></span></div>
          <Link className="topo-node inactive" to="/load"><Gauge size={16} /><span><strong>负载管理</strong><small>本地基准</small></span></Link>
        </div>
        <div className="topo-base"><Layers3 size={15} />虚拟设备与状态管理</div>
      </div>
    </div>
    <div className="topology-foot"><span className="line-key" aria-hidden="true" />连线表示参考链路，实际状态请查看设备。</div>
  </section>
}

export function DriversPage({ catalog, openCreate }: { catalog: Catalog; openCreate: OpenCreate }) {
  const readout = catalog.drivers
  const drivers = readout?.data
  const { hash } = useLocation()
  const loaded = Boolean(drivers?.length)
  useEffect(() => {
    if (!loaded || !hash) return
    const frame = window.requestAnimationFrame(() => {
      try {
        const target = document.getElementById(`driver:${decodeURIComponent(hash.slice(1))}`)
        target?.scrollIntoView({ block: 'nearest' })
      } catch {
        // Ignore malformed URL fragment escapes.
      }
    })
    return () => window.cancelAnimationFrame(frame)
  }, [loaded, hash])
  return <>
    <PageTitle title="协议驱动" description="查看服务当前加载的驱动、配置结构及可调用的动作。" />
    {readout?.error ? <Notice>{readout.error} 点击顶部的“刷新”重新发现驱动。</Notice> : !drivers ? <section className="panel"><Empty title="正在发现驱动" description="正在查询服务端能力。" loading /></section> : drivers.length === 0 ? <section className="panel"><Empty title="暂无已加载驱动" description="在服务端加载驱动后刷新。" /></section> : <div className="driver-grid">{drivers.map(driver => <section className="panel driver-card" key={driver.id} id={`driver:${driver.id}`} data-highlighted={hash === `#${encodeURIComponent(driver.id)}`}>
      <div className="panel-heading"><div className="identity"><span className="item-icon"><DriverIcon driver={driver} /></span><div><h2>{driver.name}</h2><code>{driver.id}</code></div></div><button className="button secondary" onClick={() => openCreate(driver.id)}><Plus size={15} />新建设备</button></div>
      <div className="panel-body form-stack"><p className="body-copy">{driver.description || '服务端未提供驱动描述。'}</p><Schema schema={driver.config_schema} label="配置 Schema" />
        <div className="action-catalog"><h3>驱动动作</h3>{driver.actions?.length ? driver.actions.map(action => <div className="action-doc" key={action.id}><code>{action.id}</code>{action.description && <p>{action.description}</p>}<Schema schema={action.input_schema} label="参数 Schema" /></div>) : <p className="muted-text">该驱动未声明动作。</p>}</div>
      </div>
    </section>)}</div>}
  </>
}

const mcpCommand = 'videosim mcp --endpoint http://127.0.0.1:8080/mcp'

export function McpPage({ info }: { info?: Readout<McpInfo> }) {
  const enabled = info?.data?.enabled
  const endpoint = info?.data?.endpoint || '/mcp'
  const status = enabled === true ? '已启用' : enabled === false ? '未启用' : info?.error ? '状态未知' : '正在读取'
  return <>
    <PageTitle title="MCP 接入" description="从 MCP 客户端调用仿真服务，与控制台共享驱动、设备与运行状态。" />
    <section className="panel mcp-map" aria-label="接入架构"><div><span className="item-icon"><Terminal size={20} /></span><strong>MCP 客户端</strong></div><ArrowRight className="map-arrow" size={19} /><div><span className="item-icon"><Cable size={20} /></span><strong>HTTP / stdio</strong></div><ArrowRight className="map-arrow" size={19} /><div><span className="item-icon"><Server size={20} /></span><strong>VideoSim 服务</strong></div></section>
    <div className="detail-grid">
      <section className="panel"><div className="panel-heading"><div><h2>Streamable HTTP</h2><p>让 MCP 客户端直接连接服务。</p></div><Badge tone={enabled === true ? 'good' : 'muted'}>{status}</Badge></div><div className="panel-body form-stack">
        <p className="body-copy">在服务端设置 <code>VIDEOSIM_MCP_TOKEN</code> 启用可选的 HTTP 接入。客户端须使用相同令牌进行 Bearer 认证；控制台不读取或显示令牌。</p>
        <div><h3>相对端点</h3><CopyBlock value={endpoint} /></div><p className="muted-text">连接时使用仿真服务的地址与此端点，开发时默认仿真服务端口为 8080。</p>
      </div></section>
      <section className="panel"><div className="panel-heading"><div><h2>stdio 桥接</h2><p>让客户端启动本地 VideoSim 命令。</p></div><span className="item-icon"><Terminal size={18} /></span></div><div className="panel-body form-stack">
        <p className="body-copy">通过 <code>videosim mcp</code> 转发到同一个 HTTP 端点。为桥接进程设置与服务端一致的 <code>VIDEOSIM_MCP_TOKEN</code>。</p>
        <div><h3>本机连接命令</h3><CopyBlock value={mcpCommand} /></div><p className="muted-text">从 MCP 客户端启动命令，启动后会通过标准输入与输出通信。</p>
      </div></section>
    </div>
  </>
}

function CopyBlock({ value }: { value: string }) {
  const [copied, setCopied] = useState(false)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 2000)
    return () => window.clearTimeout(timer)
  }, [copied])
  return <div className="copy-block"><div><code>{value}</code><button className="icon-button" type="button" aria-label={copied ? '已复制' : '复制'} onClick={async () => {
    try { await navigator.clipboard.writeText(value); setCopied(true); setFailed(false) }
    catch { setFailed(true) }
  }}>{copied ? <Check size={16} /> : <Copy size={16} />}</button></div><span className="sr-only" role="status">{copied ? '已复制到剪贴板' : ''}</span>{failed && <p className="muted-text" role="status">无法访问剪贴板，请手动选中并复制。</p>}</div>
}

export function LoadPage() {
  return <>
    <PageTitle title="负载管理" description="查看本地基准测试用法与负载管理规划。" />
    <div className="detail-grid">
      <section className="panel"><div className="panel-heading"><div><h2>本地基准测试</h2><p>在终端中测量单机调用耗时。</p></div><span className="item-icon"><Gauge size={19} /></span></div><div className="panel-body form-stack">
        <p className="body-copy">运行固定的 200 次自定义 SDK <code>ping</code>，含内存 SQLite 查询。命令在终端输出 p50、p95 和 p99 耗时，不会发送网络流量。</p>
        <div><h3>本地命令</h3><CopyBlock value="videosim benchmark" /></div>
      </div></section>
      <section className="panel load-panel"><div className="panel-heading"><div><h2>负载任务</h2><p>负载任务与测试结果</p></div><Badge>规划中</Badge></div><Empty title="负载任务尚未开放" description="控制台不执行网络压测，也不展示未经测量的结果。" /></section>
    </div>
  </>
}
