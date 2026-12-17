import { type McpInfo, type Readout } from '../api'
import { CopyChip, Modal, StatusBadge } from './ui'

interface McpModalProps {
  info?: Readout<McpInfo>
  onClose: () => void
}

export function McpModal({ info, onClose }: McpModalProps) {
  const enabled = info?.data?.enabled
  const endpoint = info?.data?.endpoint || '/mcp'
  const origin = typeof window !== 'undefined' ? window.location.origin : 'http://127.0.0.1:8080'
  const fullEndpoint = endpoint.startsWith('http') ? endpoint : `${origin}${endpoint}`
  const cliCommand = `videosim mcp --endpoint ${fullEndpoint}`

  return (
    <Modal title="MCP 接入" onClose={onClose} size="sm">
      <div className="modal-body">
        <div className="mcp-status-row">
          <span>状态</span>
          <StatusBadge
            tone={enabled ? 'good' : 'muted'}
            label={enabled === true ? '已启用' : enabled === false ? '未启用' : '未知'}
          />
        </div>

        <div className="field">
          <label>HTTP 端点</label>
          <CopyChip value={fullEndpoint} prominent />
        </div>

        <div className="field">
          <label>Stdio 桥接命令</label>
          <CopyChip value={cliCommand} prominent />
        </div>

        {enabled === false && (
          <p className="field-hint">
            启动服务时设置 <code>VIDEOSIM_MCP_TOKEN</code>（至少 24 位字符）即可启用。
          </p>
        )}
      </div>
    </Modal>
  )
}
