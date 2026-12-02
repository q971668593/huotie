import { defineConfig } from "vite";

export default defineConfig({
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      // 不要盯 Rust 构建产物,cargo 编译时 exe 被锁会导致 vite 崩溃
      ignored: ["**/src-tauri/**", "**/target/**", "**/dist/**"],
    },
  },
  envPrefix: ["VITE_", "TAURI_"],
  build: {
    target: "es2021",
    minify: "esbuild",
  },
});
