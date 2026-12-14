import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// base 用相对路径:Tauri 把打包资源挂在自定义协议下,绝对路径会 404。
export default defineConfig({
  plugins: [react()],
  base: "./",
  clearScreen: false,
  server: {
    port: 5173,
    strictPort: true,
  },
  build: {
    target: "es2021",
    outDir: "dist",
  },
});
