import { type FormEvent, useState } from 'react'
import { Eye, EyeOff, Save } from 'lucide-react'
import { api, errorMessage, type GbSettings } from '../api'
import { Modal, Notice } from './ui'

interface GbSettingsModalProps {
  initial: GbSettings
  onClose: () => void
  onSaved: (saved: GbSettings) => void
}

export function GbSettingsModal({ initial, onClose, onSaved }: GbSettingsModalProps) {
  const [upstream, setUpstream] = useState(initial.upstream)
  const [platformId, setPlatformId] = useState(initial.platform_id)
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
    setBusy(true)
    try {
      const saved = await api.saveGbSettings({
        upstream: upstream.trim(),
        platform_id: platformId.trim(),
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
          <div className="field">
            <label htmlFor="gb-upstream">上级国标地址 (IP:端口)</label>
            <input
              id="gb-upstream"
              data-autofocus
              type="text"
              spellCheck={false}
              className="mono"
              disabled={busy}
              value={upstream}
              placeholder="例如 192.168.1.10:5060"
              onChange={e => setUpstream(e.target.value)}
            />
          </div>

          <div className="field">
            <div className="field-label-row">
              <label htmlFor="gb-platform">上级平台编码</label>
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
              placeholder="34020000002000000001"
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
