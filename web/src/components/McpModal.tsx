import { useState } from 'react'
import { Eye, EyeOff, Power, RefreshCw } from 'lucide-react'
import { api, errorMessage, type McpInfo, type Readout } from '../api'
import { CopyChip, Modal, Notice, StatusBadge } from './ui'

interface McpModalProps {
  info?: Readout<McpInfo>
  platformIp?: string
  onClose: () => void
  onUpdated: (info: McpInfo, message: string) => void
}

function buildOrigin(platformIp?: string): string {
  if (typeof window === 'undefined') {
    return `http://${platformIp?.trim() || '127.0.0.1'}:8080`
  }
  const host = platformIp?.trim()
  if (!host) return window.location.origin
  const port = window.location.port ? `:${window.location.port}` : ''
  return `${window.location.protocol}//${host}${port}`
}

export function McpModal({ info, platformIp, onClose, onUpdated }: McpModalProps) {
  const [busy, setBusy] = useState('')
  const [error, setError] = useState('')
  const [showToken, setShowToken] = useState(false)

  const enabled = info?.data?.enabled === true
  const endpoint = info?.data?.endpoint || '/mcp'
  const token = info?.data?.token || ''
  const origin = buildOrigin(platformIp)
  const fullEndpoint = endpoint.startsWith('http') ? endpoint : `${origin}${endpoint}`
  const cliCommand = `videosim mcp --endpoint ${fullEndpoint}`

  async function toggle(nextEnabled: boolean) {
    if (busy) return
    setError('')
    setBusy(nextEnabled ? 'enable' : 'disable')
    try {
      const saved = await api.updateMcpSettings({ enabled: nextEnabled })
      onUpdated(saved, nextEnabled ? '已开启 MCP 服务' : '已关闭 MCP 服务')
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy('')
    }
  }

  async function regenerateToken() {
    if (busy) return
    setError('')
    setBusy('regen')
    try {
      const saved = await api.updateMcpSettings({ enabled: true, regenerate_token: true })
      setShowToken(true)
      onUpdated(saved, '已重置 MCP 访问令牌')
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy('')
    }
  }

  const maskedToken = token
    ? `${token.slice(0, 6)}${'•'.repeat(Math.max(8, Math.min(20, token.length - 10)))}${token.slice(-4)}`
    : ''

  return (
    <Modal title="MCP 服务设置" onClose={onClose} busy={Boolean(busy)} size="sm">
      <div className="modal-body">
        <div className="mcp-status-row">
          <div className="mcp-status-left">
            <span>服务状态</span>
            <StatusBadge
              tone={enabled ? 'good' : 'muted'}
              label={info?.data ? (enabled ? '已开启' : '已关闭') : '未知'}
            />
          </div>
          <button
            type="button"
            className={`btn ${enabled ? 'secondary' : 'primary'} sm`}
            disabled={Boolean(busy)}
            onClick={() => void toggle(!enabled)}
          >
            <Power size={13} />
            <span>
              {busy === 'enable'
                ? '开启中…'
                : busy === 'disable'
                  ? '关闭中…'
                  : enabled
                    ? '关闭服务'
                    : '开启服务'}
            </span>
          </button>
        </div>

        {error && <Notice>{error}</Notice>}

        <div className="field">
          <label>HTTP 端点</label>
          <CopyChip value={fullEndpoint} prominent />
        </div>

        {enabled && token && (
          <div className="field">
            <div className="field-label-row">
              <label>Bearer 令牌</label>
              <div className="mcp-token-actions">
                <button
                  type="button"
                  className="mini-chip"
                  disabled={Boolean(busy)}
                  onClick={() => setShowToken(prev => !prev)}
                >
                  {showToken ? <EyeOff size={11} /> : <Eye size={11} />}
                  <span>{showToken ? '隐藏' : '显示'}</span>
                </button>
                <button
                  type="button"
                  className="mini-chip"
                  disabled={Boolean(busy)}
                  onClick={() => void regenerateToken()}
                >
                  <RefreshCw size={11} className={busy === 'regen' ? 'spin' : undefined} />
                  <span>{busy === 'regen' ? '重置中' : '重置令牌'}</span>
                </button>
              </div>
            </div>
            <CopyChip
              value={token}
              display={showToken ? token : maskedToken}
              title="复制 Bearer 令牌"
              prominent
            />
          </div>
        )}

        <div className="field">
          <label>Stdio 桥接命令</label>
          <CopyChip value={cliCommand} prominent />
        </div>

        {!enabled && (
          <p className="field-hint">
            开启后将立即启用 <code>/mcp</code> 端点并自动生成 Bearer 访问令牌，无需重启服务。
          </p>
        )}
      </div>
    </Modal>
  )
}
