import { type FormEvent, useState } from 'react'
import { ArrowLeft, ArrowRight, ChevronRight, Play, Plus, Search, Square, Trash2, Video, Zap } from 'lucide-react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { api, type Device, type DeviceState, type Driver, deviceStatus, errorMessage, parseObject, type Readout } from './api'
import { Badge, Empty, JsonBlock, Modal, Notice, PageTitle, Schema } from './ui'

export type Catalog = {
  devices?: Readout<Device[]>
  drivers?: Readout<Driver[]>
  states: Record<string, Readout<DeviceState>>
}

export function DeviceTable({ catalog, openCreate, compact = false }: { catalog: Catalog; openCreate: () => void; compact?: boolean }) {
  const [query, setQuery] = useState('')
  const [driver, setDriver] = useState('')
  const devices = catalog.devices?.data ?? []
  const drivers = catalog.drivers?.data ?? []
  const filtered = devices.filter(device => {
    const term = query.trim().toLowerCase()
    return (!driver || driver === device.driver) && [device.name, device.id, device.driver].some(value => value.toLowerCase().includes(term))
  })
  const rows = compact ? filtered.slice(0, 5) : filtered
  return <section className="panel devices-panel" aria-labelledby="device-table-title">
    <div className="panel-heading"><div><h2 id="device-table-title">{compact ? '设备一览' : '设备列表'}</h2><p>{compact ? '查看仿真设备与服务端返回的运行状态。' : '按设备名称、标识或驱动定位实例。'}</p></div>
      {compact ? <Link className="button secondary" to="/devices">全部设备 <ArrowRight size={15} /></Link> : catalog.devices?.data && <span className="result-count">{filtered.length} 台设备</span>}
    </div>
    {!compact && <div className="table-tools">
      <label className="search"><Search size={16} /><input aria-label="搜索设备" placeholder="搜索设备名称或 ID" value={query} onChange={event => setQuery(event.target.value)} /></label>
      <select aria-label="按驱动筛选" value={driver} onChange={event => setDriver(event.target.value)}><option value="">全部驱动</option>{Array.from(new Set([...drivers.map(item => item.id), ...devices.map(item => item.driver), ...(driver ? [driver] : [])])).map(id => <option key={id} value={id}>{drivers.find(item => item.id === id)?.name ?? id}</option>)}</select>
    </div>}
    {catalog.devices?.error ? <div className="panel-body"><Notice>{catalog.devices.error} 点击顶部的“刷新”重新读取设备。</Notice></div> : !catalog.devices ? <Empty title="正在读取设备" description="从仿真服务获取设备列表。" loading /> : rows.length === 0 ?
      <Empty title={devices.length ? '没有匹配的设备' : '还没有仿真设备'} description={devices.length ? '换一个关键词或清空筛选。' : '选一个已发现的驱动，创建第一台设备。'}>
        {devices.length ? <button className="button secondary" onClick={() => { setQuery(''); setDriver('') }}>清空筛选</button> : <button className="button secondary" disabled={!drivers.length} onClick={openCreate}><Plus size={15} />新建设备</button>}
      </Empty> : <div className="table-scroll" tabIndex={0} aria-label="设备列表，可以横向滚动"><table><thead><tr><th scope="col">设备名称</th><th scope="col">驱动</th><th scope="col">运行状态</th><th scope="col">操作</th></tr></thead><tbody>{rows.map(device => {
        const state = deviceStatus(catalog.states[device.id])
        return <tr key={device.id}><td><div className="identity"><span className="item-icon"><Video size={17} /></span><span><Link className="row-name" to={`/devices/${encodeURIComponent(device.id)}`}>{device.name}</Link><code title={device.id}>{device.id}</code></span></div></td><td><code className="id-tag">{device.driver}</code></td><td><Badge tone={state.tone}>{state.label}</Badge></td><td><Link className="text-link" to={`/devices/${encodeURIComponent(device.id)}`} aria-label={`查看 ${device.name} 的详情`}>详情 <ChevronRight size={14} /></Link></td></tr>
      })}</tbody></table></div>}
  </section>
}

export function CreateDevice({ drivers, defaultDriver, onClose, onCreated }: { drivers: Driver[]; defaultDriver?: string; onClose: () => void; onCreated: () => void }) {
  const [name, setName] = useState('')
  const [driverId, setDriverId] = useState(defaultDriver ?? drivers[0]?.id ?? '')
  const [config, setConfig] = useState('{}')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const driver = drivers.find(item => item.id === driverId)
  async function submit(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setError('')
    if (!name.trim() || !driver) {
      setError('请填写设备名称并选择一个已发现的驱动。')
      return
    }
    setBusy(true)
    try {
      await api.create({ name: name.trim(), driver: driver.id, config: parseObject(config) })
      onCreated()
    } catch (failure) {
      setError(errorMessage(failure))
    } finally {
      setBusy(false)
    }
  }
  return <Modal title="新建设备" onClose={onClose} busy={busy}><form onSubmit={submit}>
    <div className="dialog-body form-stack">
      <p className="body-copy">按服务端提供的驱动配置创建设备。</p>
      <label>设备名称<input required data-dialog-focus value={name} onChange={event => setName(event.target.value)} placeholder="例如：测试摄像机" disabled={busy} /></label>
      <label>驱动<select required value={driverId} onChange={event => setDriverId(event.target.value)} disabled={busy}><option value="" disabled>请选择驱动</option>{drivers.map(item => <option key={item.id} value={item.id}>{item.name} ({item.id})</option>)}</select></label>
      {driver?.description && <p className="muted-text">{driver.description}</p>}
      <label>设备配置 (JSON)<textarea rows={5} spellCheck={false} disabled={busy} value={config} onChange={event => setConfig(event.target.value)} /></label>
      {driver && <Schema schema={driver.config_schema} label="配置 Schema" />}
      {error && <Notice>{error}</Notice>}
    </div>
    <footer className="dialog-footer"><button type="button" className="button secondary" disabled={busy} onClick={onClose}>取消</button><button className="button primary" disabled={busy || !driver}><Plus size={16} />{busy ? '创建中…' : '创建设备'}</button></footer>
  </form></Modal>
}

export function DeviceDetail({ catalog, refresh, notify }: { catalog: Catalog; refresh: () => void; notify: (message: string) => void }) {
  const { id } = useParams()
  const device = catalog.devices?.data?.find(item => item.id === id)
  if (!device) return <>
    <Link className="back-link" to="/devices"><ArrowLeft size={16} />返回设备管理</Link>
    <section className="panel">{catalog.devices?.error ? <div className="panel-body"><Notice>{catalog.devices.error}</Notice></div> : catalog.devices ? <Empty title="找不到这台设备" description="设备可能已被删除。" /> : <Empty title="正在读取设备" description="从仿真服务获取设备列表。" loading />}</section>
  </>
  return <DetailContent key={device.id} device={device} driver={catalog.drivers?.data?.find(item => item.id === device.driver)} driverReadout={catalog.drivers} state={catalog.states[device.id]} refresh={refresh} notify={notify} />
}

function DetailContent({ device, driver, driverReadout, state, refresh, notify }: { device: Device; driver?: Driver; driverReadout?: Readout<Driver[]>; state?: Readout<DeviceState>; refresh: () => void; notify: (message: string) => void }) {
  const navigate = useNavigate()
  const actions = driver?.actions ?? []
  const [actionId, setActionId] = useState('')
  const [input, setInput] = useState('{}')
  const [result, setResult] = useState<{ value: unknown }>()
  const [busy, setBusy] = useState('')
  const [operationError, setOperationError] = useState('')
  const [actionError, setActionError] = useState('')
  const [confirm, setConfirm] = useState(false)
  const status = deviceStatus(state)
  const actualStatus = state?.data?.status?.toLowerCase()
  const action = actions.find(item => item.id === actionId) ?? actions[0]
  async function operate(operation: 'start' | 'stop' | 'remove') {
    if (busy) return
    setOperationError('')
    setBusy(operation)
    try {
      await api[operation](device.id)
      notify({ start: '启动请求已完成', stop: '停止请求已完成', remove: '设备已删除' }[operation])
      if (operation === 'remove') navigate('/devices', { replace: true })
      refresh()
    } catch (error) {
      setOperationError(errorMessage(error))
    } finally {
      setBusy('')
    }
  }
  async function runAction(event: FormEvent) {
    event.preventDefault()
    if (!action || busy) return
    setActionError('')
    setResult(undefined)
    setBusy('action')
    try {
      setResult({ value: await api.action(device.id, action.id, parseObject(input)) })
      refresh()
    } catch (error) {
      setActionError(errorMessage(error))
    } finally {
      setBusy('')
    }
  }
  return <>
    <Link className="back-link" to="/devices"><ArrowLeft size={16} />返回设备管理</Link>
    <PageTitle title={device.name} description="查看设备实际配置与状态，执行驱动提供的操作。" actions={<>
      <button className="button primary" disabled={!!busy || ['running', 'starting', 'stopping'].includes(actualStatus ?? '')} onClick={() => void operate('start')}><Play size={16} />{busy === 'start' ? '启动中…' : '启动'}</button>
      <button className="button secondary" disabled={!!busy || ['stopped', 'stopping', 'created'].includes(actualStatus ?? '')} onClick={() => void operate('stop')}><Square size={15} />{busy === 'stop' ? '停止中…' : '停止'}</button>
      <button className="button danger" disabled={!!busy} onClick={() => { setOperationError(''); setConfirm(true) }}><Trash2 size={16} />删除</button>
    </>} />
    {operationError && !confirm && <Notice>{operationError}</Notice>}
    <div className="detail-grid">
      <section className="panel"><div className="panel-heading"><div><h2>基本信息（实际）</h2><p>以下数据由服务端返回。</p></div><Badge tone={status.tone}>{status.label}</Badge></div><div className="panel-body form-stack">
        <dl className="detail-meta"><div><dt>设备名称</dt><dd>{device.name}</dd></div><div><dt>设备 ID</dt><dd><code>{device.id}</code></dd></div><div><dt>驱动 ID</dt><dd><code>{device.driver}</code></dd></div>{state?.data && <div><dt>原始状态</dt><dd><code>{state.data.status}</code></dd></div>}</dl>
        {state?.error && <Notice>{state.error}</Notice>}
        <div><h3>实际配置</h3><JsonBlock value={device.config} /></div>
        {state?.data && <div><h3>状态详情</h3><JsonBlock value={state.data.details} /></div>}
      </div></section>
      <section className="panel"><div className="panel-heading"><div><h2>驱动动作</h2><p>动作与参数 Schema 由驱动声明。</p></div><span className="item-icon"><Zap size={19} /></span></div>
      {action ? <form className="panel-body form-stack" onSubmit={runAction}>
        <label>动作<select disabled={!!busy} value={action.id} onChange={event => { setActionId(event.target.value); setInput('{}'); setResult(undefined); setActionError('') }}>{actions.map(item => <option key={item.id} value={item.id}>{item.id}</option>)}</select></label>
        {action.description && <p className="muted-text">{action.description}</p>}
        <label>动作参数 (JSON)<textarea rows={6} spellCheck={false} disabled={!!busy} value={input} onChange={event => setInput(event.target.value)} /></label>
        <Schema key={action.id} schema={action.input_schema} label="参数 Schema" />
        {actionError && <Notice>{actionError}</Notice>}
        <div><button className="button primary" disabled={!!busy}><Zap size={16} />{busy === 'action' ? '执行中…' : '执行动作'}</button></div>
        {result && <div role="status"><h3>动作结果</h3>{result.value === undefined ? <p className="muted-text">请求成功，服务端未返回内容。</p> : <JsonBlock value={result.value} />}</div>}
      </form> : driverReadout?.error ? <div className="panel-body"><Notice>{driverReadout.error}</Notice></div> : !driverReadout ? <Empty title="正在读取驱动" description="正在查找该驱动声明的动作。" loading /> : <Empty title={driver ? '没有可执行的动作' : '未发现该驱动'} description={driver ? '服务端未声明此驱动的动作。' : '检查服务端是否仍加载该设备使用的驱动。'} />}
      </section>
    </div>
    {confirm && <Modal title="删除设备" onClose={() => setConfirm(false)} busy={busy === 'remove'}><div className="dialog-body form-stack"><p>确定删除 <strong>{device.name}</strong>？此操作无法撤销。</p>{operationError && <Notice>{operationError}</Notice>}</div><footer className="dialog-footer"><button type="button" data-dialog-focus className="button secondary" disabled={!!busy} onClick={() => setConfirm(false)}>取消</button><button type="button" className="button danger solid" disabled={!!busy} onClick={() => void operate('remove')}>{busy === 'remove' ? '删除中…' : '确认删除'}</button></footer></Modal>}
  </>
}
