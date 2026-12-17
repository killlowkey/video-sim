import { type FormEvent, useState } from 'react'
import { Globe, RotateCcw, Save } from 'lucide-react'
import { api, errorMessage, type PlatformSettings } from '../api'
import { Modal, Notice } from './ui'

interface PlatformSettingsModalProps {
  initial: PlatformSettings
  onClose: () => void
  onSaved: (saved: PlatformSettings) => void
}

export function PlatformSettingsModal({ initial, onClose, onSaved }: PlatformSettingsModalProps) {
  const [ip, setIp] = useState(initial.ip || '')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  const currentHost = typeof window !== 'undefined' ? window.location.hostname : ''

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setError('')
    setBusy(true)
    try {
      const saved = await api.savePlatformSettings({ ip: ip.trim() })
      onSaved(saved)
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal title="平台地址设置" onClose={onClose} busy={busy} size="sm">
      <form onSubmit={submit} noValidate>
        <div className="modal-body">
          <div className="field">
            <div className="field-label-row">
              <label htmlFor="platform-ip-input">平台 IP / 主机地址</label>
              {currentHost && (
                <button
                  type="button"
                  className="mini-chip"
                  disabled={busy}
                  onClick={() => {
                    setIp(currentHost)
                    setError('')
                  }}
                >
                  使用当前 ({currentHost})
                </button>
              )}
            </div>
            <div className="input-with-action">
              <input
                id="platform-ip-input"
                data-autofocus
                type="text"
                spellCheck={false}
                className="mono"
                disabled={busy}
                value={ip}
                placeholder="例如 192.168.1.100（留空默认 127.0.0.1）"
                onChange={e => {
                  setIp(e.target.value)
                  if (error) setError('')
                }}
              />
              {ip.trim() && (
                <button
                  type="button"
                  className="btn ghost sm"
                  title="清空并恢复默认 127.0.0.1"
                  disabled={busy}
                  onClick={() => {
                    setIp('')
                    setError('')
                  }}
                >
                  <RotateCcw size={13} />
                </button>
              )}
            </div>
            <span className="field-hint">
              设置后，RTSP、ONVIF、ItcNetTVSDK、国标通道及 MCP 接入地址均按此地址显示，立即生效。
            </span>
          </div>

          {error && <Notice>{error}</Notice>}
        </div>

        <footer className="modal-foot">
          <button type="button" className="btn secondary" disabled={busy} onClick={onClose}>
            取消
          </button>
          <button type="submit" className="btn primary" disabled={busy}>
            {busy ? <Globe size={14} className="spin" /> : <Save size={14} />}
            <span>{busy ? '保存中…' : '保存地址'}</span>
          </button>
        </footer>
      </form>
    </Modal>
  )
}
