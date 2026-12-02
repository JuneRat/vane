import { defineConfig } from "vite";
export default defineConfig({
  build: {
    rollupOptions: {
      output: {
        entryFileNames: "assets/app.js",
        assetFileNames: "assets/app.[ext]",
      },
    },
  },
  server: {
    proxy: {
      "/api": "http://127.0.0.1:19799",
      "/healthz": "http://127.0.0.1:19799",
    },
  },
});
