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

export interface Health {
  status: string
}

export interface McpInfo {
  enabled: boolean
  endpoint: string
}

export type Readout<T> = { data: T; error?: never } | { error: string; data?: never }

async function request<T>(path: string, method = 'GET', body?: JsonObject, signal?: AbortSignal): Promise<T> {
  let response: Response
  try {
    response = await fetch(`/api/v1${path}`, {
      method,
      headers: body === undefined ? { Accept: 'application/json' } : { Accept: 'application/json', 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal,
      cache: 'no-store',
    })
  } catch (error) {
    if (signal?.aborted) throw error
    throw new Error('无法连接仿真服务，请检查服务是否已启动。')
  }

  const text = await response.text()
  let value: unknown
  try {
    value = text ? JSON.parse(text) : undefined
  } catch {
    if (response.ok) throw new Error('服务返回的内容不是有效 JSON。')
  }
  if (!response.ok) {
    const message = isObject(value) && typeof value.error === 'string' ? value.error : undefined
    throw new Error(message || (response.status >= 500
      ? `仿真服务暂不可用（HTTP ${response.status}）。`
      : `请求失败（HTTP ${response.status}）。`))
  }
  return value as T
}

function devicePath(id: string) {
  return `/devices/${encodeURIComponent(id)}`
}

export const api = {
  health: (signal?: AbortSignal) => request<Health>('/health', 'GET', undefined, signal),
  mcpInfo: (signal?: AbortSignal) => request<McpInfo>('/mcp/info', 'GET', undefined, signal),
  drivers: (signal?: AbortSignal) => request<Driver[] | null>('/drivers', 'GET', undefined, signal),
  devices: (signal?: AbortSignal) => request<Device[] | null>('/devices', 'GET', undefined, signal),
  state: (id: string, signal?: AbortSignal) => request<DeviceState>(`${devicePath(id)}/state`, 'GET', undefined, signal),
  create: (device: { name: string; driver: string; config: JsonObject }) => request<unknown>('/devices', 'POST', device),
  start: (id: string) => request<unknown>(`${devicePath(id)}/start`, 'POST'),
  stop: (id: string) => request<unknown>(`${devicePath(id)}/stop`, 'POST'),
  remove: (id: string) => request<unknown>(devicePath(id), 'DELETE'),
  action: (id: string, action: string, input: JsonObject) => request<unknown>(`${devicePath(id)}/actions/${encodeURIComponent(action)}`, 'POST', input),
}

export function isObject(value: unknown): value is JsonObject {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

export function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : '请求失败，请重试。'
}

export function parseObject(text: string): JsonObject {
  let value: unknown
  try {
    value = JSON.parse(text)
  } catch {
    throw new Error('请输入有效的 JSON，例如 {}。')
  }
  if (!isObject(value)) throw new Error('请求体必须是 JSON 对象，不能是数组、null 或单个值。')
  return value
}

export function jsonText(value: unknown) {
  return JSON.stringify(value ?? null, null, 2)
}

export function deviceStatus(readout?: Readout<DeviceState>): { label: string; tone: string } {
  if (!readout) return { label: '等待读取', tone: 'muted' }
  if (readout.error) return { label: '读取失败', tone: 'warning' }
  const raw = readout.data?.status || ''
  switch (raw.toLowerCase()) {
    case 'running': return { label: '运行中', tone: 'good' }
    case 'stopped': return { label: '已停止', tone: 'muted' }
    case 'created': return { label: '已创建', tone: 'muted' }
    case 'starting': return { label: '启动中', tone: 'info' }
    case 'stopping': return { label: '停止中', tone: 'info' }
    case 'error': case 'failed': return { label: '异常', tone: 'warning' }
    default: return { label: raw || '未返回状态', tone: 'muted' }
  }
}
