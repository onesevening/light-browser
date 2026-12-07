# Light Browser

Windows 上的 Rust + WebView2 轻量浏览器。使用系统安装的 Microsoft Edge WebView2 Runtime 渲染现代网页；**浏览器主进程和所有 WebView2 子进程的内存要一起计算**，复杂网站仍可能占用大量内存。

## 构建和运行

需要 Windows 10/11、WebView2 Runtime、MinGW-w64 GCC 和 `windres`。运行 PowerShell 7：

```powershell
cd D:/repos/light-browser
pwsh -NoProfile -File ./build.ps1
./target/release/light-browser.exe
```

`build.ps1` 在项目内的 `.toolchain/` 安装 Rust GNU 工具链（首次运行需联网），运行测试并构建 release 版本；不修改全局 PATH。当前机器使用已有的 `D:/LLVM/bin/gcc.exe` 和 `windres.exe`，其他机器须在 PATH 中提供 MinGW-w64 GCC 和 `windres`。构建缓存、工具链在 `.gitignore` 中排除。

脚本同时下载并校验 [aria2 1.37.0 官方 Windows x64 构建](https://github.com/aria2/aria2/releases/tag/release-1.37.0)，将 `aria2c.exe` 和许可文件放在 `target/release/`。运行时只查找浏览器旁的 `aria2c.exe`，不需要全局安装。

## 操作

- 自绘标签栏和地址栏跟随系统明暗主题。地址栏输入网址或关键词后按 Enter；无协议的网址默认 HTTPS，localhost 使用 HTTP。
- `+` / Ctrl+T 创建标签；点击标签 / Ctrl+Tab 切换；标签上的 `×` / Ctrl+W 关闭标签。网页要求打开新窗口的普通链接改在当前标签打开。
- `←`、`→`、`⟳` 分别后退、前进、刷新。前进和后退按钮按当前标签的 WebView2 历史启用；地址栏下的细线表示页面正在导航，不是页面资源的精确百分比。Ctrl+L 聚焦地址栏。窄窗口仍可滚动标签栏。
- 地址栏右侧的下载按钮打开当前会话的下载列表。文件默认保存在 Windows 的“下载”文件夹；可在启动前设置绝对路径 `LIGHT_BROWSER_DOWNLOAD_DIR` 来指定目录。

## 下载引擎与代理

可重发的普通 HTTP(S) 下载交给 aria2；服务器支持 Range 时最多使用 8 个并行连接，否则使用单连接。需要登录状态、POST、`blob:` 或无法确认可重发的下载留给 WebView2。浏览器不会把 Cookie 或认证标头传给 aria2。

aria2 默认按当前用户的 Windows 系统代理设置选择路线，支持手动 HTTP 代理、绕过规则和 Windows PAC/WPAD 解析。aria2 不支持系统设置中的 SOCKS、代理链或代理身份验证；不能使用系统代理时，下载列表会显示失败，不会改为直连重试。

## 内存策略及限制

标签和自绘工具栏各自使用 WebView2 控制器，共用同一个用户数据目录和浏览器进程。通常使用 `%LOCALAPPDATA%/LightBrowser/WebView2`；未自定义 `LOCALAPPDATA` 且以 Windows 低完整性运行时，使用系统指定的 `LocalLow/LightBrowser/WebView2`，和常规配置分开，不迁移原有数据。后台标签被隐藏并设置为 `Low` 内存目标，窗口最小化时也如此；这只是 WebView2 的内存**建议值**，不会保证固定内存上限，也不等同于强制挂起脚本。关闭标签会释放对应控制器。依赖 WebView2 Runtime 的版本支持低内存目标；旧版本仍可浏览但可能不支持该优化。

## 排查日志

浏览器会向 `%LOCALAPPDATA%/LightBrowser/browser.log` 追加记录：启动、控件创建、标签创建/切换/关闭、WebView2 初始化、导航结果、渲染进程故障、退出及接口错误。日志使用时间戳、进程号和标签 ID 串起调用链；**不记录访问的网址或搜索词**。日志文件无法打开或写入不会阻断启动：错误和本次会话的后续日志改发到 Windows 调试输出（可用调试器查看，不会保存到文件）。WebView2 仍需要可写的用户数据目录。可用 PowerShell 查看文件中最近的记录：

```powershell
Get-Content "$env:LOCALAPPDATA/LightBrowser/browser.log" -Tail 80
```

使用 `LocalLow` 的会话将日志写到 `LocalLow/LightBrowser/browser.log`（通常位于 `%USERPROFILE%/AppData/LocalLow`）。

如果调试输出提示 `cannot open log file ... Access is denied (os error 5)`，可检查提示中的路径是否可写。需要临时改用独立的可写配置目录时，在当前 PowerShell 窗口运行（网页数据和日志将保存在此目录，与默认浏览器配置分开）：
```powershell
$env:LOCALAPPDATA = 'D:/repos/light-browser/.toolchain/browser-data'
./target/release/light-browser.exe
```
运行真实 WebView2 冒烟检查（启动时的标题栏几何、工具栏“+”按钮、切换/关闭标签、大小调整、最小化/恢复、退出并核对日志）：
```powershell
pwsh -NoProfile -File ./tests/smoke.ps1
```

可加 `-BlockedLog` 验证仅日志路径不可写时，浏览器仍能启动并显示 WebView2 工具栏。

有 Python 3 时，可用本地 HTTP 测试页验证真实窗口前进/后退、aria2 Range 分段、下载文件校验和，以及 WebView2 原生 `blob:` 下载：

```powershell
pwsh -Sta -NoProfile -File ./tests/download-navigation.ps1
```

不包含扩展、书签同步、隐私模式或浏览器内存占用统计。
