import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { defineConfig } from 'vite';

export default defineConfig({
  build: {
    chunkSizeWarningLimit: 900,
  },
  plugins: [react(), tailwindcss()],
  server: {
    port: 5173,
    proxy: {
      '/api': {
        target: 'http://127.0.0.1:4310',
        changeOrigin: true,
      },
      '/health': {
        target: 'http://127.0.0.1:4310',
        changeOrigin: true,
      },
      '/ws': {
        target: 'ws://127.0.0.1:4310',
        ws: true,
        changeOrigin: true,
      },
    },
  },
});
