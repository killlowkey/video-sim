import { type ChangeEvent, type FormEvent, useCallback, useEffect, useRef, useState } from 'react'
import { Download, Eye, EyeOff, RefreshCw, RotateCcw, Save, Upload } from 'lucide-react'
import {
  api,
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
import { AppleSwitch, CopyChip, Notice, SegmentedControl } from '../components/ui'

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
  const [importBusy, setImportBusy] = useState(false)
  const [importMode, setImportMode] = useState<'merge' | 'replace'>('merge')
  const [importSettings, setImportSettings] = useState(true)
  const [importError, setImportError] = useState('')
  const [importInfo, setImportInfo] = useState('')
  const importFileRef = useRef<HTMLInputElement>(null)

  async function handleExportConfig() {
    if (exportBusy) return
    setExportBusy(true)
    setImportError('')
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
      setImportError(errorMessage(err))
    } finally {
      setExportBusy(false)
    }
  }

  async function handleImportFile(event: ChangeEvent<HTMLInputElement>) {
    const file = event.target.files?.[0]
    event.target.value = ''
    if (!file || importBusy) return
    setImportError('')
    setImportInfo('')
    setImportBusy(true)
    try {
      const text = await file.text()
      let parsed: ConfigBundle
      try {
        parsed = JSON.parse(text) as ConfigBundle
      } catch {
        throw new Error('所选文件不是有效的 JSON 格式')
      }
      if (!parsed || typeof parsed !== 'object' || typeof parsed.version !== 'number' || !Array.isArray(parsed.devices)) {
        throw new Error('配置文件缺少 version 或 devices 字段')
      }
      const res = await api.importConfig({
        mode: importMode,
        include_settings: importSettings,
        bundle: parsed,
      })
      const summary = [
        res.deleted > 0 ? `替换原有 ${res.deleted} 台` : '',
        `导入 ${res.created} 台设备`,
        res.settings_updated ? '已同步全局设置' : '',
        res.failed.length > 0 ? `${res.failed.length} 台失败` : '',
      ].filter(Boolean).join('，')
      setImportInfo(summary)
      onConfigImported?.(summary)
    } catch (err) {
      setImportError(errorMessage(err))
    } finally {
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
          <p className="settings-hint">导出当前设备列表与全局设置为 JSON 场景包，或导入已有配置快速重建测试环境。</p>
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

          <div className="settings-row">
            <span className="settings-row-label">导入模式</span>
            <div className="settings-row-control">
              <SegmentedControl
                ariaLabel="导入模式"
                disabled={importBusy}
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
                disabled={importBusy}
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
                disabled={importBusy}
                onClick={() => importFileRef.current?.click()}
              >
                <Upload size={13} />
                <span>{importBusy ? '导入中…' : importMode === 'replace' ? '选择 JSON 并覆盖导入' : '选择 JSON 并追加导入'}</span>
              </button>
            </div>
          </div>

          {importError && (
            <div className="settings-row">
              <Notice>{importError}</Notice>
            </div>
          )}

          {importInfo && !importError && (
            <div className="settings-row">
              <span className="settings-hint">{importInfo}</span>
            </div>
          )}
        </div>
      </div>
    </div>
    </div>
  )
}
