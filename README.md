# QSpeedKeyVision

面向《QQ飞车》端游的 Windows 透明键位实时显示工具。程序以一块无边框、不抢焦点的置顶分层窗口仅绘制 8 个键帽，按键按下即时点亮、松开即熄灭；使用 Rust 与纯 Win32/GDI 实现，无界面框架、无运行时依赖，单个 exe 即可运行。

`Windows 10 / 11 x64` · `Rust 1.95+（edition 2024）` · `纯 Win32 / GDI` · `v1.0.0` · `MIT`

> 本项目为独立开发的个人工具，不注入、不读写游戏进程，与腾讯官方无关。

## 效果展示

图片位于 `docs/images/`，需要补充的文件名与拍摄建议见 [`docs/images/README.md`](docs/images/README.md)。

### 悬浮层状态

| 待机（全灭） | 按下点亮 |
| --- | --- |
| ![悬浮层待机状态](docs/images/overlay-idle.png) | ![按下按键时的点亮状态](docs/images/overlay-lit.png) |

### 编辑模式与菜单

| 悬停边框与缩放点 | 右键菜单（与托盘一致） |
| --- | --- |
| ![编辑模式悬停边框](docs/images/hover-frame.png) | ![悬浮层右键菜单](docs/images/context-menu.png) |

### 游戏内与系统界面

| 锁定模式叠加在游戏画面上 | 托盘菜单 |
| --- | --- |
| ![锁定模式游戏内效果](docs/images/in-game.png) | ![托盘菜单](docs/images/tray-menu.png) |

![设置窗口](docs/images/settings.png)

## 功能特性

- **键位实时显示**：8 个键帽使用独立精灵，按下点亮、松开熄灭；按住期间有 300 ms 状态对账兜底，避免丢失 key-up 导致常亮。
- **14 槽位自由改键**：7 项功能 × 第一 / 第二按键全部可改；`Delete` 清空、`Esc` 取消、冲突自动互换；`W` 与复位第二按键均为普通可改槽位，后者默认为空。
- **透明悬浮层**：无底板、无标题栏、不出现在任务栏，不抢占焦点（`WS_EX_NOACTIVATE`）；编辑模式下键帽间隙与透明边距同样属于可操作区域。
- **两种交互模式**：编辑模式支持悬停边框、整块拖动、四边 / 四角等比缩放（20%–200%）与右键菜单；锁定模式固定位置并整块点击穿透，鼠标输入全部交给下方程序。
- **原生菜单与设置**：编辑模式下的悬浮窗右键菜单与托盘菜单共用同一份菜单；设置窗口使用 Common Controls v6 原生控件，按系统 DPI 缩放。
- **全局快捷键**：`Ctrl+Alt+F8` 显示 / 隐藏，`Ctrl+Alt+F9` 编辑 / 锁定切换；热键被占用时不阻断启动，并在菜单与「关于」中标注。
- **管理员权限启动**：清单声明 `requireAdministrator`，资源管理器自动叠加 UAC 盾牌，启动后与游戏处于同一权限级别，软件内不再出现提权提示。
- **便携数据与可靠性**：配置与日志优先写入 `exe\data\`，不可写时回退 AppData；配置原子写入、损坏自动备份；单实例运行；锁屏 / 注销 / 断开连接时清零按键状态；`effects_atlas.bgra` 缺失时降级为无辉光。

## 键位映射

| 功能 | 第一按键 | 第二按键 | 点亮键帽 |
| --- | --- | --- | --- |
| 向前加速 | `↑` | `W` | `↑` / `W`（各自独立键帽） |
| 向后减速 | `↓` | `S` | `↓` |
| 向左转 | `←` | `A` | `←` |
| 向右转 | `→` | `D` | `→` |
| 漂移 | `Shift` | `Q` | `Shift` |
| 氮气 / 道具 | `Ctrl` | `E` | `Ctrl` |
| 复位 | `R` | （无） | `R` |

规则：

- 每个键帽（`ActionId`）对应点亮掩码中的一位，每个绑定槽位（`BindSlot`）唯一对应一个键帽。物理键经规范化虚拟键解析到槽位，再映射为键帽。
- 向前加速的第一、第二按键分别对应 `↑` 与 `W` 两个键帽；其余功能的两列共用同一键帽，例如按 `Q` 点亮「Shift / 漂移」键帽。
- 改键只改变触发键，不改变键帽图案。左 / 右 Shift 归一为 `Shift`，左 / 右 Ctrl 归一为 `Ctrl`。
- 任意槽位可绑定任意键盘键（`Esc` 保留用于取消）；改键时按 `Delete` 将该槽位置空。发生冲突时两个槽位自动互换旧键；向空槽位绑定一个已被占用的键时，该键直接移入，原槽位变空。
- 改键入口：托盘或悬浮窗菜单 →「设置…」→「按键映射」→ 对应槽位的「修改」；「恢复默认」一键还原默认映射。

## 工作原理

```text
物理按键
  → WH_KEYBOARD_LL 低级键盘钩子（UI 线程；回调仅匹配键位并 PostMessage）
  → MSG_KEY_DOWN / MSG_KEY_UP（14 槽位按下位图）
  → 8 键帽点亮掩码
  → 预乘 BGRA DIB 合成（辉光 / 阴影层 + 键帽层）→ UpdateLayeredWindow(ULW_ALPHA)
```

### 输入

- 钩子通过 `SetWindowsHookExW(WH_KEYBOARD_LL)` 安装在 UI 线程。回调只做虚拟键规范化、`KeyMap::slot_for` 查询与 `PostMessage`，不渲染、不阻塞，并始终调用 `CallNextHookEx` 透传事件，不拦截或改写系统输入。
- 改键捕获复用同一钩子：`Session.capture` 记录目标槽位，下一次按键执行绑定、清空或取消，随后投递 `MSG_CAPTURED` 刷新设置界面。
- 按住任意已绑定键期间启用 300 ms 定时器，用 `GetAsyncKeyState` 对账 14 个槽位，覆盖丢失的 key-up、消息投递失败以及锁屏期间的状态变化；全部松开即停止定时器，空闲时零渲染、零对账。
- 左 / 右 Shift（Ctrl）共用同一槽位：应用根据钩子消息附带的物理键码维护逐键按下状态，只有当一个槽位对应的所有物理键都已松开时才熄灭。该判断不在键抬起时查询 `GetAsyncKeyState`——系统在低级钩子返回之后才更新异步键状态，立即查询可能仍读到「按下」，从而把熄灭推迟到 300 ms 对账定时器（表现为抬键慢半拍）。
- 注册 `WTSRegisterSessionNotification`，在锁屏、注销、控制台 / 远程断开连接时立即清零按键掩码并保存配置；`WM_QUERYENDSESSION` / `WM_ENDSESSION` 保存配置。

### 渲染

- 悬浮层为 `WS_POPUP` + `WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`（可选 `WS_EX_TOPMOST`），整面通过 `UpdateLayeredWindow` 提交。
- 后台缓冲为 32 位预乘 BGRA DIB，尺寸 = 布局 556×190 + 两侧 24 像素辉光留白 = 604×238（再乘以键位缩放与显示器 DPI），宽高比锁定 604:238。
- 整面以 alpha = 1/255 的透明底填充：视觉上不可见，但避免分层窗口把 alpha = 0 的区域视作命中空洞，使编辑模式拥有完整矩形；不透明度烘焙进像素，`SourceConstantAlpha` 固定为 255。
- 每个键帽两次 `AlphaBlend`：`effects_atlas.bgra` 的辉光 / 阴影层在下，`keys_atlas.bgra` 的键帽本体在上；按下与松开只切换各自的精灵帧。`effects_atlas.bgra` 缺失或尺寸不符时自动跳过辉光层。
- 悬停边框（外深内青细线 + 四角手柄）在 `GdiFlush` 后直接写入 DIB；切入锁定模式时强制重绘一帧，避免上一帧的边框残留。

### 窗口与交互

- **编辑模式**：`WM_NCHITTEST` 在边缘 10 px（按 DPI 缩放）返回对应缩放命中码，其余区域返回 `HTCAPTION`，因此键帽间隙与透明边距都可按住拖动。`WM_SIZING` 锁定 604:238 并分别按宽 / 高换算；`WM_WINDOWPOSCHANGED` 以新尺寸重建 DIB 并立即提交，实现拖动中的实时预览；`WM_EXITSIZEMOVE` 做最终提交并保存位置与缩放。
- **锁定模式**：`WM_NCHITTEST` 返回 `HTTRANSPARENT`，并附加 `WS_EX_TRANSPARENT`，左键、右键、滚轮与拖动全部穿透到下方程序。
- `WM_NCLBUTTONDOWN`、`WM_NCRBUTTONDOWN`、`WM_SYSCOMMAND` 直接交给 `DefWindowProcW`，不持有 `RefCell` 借用，保证系统模态缩放循环内的消息可以正常重入。
- 右键菜单：整块命中为 `HTCAPTION` 时右键以 `WM_NCRBUTTONUP` / `WM_CONTEXTMENU` 到达，与 `WM_RBUTTONUP` 一并转为 `MSG_CONTEXT_MENU`；菜单在**不持有应用借用**的状态下弹出，打开期间按键与热键消息仍可正常处理。

### 启动、配置与资源

- `build.rs` 通过 `winresource` 嵌入多尺寸图标、版本信息与清单（Common Controls v6、PerMonitorV2 DPI、`requireAdministrator`）；`compile_for("QSpeedKeyVision")` 只把资源链接进主程序，编译失败直接 `panic!` 中止构建，版本号唯一来源为 `Cargo.toml`。
- 逻辑代码位于库目标 `src/lib.rs`，主程序是薄入口；`[[bin]] test = false`，单元测试只链接库，不继承提权清单，否则 `cargo test` 会因 error 740（需要提升）失败。
- 单实例：命名互斥量 `Local\QSpeedKeyVision.SingleInstance`；重复启动会唤起已运行实例的设置窗口后退出。
- 配置 schema 5：JSON 保存窗口状态（位置、大小、不透明度、置顶、模式）与 14 个槽位绑定（0 表示空）；加载时做范围钳制并通过交换规则重放绑定；写入使用临时文件 + 重命名原子替换；损坏文件备份为 `.json.broken` 后回退默认值。
- 便携存储：对 `exe\data\` 做真实写入探针，成功则配置与日志都在 `data\`；失败回退 `%APPDATA%\QSpeedKeyVision\config.json` 与 `%LOCALAPPDATA%\QSpeedKeyVision\logs\qspeed-keyvision.log`。便携写入在运行中失败时首次弹窗并尝试回退 AppData；`--config` 显式指定路径时不自动切换。
- 资源查找顺序：`--assets` → 环境变量 `QSPEED_ASSETS_DIR` → exe 同级及上三级 `assets` → 当前目录 `assets`。必需文件为 `keys/atlas.json` 与 `keys/keys_atlas.bgra`；`atlas.json` 校验版本、`pixel_scale`、布局尺寸、8 个键位唯一、纹理宽高上限 8192、精灵矩形不越界与 BGRA 字节数。
- 托盘创建失败时自动打开设置窗口并给出警告，避免无入口运行；开机自启功能已移除，启动时清理旧版本写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的残留值。

参考文档：

- [LowLevelKeyboardProc](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc)
- [UpdateLayeredWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-updatelayeredwindow)
- [AlphaBlend](https://learn.microsoft.com/en-us/windows/win32/api/wingdi/nf-wingdi-alphablend)

## 使用说明

### 运行要求

- Windows 10 / 11 x64。
- 每次启动都会请求管理员权限（UAC）：这是与游戏保持同一权限级别、保证低级键盘钩子能收到游戏按键所必需的，拒绝提权则程序不会启动。
- 游戏需使用窗口化或无边框窗口模式；独占全屏会绕过桌面合成，任何分层窗口都无法覆盖。

### 启动与退出

- 双击 `QSpeedKeyVision.exe`，通过 UAC 后悬浮层立即出现并全局生效，不判断当前前台窗口是否为游戏。
- 关闭设置窗口不会退出；使用托盘图标或悬浮窗菜单中的「退出」结束进程。
- 重复启动只会唤起已运行实例的设置窗口，不会创建第二个悬浮层。

### 模式与快捷键

| 操作 | 编辑模式（默认） | 锁定模式（点击穿透） |
| --- | --- | --- |
| 鼠标悬停 | 显示边框与四角手柄 | 不显示边框，不响应 |
| 左键 / 滚轮 | 拖动整块、边缘缩放、`Ctrl`+滚轮缩放 | 全部穿透给下方程序 |
| 右键 | 打开菜单 | 穿透给下方程序；菜单使用托盘或切回编辑模式 |
| 位置与大小 | 可移动、可缩放（20%–200%） | 固定，不可调整 |
| 切换方式 | `Ctrl+Alt+F9` / 托盘 / 菜单 / 设置窗口 | 同左 |
| 显示 / 隐藏 | `Ctrl+Alt+F8` 或菜单「显示键位」 | 同左 |

补充说明：设置窗口可调整键位大小（20%–200%）与不透明度（30%–100%），并可开关「始终置顶」与「锁定模式」。

### 菜单内容

悬浮窗右键菜单与托盘右键菜单一致：

- 显示键位（`Ctrl+Alt+F8`）
- 锁定模式（点击穿透）（`Ctrl+Alt+F9`）
- 键位大小 → 60% / 80% / 100% / 120% / 150% / 180% / 200%
- 设置…
- 打开配置目录
- 退出

托盘图标左键双击直接打开设置窗口。热键被其他程序占用时，对应菜单项显示「热键被占用」，功能不阻断。

### 设置窗口

- **按键映射（第一按键 / 第二按键）**：7 行 × 2 列只读输入框 +「修改」按钮，含「恢复默认」。
- **窗口与交互**：键位大小、不透明度、始终置顶、锁定模式（勾选 = 锁定 / 穿透，取消 = 编辑模式）。
- **通用**：打开配置目录、恢复全部默认、关于（数据模式、实际配置 / 日志路径、热键状态、运行权限说明）、关闭；页面内固定说明管理员启动方式与游戏内不显示按键时的排查方向。

### 数据位置与命令行

```text
QSpeedKeyVision-v1.0.0-win64\
├── QSpeedKeyVision.exe
├── assets\keys\{atlas.json, keys_atlas.bgra, effects_atlas.bgra}
├── assets\branding\icon.ico
├── data\                         ← 首次运行自动创建（便携模式）
│   ├── config.json
│   └── logs\qspeed-keyvision.log
├── docs\images\                  ← README 截图
├── README.md
└── LICENSE
```

| 参数 / 环境变量 | 说明 |
| --- | --- |
| `--assets <目录>` | 指定资源目录（默认按上述顺序自动查找） |
| `--config <文件>` | 指定配置文件；写入失败时不切换路径，仅提示 |
| `--reset-config` | 忽略已有配置，使用默认值启动 |
| `--no-persist` | 本次运行不写入配置 |
| `-h` / `--help` | 输出命令行帮助 |
| `QSPEED_ASSETS_DIR` | 指定资源目录（优先级低于 `--assets`） |
| `QSPEED_LOG` | 日志级别：`error` / `warn` / `info`（默认）/ `debug` / `trace` / `off` |

## 构建与发布

环境要求：Windows 10 / 11 x64、Rust 1.95+（edition 2024，开发环境 rustc 1.96.0）、MSVC 工具链、Windows SDK（`build.rs` 使用 SDK 中的 `rc.exe`，直接扫描 `Windows Kits\10\bin`，不依赖注册表）。

```powershell
cd QSpeedKeyVision
cargo test --lib                       # 单元测试（库目标，不触发 UAC）
cargo clippy --all-targets             # 静态检查
cargo build --release                  # target\release\QSpeedKeyVision.exe
powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1
```

- Release 配置：`opt-level = "z"`、`lto = "fat"`、`codegen-units = 1`、`panic = "abort"`、`strip = true`；成品 exe 460,288 字节。
- `scripts\build_release.ps1` 依次执行测试、Release 构建、暂存 `exe + assets\keys + assets\branding + README + LICENSE + docs\images`，输出 `dist\QSpeedKeyVision-v1.0.0\` 与 `dist\QSpeedKeyVision-v1.0.0-win64.zip`，并打印 SHA256。
- 持续集成：`.github/workflows/ci.yml` 在 `windows-latest` 上执行格式检查、`clippy -D warnings`、`cargo test --lib`、Release 构建，并检查 exe 内已嵌入 `requireAdministrator` 与 Common Controls v6 清单标记。

## 素材与图集

运行时只读取 `assets/keys/` 下的 `atlas.json`、`keys_atlas.bgra`（必需）与 `effects_atlas.bgra`（可选）；`keys_atlas.png`、`effects_atlas.png`、`preview_checker.png` 仅作预览，不参与加载。当前图集参数：`pixel_scale = 2`、`effect_pad = 24`、`body_pad = 0`、布局 556×190，8 个键位为 `shift / up / w / r / ctrl / down / left / right`。

`tools/build_assets.py` 记录并实现了原始素材处理流程：

1. 将 `assets/source/single/` 的 8 张单键截图按多模板 NCC 配准到同一坐标系。
2. 8 帧逐像素中值得到无辉光、无噪点的全灭基准。
3. 拟合背景并解析反解前景色，保留原图轮廓与黑边，消除蓝边；按颜色距离提取轮廓 alpha。
4. 用 `lit − idle` 差分还原按下时的真实青色辉光，作为独立图层。
5. 2× 预乘 BGRA 输出图集与 `atlas.json`，并生成预览；同时从 `assets/branding/icon_source.png` 生成多尺寸 `icon.ico` / `icon.png` / `icon_256.png`。

```powershell
pip install -r tools\requirements.txt   # Python 3.11+
python tools\build_assets.py
```

> 说明：当前仓库中的运行时图集是后续按合成的按键整图替换并扩展精灵矩形后的版本（`atlas.json` 已记录实际矩形与顺序），与脚本按 `assets/source/single/` 旧 8 帧生成的布局不一致。重新运行脚本会覆盖 `assets/keys/`；替换素材后需核对 `atlas.json` 中的键位顺序、坐标与 `keys_atlas.bgra` 的一致性。

## 性能与验证

| 项目 | 结果 | 说明 |
| --- | --- | --- |
| Release 体积 | 460,288 字节（约 0.44 MB） | 含图标、版本信息与完整清单 |
| 单次按键重绘 | 100%：约 1.1 ms；150%：约 2.8 ms；200%：约 2.9 ms | 本机实测（Windows 11，100% DPI，release 构建），含 DIB 填充、16 次 `AlphaBlend`、不透明度遍历与 `UpdateLayeredWindow` 提交；最差分别为 2.2 / 5.7 / 4.9 ms |
| 空闲开销 | 消息驱动；无按键时不渲染、无对账定时器 | 仅保留 40 ms 定时器轮询光标位置以维护编辑模式悬停边框 |
| 单元测试 | 20 / 20 通过 | 键位默认值、冲突互换、清空、脏数据钳制、配置往返保存、损坏备份、便携探针、图集与清单一致性、左右修饰键原始按键状态 |
| 静态检查 | `cargo clippy --all-targets` 无告警 | `cargo fmt` 统一格式 |
| 清单校验 | `mt.exe` 提取确认 `requireAdministrator`、`Microsoft.Windows.Common-Controls 6.0.0.0`、`PerMonitorV2` | 对成品 exe 实测 |

验证范围说明：构建、单元测试、配置 / 便携存储、图集校验、清单嵌入与单帧渲染耗时为本机实测；真实游戏内的按键显示、反作弊策略下的钩子可用性、UAC 交互与锁定 / 穿透手感需要在装有游戏的测试机上验证，开发环境未安装游戏客户端，因此未对此做结论性声明。

## 已知限制

| 场景 | 说明 |
| --- | --- |
| 独占全屏 | 分层窗口无法覆盖独占全屏，请使用窗口化或无边框窗口模式 |
| 反作弊 / 驱动级拦截 | 仅使用公开的 `WH_KEYBOARD_LL`，不注入、不读写游戏进程；若游戏以驱动级过滤全局键盘钩子，按键不会更新 |
| 管理员权限 | `requireAdministrator` 使每次启动都弹出 UAC，不支持以普通权限运行 |
| 锁定模式无右键菜单 | 锁定模式整块穿透，右键直接落到下方程序；菜单请使用托盘，或按 `Ctrl+Alt+F9` 切回编辑模式 |
| 键帽图案固定 | 改键只改变触发键，键帽仍显示原图（如按 `Q` 点亮「Shift」键帽）；`W` 键帽只受前进第二按键控制 |
| 热键冲突 | `Ctrl+Alt+F8` / `Ctrl+Alt+F9` 被占用时不阻断启动，菜单与「关于」会标注不可用，可改用菜单或设置操作 |
| 多显示器 | 已处理 `WM_DPICHANGED`，跨屏拖动后按新 DPI 重新布局并将窗口夹回工作区 |
| 素材替换 | 替换键帽素材需同步维护 `atlas.json` 与 `keys_atlas.bgra`，详见「素材与图集」 |

## 目录结构

```text
QSpeedKeyVision/
├── Cargo.toml / Cargo.lock / build.rs
├── src/
│   ├── main.rs                 入口：日志 → 参数 → 单实例 → 配置 → 资源查找 → app::run
│   ├── lib.rs                  库入口：app / core / platform / render / settings
│   ├── app.rs                  应用壳：消息窗口、按键状态、热键、托盘 / 悬浮窗菜单、持久化
│   ├── core/                   领域层：action / config / log / messages / session
│   ├── platform/               Win32 平台层：keyboard_hook / startup / tray / window
│   ├── render/                 渲染层：atlas / overlay
│   └── settings/               设置窗口：mod / controls
├── assets/
│   ├── keys/                   运行时图集（atlas.json / *.bgra）与预览 PNG
│   ├── branding/               图标源文件与生成的多尺寸图标
│   └── source/single/          8 张单键原始截图
├── tools/                      build_assets.py / requirements.txt / asset_report.json
├── scripts/build_release.ps1   Release 构建与便携包打包
├── docs/
│   ├── images/                 README 截图（文件要求见 images/README.md）
│   └── assets_preview.png      素材状态检视图
├── .github/workflows/ci.yml
├── README.md / LICENSE / .gitignore
```

## 许可与声明

- 代码以 MIT 许可发布，见 [`LICENSE`](LICENSE)。
- 第三方依赖：`windows`（windows-rs，MIT / Apache-2.0）、`serde` / `serde_json`、`log`、`anyhow`；构建期使用 `winresource`。
- 键帽素材来自自行截取的游戏画面；《QQ飞车》及游戏内素材版权归腾讯所有。本项目为独立的个人工具，不注入、不修改游戏，与腾讯官方无关；使用前请自行确认符合游戏用户协议。
