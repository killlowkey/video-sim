export type JsonObject = Record<string, unknown>

export interface DriverAction {
  id: string
  description: string
  input_schema: unknown
}

export interface Driver {
  id: string
  name: string
  description: string
  config_schema: unknown
  actions: DriverAction[] | null
}

export interface Device {
  id: string
  name: string
  driver: string
  config: JsonObject
}

export interface DeviceState {
  status: string
  details: unknown
}

export interface DeviceWithState extends Device {
  state: DeviceState
}

export interface PagedDevices {
  items: DeviceWithState[]
  total: number
  page: number
  page_size: number
  total_pages: number
  counts_by_driver: Record<string, number>
  counts_by_status: Record<string, number>
  total_all: number
  running_count: number
}

export interface BatchFailure {
  id: string
  name: string
  error: string
}

export interface BatchResult {
  succeeded: number
  failed: BatchFailure[]
}

export interface NetFaultProfile {
  enabled: boolean
  packet_loss_pct: number
  burst_loss_len: number
  delay_ms: number
  jitter_ms: number
  drop_keyframes: boolean
  corrupt_pct: number
  freeze_until_ms?: number
}

export interface BulkCreateRequest {
  name_prefix: string
  driver: string
  count: number
  start_index?: number
  config: JsonObject
  port_step?: number
  auto_start?: boolean
}

export interface BulkCreateResult {
  created: Device[]
  started: number
  failed: BatchFailure[]
}

export interface ExportDevice {
  name: string
  driver: string
  config: JsonObject
}

export interface ConfigBundle {
  version: number
  exported_at_ms?: number
  app_version?: string
  gb28181?: GbSettings | null
  platform?: PlatformSettings | null
  devices: ExportDevice[]
}

export interface ImportConfigResult {
  created: number
  deleted: number
  settings_updated: boolean
  failed: BatchFailure[]
}

export const DEFAULT_GB_PLATFORM_ID = '34020000002000000001'
export const DEFAULT_GB_PORT = 5060

export interface GbStreamInfo {
  call_id: string
  channel_id: string
  stream_type: 'Play' | 'Playback' | 'Download' | 'SubStream' | string
  protocol: 'UDP' | 'TCP' | 'TCP-Passive' | 'RTSP/TCP' | 'RTSP/UDP' | 'RTMP' | string
  destination: string
  local_port?: number
  ssrc: string
  codec: string
  media_file: string
  fps: number
  bitrate_kbps: number
  speed: number
  paused: boolean
  start_time?: string
  end_time?: string
  frames_sent: number
  bytes_sent: number
  started_at_ms: number
  has_audio?: boolean
  fault_active?: boolean
}

export interface DeviceStreamEntry extends GbStreamInfo {
  device_id: string
  device_name: string
  driver: string
}

export interface DeviceChannelStream {
  device_id: string
  device_name: string
  driver: string
  status: string
  channel_index: number
  channel_label: string
  endpoint: string
  protocol: string
  media_file: string
  fps: number
  bitrate_kbps: number
  codec: string
  active_count: number
}

export interface StreamsSummary {
  active_count: number
  streaming_devices: number
  total_channels: number
  total_bitrate_kbps: number
  total_bytes_sent: number
  total_frames_sent: number
  active_bytes_sent?: number
  active_frames_sent?: number
  by_driver: Record<string, number>
}

export interface StreamsPayload {
  active: DeviceStreamEntry[]
  channels: DeviceChannelStream[]
  summary: StreamsSummary
}

export interface OverviewDevicePreview {
  id: string
  name: string
  driver: string
  status: string
  active_streams: number
  connections: number
  details: unknown
  config: JsonObject
}

export interface OverviewData {
  devices: {
    total: number
    running: number
    starting: number
    stopped: number
    streaming: number
  }
  counts_by_driver: Record<string, number>
  running_by_driver: Record<string, number>
  streams_by_driver: Record<string, number>
  streams: {
    active_count: number
    total_bitrate_kbps: number
    total_bytes_sent: number
    total_frames_sent: number
    active_bytes_sent?: number
    active_frames_sent?: number
  }
  peers: {
    total_connections: number
    unique_ips: number
  }
  media: {
    count: number
    total_bytes: number
  }
  active_streams: DeviceStreamEntry[]
  devices_preview: OverviewDevicePreview[]
}

export interface GbPresetEntry {
  id: number
  name: string
}

export interface GbChannelPresets {
  channel_id: string
  active_preset?: number
  presets: GbPresetEntry[]
}

export interface ItcEventFieldSpec {
  name: string
  label: string
  type: 'integer' | 'number' | 'string' | 'boolean' | 'json' | string
  default: unknown
  description: string
}

export interface ItcEventImageSlot {
  key: string
  label: string
  base64_field: string
  len_field: string
  param_base64: string
  max_bytes: number
}

export interface ItcPayloadSchema {
  payload_kind: string
  struct_name: string
  fields: ItcEventFieldSpec[]
  image_slots: ItcEventImageSlot[]
}

export interface ItcSdkEventDef {
  key: string
  command: number
  command_hex: string
  event_name: string
  label: string
  category: string
  payload_kind: string
  struct_name: string
}

export interface ItcSdkEventCatalog {
  sdk_version: string
  total_events: number
  categories: Array<{ id: string; label: string }>
  scenarios: Array<{ id: string; label: string }>
  events: ItcSdkEventDef[]
  schemas: Record<string, ItcPayloadSchema>
  alarmer_fields: ItcEventFieldSpec[]
}

export interface UniviewEventFieldSpec {
  name: string
  label: string
  type: 'integer' | 'number' | 'string' | 'boolean' | 'json' | string
  default: unknown
  description: string
}

export interface UniviewEventDef {
  key: string
  label: string
  category: string
  path: string
  notification: string
  category_bit: number
  default_alarm_type: string
  supports_image: boolean
}

export interface UniviewPayloadSchema {
  event_type: string
  label: string
  category: string
  path: string
  notification: string
  category_bit: number
  default_alarm_type: string
  fields: UniviewEventFieldSpec[]
  supports_image: boolean
}

export interface UniviewEventCatalog {
  catalog_version: string
  total_events: number
  categories: Array<{ id: string; label: string }>
  scenarios?: Array<{ id: string; label: string }>
  events: UniviewEventDef[]
  schemas: Record<string, UniviewPayloadSchema>
  alarm_types: string[]
}

export interface UniviewEventRecord {
  seq: number
  event_type: string
  label: string
  notification: string
  alarm_type: string
  channel: number
  delivered: number
  failed: number
  timestamp_ms: number
  has_image: boolean
  source?: 'manual' | 'burst' | 'auto' | string
  payload_preview?: unknown
}

export interface ItcEventRecord {
  seq: number
  command: number
  command_hex: string
  event: string
  label: string
  channel: number
  delivered_listeners: number
  timestamp_ms: number
  has_image?: boolean
  source?: 'manual' | 'burst' | 'auto' | string
  detail?: string
  payload_preview?: unknown
}

export interface ItcAutoEventStatus {
  enabled: boolean
  scenario: string
  events: string[]
  interval_ms: number
  channel: number
  include_image: boolean
  max_count: number
  sent_count: number
}

export interface ConnectedPeer {
  ip: string
  remote_addr: string
  protocol: string
  role: string
  active: boolean
  connected_at_ms: number
  last_seen_ms: number
  detail?: string
}

export interface GbSettings {
  upstream_host: string
  upstream_port: number
  upstream: string
  platform_id: string
  domain: string
  password: string
  transport: 'udp' | 'tcp' | string
  media_port_min?: number
  media_port_max?: number
}

export interface PlatformSettings {
  ip: string
}

export interface NetworkInterface {
  name: string
  ip: string
  loopback: boolean
}

export interface MediaFileInfo {
  id: string
  name: string
  builtin: boolean
  size_bytes: number
  frames: number
  native_fps: number
  natural_bitrate_kbps: number
  video_codec?: 'H264' | 'H265' | string
  has_audio?: boolean
  audio_codec?: string
  audio_sample_rate?: number
}

export interface Health {
  status: string
  version?: string
}

export interface McpInfo {
  enabled: boolean
  auth_enabled?: boolean
  endpoint: string
  token?: string
  token_configured?: boolean
}

export type Readout<T> = { data: T; error?: never } | { error: string; data?: never }

export type StatusTone = 'good' | 'info' | 'warning' | 'muted'

async function request<T>(path: string, method = 'GET', body?: unknown, signal?: AbortSignal): Promise<T> {
  let response: Response
  try {
    response = await fetch(`/api/v1${path}`, {
      method,
      headers: body === undefined
        ? { Accept: 'application/json' }
        : { Accept: 'application/json', 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
      cache: 'no-store',
    })
  } catch (error) {
    if (signal?.aborted) throw error
    throw new Error('服务未连接')
  }

  const text = await response.text()
  let value: unknown
  try {
    value = text ? JSON.parse(text) : undefined
  } catch {
    if (response.ok) throw new Error('响应格式异常')
  }

  if (!response.ok) {
    const raw = isObject(value) && typeof value.error === 'string' ? value.error : undefined
    throw new Error(raw || `请求失败 (${response.status})`)
  }
  return value as T
}

async function uploadBinary<T>(path: string, file: File): Promise<T> {
  let response: Response
  try {
    response = await fetch(`/api/v1${path}`, {
      method: 'POST',
      headers: {
        Accept: 'application/json',
        'X-Filename': encodeURIComponent(file.name),
      },
      body: file,
      cache: 'no-store',
    })
  } catch {
    throw new Error('上传失败')
  }
  const text = await response.text()
  let value: unknown
  try {
    value = text ? JSON.parse(text) : undefined
  } catch {
    // ignore
  }
  if (!response.ok) {
    const raw = isObject(value) && typeof value.error === 'string'
      ? value.error
      : text.trim() && text.trim().length < 240
        ? text.trim()
        : undefined
    throw new Error(raw || `上传失败 (${response.status})`)
  }
  return value as T
}

function devicePath(id: string) {
  return `/devices/${encodeURIComponent(id)}`
}

export const api = {
  health: (signal?: AbortSignal) => request<Health>('/health', 'GET', undefined, signal),
  overview: (signal?: AbortSignal) => request<OverviewData>('/overview', 'GET', undefined, signal),
  streams: (signal?: AbortSignal) => request<StreamsPayload>('/streams', 'GET', undefined, signal),
  mcpInfo: (signal?: AbortSignal) => request<McpInfo>('/mcp/info', 'GET', undefined, signal),
  updateMcpSettings: (body: { enabled: boolean; auth_enabled?: boolean; token?: string; regenerate_token?: boolean }) =>
    request<McpInfo>('/mcp/settings', 'PUT', body),
  platformSettings: (signal?: AbortSignal) =>
    request<PlatformSettings>('/settings/platform', 'GET', undefined, signal),
  savePlatformSettings: (settings: PlatformSettings) =>
    request<PlatformSettings>('/settings/platform', 'PUT', settings),
  networkInterfaces: (signal?: AbortSignal) =>
    request<NetworkInterface[]>('/network/interfaces', 'GET', undefined, signal),
  drivers: (signal?: AbortSignal) => request<Driver[] | null>('/drivers', 'GET', undefined, signal),
  itcSdkEvents: (signal?: AbortSignal) =>
    request<ItcSdkEventCatalog>('/sdk/itc/events', 'GET', undefined, signal),
  univiewEvents: (signal?: AbortSignal) =>
    request<UniviewEventCatalog>('/sdk/uniview/events', 'GET', undefined, signal),
  devicesPaged: (
    params: { page: number; pageSize: number; driver?: string; status?: string; q?: string },
    signal?: AbortSignal,
  ) => {
    const qs = new URLSearchParams()
    qs.set('page', String(params.page))
    qs.set('page_size', String(params.pageSize))
    if (params.driver) qs.set('driver', params.driver)
    if (params.status) qs.set('status', params.status)
    if (params.q?.trim()) qs.set('q', params.q.trim())
    return request<PagedDevices>(`/devices?${qs.toString()}`, 'GET', undefined, signal)
  },
  device: (id: string, signal?: AbortSignal) => request<DeviceWithState>(devicePath(id), 'GET', undefined, signal),
  batch: (body: {
    action: 'start' | 'stop' | 'delete' | 'set_fault_profile'
    ids?: string[]
    all?: boolean
    driver?: string
    status?: string
    q?: string
    params?: JsonObject
  }) => request<BatchResult>('/devices/batch', 'POST', body),
  bulkCreate: (body: BulkCreateRequest) => request<BulkCreateResult>('/devices/bulk-create', 'POST', body),
  exportConfig: (signal?: AbortSignal) => request<ConfigBundle>('/export', 'GET', undefined, signal),
  importConfig: (body: { mode: 'merge' | 'replace'; include_settings: boolean; bundle: ConfigBundle }) =>
    request<ImportConfigResult>('/import', 'POST', body),
  state: (id: string, signal?: AbortSignal) => request<DeviceState>(`${devicePath(id)}/state`, 'GET', undefined, signal),
  create: (device: { name: string; driver: string; config: JsonObject }) => request<Device>('/devices', 'POST', device),
  update: (id: string, patch: { name?: string; config?: JsonObject }) => request<Device>(devicePath(id), 'PUT', patch),
  start: (id: string) => request<DeviceState>(`${devicePath(id)}/start`, 'POST'),
  stop: (id: string) => request<DeviceState>(`${devicePath(id)}/stop`, 'POST'),
  stopStream: (id: string, callId: string) =>
    request<{ stopped: boolean }>(`${devicePath(id)}/streams/stop`, 'POST', { call_id: callId }),
  remove: (id: string) => request<void>(devicePath(id), 'DELETE'),
  action: (id: string, action: string, input: JsonObject) =>
    request<unknown>(`${devicePath(id)}/actions/${encodeURIComponent(action)}`, 'POST', input),
  gbSettings: (signal?: AbortSignal) => request<GbSettings>('/settings/gb28181', 'GET', undefined, signal),
  saveGbSettings: (settings: GbSettings) => request<GbSettings>('/settings/gb28181', 'PUT', settings),
  media: (signal?: AbortSignal) => request<MediaFileInfo[]>('/media', 'GET', undefined, signal),
  uploadMedia: (file: File) =>
    uploadBinary<MediaFileInfo>(`/media?filename=${encodeURIComponent(file.name)}`, file),
  deleteMedia: (id: string) => request<void>(`/media/${encodeURIComponent(id)}`, 'DELETE'),
}

export function isObject(value: unknown): value is JsonObject {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : '操作失败'
}

export function jsonText(value: unknown) {
  return JSON.stringify(value ?? null, null, 2)
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

export function formatBitrate(kbps: number): string {
  if (!Number.isFinite(kbps) || kbps <= 0) return '0 kbps'
  if (kbps >= 1000) return `${(kbps / 1000).toFixed(2)} Mbps`
  return `${Math.round(kbps)} kbps`
}

export function formatDurationSince(startedAtMs: number): string {
  if (!startedAtMs || startedAtMs <= 0) return '—'
  const sec = Math.max(0, Math.floor((Date.now() - startedAtMs) / 1000))
  const h = Math.floor(sec / 3600)
  const m = Math.floor((sec % 3600) / 60)
  const s = sec % 60
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`
}

export function deviceStatus(readout?: Readout<DeviceState>): { label: string; tone: StatusTone; live: boolean; busy: boolean } {
  if (!readout) return { label: '读取中', tone: 'muted', live: false, busy: false }
  if (readout.error || !readout.data) return { label: '异常', tone: 'warning', live: false, busy: false }
  const raw = (readout.data.status || '').toLowerCase()
  const details = isObject(readout.data.details) ? readout.data.details : undefined

  if (raw === 'running') {
    if (details?.streaming === true) {
      const count = typeof details?.active_streams === 'number' ? details.active_streams : 0
      return { label: count > 0 ? `推流中 · ${count}` : '推流中', tone: 'good', live: true, busy: false }
    }
    if (details?.registered === true) {
      return { label: '已注册', tone: 'good', live: true, busy: false }
    }
    return { label: '运行中', tone: 'good', live: true, busy: false }
  }
  if (raw === 'starting') {
    const reg = typeof details?.registration === 'string' ? details.registration : ''
    if (reg === 'retrying') return { label: '重试注册', tone: 'info', live: false, busy: true }
    if (reg === 'registering') return { label: '注册中', tone: 'info', live: false, busy: true }
    return { label: '启动中', tone: 'info', live: false, busy: true }
  }
  if (raw === 'stopping') return { label: '停止中', tone: 'info', live: false, busy: true }
  if (raw === 'error' || raw === 'failed') return { label: '异常', tone: 'warning', live: false, busy: false }
  return { label: '已停止', tone: 'muted', live: false, busy: false }
}
