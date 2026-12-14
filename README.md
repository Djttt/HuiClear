# HuiClear

AI 驱动的跨平台磁盘清理工具(Mac / Windows),Rust + Tauri 2。

## 架构

```
前端 (frontend/,HTML/CSS/JS)
   │  Tauri invoke
   ▼
Rust 后端 (src/)
 ├── commands/  命令层(scan_directory 等)
 ├── scanner/   扫描引擎(rayon 并行 + 独立进度 ticker + 取消)
 ├── rules/     规则引擎(平台缓存路径表,并行测量大小)
 ├── walk/      目录树遍历(rayon 递归统计,scanner/safety/rules 共用)
 ├── cache.rs   扫描结果缓存(指纹 + TTL,见下文「缓存的边界」)
 ├── settings.rs 设置(TTL / 条数 / 主题)
 ├── system.rs  系统信息(根卷容量、平台标识)
 ├── history.rs 清理记录(读审计日志)
 ├── ai/        AI 层(ask 对话 + agent 工具循环:Ollama / OpenAI / Anthropic,base URL 可配置)
 ├── harness/   Disk Intelligence Harness(风险引擎 / 规划引擎 / 记忆 / 快照 / 上下文引擎 / 工具路由)
 └── safety/    安全层(回收站删除、白名单、预览确认、审计日志)
```

核心原则:**AI 永远不直接删文件**,所有删除走系统回收站 + 用户确认。

## 缓存的边界

`src/cache.rs` 给扫描结果做了缓存,重扫同一目录时秒出。但**它不精确,而且不假装精确**:

目录的 mtime 只在它的**直接**子项变动时更新。`~/Downloads/node_modules/x/y.log`
变了,`~/Downloads` 的 mtime 纹丝不动。所以「指纹没变」**不能**证明深层没变。

三重约束:
1. **指纹** —— 文件看 `(mtime, len)`;目录额外数直接子项数量(一次 readdir,
   远小于完整遍历),能抓到大部分常见变动
2. **TTL** —— 默认 600 秒,超时一律失效,不管指纹对不对
3. **强制重扫** —— 前端常驻一个绕过缓存的按钮

前端会显示「缓存结果 · N 分钟前」,把判断权交给用户。
另外:缓存只存截断后的 Top N,所以校验也只覆盖这几条 —— 更深的变动靠 TTL 兜底。
被取消的扫描不写缓存(残缺数据下次会被当成有效结果)。

缓存文件在 app cache 目录的 `scan-cache.json`,先写临时文件再 rename,
损坏或读不出来时静默退化成"没有缓存",不会让功能不可用。

## 目录遍历(为什么移除了 jwalk)

`src/walk.rs` 用 rayon 自己做递归统计。原先三处(scanner / safety / rules)
各写了一遍 jwalk 遍历,问题是:jwalk 0.8 的并行读目录跑在一个**全局 rayon 池**上,
而本项目 scanner 自己也在 rayon 里并行下钻 —— 池子饱和时 jwalk 返回
`ThreadpoolBusy`,而代码写的是 `let Ok(entry) = result else { return }`,
把它当成「这个文件读不了」悄悄吞掉,**目录会被报成 0 字节**。
对清理工具来说这就是「告诉用户这里没东西可清」。

现在:全程只有一个 rayon 池,不存在饱和;读不到的目录计入 `TreeStats::errors`,
扫描完若 `incomplete > 0` 会在界面上明确提示总量偏低,而不是默默给个错数字。

## 界面

左侧边栏 + 五个视图,每个视图自己维护选择状态:

| 视图 | 内容 |
|---|---|
| 清理 | 推荐清理项。顶部一条容量表 —— 全应用唯一的视觉重点 |
| 扫描 | 目录扫描,结果表可勾选 |
| 记录 | 清理历史(读 `trash-history.jsonl`),累计释放 / 成功 / 失败 |
| AI 助手 | ask / agent 两种问答。agent 由 Disk Intelligence Harness 驱动:磁盘感知、重复/开发环境识别、清理计划与风险评估、记忆与快照;弹窗确认后才删。服务商、base URL、模型、key 在设置里配 |
| 设置 | 缓存有效期、扫描条数、外观、AI 服务配置 |

配色是语义系统,不是装饰:玉色 = 能回收的空间,琥珀 = 需要你确认,赭红 = 删除动作。
深浅双主题,默认跟随 macOS 的浅色/深色设置,也可在设置里锁定。
所有字节数用 `tabular-nums` 等宽数字 —— 这个界面里数字是纵向堆叠的,不对齐没法扫读。

侧边栏底部是系统信息:**磁盘 / 内存 / CPU** 三条容量计,加平台标识。
每 5 秒刷新一次(窗口不可见时暂停)。CPU 使用率需要采样两次才有意义,
所以采集时会阻塞 250ms —— 命令因此跑在 `spawn_blocking` 上。

容量条填充色跟随语义:平时中性色,**吃紧时转琥珀**(磁盘可用 <10%、
内存占用 ≥90%、CPU ≥85%)。阈值是 Rust 侧的常量并有单测,
不散落在前端的 class 里。CPU 型号放在侧边栏那一行的 `title` 里 —— 168px 塞不下。

> 磁盘容量用 `sysinfo` 而不是自己调 `statvfs`:libc 在 Apple 平台把 `fsblkcnt_t`
> 声明成了 `c_uint`(u32),而 Darwin 实际是 u64 —— 结构体布局对不上,
> 手写 FFI 会静默读出垃圾数字(实测把 228 GiB 读成了 62 TB)。

## 规则引擎

`src/rules/mod.rs` 里是一张**数据表**,不是一堆判断逻辑 —— 每条规则只有
id / 名称 / 分类 / 路径模板 / 说明 / `risky` 标记:

- 路径模板支持 `~` 与 `%VAR%`(环境变量),运行时展开;展开不了的占位符原样保留,
  不会退化成空串去误删根目录
- `risky: true` 的项(下载目录、模拟器设备数据)前端默认不勾选
- `list_rules` 只做 stat,打开面板不等磁盘;`measure_rules` 用 rayon 并行测量,
  并跑在 `spawn_blocking` 上 —— Tauri 2 的同步命令在主线程执行,
  直接扫几 GB 的缓存目录会冻结整个窗口

macOS 收录 14 条(用户缓存、Xcode DerivedData、模拟器缓存、用户日志、
Homebrew / npm / Yarn / pip / Gradle / Cargo 缓存、废纸篓、下载),
Windows 收录 9 条(临时目录、崩溃转储、npm / pip / Gradle / Cargo 缓存等)。

## 删除流程

1. 勾选条目 → `preview_trash`:后端逐项复核大小与保护状态(只读)
2. 弹窗展示清单,被保护项标红并给出原因,「确认移动」按钮在全为受保护项时禁用
3. 确认后 → `delete_to_trash`:**重新校验一次**白名单(不信任前端),逐项 `trash::delete`
4. 每次操作追加 JSONL 审计日志到 app log 目录 `trash-history.jsonl`

保护规则(按路径分量比较,非字符串包含):
- 文件系统根目录、家目录本身及其上级
- macOS:`/System` `/usr` `/bin` `/sbin` `/etc` `/var` `/dev` `/private` `/Applications`
- 凭据与云同步:`~/.ssh` `~/.gnupg` `~/.aws` `~/.kube` `~/Library/Keychains` `~/Library/Mobile Documents`
- 刻意**不**保护 `~/Library`(缓存主目标),只保护其中上述子目录

注:trash 5.x 无反向恢复 API,因此「可撤销」= 用户从系统回收站手动还原 + 审计日志可追溯,不是程序内一键撤销。

## 测试

```sh
cargo test    # 含保护规则回归测试与一次真实的回收站往返
```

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
- [x] 安全层(回收站删除 + 路径白名单 + 预览确认 + 审计日志)
- [x] 规则引擎(macOS / Windows 真实缓存路径表 + 并行大小测量)
- [x] 进度改为独立 ticker 推送(大目录期间不再静止)
- [x] 扫描结果缓存(指纹 + TTL + 强制重扫)
- [x] 界面重构:侧边栏五视图 + 深浅双主题 + 设置/记录
- [x] AI 层 —— 对话接入(Ollama / OpenAI / Anthropic,base URL 可配置)
- [x] AI agent 模式 —— 本地工具循环(系统信息 / 清理规则 / 目录 / 读文件)+ 清理前弹窗确认
- [x] Disk Intelligence Harness —— 风险引擎(确定性判定)、规划引擎(收益预测)、记忆引擎(保护路径/偏好)、磁盘快照与增长分析、L0 上下文注入;确认弹窗显示每项风险标签
- [ ] AI 驱动的扫描分析(语义分类、自然语言 → 清理规则)
