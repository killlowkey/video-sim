import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

const backend = 'http://127.0.0.1:8080'
const port = 5173
const localOrigins = new Set([`http://localhost:${port}`, `http://127.0.0.1:${port}`])

export default defineConfig({
  plugins: [react()],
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
