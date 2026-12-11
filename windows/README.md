# WinLayout · 窗口布局管家

Tauri 2 + Rust（Win32 API）实现的窗口布局管理器，放在 `app-my-app/windows/`。
前端是纯静态 HTML/JS/CSS（无需 Node 依赖，`withGlobalTauri` 注入 IPC），
后端 Rust 负责窗口枚举、样式修复、启动应用、摆放窗口、托盘、热键、贴边钩子。

`WindowHalf.ahk` / `WindowHalf.exe` 是此前的 AHK v2 版，保留作参考，不再需要运行。

---

## 一、原先（AHK 版 WindowHalf）的能力，全部保留

| 旧功能 | 本版实现 |
| --- | --- |
| 无边框 / POPUP 窗口改成可缩放 | 去 `WS_POPUP`、加 `WS_OVERLAPPEDWINDOW`、`SWP_FRAMECHANGED` 重算非客户区、去置顶、`ClipCursor(0)` 解鼠标锁 |
| 左半屏 / 右半屏 / 铺满工作区 / 还原 | `Win+Alt+1/2/3/4`、`Win+Alt+方向键`、托盘菜单、命令行 `--left/--right/--full/--restore` |
| 目标窗口锁定 | `Win+Alt+0` 锁定前台窗口；自动挑选优先匹配 `RedEagle.Monitor` / `REDAgent.exe`，其次「无边框且覆盖大部分工作区」，最后前台窗口 |
| 保持状态守护 | 每 300ms 幂等检查：样式被改回 POPUP/无边框时自动修复（`guard_tick` 只管样式，不干预窗口位置/大小/最大化），`Win+Alt+G` 开关 |
| 原始样式/矩形可跨进程还原 | 记录在 `layouts.json` 的 `originals`，`--restore` / `Win+Alt+↓` 还原 |
| 托盘、开机自启、日志、窗口信息 | 托盘右键菜单、HKCU Run 自启项、`winlayout.log`、`Win+Alt+I` 信息 |
| DPI 感知、显示器工作区 | `SetProcessDpiAwarenessContext(-4)` + `MonitorFromWindow/GetMonitorInfoW` |
| 命令行单次模式 | 见下方命令行一节 |

## 二、新功能

1. **布局保存**：多个命名布局保存在程序目录 `layouts.json`（归一化比例坐标，换分辨率也能还原）；编辑器自动保存 + 显式「保存」按钮（`Ctrl+S`）。
2. **★ 保存当前布局**：一键把桌面上现有窗口的**位置、大小、Z 序、启动命令（exe 全路径）、进程名/类名**抓取成布局；可勾选窗口，**重叠窗口自动合并为同一分区的多个层**。工具栏按钮、托盘菜单、`Win+Alt+S`、命令行 `--capture` 都能用。
3. **应用布局能打开对应 app 并布局好**：按 进程名 → 类名 → 标题 匹配已开窗口；没找到就用 `ShellExecuteW` 启动命令、轮询等窗口出现（超时可设），再修样式、按矩形 + Z 序 + 层叠偏移摆好；摆位自动补偿 Windows 隐形缩放边框（按 DWM 可视边界对齐），相邻窗口无缝不留空隙。
4. **支持 app 重叠多层布局**：一个分区可放多个应用层（layers 从底到顶），应用时按序抬 Z 序并做层叠偏移；画布上以层叠卡片展示，可上移/下移/置顶/删除/编辑。
5. **拖动改变布局**：画布里拖动分区移动、拖边缘/四角改大小；开启「联动相邻分区」时，拖动共享边界会带着邻居一起变；可拆分、新建、删除、置顶分区，或双击空白新增。
6. **支持贴边**：
   - 编辑器：拖动时吸附屏幕边、中线、其它分区边缘（阈值可设），显示辅助线；
   - 桌面实时拖动：低级鼠标钩子在松手时把贴近屏幕边的窗口吸附为左/右半屏、顶部铺满、下半屏或四分之一屏；**按住 Ctrl 拖动**则落入当前布局里最近的分区；
   - 默认热键 `Win+Alt+方向键` 直接贴边（可自定义）。
7. **快捷键自定义 / 留空 / 全关 / 占用检测**：23 个动作逐项改键，留空即禁用，总开关一键全关；
   「检测占用」给出逐键状态、WM_GETHOTKEY 确证结果、可疑进程候选，并支持「关闭候选 → 自动重测 → 推断占用者」的排除法（详见第三节）。
8. **红蜘蛛窗口盒**（内置，见第九节）：把红蜘蛛广播弹的无边框全屏窗口 `SetParent` 塞进一个普通窗口，
   子窗口物理上越不出宿主客户区，霸不了屏；平时隐藏，一全屏就弹出，关窗即本轮放行。
9. **键鼠守卫**（见第十节）：红蜘蛛「锁键鼠」时用 `redhooks.dll` 装全局键鼠钩子，守卫会找到并结束那个
   钩子线程——钩子随线程销毁，键盘鼠标立刻恢复，广播画面在别的线程上照常刷新。

## 三、快捷键（可自定义 / 可留空 / 可全关 / 可检测占用）

点顶部「快捷键」按钮（或托盘「快捷键设置 / 检测占用…」）打开设置面板：

- **逐项自定义**：输入框直接写组合键，如 `Win+Alt+K`、`Ctrl+Alt+F12`、`Win+Shift+Left`；
  支持 Win/Ctrl/Alt/Shift + 数字、字母、F1~F24、方向键、Space/Enter/Tab/Esc/Home/End/PageUp/PageDown/PrintScreen 等。
- **留空 = 禁用该动作**；「全部留空」一键清空，「恢复默认」一键还原。
- **总开关**：关掉「启用全部快捷键」后一个都不注册（托盘菜单、界面按钮、命令行不受影响）。
- 保存后**立即生效**：系统线程注销全部旧热键并严格按设定值重新注册；每行显示「已生效 / 未生效」。
- **不自动回退**：任何键位（包括默认值）注册失败就如实记为被占用，不会偷偷换成别的组合。

默认键位（只是初始值，全部可改）：

| 快捷键 | 作用 |
| --- | --- |
| `Win+Alt+Shift+1~9` | 应用第 N 个布局 |
| `Win+Alt+S` | 保存当前布局（时间戳命名） |
| `Win+Alt+1 / 2 / 3 / 4` | 旧版：左半屏 / 右半屏 / 铺满 / 还原 |
| `Win+Alt+← / → / ↑ / ↓` | 左半屏 / 右半屏 / 铺满 / 还原 |
| `Win+Alt+0` | 锁定前台窗口为目标 |
| `Win+Alt+G` | 保持状态守护开关 |
| `Win+Alt+I` | 窗口信息（写入日志/状态栏） |
| `Win+Alt+R` | 还原原状 |
| `Win+Alt+B` | 红蜘蛛窗口盒开关 |
| `Win+Alt+K` | 键鼠守卫开关 |
| 拖动窗口时按住 `Ctrl` | 松手后落入当前布局最近的分区 |

关闭主窗口 = 最小化到托盘，进程常驻；托盘「退出」才真正结束。

> **被占用时不自动回退**：所有键位都严格按设定值注册；`RegisterHotKey` 返回
> `1409 ERROR_HOTKEY_ALREADY_REGISTERED`（本机实测 `Win+Alt` 组被 PowerToys / PixPin / IDE 等占用）
> 就记为失败，该行显示「未生效」。请用「检测占用」定位占用者，然后把这个键改成空闲组合或留空；
> 托盘菜单、界面按钮与命令行始终可用，不受影响。

### 快捷键占用检测

点「检测占用」（或命令行 `--hotkeys`）会逐键试注册，给出：可用 / 被占用 / 留空 / 格式无效 / 已关闭。
检测时先临时注销本程序的热键，因此不会把「自己」算成占用者。

Windows **没有公开 API** 反查 `RegisterHotKey` 的持有者，工具用三层信息定位占用程序：

1. **确证**：向所有顶层窗口发 `WM_GETHOTKEY`，找到用 `WM_SETHOTKEY` 机制设置了同一组合的窗口，
   直接给出进程名、PID、exe 路径；
2. **候选**：枚举所有进程（含隐藏/托盘窗口）按可疑度打分，标出常见的全局热键工具、IDE、输入法、
   系统组件，列出 PID 与 exe 路径；
3. **差异推断（一键闭环）**：候选进程每行有「关闭窗口 / 结束进程」按钮（需二次确认，系统组件会被拒绝）。
   点击后工具自动重新检测；若某键从「被占用」变「可用」，就会把这次消失的进程标为**推断的占用者**；
   若占用状态没变，会提示「它不是占用者，继续排查下一个」。逐个排除即可定位到具体程序。

> 完全精确的持有者查询需要向所有 GUI 进程注入 DLL 并监听 `WM_HOTKEY`
> （Hotkey Detective / hkdetect 的做法）。本工具刻意不注入其它进程；
> 「关闭可疑程序 → 重新检测」可在不注入的前提下定位到具体程序。

## 四、命令行

```bat
winlayout.exe --left            :: 左半屏（自动挑目标窗口）
winlayout.exe --right
winlayout.exe --full
winlayout.exe --restore
winlayout.exe --apply "开发"     :: 应用布局（会启动缺失的 app）
winlayout.exe --capture [名称]   :: 保存当前桌面为布局
winlayout.exe --list             :: 列出布局
winlayout.exe --hotkeys          :: 逐键检测占用 + 可疑进程候选，结果写 cli-output.txt
winlayout.exe --stop-probe <PID> [--force]  :: 检测辅助（谨慎）：关闭/结束可疑进程后再 --hotkeys 对比
winlayout.exe --selftest         :: 只读自检（窗口/工作区/显示器/设置），结果写 cli-output.txt
winlayout.exe --demo             :: 用自己启动的记事本跑一遍 启动→摆放→还原→关闭 全流程
winlayout.exe --info | --lock
winlayout.exe --box              :: 开着红蜘蛛窗口盒启动（等同把设置里的开关打开）
```

CLI 输出同时写入 `cli-output.txt` 与 `winlayout.log`（GUI 子系统下不一定有控制台）。

## 五、构建

```bat
cd E:\HOME\Code\app\app-my-app\windows
cargo build --release
```

本目录已附带编译好的 `winlayout.exe`（5.2 MB）。程序以自身所在目录作为数据目录
（`layouts.json` / `winlayout.log` / `cli-output.txt`），所以从本目录直接运行即可；
若移动 exe，布局数据不会跟着走。改代码后把 `target\release\winlayout.exe` 复制回本目录。

- 需要 MSVC 工具链 + Windows 10/11 的 WebView2 Runtime（本机已具备）。
- crates.io 官方 index 在本机解析极慢，已把 rsproxy 稀疏镜像配置到**全局** `~/.cargo/config.toml`；
  项目内 `.cargo/config.toml` 另留一份相同配置（项目级优先，便于仓库 clone 后直接构建），删任意一份都不影响另一份生效。
- 依赖：`tauri 2`、`serde`/`serde_json`、`chrono`；Win32 调用全部手写 FFI（`src/ffi.rs`），不引入 windows-sys。

## 六、代码结构

| 文件 | 职责 |
| --- | --- |
| `src/ffi.rs` | Win32 API 声明、常量、结构体、宽字符串工具 |
| `src/model.rs` | 数据模型、`layouts.json` 持久化、日志、开机自启 |
| `src/win.rs` | 窗口枚举/信息、样式修复、摆放、启动、工作区、窗口匹配 |
| `src/engine.rs` | 应用布局、保存当前布局、快速分屏、贴边、守护、自检/demo |
| `src/boxwin.rs` | 红蜘蛛窗口盒：宿主窗口、扫描/套住/还原、120ms 守护、状态回写 |
| `src/input.rs` | 键鼠守卫：找 `redhooks.dll` 里的钩子线程并结束它（Toolhelp + NtQueryInformationThread） |
| `src/hotkeys.rs` | 23 个动作定义、组合键解析、逐键占用探测、WM_GETHOTKEY 确证、候选进程评分与差异推断 |
| `src/sys.rs` | 系统线程：托盘、热键、鼠标钩子、定时器 |
| `src/commands.rs` | Tauri 命令 |
| `src/main.rs` | 入口、CLI、Tauri Builder |
| `ui/` | 可视化布局编辑器（画布拖动/贴边/多层、属性面板、对话框） |

## 七、注意

- 应用布局会移动/抬高其它程序窗口，属于预期行为；`fix_style` 只改窗口样式，不改程序内部数据，随时可「还原原状」。
- 「保存当前布局」记录的是窗口所属进程的 exe 路径；UWP/系统组件或无法查询路径的窗口可能只记录到进程名，之后启动时请在属性面板补一条启动命令。
- 多显示器：矩形以主工作区归一化；实时贴边按窗口所在显示器的工作区计算。
- 旧 AHK 版有「以管理员重启」菜单项；实测普通权限即可改样式（旧版日志 admin=0 也成功），
  所以本版不自动 UAC 提权；个别特权进程窗口若改不动，右键 `winlayout.exe` → 以管理员身份运行即可。
- Windows 自带「贴靠窗口」若同时开启，拖到屏幕边缘可能与本工具叠加生效，可在设置里关掉本工具的贴边。

## 八、RedSpiderBox · 红蜘蛛窗口盒

> 这个能力现在**已内置进 WinLayout**（见第九节），日常用内置版即可；
> `RedSpiderBox.exe` 作为独立的单文件版保留，适合不想常驻 WinLayout 的场合。

红蜘蛛（`D:\programs\Red Spider\REDAgent.exe`）广播时会自己弹一个无边框全屏窗口，把整个桌面盖掉。
`RedSpiderBox.exe` 把那个窗口**物理上塞进一个普通窗口**：改成 `WS_CHILD` 再 `SetParent` 到宿主，
子窗口不可能越出宿主客户区，所以它再“全屏”也只能待在框里。

| 项 | 说明 |
| --- | --- |
| 识别 | 目标进程的顶层窗口、可见、无边框（`WS_POPUP` / 无 `WS_CAPTION`）、覆盖任一块显示器 ≥85% |
| 处理 | 去 `WS_POPUP` / `WS_CAPTION` / `WS_THICKFRAME` / `WS_EX_TOPMOST`，加 `WS_CHILD`，`SetParent` 到宿主，按客户区大小摆放 |
| 守护 | 120ms 一轮：窗口被重建、样式被改回、父窗口被摘掉、位置被摆回全屏都会重新套上；`WS_VISIBLE` 不强制，程序自己隐藏就让它隐藏 |
| 还原 | 关窗或 `Ctrl+Alt+Shift+X` 时按记录的原始 style / exstyle / rect 还原 |
| 清场 | 目标窗口销毁后计数归零，宿主回到待命 |

### 用法

```powershell
RedSpiderBox.exe                                  # 默认盯 REDAgent / RedEagle.Monitor / repview / edpaper / PerformanceCheck
RedSpiderBox.exe --dir="D:\programs\Red Spider"   # 按安装目录匹配，改名或多进程也认（推荐）
RedSpiderBox.exe --clamp                          # 备选：不塞进本窗口，只去边框 + 加标题栏 + 限定位置
RedSpiderBox.exe --min                            # 启动即最小化，后台盯着，任务栏点开就能看
RedSpiderBox.exe --topmost                        # 宿主置顶
RedSpiderBox.exe --w=1200 --h=675 --x=100 --y=100 # 宿主初始位置尺寸，之后记在 redspiderbox.state
```

热键：`Ctrl+Alt+Shift+R` 暂停/恢复（放行全屏）、`Ctrl+Alt+Shift+T` 置顶、`Ctrl+Alt+Shift+X` 还原并退出；
右键宿主窗口有同样菜单。

### 编译

```powershell
%WINDIR%\Microsoft.NET\Framework\v4.0.30319\csc.exe /target:winexe /platform:x86 `
  /out:RedSpiderBox.exe /r:System.Windows.Forms.dll /r:System.Drawing.dll RedSpiderBox.cs
```

零第三方依赖，单文件 22 KB。必须 `x86`：目标进程是 32 位，同位数改 style 最稳。

### 已知边界

- 只解决「霸屏」。红蜘蛛的 `redhooks.dll` 全局键鼠钩子不受影响：老师开「锁定键鼠」时键盘照样被吞；
  鼠标 confinement 每轮 `ClipCursor(NULL)` 会解掉。
- `--clamp` 不和窗口位置较劲：只在它又铺满屏幕时才摆回去，用户自己拖走就随它。
- 别同时让 WinLayout 的「保持状态守护」管同一个窗口，两边的样式改写会互相打回去。

## 九、内置窗口盒（WinLayout 版）

机制和第八节一样（去 `WS_POPUP`/`WS_CAPTION` → 加 `WS_CHILD` → `SetParent` 到宿主 → 按客户区摆放），
但由 WinLayout 的系统线程统一驱动，和布局、热键、托盘共用一个进程、一份设置。

**开关的五个入口**

1. 设置 → 勾「红蜘蛛窗口盒」→ 保存；
2. 顶部「窗口盒」按钮：看状态 / 已捕获列表，放行、打开空盒子摆位置、开关；
3. 托盘右键「红蜘蛛窗口盒」勾选项；
4. 热键 `Win+Alt+B`；
5. 命令行 `winlayout.exe --box`。

状态栏右侧会显示「窗口盒 待命 / 已包住 N / 已暂停 / 关」。

**设置项**（`layouts.json` 的 `settings`）

| 键 | 默认 | 说明 |
| --- | --- | --- |
| `box_enabled` | `true` | 总开关；关掉就不扫描、不弹窗 |
| `box_targets` | `REDAgent.exe,RedEagle.Monitor,repview.exe,edpaper.exe,PerformanceCheck.exe` | 按进程名认，逗号/分号/竖线分隔 |
| `box_dir` | 空 | 按安装目录前缀认（如 `D:\programs\Red Spider`），改名或多进程也能认，建议填 |
| `box_topmost` | `true` | 宿主置顶，广播时浮在工作窗口上方 |
| `box_bounds` | `0,0,0,0` | 上次宿主位置尺寸，拖到哪下次还在哪；全 0 时在第一屏居中 |

**行为**

- 每 **120ms** 一轮（比守护的 300ms 快，全屏一出现就套住）：清死窗口 → 扫描 → 套住 → 复检位置/父子关系/样式；
- 没内容时宿主隐藏，有内容才弹出；宿主最小化/被遮住都不影响套住；
- 点宿主关闭按钮 = **本轮放行**（还原窗口、隐藏宿主），托盘/热键再开一次即恢复接管；
- **窗口上任意位置右键**弹自己的菜单：`窗口置顶`（勾选项，取消勾选后允许被别的窗口盖住）/ `最大化`·`还原大小` / `放行（本轮隐藏窗口盒）`。
  右键由进程内的 `WH_MOUSE_LL` 钩子截获（否则落在里面的红蜘蛛窗口上，菜单根本轮不到我们），钩子同时吞掉这记右键、不让红蜘蛛弹它自己的菜单；
  托盘里也有一份「窗口盒置顶」勾选项。
- 宿主可以像普通窗口那样最大化 / 还原：`show()` 只在窗口真的隐藏时才调 `ShowWindow`，
  因为 `SW_SHOWNOACTIVATE` 会把最大化窗口还原成普通尺寸 —— 每 120ms 调一次就成了「点放大、闪一下又缩回去」；
  最大化状态不写进 `box_bounds`，免得下次开盒直接整屏。
- 关掉开关或退出 WinLayout 会还原所有被套窗口的 style / exstyle / rect。

**为什么霸不了屏**：`WS_CHILD` 子窗口由窗口管理器裁剪到父窗口客户区，即使它把自己 `SetWindowPos` 到整屏，
也只会渲染在框内 —— 不去改它的尺寸/状态，只改父子关系和样式，程序自己的逻辑照常跑。

**实测边界**（本机，150% 缩放单屏 2560×1440）

- 32 位目标 × 64 位宿主：`SetWindowLongPtrW` + `SetParent` 实测生效（user32 内部跨位数处理）。
  用 32 位假全屏程序验证：套住后 style `0x56000000`（含 `WS_CHILD`、无 `WS_POPUP`/`WS_CAPTION`）、
  parent = 宿主、客户区 1043×557 与宿主 `GetClientRect` 完全一致，画面完整渲染且在框内被裁掉。
- 窗口盒只管霸屏（第九节）；键鼠被锁交给第十节的键鼠守卫，两者互不影响。
- 同一时间只留一个管理者：内置版和独立版 `RedSpiderBox.exe` 别同时开，样式会互相打回去。

## 十、键鼠守卫（不让红蜘蛛锁键鼠）

红蜘蛛的「锁定键鼠」不是 `BlockInput`，而是 `redhooks.dll` 用 `SetWindowsHookExW` 装**全局低级键鼠钩子**
（该 DLL 导出 `_EnableInputMessage` / `_DisableInputMessage`，内部 `CreateThread` 起一条专用线程跑钩子消息循环）。

**做法**：每 300ms 一轮，在目标进程里找「线程起始地址落在 `redhooks.dll` 模块范围内」的线程，
`TerminateThread` 结束它。钩子属于线程，线程一退出，系统就把它们全部销毁 —— 键鼠立刻恢复；
广播的画面/网络在别的线程上，照常刷新。

**为什么这么准**：本机实测 REDAgent 空闲时**没有**任何 `redhooks.dll` 范围内的线程，钩子只在「锁」的时候才装 ——
所以「存在这个线程」就等于「正在锁键鼠」。这也顺便绕开了一个坑：钩子一旦吞掉输入，
`GetAsyncKeyState` / `GetLastInputInfo` 都不再更新，靠"检测输入被吞"是检测不出来的，只能看线程。

**验证**（本机实跑）

- 假 `redhooks.dll`（Rust cdylib，DLL 内起线程装 `WH_KEYBOARD_LL` 吞键）+ 32 位宿主进程：
  守卫日志精确命中 `tid=14504 start=0x70F097B0`（模块范围 `0x70F00000 + 0x21000`），
  拆完无残留钩子线程，宿主进程存活、其余 6 条线程照常；
- 「拆掉后输入恢复」用 HookLab（每秒 `SendInput` 一个无害的 F24，统计自己钩子收到几次）验证：
  被吞时计数为 0，跨进程结束钩子线程后立即恢复；同一实验也确认了另一个进程的钩子确实能吞掉全系统的键。

**开关**：设置 / 窗口盒对话框 / 托盘「键鼠守卫」/ `Win+Alt+K`；设置项 `input_guard`（默认开）。
已拆次数显示在窗口盒对话框里，日志里每次拆都会记线程号和累计次数（前 1 次、之后每 20 次记一条）。

**边界与风险**

- 这是在"动别人的进程"：结束的那条线程只跑钩子消息循环，实测宿主不受影响；但万一某版本把它当关键线程，
  可能让红蜘蛛异常 —— 出问题把 `input_guard` 关掉即可，广播和窗口盒都不受影响。
- 红蜘蛛若立刻重装钩子，守卫最快 800ms 拆一次（防互相抢），中间可能有一瞬间仍被吞。
- 只对 `box_targets` 名单里的进程生效（默认 REDAgent 等）；名单在「设置」里改。
