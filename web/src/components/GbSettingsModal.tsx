import { type FormEvent, useState } from 'react'
import { Eye, EyeOff, Save } from 'lucide-react'
import {
  api,
  DEFAULT_GB_PLATFORM_ID,
  DEFAULT_GB_PORT,
  errorMessage,
  type GbSettings,
} from '../api'
import { Modal, Notice } from './ui'

interface GbSettingsModalProps {
  initial: GbSettings
  onClose: () => void
  onSaved: (saved: GbSettings) => void
}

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

export function GbSettingsModal({ initial, onClose, onSaved }: GbSettingsModalProps) {
  const initialAddr = splitLegacyUpstream(initial)
  const [upstreamHost, setUpstreamHost] = useState(initialAddr.host)
  const [upstreamPort, setUpstreamPort] = useState(initialAddr.port)
  const [platformId, setPlatformId] = useState(initial.platform_id || DEFAULT_GB_PLATFORM_ID)
  const [domain, setDomain] = useState(initial.domain)
  const [password, setPassword] = useState(initial.password)
  const [transport, setTransport] = useState<'udp' | 'tcp'>(
    initial.transport === 'tcp' ? 'tcp' : 'udp',
  )
  const [showPass, setShowPass] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (busy) return
    setError('')

    const host = upstreamHost.trim()
    const portNum = upstreamPort.trim() ? Number(upstreamPort.trim()) : DEFAULT_GB_PORT
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
      setError('上级平台端口须在 1–65535 之间')
      return
    }

    setBusy(true)
    try {
      const saved = await api.saveGbSettings({
        upstream_host: host,
        upstream_port: portNum,
        upstream: host ? `${host}:${portNum}` : '',
        platform_id: platformId.trim() || DEFAULT_GB_PLATFORM_ID,
        domain: domain.trim(),
        password: password.trim(),
        transport,
      })
      onSaved(saved)
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Modal title="GB28181 全局上级平台设置" onClose={onClose} busy={busy}>
      <form onSubmit={submit} noValidate>
        <div className="modal-body">
          <div className="field-row-host-port">
            <div className="field">
              <label htmlFor="gb-upstream-host">上级平台地址</label>
              <input
                id="gb-upstream-host"
                data-autofocus
                type="text"
                spellCheck={false}
                className="mono"
                disabled={busy}
                value={upstreamHost}
                placeholder="例如 192.168.1.10"
                onChange={e => setUpstreamHost(e.target.value)}
              />
            </div>

            <div className="field">
              <label htmlFor="gb-upstream-port">上级平台端口</label>
              <input
                id="gb-upstream-port"
                type="number"
                min={1}
                max={65535}
                step={1}
                className="mono"
                disabled={busy}
                value={upstreamPort}
                placeholder={String(DEFAULT_GB_PORT)}
                onChange={e => setUpstreamPort(e.target.value)}
              />
            </div>
          </div>

          <div className="field">
            <div className="field-label-row">
              <label htmlFor="gb-platform">服务器 SIP 编号</label>
              <span className={`char-count${platformId.length === 20 ? ' valid' : ''}`}>
                {platformId.length}/20
              </span>
            </div>
            <input
              id="gb-platform"
              type="text"
              inputMode="numeric"
              maxLength={20}
              spellCheck={false}
              className="mono"
              disabled={busy}
              value={platformId}
              placeholder={DEFAULT_GB_PLATFORM_ID}
              onChange={e => setPlatformId(e.target.value.replace(/\D/g, '').slice(0, 20))}
            />
          </div>

          <div className="field-row-2">
            <div className="field">
              <label htmlFor="gb-domain">SIP 域 (10 位)</label>
              <input
                id="gb-domain"
                type="text"
                inputMode="numeric"
                maxLength={10}
                spellCheck={false}
                className="mono"
                disabled={busy}
                value={domain}
                placeholder={platformId.length >= 10 ? platformId.slice(0, 10) : '留空取前 10 位'}
                onChange={e => setDomain(e.target.value.replace(/\D/g, '').slice(0, 10))}
              />
            </div>

            <div className="field">
              <label htmlFor="gb-password">SIP 密码</label>
              <div className="input-with-action">
                <input
                  id="gb-password"
                  type={showPass ? 'text' : 'password'}
                  autoComplete="new-password"
                  disabled={busy}
                  value={password}
                  placeholder="可选"
                  onChange={e => setPassword(e.target.value)}
                />
                <button
                  type="button"
                  className="btn-icon sm"
                  aria-label={showPass ? '隐藏密码' : '显示密码'}
                  onClick={() => setShowPass(prev => !prev)}
                >
                  {showPass ? <EyeOff size={15} /> : <Eye size={15} />}
                </button>
              </div>
            </div>
          </div>

          <div className="field">
            <label>默认连接协议</label>
            <div className="seg-group" role="radiogroup" aria-label="默认连接协议">
              {(['udp', 'tcp'] as const).map(proto => (
                <button
                  key={proto}
                  type="button"
                  role="radio"
                  aria-checked={transport === proto}
                  disabled={busy}
                  className={`seg-btn${transport === proto ? ' active' : ''}`}
                  onClick={() => setTransport(proto)}
                >
                  {proto.toUpperCase()}
                </button>
              ))}
            </div>
          </div>

          {error && <Notice>{error}</Notice>}
        </div>

        <footer className="modal-foot">
          <button type="button" className="btn secondary" disabled={busy} onClick={onClose}>
            取消
          </button>
          <button type="submit" className="btn primary" disabled={busy}>
            <Save size={14} />
            <span>{busy ? '保存中…' : '保存设置'}</span>
          </button>
        </footer>
      </form>
    </Modal>
  )
}
