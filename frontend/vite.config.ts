import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'

// The dev proxy keeps the browser's Origin header, which the API checks on
// state-changing requests (APP_ORIGIN=http://127.0.0.1:5173).
export default defineConfig({
  plugins: [vue(), tailwindcss()],
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: true,
    proxy: {
      '/api': { target: 'http://127.0.0.1:8787' },
      '/health': { target: 'http://127.0.0.1:8787' },
    },
  },
})
