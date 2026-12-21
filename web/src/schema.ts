import {
  type ConnectedPeer,
  DEFAULT_GB_PLATFORM_ID,
  DEFAULT_GB_PORT,
  type Device,
  type Driver,
  type GbChannelPresets,
  type GbSettings,
  type GbStreamInfo,
  isObject,
  type ItcAutoEventStatus,
  type ItcEventRecord,
  type JsonObject,
  type UniviewEventRecord,
} from './api'

export type FieldKind = 'string' | 'integer' | 'number' | 'boolean' | 'enum' | 'object' | 'array' | 'media'

export interface SchemaField {
  key: string
  label: string
  kind: FieldKind
  required: boolean
  placeholder?: string
  hint?: string
  defaultValue?: unknown
  enumValues?: string[]
  minimum?: number
  maximum?: number
  minLength?: number
  maxLength?: number
  pattern?: string
  secret?: boolean
  mono?: boolean
  section?: 'primary' | 'gb_override' | 'media'
  children?: SchemaField[]
}

export type FormValues = Record<string, unknown>
export type FormErrors = Record<string, string>

interface FieldMeta {
  label: string
  placeholder?: string
  hint?: string
  mono?: boolean
  secret?: boolean
  section?: 'primary' | 'gb_override' | 'media'
}

const FIELD_META: Record<string, FieldMeta> = {
  device_id: {
    label: '国标设备编码',
    placeholder: '34020000001320000001',
    mono: true,
    section: 'primary',
  },
  channels: {
    label: '通道数量',
    placeholder: '1',
    mono: true,
    section: 'primary',
  },
  transport: {
    label: '连接协议',
    section: 'primary',
  },
  port: {
    label: '监听端口',
    placeholder: '自动',
    mono: true,
    section: 'primary',
  },
  rtsp_port: {
    label: 'RTSP 端口',
    placeholder: '自动',
    mono: true,
    section: 'primary',
  },
  local_port: {
    label: '本地 SIP 端口',
    placeholder: '自动',
    mono: true,
    section: 'primary',
  },
  upstream_host: {
    label: '上级平台地址',
    placeholder: '192.168.1.10',
    mono: true,
    section: 'gb_override',
  },
  upstream_port: {
    label: '上级平台端口',
    placeholder: String(DEFAULT_GB_PORT),
    mono: true,
    section: 'gb_override',
  },
  upstream: {
    label: '上级平台地址',
    placeholder: '192.168.1.10:5060',
    mono: true,
    section: 'gb_override',
  },
  platform_id: {
    label: '服务器 SIP 编号',
    placeholder: DEFAULT_GB_PLATFORM_ID,
    mono: true,
    section: 'gb_override',
  },
  domain: {
    label: 'SIP 域',
    placeholder: '自动',
    mono: true,
    section: 'gb_override',
  },
  password: {
    label: '密码',
    placeholder: '可选',
    secret: true,
  },
  username: {
    label: '用户名',
    placeholder: 'admin',
    section: 'primary',
  },
  manufacturer: {
    label: '厂商',
    placeholder: 'VideoSim',
    section: 'primary',
  },
  model: {
    label: '设备型号',
    placeholder: 'IPC-ONVIF-S',
    section: 'primary',
  },
  ptz_enabled: {
    label: '启用云台控制 (PTZ)',
    section: 'primary',
  },
  media_file: {
    label: '推流文件',
    section: 'media',
  },
  fps: {
    label: '帧率 (FPS)',
    placeholder: '自动',
    mono: true,
    section: 'media',
  },
  bitrate_kbps: {
    label: '码率 (kbps)',
    placeholder: '原码率',
    mono: true,
    section: 'media',
  },
  audio_mode: {
    label: '音频模式',
    section: 'media',
  },
  channel_media: {
    label: '按通道媒体覆盖 (JSON)',
    placeholder: '[{"channel": 1, "media_file": "builtin", "fps": 25}]',
    hint: '可选 JSON 数组，按通道覆盖推流文件、帧率、码率或音频模式；留空沿用上方默认配置',
    mono: true,
    section: 'media',
  },
  sub_media_file: {
    label: '子码流文件',
    section: 'media',
  },
  sub_fps: {
    label: '子码流帧率',
    placeholder: '自动',
    mono: true,
    section: 'media',
  },
  sub_bitrate_kbps: {
    label: '子码流码率 (kbps)',
    placeholder: '自动',
    mono: true,
    section: 'media',
  },
  sub_stream: {
    label: '切换到子码流',
  },
  auth_mode: {
    label: 'RTSP 鉴权',
    section: 'primary',
  },
  max_clients: {
    label: '最大并发拉流数',
    placeholder: '128',
    mono: true,
    section: 'primary',
  },
  udp_port_min: {
    label: 'UDP 起始端口',
    placeholder: '自动',
    mono: true,
    section: 'primary',
  },
  udp_port_max: {
    label: 'UDP 结束端口',
    placeholder: '自动',
    mono: true,
    section: 'primary',
  },
  media_port_min: {
    label: '媒体起始端口',
    placeholder: '自动',
    mono: true,
    section: 'gb_override',
  },
  media_port_max: {
    label: '媒体结束端口',
    placeholder: '自动',
    mono: true,
    section: 'gb_override',
  },
  target_url: {
    label: 'RTMP 推流地址',
    placeholder: 'rtmp://127.0.0.1:1935/live/cam01',
    mono: true,
    section: 'primary',
  },
  reconnect_interval_ms: {
    label: '断线重连间隔 (ms)',
    placeholder: '3000',
    mono: true,
    section: 'primary',
  },
  reconnects: { label: '累计重连次数', mono: true },
  last_error: { label: '最近错误' },
  discovery_enabled: { label: 'WS-Discovery 局域网发现', section: 'primary' },
  snapshot_url: { label: '抓拍地址', mono: true },
  ws_discovery: { label: '局域网发现 (WS-Discovery)' },
  has_audio: { label: '音频轨道' },
  fault_active: { label: '弱网注入中' },
  enabled: { label: '启用弱网注入' },
  packet_loss_pct: { label: '随机丢包率 (%)', placeholder: '0', mono: true },
  burst_loss_len: { label: '突发丢包长度', placeholder: '1', mono: true },
  delay_ms: { label: '固定延迟 (ms)', placeholder: '0', mono: true },
  jitter_ms: { label: '发送抖动 (ms)', placeholder: '0', mono: true },
  drop_keyframes: { label: '丢弃关键帧 (IDR)' },
  corrupt_pct: { label: '载荷损坏率 (%)', placeholder: '0', mono: true },
  freeze_ms: { label: '一次性卡顿冻结 (ms)', placeholder: '0', mono: true },
  url: { label: '播放地址', mono: true },
  rtsp_url: { label: 'RTSP 播放地址', mono: true },
  xaddr: { label: 'ONVIF 服务地址', mono: true },
  local_sip: { label: '本地 SIP', mono: true },
  registration: { label: '注册状态' },
  streaming: { label: '实时推流' },
  active_streams: { label: '活跃推流数', mono: true },
  codec: { label: '视频编码' },
  ptz: { label: '云台位置', mono: true },
  label: { label: '设备标签', placeholder: '可选，最多 80 字' },
  pings: { label: 'Ping 次数', mono: true },
  uptime_ms: { label: '运行时长', mono: true },
  pan: { label: '水平位置 (-1~1)', mono: true },
  tilt: { label: '垂直位置 (-1~1)', mono: true },
  zoom: { label: '变倍 (0~1)', mono: true },
  preset: { label: '预置位名称', placeholder: 'Preset_1' },
  preset_id: { label: '预置位编号 (1–255)', placeholder: '1', mono: true },
  name: { label: '预置位名称', placeholder: 'Preset_1' },
  channel_id: { label: '通道编码', placeholder: '首通道', mono: true },
  active_preset: { label: '当前预置位', mono: true },
  device_type: { label: '设备类型', section: 'primary' },
  serial_number: { label: '序列号', placeholder: '自动', mono: true, section: 'primary' },
  sdk_url: { label: 'ItcNetTVSDK 地址', mono: true },
  api_url: { label: '宇视 API 地址', mono: true },
  mac_address: { label: 'MAC 地址', mono: true },
  active_sessions: { label: '在线会话数', mono: true },
  alarm_listeners: { label: '告警监听连接', mono: true },
  events_sent: { label: '已模拟事件数', mono: true },
  event_type: { label: '事件类型 / 命令码', placeholder: 'motion_detect 或 0x3026', mono: true },
  channel: { label: '通道号', placeholder: '1', mono: true },
  rule_name: { label: '规则名称（可选）', placeholder: '警戒区1' },
  plate_number: { label: '车牌号（可选）', placeholder: '粤A88888' },
  online: { label: '在线状态' },
  status: { label: '告警状态 (1触发/0恢复)', mono: true },
  confidence: { label: '置信度 (0~1)', placeholder: '0.95', mono: true },
  enter_count: { label: '进入人数', mono: true },
  leave_count: { label: '离开人数', mono: true },
  current_people: { label: '当前人数', mono: true },
  record_enabled: { label: '录像服务' },
  record_days: { label: '录像保留天数', mono: true },
  replay_sessions: { label: '活跃回放会话', mono: true },
  include_image: { label: '附带抓拍图' },
  face_name: { label: '比对姓名' },
  face_lib_name: { label: '人脸库名' },
  similarity: { label: '相似度 (0–100)', mono: true },
  object_type: { label: '目标类型', mono: true },
  count: { label: '连发次数', mono: true },
  interval_ms: { label: '间隔 (ms)', mono: true },
  scenario: { label: '场景预设' },
  max_count: { label: '最大次数 (0无限)', mono: true },
}

export interface ProtocolVisual {
  label: string
  tone: 'gb' | 'rtsp' | 'onvif' | 'sdk'
  defaultNamePrefix: string
}

export function protocolMeta(driverId: string, driver?: Driver): ProtocolVisual {
  const id = driverId.toLowerCase()
  if (id === 'gb28181' || id.includes('gb')) {
    return { label: 'GB28181', tone: 'gb', defaultNamePrefix: '国标摄像机' }
  }
  if (id === 'onvif' || id.includes('onvif')) {
    return { label: 'ONVIF', tone: 'onvif', defaultNamePrefix: 'ONVIF 摄像机' }
  }
  if (id === 'rtsp' || id.includes('rtsp')) {
    return { label: 'RTSP', tone: 'rtsp', defaultNamePrefix: 'RTSP 摄像机' }
  }
  if (id === 'rtmp' || id.includes('rtmp')) {
    return { label: 'RTMP', tone: 'rtsp', defaultNamePrefix: 'RTMP 推流源' }
  }
  if (id === 'uniview') {
    return { label: '宇视 Uniview', tone: 'sdk', defaultNamePrefix: '宇视设备' }
  }
  if (id === 'itc_nettv') {
    return { label: 'ItcNetTVSDK', tone: 'sdk', defaultNamePrefix: 'ITC SDK 设备' }
  }
  return {
    label: driver?.name || driverId,
    tone: 'sdk',
    defaultNamePrefix: driver?.name || '模拟设备',
  }
}

export function fieldLabel(key: string): string {
  return FIELD_META[key]?.label ?? key
}

function primarySchemaType(raw: unknown): string {
  if (typeof raw === 'string') return raw
  if (Array.isArray(raw)) {
    const nonNull = raw.find(item => typeof item === 'string' && item !== 'null')
    if (typeof nonNull === 'string') return nonNull
  }
  return 'string'
}

export function parseSchemaFields(
  schema: unknown,
  driverId?: string,
  gbGlobal?: GbSettings,
): SchemaField[] {
  if (!isObject(schema) || !isObject(schema.properties)) return []
  const requiredSet = new Set(
    Array.isArray(schema.required) ? schema.required.filter((item): item is string => typeof item === 'string') : [],
  )

  return Object.entries(schema.properties).map(([key, rawProp]): SchemaField => {
    const prop = isObject(rawProp) ? rawProp : {}
    const meta = FIELD_META[key]
    const enumValues = Array.isArray(prop.enum) ? prop.enum.map(String) : undefined
    const rawType = primarySchemaType(prop.type)

    let kind: FieldKind = 'string'
    if (key === 'media_file' || key === 'sub_media_file') {
      kind = 'media'
    } else if (enumValues?.length) {
      kind = 'enum'
    } else if (rawType === 'integer') {
      kind = 'integer'
    } else if (rawType === 'number') {
      kind = 'number'
    } else if (rawType === 'boolean') {
      kind = 'boolean'
    } else if (rawType === 'array') {
      kind = 'array'
    } else if (rawType === 'object' && isObject(prop.properties)) {
      kind = 'object'
    }

    const title = typeof prop.title === 'string' && prop.title.trim() ? prop.title.trim() : undefined
    const secret = meta?.secret ?? /pass|secret|token/i.test(key)
    const mono = meta?.mono ?? (kind === 'integer' || kind === 'number' || kind === 'array' || /(^|_)(id|port|ip|host|url|addr|uri)$/i.test(key))

    let section = meta?.section ?? 'primary'
    if (driverId === 'gb28181' && key === 'password') {
      section = 'gb_override'
    }

    let placeholder = meta?.placeholder ?? (prop.default !== undefined ? String(prop.default) : undefined)
    if (driverId === 'gb28181') {
      if (key === 'upstream_port') placeholder = String(gbGlobal?.upstream_port || DEFAULT_GB_PORT)
      if (key === 'platform_id') placeholder = gbGlobal?.platform_id || DEFAULT_GB_PLATFORM_ID
    }
    if (driverId === 'gb28181' && gbGlobal) {
      if (key === 'upstream_host' && gbGlobal.upstream_host) placeholder = `跟随全局 (${gbGlobal.upstream_host})`
      if (key === 'upstream' && gbGlobal.upstream) placeholder = `跟随全局 (${gbGlobal.upstream})`
      if (key === 'domain' && gbGlobal.domain) placeholder = `跟随全局 (${gbGlobal.domain})`
      if (key === 'password' && gbGlobal.password) placeholder = '跟随全局'
    }
    if (driverId === 'onvif' && key === 'port') {
      placeholder = '自动'
    }
    if (driverId === 'itc_nettv' && key === 'port') {
      placeholder = '自动'
    }
    if (driverId === 'uniview' && key === 'port') {
      placeholder = '自动'
    }

    return {
      key,
      label: driverId === 'onvif' && key === 'port'
        ? 'ONVIF 端口'
        : driverId === 'itc_nettv' && key === 'port'
          ? 'SDK 端口'
          : driverId === 'uniview' && key === 'port'
            ? 'HTTP 端口'
            : (meta?.label ?? title ?? key),
      kind,
      required: requiredSet.has(key),
      placeholder,
      hint: meta?.hint,
      defaultValue: prop.default,
      enumValues,
      minimum: typeof prop.minimum === 'number' ? prop.minimum : undefined,
      maximum: typeof prop.maximum === 'number' ? prop.maximum : undefined,
      minLength: typeof prop.minLength === 'number' ? prop.minLength : undefined,
      maxLength: typeof prop.maxLength === 'number' ? prop.maxLength : undefined,
      pattern: typeof prop.pattern === 'string' ? prop.pattern : undefined,
      secret,
      mono,
      section,
      children: kind === 'object' ? parseSchemaFields(prop, driverId, gbGlobal) : undefined,
    }
  })
}

export function generateGbDeviceId(existingIds: Iterable<string> = []): string {
  const taken = new Set(existingIds)
  for (let i = 1; i <= 9999; i++) {
    const candidate = `3402000000132${String(i).padStart(7, '0')}`
    if (!taken.has(candidate)) return candidate
  }
  const tail = String(Math.floor(1_000_000 + Math.random() * 9_000_000))
  return `3402000000132${tail}`
}

export function initialFormValues(
  fields: SchemaField[],
  existingGbIds: string[] = [],
  gbGlobal?: GbSettings,
): FormValues {
  const values: FormValues = {}
  for (const field of fields) {
    if (field.kind === 'object' && field.children) {
      values[field.key] = initialFormValues(field.children, existingGbIds, gbGlobal)
    } else if (field.kind === 'boolean') {
      values[field.key] = typeof field.defaultValue === 'boolean' ? field.defaultValue : false
    } else if (field.kind === 'media') {
      values[field.key] = typeof field.defaultValue === 'string' ? field.defaultValue : 'builtin'
    } else if (field.kind === 'enum') {
      values[field.key] = field.defaultValue !== undefined
        ? String(field.defaultValue)
        : field.required && field.enumValues?.[0]
          ? field.enumValues[0]
          : ''
    } else if (field.kind === 'array') {
      values[field.key] = Array.isArray(field.defaultValue) && field.defaultValue.length > 0
        ? JSON.stringify(field.defaultValue, null, 2)
        : ''
    } else if (field.key === 'device_id' && field.pattern === '^[0-9]{20}$') {
      values[field.key] = generateGbDeviceId(existingGbIds)
    } else if (field.key === 'platform_id' || field.key === 'upstream_port') {
      values[field.key] = ''
    } else if ((field.key === 'port' || field.key === 'rtsp_port' || field.key === 'local_port') && field.defaultValue === 0) {
      values[field.key] = ''
    } else if (field.defaultValue !== undefined) {
      values[field.key] = String(field.defaultValue)
    } else {
      values[field.key] = ''
    }
  }
  return values
}

export function formValuesFromConfig(fields: SchemaField[], config: JsonObject, gbGlobal?: GbSettings): FormValues {
  const values = initialFormValues(fields, [], gbGlobal)
  // Support legacy devices saved with combined "upstream": "ip:port"
  if (typeof config.upstream === 'string' && config.upstream.includes(':') && !config.upstream_host) {
    const idx = config.upstream.lastIndexOf(':')
    const host = config.upstream.slice(0, idx).trim()
    const port = config.upstream.slice(idx + 1).trim()
    if (host) values.upstream_host = host
    if (port) values.upstream_port = port
  }
  for (const field of fields) {
    if (!(field.key in config)) continue
    const val = config[field.key]
    if (val === undefined || val === null) continue
    if (field.kind === 'boolean') {
      values[field.key] = Boolean(val)
    } else if ((field.key === 'port' || field.key === 'rtsp_port' || field.key === 'local_port' || field.key === 'upstream_port') && val === 0) {
      values[field.key] = ''
    } else if (field.kind === 'object' && field.children && isObject(val)) {
      values[field.key] = formValuesFromConfig(field.children, val, gbGlobal)
    } else if (field.kind === 'array') {
      if (Array.isArray(val)) {
        values[field.key] = val.length > 0 ? JSON.stringify(val, null, 2) : ''
      } else if (typeof val === 'string') {
        values[field.key] = val
      } else {
        values[field.key] = JSON.stringify(val, null, 2)
      }
    } else if (typeof val === 'object') {
      values[field.key] = JSON.stringify(val, null, 2)
    } else {
      values[field.key] = String(val)
    }
  }
  return values
}

export function buildSchemaPayload(
  fields: SchemaField[],
  values: FormValues,
  prefix = '',
): { payload: JsonObject; errors: FormErrors } {
  const payload: JsonObject = {}
  const errors: FormErrors = {}

  for (const field of fields) {
    const path = prefix ? `${prefix}.${field.key}` : field.key
    const raw = values[field.key]

    if (field.kind === 'object' && field.children) {
      const nested = buildSchemaPayload(field.children, isObject(raw) ? raw : {}, path)
      Object.assign(errors, nested.errors)
      if (Object.keys(nested.payload).length > 0 || field.required) {
        payload[field.key] = nested.payload
      }
      continue
    }

    if (field.kind === 'boolean') {
      if (typeof raw === 'boolean') payload[field.key] = raw
      continue
    }

    const text = typeof raw === 'string' ? raw.trim() : raw == null ? '' : String(raw).trim()

    if (!text) {
      if (field.required) {
        errors[path] = `请填写${field.label}`
      }
      continue
    }

    if (field.kind === 'array') {
      try {
        const parsed: unknown = JSON.parse(text)
        if (!Array.isArray(parsed)) {
          errors[path] = `${field.label}必须是合法的 JSON 数组`
          continue
        }
        payload[field.key] = parsed
      } catch {
        errors[path] = `${field.label} JSON 格式无效`
      }
      continue
    }

    if (field.kind === 'integer' || field.kind === 'number') {
      const parsed = Number(text)
      if (!Number.isFinite(parsed) || (field.kind === 'integer' && !Number.isInteger(parsed))) {
        errors[path] = field.kind === 'integer' ? '请输入有效整数' : '请输入有效数字'
        continue
      }
      if (field.minimum !== undefined && parsed < field.minimum) {
        errors[path] = `不能小于 ${field.minimum}`
        continue
      }
      if (field.maximum !== undefined && parsed > field.maximum) {
        errors[path] = `不能大于 ${field.maximum}`
        continue
      }
      payload[field.key] = parsed
      continue
    }

    if (field.minLength !== undefined && text.length < field.minLength) {
      errors[path] = `至少需要 ${field.minLength} 个字符`
      continue
    }
    if (field.maxLength !== undefined && text.length > field.maxLength) {
      errors[path] = `最多 ${field.maxLength} 个字符`
      continue
    }
    if (field.pattern) {
      try {
        if (!new RegExp(field.pattern).test(text)) {
          if (field.pattern === '^[0-9]{20}$') {
            errors[path] = '必须是 20 位纯数字'
          } else if (field.pattern === '^[0-9]{10}$') {
            errors[path] = '必须是 10 位纯数字'
          } else {
            errors[path] = '格式不符合要求'
          }
          continue
        }
      } catch {
        // ignore
      }
    }
    payload[field.key] = text
  }

  return { payload, errors }
}

export function suggestDeviceName(driverId: string, existingCount: number, driver?: Driver): string {
  const { defaultNamePrefix } = protocolMeta(driverId, driver)
  return `${defaultNamePrefix}-${String(existingCount + 1).padStart(2, '0')}`
}

export interface DisplayEntry {
  key: string
  label: string
  value: string
  mono?: boolean
  copyable?: boolean
  tone?: 'good' | 'info' | 'muted'
}

export function formatUptime(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000))
  if (totalSec < 60) return `${totalSec} 秒`
  const min = Math.floor(totalSec / 60)
  const sec = totalSec % 60
  if (min < 60) return `${min} 分 ${sec} 秒`
  const hr = Math.floor(min / 60)
  return `${hr} 小时 ${min % 60} 分`
}

function formatRegistration(value: string): { text: string; tone: 'good' | 'info' | 'muted' } {
  switch (value) {
    case 'registered': return { text: '已注册', tone: 'good' }
    case 'registering': return { text: '注册中', tone: 'info' }
    case 'retrying': return { text: '等待重试', tone: 'info' }
    case 'stopped': return { text: '已停止', tone: 'muted' }
    default: return { text: value, tone: 'muted' }
  }
}

function formatTransport(value: string): string {
  switch (value) {
    case 'tcp-interleaved': return 'TCP 交织'
    case 'tcp+udp': return 'TCP / UDP 单播'
    case 'rtmp': return 'RTMP 主动推流'
    case 'udp': return 'UDP'
    case 'tcp': return 'TCP'
    default: return value
  }
}

export function formatDetailEntries(details: unknown): DisplayEntry[] {
  if (!isObject(details)) return []
  const entries: DisplayEntry[] = []
  for (const [key, value] of Object.entries(details)) {
    if (value === undefined || value === null || value === '') continue
    if (
      key === 'registered'
      || key === 'streams'
      || key === 'presets'
      || key === 'recent_events'
      || key === 'auto_event'
      || key === 'connections'
      || key === 'connection_count'
      || key === 'port'
      || key === 'rtsp_port'
      || key === 'sdk_port'
      || key === 'upstream_host'
      || key === 'upstream_port'
      || key === 'fault'
      || key === 'sub_stream_urls'
    ) continue

    if (key === 'registration' && typeof value === 'string') {
      const reg = formatRegistration(value)
      entries.push({ key, label: '注册状态', value: reg.text, tone: reg.tone })
      continue
    }
    if (key === 'streaming' && typeof value === 'boolean') {
      entries.push({ key, label: '推流状态', value: value ? '推流中' : '空闲', tone: value ? 'good' : 'muted' })
      continue
    }
    if (key === 'transport' && typeof value === 'string') {
      entries.push({ key, label: '连接协议', value: formatTransport(value) })
      continue
    }
    if (key === 'media_file' && typeof value === 'string') {
      entries.push({ key, label: '推流文件', value: value === 'builtin' ? '内置测试流' : value })
      continue
    }
    if (key === 'fps' && typeof value === 'number') {
      entries.push({ key, label: '帧率', value: `${value} fps`, mono: true })
      continue
    }
    if (key === 'bitrate_kbps' && typeof value === 'number') {
      entries.push({ key, label: '码率', value: `${value} kbps`, mono: true })
      continue
    }
    if (key === 'uptime_ms' && typeof value === 'number') {
      entries.push({ key, label: '运行时长', value: formatUptime(value), mono: true })
      continue
    }
    if (typeof value === 'boolean') {
      entries.push({ key, label: fieldLabel(key), value: value ? '是' : '否' })
      continue
    }
    const text = typeof value === 'object' ? JSON.stringify(value) : String(value)
    const copyable = ['url', 'rtsp_url', 'target_url', 'xaddr', 'sdk_url', 'device_id', 'local_sip', 'upstream', 'platform_id', 'serial_number'].includes(key)
      || /^(rtsp|rtmp|http|https|sip):\/\//i.test(text)
    entries.push({
      key,
      label: fieldLabel(key),
      value: text,
      mono: copyable || FIELD_META[key]?.mono,
      copyable,
    })
  }
  return entries
}

export function formatConfigEntries(config: JsonObject): DisplayEntry[] {
  const entries: DisplayEntry[] = []
  for (const [key, value] of Object.entries(config)) {
    if (value === undefined || value === null || value === '') continue
    if ((key === 'port' || key === 'rtsp_port' || key === 'local_port') && value === 0) {
      entries.push({ key, label: fieldLabel(key), value: '自动分配' })
      continue
    }
    if (key === 'media_file') {
      entries.push({ key, label: '推流文件', value: value === 'builtin' ? '内置测试流' : String(value) })
      continue
    }
    if (key === 'fps') {
      entries.push({ key, label: '帧率', value: `${String(value)} fps`, mono: true })
      continue
    }
    if (key === 'bitrate_kbps') {
      entries.push({ key, label: '目标码率', value: value === 0 ? '原码率' : `${String(value)} kbps`, mono: true })
      continue
    }
    if (key === 'transport' && typeof value === 'string') {
      entries.push({ key, label: '连接协议', value: value.toUpperCase() })
      continue
    }
    const isSecret = FIELD_META[key]?.secret ?? /pass|secret|token/i.test(key)
    const text = isSecret ? '••••••••' : typeof value === 'boolean' ? (value ? '是' : '否') : typeof value === 'object' ? JSON.stringify(value) : String(value)
    const copyable = !isSecret && ['device_id', 'upstream', 'upstream_host', 'platform_id', 'url', 'rtsp_url', 'xaddr'].includes(key)
    entries.push({
      key,
      label: fieldLabel(key),
      value: text,
      mono: !isSecret && (copyable || FIELD_META[key]?.mono),
      copyable,
    })
  }
  return entries
}

export function collectGbIds(devices: Device[]): string[] {
  return devices
    .map(d => (typeof d.config?.device_id === 'string' ? d.config.device_id : ''))
    .filter(Boolean)
}

export function parseGbStreams(details: unknown): GbStreamInfo[] {
  if (!isObject(details) || !Array.isArray(details.streams)) return []
  return details.streams.filter((item): item is GbStreamInfo => (
    isObject(item)
    && typeof item.call_id === 'string'
    && typeof item.destination === 'string'
  ))
}

export function formatStreamType(streamType: string): string {
  switch (streamType.toLowerCase()) {
    case 'play': return '实时预览'
    case 'substream': return '子码流'
    case 'playback': return '录像回放'
    case 'download': return '录像下载'
    default: return streamType
  }
}

export function formatStreamSpeed(speed: number, paused: boolean): string {
  if (paused) return '已暂停'
  if (!Number.isFinite(speed) || Math.abs(speed - 1) < 0.01) return '1x'
  return `${Number(speed.toFixed(2))}x`
}

export function parseGbPresets(details: unknown): GbChannelPresets[] {
  if (!isObject(details) || !Array.isArray(details.presets)) return []
  return details.presets.filter((item): item is GbChannelPresets => (
    isObject(item)
    && typeof item.channel_id === 'string'
    && Array.isArray(item.presets)
  ))
}

export function parseItcEvents(details: unknown): ItcEventRecord[] {
  if (!isObject(details) || !Array.isArray(details.recent_events)) return []
  return details.recent_events.filter((item): item is ItcEventRecord => (
    isObject(item)
    && typeof item.seq === 'number'
    && typeof item.command_hex === 'string'
  ))
}

export function parseItcAutoEvent(details: unknown): ItcAutoEventStatus | undefined {
  if (!isObject(details) || !isObject(details.auto_event)) return undefined
  const raw = details.auto_event
  if (typeof raw.enabled !== 'boolean') return undefined
  return {
    enabled: raw.enabled,
    scenario: typeof raw.scenario === 'string' ? raw.scenario : 'security',
    events: Array.isArray(raw.events) ? raw.events.filter((e): e is string => typeof e === 'string') : [],
    interval_ms: typeof raw.interval_ms === 'number' ? raw.interval_ms : 3000,
    channel: typeof raw.channel === 'number' ? raw.channel : 0,
    include_image: typeof raw.include_image === 'boolean' ? raw.include_image : true,
    max_count: typeof raw.max_count === 'number' ? raw.max_count : 0,
    sent_count: typeof raw.sent_count === 'number' ? raw.sent_count : 0,
  }
}

export function parseUniviewEvents(details: unknown): UniviewEventRecord[] {
  if (!isObject(details) || !Array.isArray(details.recent_events)) return []
  return details.recent_events.filter((item): item is UniviewEventRecord => (
    isObject(item)
    && typeof item.seq === 'number'
    && typeof item.event_type === 'string'
    && typeof item.label === 'string'
    && typeof item.notification === 'string'
  ))
}

export function parseConnectedPeers(details: unknown): ConnectedPeer[] {
  if (!isObject(details) || !Array.isArray(details.connections)) return []
  return details.connections.filter((item): item is ConnectedPeer => (
    isObject(item)
    && typeof item.ip === 'string'
    && typeof item.remote_addr === 'string'
    && typeof item.protocol === 'string'
  ))
}

export function formatMediaName(mediaFile: unknown): string {
  if (typeof mediaFile !== 'string' || !mediaFile || mediaFile === 'builtin') {
    return '内置测试流'
  }
  return mediaFile
}
