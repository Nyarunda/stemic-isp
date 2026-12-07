import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

// The dev proxy keeps the browser's Origin header, which the API checks on
// state-changing requests (APP_ORIGIN=http://127.0.0.1:5173).
export default defineConfig({
  plugins: [vue()],
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: true,
    proxy: {
      '/api': { target: 'http://127.0.0.1:8080' },
      '/health': { target: 'http://127.0.0.1:8080' },
    },
  },
})
