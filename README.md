# HuiClear

AI 驱动的跨平台磁盘清理工具(Mac / Windows),Rust + Tauri 2。

## 架构

```
前端 (frontend/,HTML/CSS/JS)
   │  Tauri invoke
   ▼
Rust 后端 (src/)
 ├── commands/  命令层(scan_directory 等)
 ├── scanner/   扫描引擎(并行遍历 + 缓存,当前为占位实现)
 ├── rules/     规则引擎(已知缓存/日志模式,确定性清理)
 ├── ai/        AI 层(Ollama 本地模型:去重、自然语言、建议)
 └── safety/    安全层(回收站删除、白名单、预览确认、可撤销)
```

核心原则:**AI 永远不直接删文件**,所有删除走系统回收站 + 用户确认。

## 开发

```sh
cargo run        # 开发运行(debug,前端从 frontend/ 目录实时加载)
```

打包分发(后续):安装 `cargo tauri-cli` 后 `cargo tauri build`。

## 平台要求

- macOS:Xcode Command Line Tools(`xcode-select --install`)即可,无需完整 Xcode
- Windows:MSVC 工具链 + WebView2(Win10/11 一般已预装)

## 状态

- [x] 项目骨架(Tauri 窗口 + 模块划分)
- [x] 目录扫描命令 + 结果列表 UI
- [x] 扫描引擎升级(jwalk 并行 + 进度事件推送 + 取消)
- [ ] 扫描引擎升级(jwalk 并行 + 增量缓存)
- [ ] 规则引擎 + 安全删除(trash)
- [ ] AI 层(Ollama 接入)
