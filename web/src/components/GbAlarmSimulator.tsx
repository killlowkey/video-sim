import { type FormEvent, useState } from 'react'
import { BellRing, Send } from 'lucide-react'
import { api, errorMessage, isObject } from '../api'
import { Notice, StatusBadge } from './ui'

const VIDEO_ALARMS = {
  manual_video: '人工视频报警',
  motion_detection: '移动侦测',
  object_left: '遗留物检测',
  object_removed: '物体移除检测',
  tripwire: '绊线检测',
  intrusion: '入侵检测（进入）',
  wrong_way: '逆行检测',
  loitering: '徘徊检测',
  flow_count: '流量统计',
  crowd_density: '密度检测',
  video_anomaly: '视频异常',
  fast_movement: '快速移动',
}
const DEVICE_ALARMS = { disk_failure: '磁盘故障', fan_failure: '风扇故障' }
const ALARM_NAMES: Record<string, string> = { ...VIDEO_ALARMS, ...DEVICE_ALARMS }

interface GbAlarmSimulatorProps {
  deviceId: string
  registered: boolean
  starting: boolean
  channels: { number: number; label: string; endpoint?: string; online?: boolean }[]
  history: unknown
  onSent: () => void
  onNotify: (text: string) => void
}

export function GbAlarmSimulator({ deviceId, registered, starting, channels, history, onSent, onNotify }: GbAlarmSimulatorProps) {
  const [eventType, setEventType] = useState('motion_detection')
  const [channel, setChannel] = useState(1)
  const [priority, setPriority] = useState(2)
  const [description, setDescription] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const selected = channels[channel - 1] ?? channels[0]
  const canSend = registered && selected && selected.online !== false && !busy
  const alarms = Array.isArray(history) ? history.filter(isObject) : []

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!canSend || !selected) return
    setError('')
    setBusy(true)
    try {
      await api.action(deviceId, 'trigger_gb_alarm', {
        channel: selected.number,
        event_type: eventType,
        priority,
        ...(description.trim() ? { description: description.trim() } : {}),
      })
      onNotify('已发送国标报警，回执请看最近上报')
      onSent()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="detail-grid">
      <form className="card" onSubmit={submit}>
        <div className="card-head">
          <h2 className="card-title"><BellRing size={15} />国标报警上报</h2>
          <StatusBadge tone={registered ? 'good' : 'muted'} label={registered ? '已注册' : '未注册'} />
        </div>
        <div className="card-subbar">通过 SIP MESSAGE 向设备当前注册的上级平台发送报警。</div>
        <div className="card-body action-list">
          <div className="field-row-2">
            <div className="field">
              <label htmlFor="gb-alarm-channel">报警通道</label>
              <select id="gb-alarm-channel" value={selected?.number ?? ''} onChange={e => setChannel(Number(e.target.value))} disabled={busy}>
                {channels.map(ch => (
                  <option key={ch.number} value={ch.number}>
                    {ch.label}{ch.endpoint ? ` · ${ch.endpoint}` : ''}{ch.online === false ? '（离线）' : ''}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="gb-alarm-event">事件类型</label>
              <select id="gb-alarm-event" value={eventType} onChange={e => setEventType(e.target.value)} disabled={busy}>
                <optgroup label="视频报警">
                  {Object.entries(VIDEO_ALARMS).map(([key, name]) => <option key={key} value={key}>{name}</option>)}
                </optgroup>
                <optgroup label="设备故障">
                  {Object.entries(DEVICE_ALARMS).map(([key, name]) => <option key={key} value={key}>{name}</option>)}
                </optgroup>
              </select>
            </div>
          </div>
          <div className="field-row-2">
            <div className="field">
              <label htmlFor="gb-alarm-priority">报警级别</label>
              <select id="gb-alarm-priority" value={priority} onChange={e => setPriority(Number(e.target.value))} disabled={busy}>
                <option value={1}>1（最高）</option><option value={2}>2</option><option value={3}>3</option><option value={4}>4（最低）</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="gb-alarm-description">描述（选填）</label>
              <input id="gb-alarm-description" type="text" value={description} maxLength={128} onChange={e => setDescription(e.target.value)} disabled={busy} />
            </div>
          </div>
          {!registered && <Notice tone="info">{starting ? '正在等待上级平台注册，注册成功后即可发送。' : '请先启动设备并连接上级平台。'}</Notice>}
          {registered && selected?.online === false && <Notice tone="info">所选通道已离线，请选择在线通道。</Notice>}
          {error && <Notice>{error}</Notice>}
        </div>
        <div className="card-foot">
          <button type="submit" className="btn primary sm" disabled={!canSend}><Send size={14} />{busy ? '发送中…' : '发送报警'}</button>
        </div>
      </form>
      <section className="card">
        <div className="card-head"><h2 className="card-title">最近上报</h2></div>
        <div className="card-subbar">保留最近 16 条。部分平台只返回 SIP 应答。</div>
        <div className="card-body">
          {alarms.length === 0 && <p className="empty-inline">还没有发送过报警</p>}
          {alarms.map(alarm => (
            <div key={String(alarm.sn)} className="event-history-row">
              <strong>{ALARM_NAMES[String(alarm.event_type)] ?? String(alarm.event_type)}</strong>
              <span>通道 {String(alarm.channel)}</span>
              <span className="sub-tag mono">SN {String(alarm.sn)}</span>
              <span className="event-history-meta">{String(alarm.alarm_time).replace('T', ' ')} UTC</span>
              <span>{typeof alarm.sip_status === 'number' ? `SIP ${alarm.sip_status}` : '无 SIP 回执'}</span>
              {alarm.platform_result === 'OK' && <StatusBadge tone="good" label="平台已确认" />}
              {alarm.platform_result === 'ERROR' && <StatusBadge tone="warning" label="平台处理失败" />}
            </div>
          ))}
        </div>
      </section>
    </div>
  )
}
