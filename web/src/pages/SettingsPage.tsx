import { type ChangeEvent, type FormEvent, useCallback, useEffect, useRef, useState } from 'react'
import { Download, Eye, EyeOff, RefreshCw, RotateCcw, Save, Upload } from 'lucide-react'
import {
  api,
  type BatchFailure,
  type ConfigBundle,
  DEFAULT_GB_PLATFORM_ID,
  DEFAULT_GB_PORT,
  errorMessage,
  type GbSettings,
  type McpInfo,
  type NetworkInterface,
  type PlatformSettings,
  type Readout,
} from '../api'
import { AppleSwitch, CopyChip, Modal, Notice, SegmentedControl } from '../components/ui'

type ImportDraft = Parameters<typeof api.importConfig>[0] & { fileName: string }

function splitLegacyUpstream(settings: GbSettings): { host: string; port: string } {
  if (settings.upstream_host) {
    return {
      host: settings.upstream_host,
      port: String(settings.upstream_port || DEFAULT_GB_PORT),
    }
  }
  if (settings.upstream && settings.upstream.includes(':')) {
    const idx = settings.upstream.lastIndexOf(':')
    return {
      host: settings.upstream.slice(0, idx).trim(),
      port: settings.upstream.slice(idx + 1).trim() || String(DEFAULT_GB_PORT),
    }
  }
  return { host: '', port: String(settings.upstream_port || DEFAULT_GB_PORT) }
}

function buildOrigin(platformIp?: string): string {
  if (typeof window === 'undefined') {
    return `http://${platformIp?.trim() || '127.0.0.1'}:8088`
  }
  const host = platformIp?.trim()
  if (!host) return window.location.origin
  const port = window.location.port ? `:${window.location.port}` : ''
  return `${window.location.protocol}//${host}${port}`
}

export function SettingsPage({
  platformSettings,
  gbSettings,
  mcpInfo,
  onPlatformSaved,
  onGbSaved,
  onMcpUpdated,
  onConfigImported,
  onNotify,
}: {
  platformSettings: PlatformSettings
  gbSettings: GbSettings
  mcpInfo?: Readout<McpInfo>
  onPlatformSaved: (saved: PlatformSettings) => void
  onGbSaved: (saved: GbSettings) => void
  onMcpUpdated: (saved: McpInfo, message: string) => void
  onConfigImported?: (message: string) => void
  onNotify?: (message: string, tone?: 'success' | 'error') => void
}) {
  // Platform IP & NIC state
  const [ip, setIp] = useState(platformSettings.ip || '')
  const [interfaces, setInterfaces] = useState<NetworkInterface[]>([])
  const [loadingNics, setLoadingNics] = useState(false)
  const [platformBusy, setPlatformBusy] = useState(false)
  const [platformError, setPlatformError] = useState('')

  const loadInterfaces = useCallback(() => {
    setLoadingNics(true)
    void api
      .networkInterfaces()
      .then(list => setInterfaces(list))
      .catch(() => {})
      .finally(() => setLoadingNics(false))
  }, [])

  useEffect(() => {
    loadInterfaces()
  }, [loadInterfaces])

  useEffect(() => {
    setIp(platformSettings.ip || '')
  }, [platformSettings.ip])

  // GB28181 state
  const [upstreamHost, setUpstreamHost] = useState(() => splitLegacyUpstream(gbSettings).host)
  const [upstreamPort, setUpstreamPort] = useState(() => splitLegacyUpstream(gbSettings).port)
  const [platformId, setPlatformId] = useState(gbSettings.platform_id || DEFAULT_GB_PLATFORM_ID)
  const [domain, setDomain] = useState(gbSettings.domain)
  const [password, setPassword] = useState(gbSettings.password)
  const [transport, setTransport] = useState<'udp' | 'tcp'>(gbSettings.transport === 'tcp' ? 'tcp' : 'udp')
  const [mediaPortMin, setMediaPortMin] = useState(() => (gbSettings.media_port_min ? String(gbSettings.media_port_min) : ''))
  const [mediaPortMax, setMediaPortMax] = useState(() => (gbSettings.media_port_max ? String(gbSettings.media_port_max) : ''))
  const [showPass, setShowPass] = useState(false)
  const [gbBusy, setGbBusy] = useState(false)
  const [gbError, setGbError] = useState('')

  // Config Backup / Restore
  const [exportBusy, setExportBusy] = useState(false)
  const [exportError, setExportError] = useState('')
  const [importReading, setImportReading] = useState(false)
  const [importBusy, setImportBusy] = useState(false)
  const [importMode, setImportMode] = useState<ImportDraft['mode']>('merge')
  const [importSettings, setImportSettings] = useState(true)
  const [importDraft, setImportDraft] = useState<ImportDraft | null>(null)
  const [importError, setImportError] = useState('')
  const [importResult, setImportResult] = useState<{ summary: string; failed: BatchFailure[] } | null>(null)
  const importFileRef = useRef<HTMLInputElement>(null)
  const importPending = importReading || importBusy
  const importReplaces = importDraft?.mode === 'replace'
  const settingsToRestore = [
    importDraft?.bundle.gb28181 ? '国标设置' : '',
    importDraft?.bundle.platform ? '平台地址' : '',
  ].filter(Boolean).join('、')

  async function handleExportConfig() {
    if (exportBusy) return
    setExportBusy(true)
    setExportError('')
    try {
      const bundle = await api.exportConfig()
      const blob = new Blob([JSON.stringify(bundle, null, 2)], { type: 'application/json' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      const stamp = new Date().toISOString().replace(/[:.]/g, '-').slice(0, 19)
      a.href = url
      a.download = `videosim-backup-${stamp}.json`
      document.body.appendChild(a)
      a.click()
      a.remove()
      URL.revokeObjectURL(url)
      onNotify?.(`已导出 ${bundle.devices.length} 台设备及系统设置`)
    } catch (err) {
      setExportError(errorMessage(err))
    } finally {
      setExportBusy(false)
    }
  }

  async function handleImportFile(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0]
    event.target.value = ''
    if (!file || importPending || importDraft) return
    setImportError('')
    setImportResult(null)
    setImportReading(true)
    try {
      const text = await file.text()
      let parsed: ConfigBundle | null
      try {
        parsed = JSON.parse(text)
      } catch {
        throw new Error('所选文件的 JSON 格式无效')
      }
      if (!parsed || typeof parsed !== 'object' || typeof parsed.version !== 'number' || !Array.isArray(parsed.devices)) {
        throw new Error('配置包需包含版本号和设备列表')
      }
      if (parsed.version !== 1) {
        throw new Error(`不支持配置包版本 ${parsed.version}`)
      }
      const invalidDevice = parsed.devices.findIndex(device =>
        typeof device?.name !== 'string' || typeof device?.driver !== 'string',
      )
      if (invalidDevice !== -1) {
        throw new Error(`第 ${invalidDevice + 1} 台设备缺少有效的名称或驱动`)
      }
      if ([parsed.gb28181, parsed.platform].some(value =>
        value != null && (typeof value !== 'object' || Array.isArray(value)),
      )) {
        throw new Error('全局设置格式无效')
      }
      setImportDraft({ fileName: file.name, mode: importMode, include_settings: importSettings, bundle: parsed })
    } catch (err) {
      setImportError(errorMessage(err))
    } finally {
      setImportReading(false)
    }
  }

  async function confirmImport() {
    if (!importDraft || importBusy) return
    const { mode, include_settings, bundle } = importDraft
    setImportBusy(true)
    try {
      const res = await api.importConfig({ mode, include_settings, bundle })
      const summary = [
        mode === 'replace' ? `已删除原有设备 ${res.deleted} 台` : '',
        `已导入 ${res.created} 台设备`,
        res.settings_updated ? '已恢复全局设置' : '',
        res.failed.length > 0 ? `${res.failed.length} 台失败` : '',
      ].filter(Boolean).join('，')
      setImportResult({ summary, failed: res.failed })
      onConfigImported?.(summary)
    } catch (err) {
      setImportError(`导入出错：${errorMessage(err)}。请核对当前配置后再试。`)
    } finally {
      setImportDraft(null)
      setImportBusy(false)
    }
  }

  useEffect(() => {
    const addr = splitLegacyUpstream(gbSettings)
    setUpstreamHost(addr.host)
    setUpstreamPort(addr.port)
    setPlatformId(gbSettings.platform_id || DEFAULT_GB_PLATFORM_ID)
    setDomain(gbSettings.domain)
    setPassword(gbSettings.password)
    setTransport(gbSettings.transport === 'tcp' ? 'tcp' : 'udp')
    setMediaPortMin(gbSettings.media_port_min ? String(gbSettings.media_port_min) : '')
    setMediaPortMax(gbSettings.media_port_max ? String(gbSettings.media_port_max) : '')
  }, [gbSettings])

  // MCP state
  const [mcpBusy, setMcpBusy] = useState('')
  const [mcpError, setMcpError] = useState('')
  const [showToken, setShowToken] = useState(false)

  const mcpEnabled = mcpInfo?.data?.enabled === true
  const mcpAuthEnabled = mcpInfo?.data?.auth_enabled !== false
  const mcpEndpoint = mcpInfo?.data?.endpoint || '/mcp'
  const mcpToken = mcpInfo?.data?.token || ''
  const fullEndpoint = mcpEndpoint.startsWith('http')
    ? mcpEndpoint
    : `${buildOrigin(platformSettings.ip)}${mcpEndpoint}`
  const cliCommand = `videosim mcp --endpoint ${fullEndpoint}`
  const maskedToken = mcpToken
    ? `${mcpToken.slice(0, 6)}${'•'.repeat(Math.max(8, Math.min(20, mcpToken.length - 10)))}${mcpToken.slice(-4)}`
    : ''

  const matchedNic = interfaces.some(iface => iface.ip === ip.trim()) ? ip.trim() : ''

  async function savePlatform(event: FormEvent) {
    event.preventDefault()
    if (platformBusy) return
    setPlatformError('')
    setPlatformBusy(true)
    try {
      const saved = await api.savePlatformSettings({ ip: ip.trim() })
      onPlatformSaved(saved)
    } catch (err) {
      setPlatformError(errorMessage(err))
    } finally {
      setPlatformBusy(false)
    }
  }

  async function saveGb(event: FormEvent) {
    event.preventDefault()
    if (gbBusy) return
    setGbError('')
    const host = upstreamHost.trim()
    const portNum = upstreamPort.trim() ? Number(upstreamPort.trim()) : DEFAULT_GB_PORT
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
      setGbError('端口须在 1–65535 之间')
      return
    }
    const minPort = mediaPortMin.trim() ? Number(mediaPortMin.trim()) : 0
    const maxPort = mediaPortMax.trim() ? Number(mediaPortMax.trim()) : 0
    if ((minPort !== 0 || maxPort !== 0) && (!Number.isInteger(minPort) || !Number.isInteger(maxPort) || minPort < 1024 || maxPort > 65535 || maxPort < minPort)) {
      setGbError('媒体端口范围须留空，或满足 1024 <= 起始 <= 结束 <= 65535')
      return
    }
    setGbBusy(true)
    try {
      const saved = await api.saveGbSettings({
        upstream_host: host,
        upstream_port: portNum,
        upstream: host ? `${host}:${portNum}` : '',
        platform_id: platformId.trim() || DEFAULT_GB_PLATFORM_ID,
        domain: domain.trim(),
        password: password.trim(),
        transport,
        media_port_min: minPort,
        media_port_max: maxPort,
      })
      onGbSaved(saved)
    } catch (err) {
      setGbError(errorMessage(err))
    } finally {
      setGbBusy(false)
    }
  }

  async function toggleMcp(next: boolean) {
    if (mcpBusy) return
    setMcpError('')
    setMcpBusy(next ? 'enable' : 'disable')
    try {
      const saved = await api.updateMcpSettings({ enabled: next, auth_enabled: mcpAuthEnabled })
      onMcpUpdated(saved, next ? '已开启 MCP' : '已关闭 MCP')
    } catch (err) {
      setMcpError(errorMessage(err))
    } finally {
      setMcpBusy('')
    }
  }

  async function toggleMcpAuth(next: boolean) {
    if (mcpBusy) return
    setMcpError('')
    setMcpBusy(next ? 'auth-on' : 'auth-off')
    try {
      const saved = await api.updateMcpSettings({ enabled: mcpEnabled, auth_enabled: next })
      onMcpUpdated(saved, next ? '已开启 MCP Token 鉴权' : '已关闭 MCP Token 鉴权')
    } catch (err) {
      setMcpError(errorMessage(err))
    } finally {
      setMcpBusy('')
    }
  }

  async function regenerateToken() {
    if (mcpBusy) return
    setMcpError('')
    setMcpBusy('regen')
    try {
      const saved = await api.updateMcpSettings({
        enabled: true,
        auth_enabled: true,
        regenerate_token: true,
      })
      setShowToken(true)
      onMcpUpdated(saved, '已重置 MCP 令牌')
    } catch (err) {
      setMcpError(errorMessage(err))
    } finally {
      setMcpBusy('')
    }
  }

  return (
    <div className="page-scroll">
      <div className="settings-grid">
      <div className="settings-col">
        <form className="settings-section" onSubmit={savePlatform} noValidate>
          <h2 className="settings-section-title">平台地址</h2>
          <div className="settings-group">
            <div className="settings-row">
              <label htmlFor="settings-nic-select" className="settings-row-label">
                网卡地址
              </label>
              <div className="settings-row-control">
                <select
                  id="settings-nic-select"
                  className="mono"
                  disabled={platformBusy || loadingNics}
                  value={matchedNic}
                  onChange={e => {
                    if (e.target.value) {
                      setIp(e.target.value)
                      if (platformError) setPlatformError('')
                    }
                  }}
                >
                  <option value="">
                    {interfaces.length > 0 ? '从网卡选择' : '读取中…'}
                  </option>
                  {interfaces.map(iface => (
                    <option key={`${iface.name}-${iface.ip}`} value={iface.ip}>
                      {iface.ip} ({iface.name})
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn-icon sm"
                  aria-label="刷新网卡"
                  disabled={loadingNics}
                  onClick={loadInterfaces}
                >
                  <RefreshCw size={14} className={loadingNics ? 'spin' : undefined} />
                </button>
              </div>
            </div>

            <div className="settings-row">
              <label htmlFor="settings-platform-ip" className="settings-row-label">
                IP / 主机名
              </label>
              <div className="settings-row-control">
                <input
                  id="settings-platform-ip"
                  type="text"
                  spellCheck={false}
                  className="mono"
                  disabled={platformBusy}
                  value={ip}
                  placeholder="127.0.0.1"
                  onChange={e => {
                    setIp(e.target.value)
                    if (platformError) setPlatformError('')
                  }}
                />
                {ip.trim() && (
                  <button
                    type="button"
                    className="btn-icon sm"
                    aria-label="重置"
                    disabled={platformBusy}
                    onClick={() => setIp('')}
                  >
                    <RotateCcw size={14} />
                  </button>
                )}
              </div>
            </div>

            {platformError && (
              <div className="settings-row">
                <Notice>{platformError}</Notice>
              </div>
            )}

            <div className="settings-foot">
              <button type="submit" className="btn primary sm" disabled={platformBusy}>
                <Save size={13} />
                <span>{platformBusy ? '保存中…' : '保存'}</span>
              </button>
            </div>
          </div>
        </form>

        <section className="settings-section" aria-label="MCP 服务">
          <h2 className="settings-section-title">MCP 服务</h2>
          <div className="settings-group">
            <div className="settings-row">
              <span className="settings-row-label">启用服务</span>
              <div className="settings-row-control">
                <AppleSwitch
                  checked={mcpEnabled}
                  disabled={Boolean(mcpBusy)}
                  label="启用 MCP 服务"
                  onChange={next => void toggleMcp(next)}
                />
              </div>
            </div>

            <div className="settings-row">
              <span className="settings-row-label">Token 鉴权</span>
              <div className="settings-row-control">
                {!mcpAuthEnabled && <span className="sub-tag">免鉴权</span>}
                <AppleSwitch
                  checked={mcpAuthEnabled}
                  disabled={Boolean(mcpBusy)}
                  label="启用 MCP Token 鉴权"
                  onChange={next => void toggleMcpAuth(next)}
                />
              </div>
            </div>

            {mcpError && (
              <div className="settings-row">
                <Notice>{mcpError}</Notice>
              </div>
            )}

            <div className="settings-row">
              <span className="settings-row-label">HTTP 端点</span>
              <div className="settings-row-control">
                <CopyChip value={fullEndpoint} prominent />
              </div>
            </div>

            {mcpEnabled && mcpAuthEnabled && mcpToken && (
              <div className="settings-row">
                <span className="settings-row-label">Bearer 令牌</span>
                <div className="settings-row-control">
                  <CopyChip
                    value={mcpToken}
                    display={showToken ? mcpToken : maskedToken}
                    prominent
                  />
                  <button
                    type="button"
                    className="btn-icon sm"
                    aria-label={showToken ? '隐藏' : '显示'}
                    disabled={Boolean(mcpBusy)}
                    onClick={() => setShowToken(v => !v)}
                  >
                    {showToken ? <EyeOff size={15} /> : <Eye size={15} />}
                  </button>
                  <button
                    type="button"
                    className="btn-icon sm"
                    aria-label="重置令牌"
                    disabled={Boolean(mcpBusy)}
                    onClick={() => void regenerateToken()}
                  >
                    <RefreshCw size={14} className={mcpBusy === 'regen' ? 'spin' : undefined} />
                  </button>
                </div>
              </div>
            )}

            <div className="settings-row">
              <span className="settings-row-label">Stdio 命令</span>
              <div className="settings-row-control">
                <CopyChip value={cliCommand} prominent />
              </div>
            </div>
          </div>
        </section>
      </div>

      <div className="settings-col">
        <form className="settings-section" onSubmit={saveGb} noValidate>
          <h2 className="settings-section-title">GB28181 全局上级平台</h2>
          <div className="settings-group">
            <div className="settings-row">
              <label htmlFor="settings-gb-host" className="settings-row-label">上级地址</label>
              <div className="settings-row-control">
                <input
                  id="settings-gb-host"
                  type="text"
                  spellCheck={false}
                  className="mono"
                  disabled={gbBusy}
                  value={upstreamHost}
                  placeholder="192.168.1.10"
                  onChange={e => setUpstreamHost(e.target.value)}
                />
                <input
                  aria-label="上级端口"
                  type="number"
                  min={1}
                  max={65535}
                  step={1}
                  className="mono"
                  style={{ width: 96, flexShrink: 0 }}
                  disabled={gbBusy}
                  value={upstreamPort}
                  placeholder={String(DEFAULT_GB_PORT)}
                  onChange={e => setUpstreamPort(e.target.value)}
                />
              </div>
            </div>

            <div className="settings-row">
              <label htmlFor="settings-gb-platform" className="settings-row-label">
                服务器 SIP 编号
              </label>
              <div className="settings-row-control">
                <input
                  id="settings-gb-platform"
                  type="text"
                  inputMode="numeric"
                  maxLength={20}
                  spellCheck={false}
                  className="mono"
                  disabled={gbBusy}
                  value={platformId}
                  placeholder={DEFAULT_GB_PLATFORM_ID}
                  onChange={e => setPlatformId(e.target.value.replace(/\D/g, '').slice(0, 20))}
                />
                <span className={`char-count${platformId.length === 20 ? ' valid' : ''}`}>
                  {platformId.length}/20
                </span>
              </div>
            </div>

            <div className="settings-row">
              <label htmlFor="settings-gb-domain" className="settings-row-label">SIP 域</label>
              <div className="settings-row-control">
                <input
                  id="settings-gb-domain"
                  type="text"
                  inputMode="numeric"
                  maxLength={10}
                  spellCheck={false}
                  className="mono"
                  disabled={gbBusy}
                  value={domain}
                  placeholder={platformId.length >= 10 ? platformId.slice(0, 10) : '3402000000'}
                  onChange={e => setDomain(e.target.value.replace(/\D/g, '').slice(0, 10))}
                />
              </div>
            </div>

            <div className="settings-row">
              <label htmlFor="settings-gb-pass" className="settings-row-label">SIP 密码</label>
              <div className="settings-row-control">
                <input
                  id="settings-gb-pass"
                  type={showPass ? 'text' : 'password'}
                  autoComplete="new-password"
                  disabled={gbBusy}
                  value={password}
                  placeholder="可选"
                  onChange={e => setPassword(e.target.value)}
                />
                <button
                  type="button"
                  className="btn-icon sm"
                  aria-label={showPass ? '隐藏' : '显示'}
                  onClick={() => setShowPass(v => !v)}
                >
                  {showPass ? <EyeOff size={15} /> : <Eye size={15} />}
                </button>
              </div>
            </div>

            <div className="settings-row">
              <span className="settings-row-label">默认协议</span>
              <div className="settings-row-control">
                <SegmentedControl
                  ariaLabel="默认连接协议"
                  disabled={gbBusy}
                  value={transport}
                  onChange={setTransport}
                  options={[
                    { value: 'udp', label: 'UDP' },
                    { value: 'tcp', label: 'TCP' },
                  ]}
                />
              </div>
            </div>

            <div className="settings-row">
              <label htmlFor="settings-gb-port-min" className="settings-row-label">媒体端口段</label>
              <div className="settings-row-control">
                <input
                  id="settings-gb-port-min"
                  aria-label="媒体起始端口"
                  type="number"
                  min={1024}
                  max={65535}
                  step={1}
                  className="mono"
                  disabled={gbBusy}
                  value={mediaPortMin}
                  placeholder="起始 (可选)"
                  onChange={e => setMediaPortMin(e.target.value)}
                />
                <span className="cell-muted">–</span>
                <input
                  aria-label="媒体结束端口"
                  type="number"
                  min={1024}
                  max={65535}
                  step={1}
                  className="mono"
                  disabled={gbBusy}
                  value={mediaPortMax}
                  placeholder="结束 (可选)"
                  onChange={e => setMediaPortMax(e.target.value)}
                />
              </div>
            </div>

            {gbError && (
              <div className="settings-row">
                <Notice>{gbError}</Notice>
              </div>
            )}

            <div className="settings-foot">
              <button type="submit" className="btn primary sm" disabled={gbBusy}>
                <Save size={13} />
                <span>{gbBusy ? '保存中…' : '保存'}</span>
              </button>
            </div>
          </div>
        </form>
      </div>

      {/* Config Backup & Restore */}
      <div className="settings-section">
        <div className="settings-section-head">
          <h2>配置备份与恢复</h2>
          <p className="settings-hint">用 JSON 备份设备和全局设置。导入前可预览影响。</p>
        </div>
        <div className="settings-card">
          <div className="settings-row">
            <span className="settings-row-label">导出配置</span>
            <div className="settings-row-control">
              <button
                type="button"
                className="btn secondary sm"
                disabled={exportBusy}
                onClick={() => void handleExportConfig()}
              >
                <Download size={13} />
                <span>{exportBusy ? '导出中…' : '导出 JSON 场景包'}</span>
              </button>
            </div>
          </div>

          {exportError && (
            <div className="settings-row">
              <Notice>{exportError}</Notice>
            </div>
          )}

          <div className="settings-row">
            <span className="settings-row-label">导入模式</span>
            <div className="settings-row-control">
              <SegmentedControl
                ariaLabel="导入模式"
                disabled={importPending}
                value={importMode}
                onChange={v => setImportMode(v === 'replace' ? 'replace' : 'merge')}
                options={[
                  { value: 'merge', label: '追加合并' },
                  { value: 'replace', label: '清空覆盖' },
                ]}
              />
            </div>
          </div>

          <div className="settings-row">
            <span className="settings-row-label">同时恢复全局设置</span>
            <div className="settings-row-control">
              <AppleSwitch
                checked={importSettings}
                disabled={importPending}
                label="同时恢复全局设置"
                onChange={setImportSettings}
              />
            </div>
          </div>

          <div className="settings-row">
            <span className="settings-row-label">导入文件</span>
            <div className="settings-row-control">
              <input
                ref={importFileRef}
                type="file"
                accept=".json,application/json"
                hidden
                onChange={e => void handleImportFile(e)}
              />
              <button
                type="button"
                className="btn primary sm"
                disabled={importPending}
                aria-haspopup="dialog"
                onClick={() => importFileRef.current?.click()}
              >
                <Upload size={13} />
                <span>{importReading ? '读取中…' : '选择 JSON 文件'}</span>
              </button>
            </div>
          </div>

          {importError && (
            <div className="settings-row">
              <Notice>{importError}</Notice>
            </div>
          )}

          {importResult && (
            <div className="settings-row">
              <Notice tone={importResult.failed.length > 0 ? 'error' : 'info'}>{importResult.summary}</Notice>
            </div>
          )}
          {importResult && importResult.failed.length > 0 && (
            <div className="settings-row">
              <details style={{ minWidth: 0, overflowWrap: 'anywhere', fontSize: 13 }}>
                <summary>查看失败详情</summary>
                <ul>
                  {importResult.failed.map(({ id, name, error }) => (
                    <li key={id}>{id} {name}：{error}</li>
                  ))}
                </ul>
              </details>
            </div>
          )}
        </div>
      </div>
    </div>
    {importDraft && (
      <Modal title="确认导入配置" onClose={() => setImportDraft(null)} busy={importBusy} size="sm">
        <div className="modal-body" style={{ fontSize: 13, overflowWrap: 'anywhere' }}>
          <div>文件：{importDraft.fileName}</div>
          <div>
            模式：{importReplaces ? '清空覆盖' : '追加合并'}，文件含 {importDraft.bundle.devices.length} 台设备
          </div>
          {importReplaces ? (
            <Notice>
              {importDraft.bundle.devices.length === 0
                ? '文件没有设备。确认后将停止并删除所有现有设备。'
                : '将停止并删除所有现有设备，再导入文件中的设备。'}
            </Notice>
          ) : <div>保留现有设备，新增文件中的设备。</div>}
          <div>
            {importDraft.include_settings && settingsToRestore
              ? `覆盖全局设置：${settingsToRestore}。`
              : '保留当前全局设置。'}
          </div>
        </div>
        <footer className="modal-foot">
          <button
            type="button"
            className="btn secondary"
            data-autofocus
            disabled={importBusy}
            onClick={() => setImportDraft(null)}
          >
            取消
          </button>
          <button
            type="button"
            className={`btn ${importReplaces ? 'danger-solid' : 'primary'}`}
            disabled={importBusy}
            onClick={() => void confirmImport()}
          >
            {importBusy ? '导入中…' : importReplaces ? '确认覆盖导入' : '确认追加导入'}
          </button>
        </footer>
      </Modal>
    )}
    </div>
  )
}
