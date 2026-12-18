import { type FormEvent, useEffect, useState } from 'react'
import { Snowflake, Wifi, WifiOff, Zap } from 'lucide-react'
import { api, errorMessage, type NetFaultProfile } from '../api'
import { AppleSwitch, Notice, StatusBadge } from './ui'

interface FaultControlCardProps {
  deviceId: string
  running: boolean
  current?: NetFaultProfile
  faultActive?: boolean
  onNotify: (text: string, tone?: 'success' | 'error') => void
  onApplied: () => void
}

interface FaultPreset {
  id: string
  label: string
  hint: string
  payload: Record<string, unknown>
}

const FAULT_PRESETS: FaultPreset[] = [
  {
    id: 'normal',
    label: '恢复正常',
    hint: '关闭所有弱网与丢包',
    payload: {
      enabled: false,
      packet_loss_pct: 0,
      burst_loss_len: 1,
      delay_ms: 0,
      jitter_ms: 0,
      drop_keyframes: false,
      corrupt_pct: 0,
      freeze_ms: 0,
    },
  },
  {
    id: 'mild',
    label: '轻度弱网',
    hint: '3% 丢包 · 80ms 延迟 · 30ms 抖动',
    payload: {
      enabled: true,
      packet_loss_pct: 3,
      burst_loss_len: 2,
      delay_ms: 80,
      jitter_ms: 30,
      drop_keyframes: false,
      corrupt_pct: 0,
      freeze_ms: 0,
    },
  },
  {
    id: '3g',
    label: '3G 弱网',
    hint: '8% 突发丢包 · 220ms 延迟 · 80ms 抖动',
    payload: {
      enabled: true,
      packet_loss_pct: 8,
      burst_loss_len: 3,
      delay_ms: 220,
      jitter_ms: 80,
      drop_keyframes: false,
      corrupt_pct: 0,
      freeze_ms: 0,
    },
  },
  {
    id: 'heavy',
    label: '高丢包花屏',
    hint: '20% 突发丢包 · 1.5% 载荷损坏',
    payload: {
      enabled: true,
      packet_loss_pct: 20,
      burst_loss_len: 4,
      delay_ms: 100,
      jitter_ms: 50,
      drop_keyframes: false,
      corrupt_pct: 1.5,
      freeze_ms: 0,
    },
  },
  {
    id: 'drop_idr',
    label: '丢关键帧 (IDR)',
    hint: '丢弃所有 I 帧测试解码恢复',
    payload: {
      enabled: true,
      packet_loss_pct: 0,
      burst_loss_len: 1,
      delay_ms: 0,
      jitter_ms: 0,
      drop_keyframes: true,
      corrupt_pct: 0,
      freeze_ms: 0,
    },
  },
]

export function FaultControlCard({
  deviceId,
  running,
  current,
  faultActive,
  onNotify,
  onApplied,
}: FaultControlCardProps) {
  const [enabled, setEnabled] = useState(current?.enabled ?? false)
  const [packetLoss, setPacketLoss] = useState(current?.packet_loss_pct ?? 0)
  const [burstLen, setBurstLen] = useState(Math.max(1, current?.burst_loss_len ?? 1))
  const [delayMs, setDelayMs] = useState(current?.delay_ms ?? 0)
  const [jitterMs, setJitterMs] = useState(current?.jitter_ms ?? 0)
  const [dropKeyframes, setDropKeyframes] = useState(current?.drop_keyframes ?? false)
  const [corruptPct, setCorruptPct] = useState(current?.corrupt_pct ?? 0)
  const [freezeMs, setFreezeMs] = useState(5000)
  const [busy, setBusy] = useState('')
  const [error, setError] = useState('')

  useEffect(() => {
    if (!current) return
    setEnabled(Boolean(current.enabled))
    setPacketLoss(Number(current.packet_loss_pct ?? 0))
    setBurstLen(Math.max(1, Number(current.burst_loss_len ?? 1)))
    setDelayMs(Number(current.delay_ms ?? 0))
    setJitterMs(Number(current.jitter_ms ?? 0))
    setDropKeyframes(Boolean(current.drop_keyframes))
    setCorruptPct(Number(current.corrupt_pct ?? 0))
  }, [
    current?.enabled,
    current?.packet_loss_pct,
    current?.burst_loss_len,
    current?.delay_ms,
    current?.jitter_ms,
    current?.drop_keyframes,
    current?.corrupt_pct,
  ])

  async function applyPayload(tag: string, payload: Record<string, unknown>, message: string) {
    if (!running || busy) return
    setError('')
    setBusy(tag)
    try {
      await api.action(deviceId, 'set_fault_profile', payload)
      onNotify(message)
      onApplied()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy('')
    }
  }

  function handleSubmit(event: FormEvent) {
    event.preventDefault()
    void applyPayload(
      'custom',
      {
        enabled,
        packet_loss_pct: Math.max(0, Math.min(50, Number(packetLoss) || 0)),
        burst_loss_len: Math.max(1, Math.min(20, Math.round(Number(burstLen) || 1))),
        delay_ms: Math.max(0, Math.min(5000, Math.round(Number(delayMs) || 0))),
        jitter_ms: Math.max(0, Math.min(1000, Math.round(Number(jitterMs) || 0))),
        drop_keyframes: dropKeyframes,
        corrupt_pct: Math.max(0, Math.min(20, Number(corruptPct) || 0)),
      },
      enabled ? '已更新弱网故障参数' : '已关闭弱网故障注入',
    )
  }

  return (
    <section className="card">
      <div className="card-head">
        <h2 className="card-title">
          {faultActive ? <WifiOff size={15} style={{ color: 'var(--orange)' }} /> : <Wifi size={15} style={{ color: 'var(--accent)' }} />}
          <span>弱网与故障注入</span>
        </h2>
        <StatusBadge
          tone={faultActive ? 'warning' : 'good'}
          label={faultActive ? '注入生效中' : '网络正常'}
          pulse={faultActive}
        />
      </div>

      <div className="card-body">
        {!running && (
          <p className="empty-inline" style={{ marginBottom: 12 }}>
            设备启动后可实时热注入丢包、延迟、抖动、花屏或冻屏，无需重启推流。
          </p>
        )}

        <div className="fault-presets" role="group" aria-label="弱网场景预设">
          {FAULT_PRESETS.map(preset => (
            <button
              key={preset.id}
              type="button"
              className={`fault-preset-btn${preset.id === 'normal' ? ' normal' : ''}`}
              disabled={!running || Boolean(busy)}
              title={preset.hint}
              onClick={() => void applyPayload(preset.id, preset.payload, `已切换弱网预设：${preset.label}`)}
            >
              <span className="fault-preset-name">{busy === preset.id ? '应用中…' : preset.label}</span>
              <span className="fault-preset-hint">{preset.hint}</span>
            </button>
          ))}
          <button
            type="button"
            className="fault-preset-btn freeze"
            disabled={!running || Boolean(busy)}
            title={`立即暂停发包 ${freezeMs} ms 模拟画面卡顿`}
            onClick={() => void applyPayload('freeze', { enabled: true, freeze_ms: Math.max(500, Math.min(60000, freezeMs)) }, `已触发卡顿冻屏 ${freezeMs} ms`)}
          >
            <span className="fault-preset-name">
              <Snowflake size={12} style={{ verticalAlign: '-1px', marginRight: 4 }} />
              {busy === 'freeze' ? '触发中…' : `冻屏 ${(freezeMs / 1000).toFixed(1).replace(/\.0$/, '')}s`}
            </span>
            <span className="fault-preset-hint">一次性暂停推流模拟卡顿</span>
          </button>
        </div>

        <form className="fault-form" onSubmit={handleSubmit} noValidate>
          <div className="switch-row">
            <span>启用自定义弱网注入</span>
            <AppleSwitch
              checked={enabled}
              disabled={!running || Boolean(busy)}
              label="启用弱网注入"
              onChange={setEnabled}
            />
          </div>

          <div className="fault-slider-grid">
            <label className="fault-field">
              <div className="fault-field-head">
                <span>随机丢包率</span>
                <span className="mono">{packetLoss.toFixed(1)}%</span>
              </div>
              <input
                type="range"
                min={0}
                max={50}
                step={0.5}
                disabled={!running || Boolean(busy)}
                value={packetLoss}
                onChange={e => {
                  setPacketLoss(Number(e.target.value))
                  if (Number(e.target.value) > 0) setEnabled(true)
                }}
              />
            </label>

            <label className="fault-field">
              <div className="fault-field-head">
                <span>突发丢包长度</span>
                <span className="mono">{burstLen} 包</span>
              </div>
              <input
                type="range"
                min={1}
                max={20}
                step={1}
                disabled={!running || Boolean(busy)}
                value={burstLen}
                onChange={e => setBurstLen(Number(e.target.value))}
              />
            </label>

            <label className="fault-field">
              <div className="fault-field-head">
                <span>固定发送延迟</span>
                <span className="mono">{delayMs} ms</span>
              </div>
              <input
                type="range"
                min={0}
                max={5000}
                step={20}
                disabled={!running || Boolean(busy)}
                value={delayMs}
                onChange={e => {
                  setDelayMs(Number(e.target.value))
                  if (Number(e.target.value) > 0) setEnabled(true)
                }}
              />
            </label>

            <label className="fault-field">
              <div className="fault-field-head">
                <span>随机帧间抖动</span>
                <span className="mono">{jitterMs} ms</span>
              </div>
              <input
                type="range"
                min={0}
                max={1000}
                step={10}
                disabled={!running || Boolean(busy)}
                value={jitterMs}
                onChange={e => {
                  setJitterMs(Number(e.target.value))
                  if (Number(e.target.value) > 0) setEnabled(true)
                }}
              />
            </label>

            <label className="fault-field">
              <div className="fault-field-head">
                <span>载荷比特损坏率</span>
                <span className="mono">{corruptPct.toFixed(1)}%</span>
              </div>
              <input
                type="range"
                min={0}
                max={20}
                step={0.5}
                disabled={!running || Boolean(busy)}
                value={corruptPct}
                onChange={e => {
                  setCorruptPct(Number(e.target.value))
                  if (Number(e.target.value) > 0) setEnabled(true)
                }}
              />
            </label>

            <label className="fault-field">
              <div className="fault-field-head">
                <span>冻屏时长</span>
                <span className="mono">{freezeMs} ms</span>
              </div>
              <input
                type="range"
                min={1000}
                max={30000}
                step={1000}
                disabled={!running || Boolean(busy)}
                value={freezeMs}
                onChange={e => setFreezeMs(Number(e.target.value))}
              />
            </label>
          </div>

          <div className="switch-row">
            <span>丢弃关键帧 (IDR)</span>
            <AppleSwitch
              checked={dropKeyframes}
              disabled={!running || Boolean(busy)}
              label="丢弃关键帧"
              onChange={next => {
                setDropKeyframes(next)
                if (next) setEnabled(true)
              }}
            />
          </div>

          {error && <Notice>{error}</Notice>}

          <div className="row-actions">
            <button type="submit" className="btn primary sm" disabled={!running || Boolean(busy)}>
              <Zap size={13} />
              <span>{busy === 'custom' ? '应用中…' : '应用弱网参数'}</span>
            </button>
          </div>
        </form>
      </div>
    </section>
  )
}
