import { defineConfig } from "vitest/config";

// Tauri 开发时约定前端开发服务器跑在 1420 端口（与 tauri.conf.json 的 build.devUrl 一致）。
export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      // Rust 侧的编译产物变化由 tauri cli 自己处理，不触发前端整页刷新
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    // 最低 macOS 11（WKWebView = Safari 14）；Vite 8 默认用内置的 oxc 压缩
    target: process.env.TAURI_ENV_PLATFORM === "windows" ? "chrome105" : "safari14",
    minify: !process.env.TAURI_ENV_DEBUG,
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});
