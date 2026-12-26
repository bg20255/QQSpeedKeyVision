# QSpeedKeyVision

面向《QQ飞车》端游的 Windows 透明键位实时显示工具（适合直播 / 录屏）。  
使用 Rust + 原生 Win32/GDI 编写，单 exe 约 487 KB（498,688 字节）。

Windows 10/11 x64，当前版本 v1.0.1，MIT 许可。

> 本项目为独立开发的个人工具，不注入、不读写游戏进程，与腾讯官方无关。

## 效果展示

| 待机状态 | 按下点亮 |
| --- | --- |
| ![待机状态](docs/images/overlay-idle.png) | ![按下点亮](docs/images/overlay-lit.png) |

### 编辑模式

| 悬停边框与四角缩放点 | 拖动缩放（动图） |
| --- | --- |
| ![编辑模式悬停边框](docs/images/hover-frame.png) | ![拖动缩放](docs/images/resize.gif) |

### 锁定模式（点击穿透）

![锁定模式演示](docs/images/locked-mode.gif)

### 设置窗口

![设置窗口](docs/images/settings.png)

### 关于与更新

![关于与更新](docs/images/about.png)

## 主要特性

- **实时显示**：8 个独立键帽，按下即亮、松开即灭，自带防卡键兜底。
- **自由改键**：7 项功能 × 双按键（共 14 槽位），支持 `Delete` 清空、`Esc` 取消、冲突自动互换。
- **透明不抢焦点**：无边框置顶悬浮层，支持 **20%–200% 缩放** 与 **30%–100% 不透明度**。
- **双模式切换**：编辑模式可拖动/缩放/右键菜单；锁定模式彻底点击穿透，不干扰操作。
- **绿色便携**：配置与日志默认保存在程序同目录 `data/`（无权限时自动回退 AppData），单实例运行。
- **开源与反馈入口**：托盘 / 悬浮窗右键菜单「关于与更新…」提供 GitHub 仓库、检查更新与问题反馈，可一键复制配置/日志路径与诊断信息。
- **版本检查**：通过 GitHub Releases API 检测新版本，不自动替换程序文件。

## 快速使用

1. 双击 `QSpeedKeyVision.exe`（会请求管理员权限，用于与游戏保持同一权限级别以正常监听按键）。
2. 将游戏设置为 **窗口化** 或 **无边框窗口** 模式（独占全屏会遮挡悬浮窗）。
3. 通过 **系统托盘图标** 或 **编辑模式右键菜单** 打开设置、调整大小或退出程序。

### 默认键位

| 功能 | 第一按键 | 第二按键 | 点亮键帽 |
| --- | --- | --- | --- |
| 向前加速 | `↑` | `W` | `↑` / `W` |
| 向后减速 | `↓` | `S` | `↓` |
| 向左转 | `←` | `A` | `←` |
| 向右转 | `→` | `D` | `→` |
| 漂移 | `Shift` | `Q` | `Shift` |
| 氮气 / 道具 | `Ctrl` | `E` | `Ctrl` |
| 复位 | `R` | （无） | `R` |

### 快捷键

- `Ctrl + Alt + F8`：显示 / 隐藏悬浮层
- `Ctrl + Alt + F9`：切换 **编辑模式 / 锁定模式（点击穿透）**
- `Ctrl + 滚轮`：编辑模式下快速缩放

> 关闭设置窗口不会退出程序；请在托盘图标或右键菜单中选择「退出」。  
> 锁定模式下悬浮窗完全穿透，如需调整请双击托盘图标或按 `Ctrl+Alt+F9` 切回编辑模式。

## 常见问题

- **支持命令行参数吗？**  
  支持 `--assets <目录>`、`--config <文件>`、`--reset-config`、`--no-persist`、`-h/--help`。
- **缺素材能启动吗？**  
  `assets/keys/atlas.json` 与 `assets/keys/keys_atlas.bgra` 为必需文件；`effects_atlas.bgra` 缺失时会自动降级为无辉光模式。
- **如何更新？**  
  右键菜单「关于与更新…」→「检查更新」，程序在后台请求 GitHub `releases/latest` 并比较版本号：有新版本时打开 Release 下载页，已是最新则提示当前版本；检查失败不影响程序运行。更新包 `QSpeedKeyVision-vX.Y.Z-win64.zip` 下载后，先退出程序，再解压覆盖 `QSpeedKeyVision.exe` 与 `assets/`，`data/` 下的配置与日志保留不变。程序不会在后台下载或改写自身文件。

## 本地构建

环境：Windows 10/11 x64、Rust 1.95+（MSVC + Windows SDK）。

```powershell
cargo test --lib
cargo build --release
powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1
```

## 许可与声明

- 源代码采用 [MIT](LICENSE) 协议开源。
- 键帽素材来自自行截取的游戏画面，《QQ飞车》及相关素材版权归腾讯所有；使用前请自行确认符合游戏用户协议。