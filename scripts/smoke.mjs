// Exercises a copied VideoSim binary from an empty working directory.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { chmod, copyFile, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { randomBytes } from 'node:crypto'
import { createSocket } from 'node:dgram'

const source = resolve(process.argv[2] ?? (process.platform === 'win32' ? 'target/debug/videosim.exe' : 'target/debug/videosim'))
const dir = await mkdtemp(join(tmpdir(), 'videosim-check-'))
const executable = join(dir, basename(source))
const env = { ...process.env, VIDEOSIM_MCP_TOKEN: randomBytes(32).toString('hex'), NO_COLOR: '1', RUST_LOG: 'videosim=info' }
const children = new Set()
let logs = ''

function launch(...args) {
  const child = spawn(executable, args, { cwd: dir, env, windowsHide: true })
  children.add(child)
  child.on('exit', () => children.delete(child))
  child.stderr.setEncoding('utf8').on('data', data => { logs = (logs + data).slice(-4000) })
  return child
}

async function stop(child) {
  if (child.exitCode !== null || child.signalCode !== null) return
  const exited = once(child, 'exit')
  child.kill()
  await exited
}

async function start() {
  const server = launch('--port', '0')
  const lines = createInterface({ input: server.stderr, signal: AbortSignal.timeout(15_000) })
  for await (const line of lines) {
    const result = line.match(/http:\/\/127\.0\.0\.1:\d+/)
    if (result) return { server, url: result[0] }
  }
  throw new Error('Server never announced a loopback address')
}

async function call(url, path, method = 'GET', body) {
  const response = await fetch(url + path, {
    method, signal: AbortSignal.timeout(5_000),
    ...(body === undefined ? {} : { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
  })
  assert.ok(response.ok, `${method} ${path}: ${response.status} ${!response.ok ? await response.text() : ''}`)
  return response
}

async function testGbAlarms(url, tool) {
  const platform = createSocket('udp4')
  const registered = once(platform, 'listening')
  const alarms = []
  platform.on('message', (packet, remote) => {
    const [head, body] = packet.toString('ascii').split('\r\n\r\n', 2)
    if (body?.includes('<CmdType>Alarm</CmdType>')) alarms.push(body)
    const transactionHeaders = head.split('\r\n').filter(line => /^(Via|From|To|Call-ID|CSeq):/i.test(line))
    const reply = ['SIP/2.0 200 OK', ...transactionHeaders, 'Content-Length: 0', '', ''].join('\r\n')
    platform.send(reply, remote.port, remote.address)
  })
  platform.bind(0, '127.0.0.1')
  await registered
  try {
    await call(url, '/api/v1/settings/gb28181', 'PUT', {
      upstream_host: '127.0.0.1', upstream_port: platform.address().port, transport: 'udp',
    })
    const device = await (await call(url, '/api/v1/devices', 'POST', {
      name: 'GB alarm smoke', driver: 'gb28181', config: { device_id: '34020000001320000001', channels: 2 },
    })).json()
    const path = `/api/v1/devices/${device.id}`
    await call(url, path + '/start', 'POST')
    const waitFor = async condition => {
      const deadline = Date.now() + 5_000
      do {
        const { details } = await (await call(url, path + '/state')).json()
        if (condition(details)) return
        await new Promise(resolve => setTimeout(resolve, 50))
      } while (Date.now() < deadline)
      throw new Error('Timed out waiting for GB alarm state')
    }
    await waitFor(details => details.registered)
    const channels = await tool('list_channels', { id: device.id })
    assert.equal(channels.structuredContent?.data?.items[1]?.channel_id, '34020000001320000002')

    const rest = await (await call(url, path + '/actions/trigger_gb_alarm', 'POST', { event_type: 'motion_detection' })).json()
    assert.equal(rest.alarm_method, 5)
    const result = await tool('simulate_gb_alarm', { id: device.id, alarm: { event_type: 'disk_failure', channel: 2 } })
    const sent = result.structuredContent?.data
    assert.equal(sent?.alarm_method, 6, JSON.stringify(result))
    assert.equal(sent?.channel_id, '34020000001320000002')
    await waitFor(details => details.gb_alarms?.length === 2 && details.gb_alarms.every(alarm => alarm.sip_status === 200))
    for (const report of [rest, sent]) {
      assert.ok(alarms.some(body => body.includes(`<SN>${report.sn}</SN>`) && body.includes(`<DeviceID>${report.channel_id}</DeviceID>`)))
    }
    await call(url, path, 'DELETE')
  } finally {
    platform.close()
  }
}

async function testStdio(url, id) {
  const bridge = launch('mcp', '--endpoint', url + '/mcp')
  const lines = createInterface({ input: bridge.stdout, signal: AbortSignal.timeout(15_000) })[Symbol.asyncIterator]()
  let seq = 0
  const send = message => bridge.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n')
  const rpc = async (method, params) => {
    const id = ++seq
    send({ id, method, params })
    for (;;) {
      const line = await lines.next()
      assert.equal(line.done, false, `Bridge closed during ${method}`)
      const response = JSON.parse(line.value)
      if (response.id !== id) continue
      assert.equal(response.error, undefined, JSON.stringify(response.error))
      return response.result
    }
  }
  await rpc('initialize', { protocolVersion: '2025-03-26', capabilities: {}, clientInfo: { name: 'VideoSim smoke', version: '1' } })
  send({ method: 'notifications/initialized' })
  assert.ok((await rpc('tools/list', {})).tools.some(tool => tool.name === 'invoke_device_action'))
  const result = await rpc('tools/call', { name: 'invoke_device_action', arguments: { id, action: 'ptz_move', params: { pan: 0.5 } } })
  assert.equal(result.structuredContent?.data?.pan, 0.5, JSON.stringify(result))
  const tool = (name, args) => rpc('tools/call', { name, arguments: args })
  const data = async (name, args = {}) => {
    const reply = await tool(name, args)
    assert.ok(reply.structuredContent?.data, `${name}: ${JSON.stringify(reply)}`)
    return reply.structuredContent.data
  }
  assert.equal((await data('get_driver_schema', { driver: 'onvif' })).id, 'onvif')
  assert.equal((await data('validate_device', { driver: 'onvif', name: 'Preview' })).valid, true)
  assert.equal((await data('get_overview')).total, 1)
  const devices = await data('search_devices', { driver: 'onvif', status: 'running', q: 'smoke' })
  assert.equal(devices.items[0].id, id)
  const media = await data('list_media')
  assert.deepEqual(media, await (await call(url, '/api/v1/media')).json())
  const switched = await data('switch_media', { id, params: { channel: 1, media_file: media[0].id, fps: 15 } })
  assert.equal(switched.fps, 15)
  assert.equal((await data('set_fault_profile', { id, params: { delay_ms: 50 } })).enabled, true)
  assert.equal((await data('set_fault_profile', { id, params: { enabled: false } })).enabled, false)
  await data('set_channel_online', { id, channel: 2, online: false })
  assert.deepEqual((await data('get_device_state', { id })).details.channel_online, [true, false])
  const offline = await data('list_channels', { id, online: false })
  assert.deepEqual(offline.items.map(item => item.channel), [2])
  const batch = await data('batch_set_channel_online', { id, channels: [1, 2], online: true })
  assert.deepEqual(batch.succeeded, [1, 2])
  assert.deepEqual(batch.failed, [])
  assert.equal((await data('list_channels', { id, online: true })).total, 2)
  assert.equal((await data('list_streams', { id, channel: 2 })).total, 0)
  assert.equal((await data('list_streams', { id })).total, 0)
  assert.equal((await data('stop_stream', { id, call_id: 'absent' })).stopped, false)
  const created = await tool('create_device', { driver: 'uniview', name: 'Uniview smoke' })
  const uniview = created.structuredContent?.data?.id
  assert.ok(uniview, JSON.stringify(created))
  const started = await tool('start_device', { id: uniview })
  assert.match(started.structuredContent?.data?.details?.api_url ?? '', /^http:\/\/127\.0\.0\.1:\d+$/)
  const univiewCatalog = await tool('list_uniview_events', {})
  assert.ok((univiewCatalog.structuredContent?.data?.total_events ?? 0) >= 20, JSON.stringify(univiewCatalog))
  const univiewSchema = await tool('get_uniview_event_schema', { event_type: 'hat_detection' })
  assert.equal(univiewSchema.structuredContent?.data?.notification, '/LAPI/V1.0/System/Event/Notification/HatDetection', JSON.stringify(univiewSchema))
  const event = await tool('simulate_uniview_event', { id: uniview, event_type: 'hat_detection', fields: { alarm_type: 'ChefHatAlarm' } })
  assert.equal(event.structuredContent?.data?.alarm_type, 'ChefHatAlarm', JSON.stringify(event))
  assert.equal(event.structuredContent?.data?.delivered, 0, JSON.stringify(event))
  assert.equal((await tool('delete_device', { id: uniview })).isError ?? false, false)
  await testGbAlarms(url, tool)
  bridge.stdin.end()
  await lines.return()
  await stop(bridge)
}

try {
  await copyFile(source, executable)
  if (process.platform !== 'win32') await chmod(executable, 0o755)
  const { server, url } = await start()
  const index = await (await call(url, '/')).text()
  assert.match(index, /VideoSim/)
  const asset = index.match(/src="(\/assets\/[^\"]+\.js)"/)
  assert.ok(asset, 'Embedded index references a bundled JS entry')
  await call(url, asset[1])
  const health = await (await call(url, '/api/v1/health')).json()
  assert.equal(health.status, 'ok')
  assert.match(health.version ?? '', /^\d+\.\d+\.\d+/)
  const device = await (await call(url, '/api/v1/devices', 'POST', { name: 'Smoke', driver: 'onvif', config: { channels: 2 } })).json()
  const path = `/api/v1/devices/${device.id}`
  const startDevice = async () => (await (await call(url, path + '/start', 'POST')).json()).details
  const readDevice = async () => (await (await call(url, path)).json()).state.details
  assert.deepEqual((await startDevice()).channel_online, [true, true])
  await call(url, path + '/actions/toggle_channel_status', 'POST', { channel: 2, online: false })
  assert.deepEqual((await readDevice()).channel_online, [true, false])
  await call(url, path + '/actions/toggle_channel_status', 'POST', { channel: 2, online: true })
  assert.deepEqual((await readDevice()).channel_online, [true, true])
  await testStdio(url, device.id)
  assert.match((await readDevice()).ptz, /P 0\.50/)
  await call(url, path + '/actions/toggle_channel_status', 'POST', { channel: 1, online: false })
  await call(url, path + '/stop', 'POST')
  assert.deepEqual((await startDevice()).channel_online, [false, true])
  await stop(server)
  const restarted = await start()
  const devices = await (await call(restarted.url, '/api/v1/devices')).json()
  assert.equal(devices[0].id, device.id)
  const restoredState = await (await call(restarted.url, path + '/state')).json()
  assert.equal(restoredState.status, 'running')
  assert.deepEqual(restoredState.details.channel_online, [false, true])
  await call(restarted.url, path + '/stop', 'POST')
  assert.equal((await (await call(restarted.url, path + '/state')).json()).status, 'stopped')
  console.log('Standalone binary: embedded web, REST, MCP stdio/HTTP, and SQLite restart verified')
} catch (error) {
  process.stderr.write(logs)
  throw error
} finally {
  await Promise.all([...children].map(stop))
  await rm(dir, { recursive: true, force: true, maxRetries: 4 })
}
