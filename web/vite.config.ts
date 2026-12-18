import { readFileSync } from 'node:fs'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

function resolveAppVersion(): string {
  const fromEnv = process.env.VIDEOSIM_VERSION?.trim()
  if (fromEnv) return fromEnv.replace(/^v/i, '')
  try {
    const cargoToml = readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8')
    const match = cargoToml.match(/\[workspace\.package\][\s\S]*?^\s*version\s*=\s*"([^"]+)"/m)
    if (match?.[1]) return match[1].trim()
  } catch {
    // fall back to package.json
  }
  try {
    const pkg = JSON.parse(readFileSync(new URL('./package.json', import.meta.url), 'utf8')) as { version?: string }
    if (pkg.version) return pkg.version.trim()
  } catch {
    // fall back to default
  }
  return '0.0.0'
}

const appVersion = resolveAppVersion()
const backend = 'http://127.0.0.1:8080'
const port = 5173
const localOrigins = new Set([`http://localhost:${port}`, `http://127.0.0.1:${port}`])

export default defineConfig({
  plugins: [react()],
  define: {
    __APP_VERSION__: JSON.stringify(appVersion),
  },
  server: {
    port,
    strictPort: true,
    proxy: {
      '/api': {
        target: backend,
        changeOrigin: true,
        configure(proxy) {
          proxy.on('proxyReq', (outgoing, incoming) => {
            const origin = incoming.headers.origin
            if (origin === `http://${incoming.headers.host}` && localOrigins.has(origin)) {
              outgoing.setHeader('Origin', backend)
            }
          })
        },
      },
    },
  },
})
