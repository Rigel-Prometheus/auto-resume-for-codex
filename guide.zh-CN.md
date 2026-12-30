---
layout: default
title: "auto-resume 自动续跑使用指南：安装、使用与故障排查"
description: "自动续跑（auto-resume for Codex）的完整使用指南：准备工作、安装与卸载、面板用法、WSL、隐私、局限和故障排查。"
guide: true
lang: zh-CN
image: { path: /assets/preview.zh-CN.png, width: 1200, height: 630, alt: "夜里，一条白龙趴在房子旁，看着窗内打开的笔记本电脑。放心去睡。额度一重置，Codex 接着干活。" }
---

# auto-resume 自动续跑：使用指南

[首页](zh-CN.html) · [English (US)](guide.html) · **简体中文**

**🌐 应用界面支持 11 种语言：** English · Deutsch · Español · Français · Italiano · Português (Brasil) · 日本語 · 한국어 · 简体中文 · 繁體中文（台灣） · 繁體中文（香港）

**[GitHub 上的源代码](https://github.com/Rigel-Prometheus/auto-resume-for-codex)** · [下载](https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases/latest) · [问题反馈](https://github.com/Rigel-Prometheus/auto-resume-for-codex/issues)

<p align="center">
  <img src="assets/A%20Ride%20On%20The%20Gentle%20Luminous%20Dragon.webp" alt="A Ride On The Gentle Luminous Dragon" width="480"><br>
  <sub><i>骑在银龙的背上</i>，由 GPT Image 绘制</sub>
</p>

给某个 Codex 对话预先留好一条提示，或者预约一个全新的 Codex 会话，到时候自动替你发出：可以在用量额度重置之后立刻发送，也可以在你指定的时间发送。

**让你的 AI 智能体来安装。** 把下面这句话粘贴给 Codex，或其他能在你电脑上运行命令的智能体：

<pre><code style="white-space: pre-wrap; user-select: all">请从 https://github.com/Rigel-Prometheus/auto-resume-for-codex 帮我安装 auto-resume：按其 README.zh-CN.md 中“为用户安装”一节操作，只从该仓库的最新 Release 下载，用 GitHub 列出的 SHA-256 校验文件，安全警告和权限授予都留给我自己处理。</code></pre>

它暂时还没有代码签名，而且[几乎完全由 AI 编程代理开发](#️-开发方式使用前请先阅读)。想自己安装？见[获取方式](#获取方式)。

**适用范围：** 只支持 Codex 对话（会话），不支持 ChatGPT 的工作区或文档类会话。

**翻译：** Deutsch、Español、Français、Italiano、Português (Brasil) 和 한국어 仍有待校对。如果你会其中某种语言，欢迎帮忙修正：文字都在 [desktop/ui/locales](desktop/ui/locales) 里。

> 本项目为独立项目，与 OpenAI 无关，未获得 OpenAI 的认可或赞助。Codex 和 ChatGPT 是 OpenAI 的商标。

## 为什么要做这个工具

我经常在长任务进行到一半时碰到 Codex 的用量上限，而且多半是在深夜。想让任务继续下去，唯一的办法就是熬夜等额度重置，只为了敲一句“继续”。Codex 以前可以给单个对话设置定时任务，但最近的一次更新（26.1117.31558）把这个功能去掉了。于是我做了这个小工具：它替我等到额度重置，再把下一条提示交给 Codex，我就可以安心去睡觉了。

## ⚠️ 开发方式：使用前请先阅读

**这个项目几乎完全由 AI 编程代理开发**（也就是常说的 “vibe coding”）。代码的编写、审查、测试和调试由 DeepSeek、Anthropic 的 Claude 和 Google 的 Gemini 完成。我负责确定方向、制定规则并进行测试；代码并不是我手写的。

如果你不愿意使用以这种方式开发的软件，请不要使用本项目。

## 它能做什么

**它就在你的 Codex 窗口上。** 一个小小的**悬浮按钮**直接停在 Codex 上，你在哪个对话里，就在哪个对话里预约：不用切换到另一个应用，不用查对话 ID，也不用翻找面板。

<p align="center">
  <img src="assets/demo.gif" alt="点开 Codex 窗口上的悬浮按钮，写一条带有图片、技能和 MCP 服务器的提示，预约到额度重置后发送，悬浮按钮开始倒计时，最后删除这条预约" width="600">
</p>

- 点开悬浮按钮，当前正在看的对话已经自动选好。可以直接用预先填好的提示（“从上次停下的地方继续这个任务。”，也可以在设置窗口的 **默认提示** 里换成你自己的），也可以自己写；选好发送时间，再点**预约**。之后悬浮按钮会显示距离下一条预约的倒计时。
- 如果你已经在 Codex 里写好了下一条提示，或者按 Tab 接受了它建议的提示，面板打开时会直接用这段文字，代替预先填好的提示。
- **额度重置后**（默认）会在你的用量窗口重置后发送提示，并显示实际的重置时间。你也可以指定时间，或者立即发送。
- 它能识别 Codex 里当前打开的是哪个对话，所以大多数时候不用你手动选择；拿不准的时候，它会让你来选。
- 到了时间，它通过 Codex 自带的 `codex queue` 命令把提示交给 Codex。**这一轮由 Codex 自己运行**，在那个对话里进行，使用那个对话本身的设置和权限。
- 可以像在 Codex 自己的输入框里那样，给提示附上文件和图片。
- 可以把该对话可用的 Codex 技能加进提示，像在 Codex 里一样显示为标签。
- 可以在提示里引用 MCP 服务器，或它提供的某个工具或资源，供 Codex 使用。
- 还可以在预定时间**新建一个 Codex 会话**：在你的某个 Codex 项目里（或不属于任何项目），使用你选的模型、推理强度、模式（默认、Plan 或 Goal）和沙盒。
- 所有数据都留在你的电脑上：没有账号，没有服务器，也没有遥测。

**目前状态：** 可在 macOS 和 Windows 11 上使用，均已在真实设备上测试过；Linux 支持仍是[实验性](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md#linux实验性)的。目前还不支持在预定时间唤醒处于睡眠状态的电脑（见[局限](#局限)）。

## 你需要准备

- **Codex 桌面应用**，并用你的 ChatGPT 账号登录（使用 API key 登录会被拒绝）。
- **Codex CLI**，版本要足够新，带有 `codex queue` 命令。
  - **macOS**：无需额外操作。auto-resume 会使用你安装的 `codex`；如果没有，就用 Codex 应用自带的那一份。
  - **Windows**：需要自己安装，因为 Windows 不允许其他程序启动 Codex 应用自带的那一份。如果没有安装，面板会显示要运行的命令。如果是用 npm 安装的，应用会直接使用包里的 `codex.exe`，而不是 `codex.cmd` 包装脚本，因为后者无法安全地传递多行提示。
  - 如果装在不常见的位置，可以在面板里选择它（Windows），或把 `AUTO_RESUME_CODEX` 设置为它的完整路径。

### WSL（Windows，实验性）

如果你在 Codex 应用里使用 WSL 连接，那些对话保存在 WSL 发行版里，和 Windows 上的对话分开。auto-resume 会同时列出两边的对话，并通过对话所属的 Codex 发送提示。新建会话时，项目旁边会有一个 Windows/WSL 开关（发行版正在运行时才显示）。Codex 不提供它在 WSL 里打开的项目，所以这时面板列出的是你的 WSL 对话所在的文件夹。

- **请在发行版里安装 Codex CLI**，并在那里用同一个 ChatGPT 账号登录（`codex login`）。可以在发行版里用 `type -a codex` 检查：`/mnt/c/` 下的路径是 Windows 版 Codex，auto-resume 会跳过它。
- **只查找正在运行的发行版**，所以打开面板不会启动任何发行版。Codex 应用连接着发行版时会让它保持运行。你自己选定的发行版会在需要时启动。
- **在 WSL 中运行的新会话要在 Codex 重启后才会显示。** 会话完成后，面板会提供 **重启 Codex** 按钮（可在设置里用 **提示重启** 关闭）。
- **不在 WSL 里使用 Codex？** 在设置里关闭 **WSL 对话**（安装了发行版时才显示），auto-resume 就不再去那里查找。开启时，如果 WSL 响应较慢，识别当前对话最多可能多等约 5 秒。
- 只想使用某一个发行版时，运行 `auto-resume config set wsl-distro Ubuntu`（`auto` 表示全部，`native` 表示不使用 WSL）。
- 在命令行里，`schedule` 会自动找到拥有该对话或项目的 Codex；也可以用 `--backend` 指定。

## 获取方式

请在 [Releases 页面](https://github.com/Rigel-Prometheus/auto-resume-for-codex/releases) 下载。这些构建暂时还没有代码签名，所以第一次运行时系统会给出警告（见[代码签名政策](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md#代码签名政策)）。

- **Windows：** 可以用安装程序（`…-windows-x64-setup.exe`：只为当前用户安装，不需要管理员权限，带开始菜单项和卸载程序），也可以用便携版压缩包（`…-windows-x64-portable.zip`：解压到任意位置后运行 `auto-resume-desktop.exe`）。两者都附带 `README.txt`。SmartScreen 弹出警告时，点 **更多信息 → 仍要运行**。
- **macOS（Apple 芯片）：** 打开 `.dmg`，把 **Auto Resume** 拖进 **应用程序** 文件夹。第一次打开时 macOS 会阻止它；请到 **系统设置 → 隐私与安全性**，点 **仍要打开**。Intel 芯片的 Mac 请[从源码构建](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md)。然后点菜单栏图标，在打开的面板里点 **授予辅助功能权限…**，或者手动把应用添加到 **系统设置 → 隐私与安全性 → 辅助功能**（macOS 27.0 至 27.2 中名为 **设备控制与数据访问**）。在 macOS 27.3 及以上版本中，这个列表名为 **系统与App保护覆盖**：点 **+**，选择 **Auto Resume**，并且只允许它访问 Codex 应用（显示为 ChatGPT），不需要允许它控制整台 Mac。它靠这个权限判断当前打开的是哪个对话。它只读取 Codex 窗口，从不在其中点击、输入或更改任何内容；不过 macOS 没有提供只读的权限选项。

**卸载：**

- **Windows 安装版：** 在 **设置 → 应用** 里卸载。这会一并移除“登录时打开”和应用的浏览器缓存，并询问是否同时删除你的计划和设置。
- **Windows 便携版：** 先退出，再运行文件夹里的 `clear_reg.cmd`（移除“登录时打开”），然后删除整个文件夹。如要彻底清除，再删除 `%LOCALAPPDATA%\auto-resume`（计划和设置）和 `%LOCALAPPDATA%\io.github.rigel-prometheus.auto-resume`（浏览器缓存）。
- **macOS：** 在菜单栏图标的面板里选择 **退出**，再把应用移到废纸篓；macOS 13 及以上会一并移除它的登录项（macOS 12 上请先取消勾选 **登录时打开**）。和大多数 Mac 应用一样，它会在“资源库”里留下文件夹；如要彻底清除，再删除 `~/Library/Application Support/auto-resume`（计划和设置）、`~/Library/WebKit/io.github.rigel-prometheus.auto-resume` 和 `~/Library/Caches/io.github.rigel-prometheus.auto-resume`（浏览器数据）。

## 使用方法

1. 在 Codex 里**打开**你想继续的那个对话。
2. **点击悬浮按钮。** 面板打开时已经选好了这个对话。如果选错了，点一下对话名称（▾）换一个；列表里会显示每个对话所在的文件夹和最后编辑时间。
3. **写好提示。** 尽量写成 Codex 不需要再问你任何问题就能完成的内容（见下文）。
4. **选择发送时间：** *额度重置后*（默认）、*指定时间…* 或 *立即*。
5. 点击**预约**（或按 ⌘↵ / Ctrl+↵）。

另外：

- **修改预约：** 在已经有预约的对话上打开面板，会直接进入编辑状态。**+ 新建** 可以为同一个对话再加一条，**删除** 会删掉当前这条。面板底部的 **N 条预约** 会列出所有预约。
- **未发送的提示：** 没有加入队列就关掉面板的提示（或改了却没点更新的预约），下次在同一个对话上打开面板时会恢复。它只保存在应用的内存里，从不写入磁盘，所以退出应用就会清除。
- **附件：** 点提示框里的回形针会打开一个拖放框，它会一直显示在最前面，方便你从访达或资源管理器里把文件拖过来（也可以点 **浏览…**）；也可以直接粘贴截图。点文件会在访达或资源管理器里显示它，点图片可以预览。文件会在提示运行时由 Codex 读取；图片会随提示一起发送。
- **技能：** 在提示里输入 `$`，或点回形针旁边的立方体图标，然后从该对话可用的技能中选一个：它会显示为一个标签。如果有两个技能同名，列表会标出各自所在的文件夹；名称被两个技能共用、但还没选定是哪一个的标签会显示为琥珀色，点它选择即可。提示里保存的是 Codex 能识别的文本：`$名称`，名称被共用时则是 `[$名称](路径)`。每次打开面板都会重新读取技能列表，所以新安装的技能无需重启就会出现；在本面板和 Codex 输入框之间复制粘贴的标签，粘贴后仍是标签。
- **MCP 服务器：** 在提示里输入 `/mcp`，或点立方体旁边的插头图标，然后选一个服务器，或它的某个工具或资源。它会作为参考附在提示末尾，是否使用由 Codex 决定。
- **新建会话：** 在对话列表里选 **+ 新建会话**（当 Codex 显示它自己的新建会话界面时会自动选好）。选择你的某个 Codex 项目，或选 **无项目**：和 Codex 一样，会话会得到自己的文件夹 `~/Documents/Codex/<日期>/<名称>`（可在设置的 **新会话** 里更改这个基础文件夹，例如与 Codex 自己的设置保持一致）。在 **会话设置** 里可以设置模型、推理强度、模式、沙盒和一个可选的标题（`{date}` 会换成当天日期）。到了时间，auto-resume 会新建这个会话，并在后台运行它的第一轮。这一轮从不请求授权：沙盒不允许的操作会直接失败。运行期间，悬浮按钮上的圆点会以蓝色闪动。完成后，悬浮按钮旁会出现一个“新会话已完成”的小提示，点开可以查看结果。Codex 通常会在它的窗口下次被激活时显示这个会话；如果 Codex 已经在前台，auto-resume 会在你停下操作时短暂切走焦点再切回来，会话就会自动出现（设置里的 **自动刷新**）。偶尔 Codex 会稍晚一些才自己显示它。在 WSL 中运行的会话则要重启 Codex 才会显示，会话完成后面板会提供 **重启 Codex** 按钮。之后就像平常一样在 Codex 里继续。
- **移动悬浮按钮：** 可以把它拖到 Codex 窗口的任意位置。拖动时窗口的角和边上会出现标记，表示它可以吸附的位置，其中较长的蓝色标记表示它会吸附在哪个角或哪条边上；之后 Codex 移动或改变大小时，它都会保持在那个位置，比如一直待在输入框旁边。图标面板里的 **重置位置** 可以把它放回原处。
- **Codex 输入框里的文字：** 如果当前对话没有预约，也没有未发送的草稿，打开面板时会直接填入 Codex 输入框里的文字。其他时候想用这段文字，点提示框下方带箭头的方框图标即可；按 ⌘Z / Ctrl+Z 可以恢复被替换的内容。Codex 的灰色建议要先在 Codex 里按 Tab 接受，才能读取到。这段文字仍会留在 Codex 的输入框里，预约之后请在那里清掉。只会带上文字，不包括附件。如果想始终从默认提示开始，可以在设置窗口里关闭 **使用 Codex 里的文字**。
- **应用图标**（macOS 上在菜单栏，Windows 上在通知区域）会打开一个小面板：当前的预约情况、**外观**、**语言**（共 11 种）和 **登录时打开**。面板底部有 **重置位置**、**关于** 和 **退出**；版本号旁的 ↻ 用来检查更新。由于读取不到 Codex 自己的主题设置，必要时请手动把外观调成和 Codex 一致。
- **设置窗口**（在上面的面板里点 **更多设置…**）包含所有设置：**通用**（上面那些，以及 **使用 Codex 里的文字** 和 **默认提示**）、**发送**（提示没有开始时的等待时间和重试次数）、**新会话**（**自动刷新**、**被中断时** 和无项目会话的文件夹）、[**WSL**](#wslwindows实验性)（安装了 WSL 时），以及 **关于**（版本、许可证和更新）。修改会立即生效。

**请注意：**

- **保持本应用运行。** 只有在它运行时，提示才会被发出。退出应用会暂停发送；预约不会丢失，下次运行时会照常发出。
- **保持 Codex 打开。** Codex 只会在它当前已加载的对话里运行排队的提示，而一段时间没用的对话会被它卸载。因此在 macOS 和 Windows 上，auto-resume 发送提示时会在后台请 Codex 加载那个对话。如果那时 Codex 没有打开（或在 Linux 上该对话未加载），提示会一直留在 Codex 的队列里，直到你打开**那个对话**；只打开 Codex 并不够。这里用到的链接（`codex://threads/wake/…`）没有 OpenAI 的官方文档：如果 Codex 更新后不再支持它，未加载对话的提示也会这样等待。这个加载限制由 [codex-auto-resume-windows](https://github.com/songyb111-gachon/codex-auto-resume-windows) 实测并记录，见其 “Please read this limitation first” 一节。
- **如果提示无法发送**，悬浮胶囊旁会出现提醒，并说明该怎么做。在无法连接 Codex 期间（例如断网），auto-resume 会一直重试。
- **如果提示没有开始，** auto-resume 会在 5 分钟后再请求 Codex 一次。仍未开始时，悬浮按钮旁会出现黄色提示：请在 Codex 中打开那个对话。等待时间和重试次数可以在设置里修改。同一条提示绝不会发送两次。如果对话还在执行一条耗时很长的命令，也可能出现这个提示；命令结束后，排队的提示会照常运行。
- **中途停止回复会暂停该对话的队列。** 你在 Codex 回复途中按下停止后，发到该对话的提示会被接收，但不会运行，直到你在对话里点 **Resume**（继续）或发送一条消息。
- **新会话在第一轮完成之前都在 auto-resume 里运行。** 这时退出或更新 auto-resume 会中断这一轮（应用会先询问）。再次启动后，它会接回这个会话并发送一轮后续消息：默认（**被中断时：汇报**）是一条空消息，和 Codex 自己重启后的做法一样，模型会说明停在了哪里。选 **继续** 后，后续消息改为 “Continue where you left off.”，模型会接着完成任务，并可能重新执行被中断的那一步。
- **写不需要回答或授权的提示。** auto-resume 看不到、也无法回答 Codex 的提问或权限请求，这些都由 Codex 自己的窗口处理。
- **先在一个临时对话上试用**，用一条无害的提示，比如 `Reply with exactly: test-ok`。预约的提示会真的运行，并使用那个对话的权限。

## 安全原则

- 只使用 Codex 的**公开接口**。它不读取现有对话内容，也不读取 Codex 的内部文件、设置或登录凭据，也不修改现有轮次、设置、审批或消息内容。
- **对已有对话**，它只把预约的用户消息加入 Codex 的队列，由 Codex 负责投递并产生新的轮次。图片使用 Codex 的实验性队列 API；这次调用同样只是入队。它从不对已有对话调用 `turn/start`。
- **对新会话**，它会启动自己的 `codex app-server`，并使用 Codex 的 app-server API：在你选的 Codex 项目里（无项目时，则在它为会话新建的文件夹里）、按你选的设置新建会话（`thread/start`），并以“从不请求授权”的设置开始第一轮（`turn/start`），所以不会替你批准任何操作。如果 auto-resume 在第一轮期间停止，它只会重新打开这一个会话（`thread/resume`）并发送一轮后续消息；如果会话里已经有更多轮次，就不去动它。项目列表以及 Plan、Goal 模式在 Codex 里属于实验性功能，以后的 Codex 更新可能会改变它们。
- **重启 Codex** 只在你点击时才会执行，并且在预约的提示或会话运行期间不会执行：它请 Codex 以正常方式退出（Windows 上通过重启管理器，和安装程序的做法一样），从不强制关闭，等 Codex 退出后再打开它。
- 为了知道当前打开的是哪个对话，它通过操作系统的辅助功能接口（也就是读屏软件用的接口）读取 Codex 显示在屏幕上的内容。读到的内容只用来和你的对话名称比对，最终只保留选中对话的 ID；消息内容从不保存，也不写进日志。
- 只有在你打开面板时（可以关闭）或点击对应按钮时，它才会读取 Codex 输入框里的文字。这段文字只会填进面板的提示框：预约之后才会保存，从不写进日志，也不会往 Codex 的输入框里写任何内容。
- 当它无法判断当前对话时（没有匹配，或者有两个同名对话），会让你来选，而不是去猜。
- 每条预约最多只发送一次。如果无法确定某次发送是否成功，它会被标记为 `unknown`，并且永远不会自动重试。

## 隐私

- 所有数据都保存在本地：macOS 上是 `~/Library/Application Support/auto-resume`，Windows 上是 `%LOCALAPPDATA%\auto-resume`。不会往 Codex 自己的文件夹里写任何东西。
- 没有遥测，本应用自己也不联网：唯一的网络流量来自 Codex CLI 本身。唯一的例外是 **检查更新**（↻），而且只在你点它的时候：向 GitHub 的公开接口发送一次请求，查询本项目的最新版本（和任何网页请求一样，GitHub 能看到你的 IP 地址）。它从不自动检查。如果有新版本并且你点了 **安装**，它会从本项目的 GitHub 发布页面下载该版本的安装文件，核对 GitHub 公布的校验和（macOS 上还会核对它和你现有的应用是同一个签名），然后安装。面板会先显示这个版本的更新内容（来自同一次请求，不会另外联网），再由你决定。Windows 便携版只提供发布页面的链接。
- 纯文字提示是作为命令行参数传给 `codex queue` 的（它没有其他输入方式），所以在这条命令运行期间，你电脑上的其他程序可以在进程列表里看到这条提示。纯文字提示长度上限为 20,000 个字符；带图片的预约和新会话改用 Codex app-server（不经过命令行参数），受它的长度限制。

## 局限

- **无法唤醒处于睡眠状态的电脑。** 它的“保持唤醒”选项只能让清醒的电脑在等待期间（以及发送后 5 分钟内）不进入睡眠；合上笔记本盖子仍然会睡眠。至于这一轮运行期间，请打开 Codex 自己的保持唤醒设置。
- **Codex 更新可能改变屏幕上的显示内容。** 如果更新后对话识别失效，你仍然可以手动选择对话（另见[故障排查](#故障排查)）。
- **只支持 Codex 对话。** 它只能预约公开的 Codex CLI 能列出的对话。ChatGPT 应用里的其他类型会话（例如工作区或文档类会话）不会出现在它的对话列表中，也无法预约；要支持它们，需要 OpenAI 提供公开接口。在 ChatGPT 应用的新对话页面上，悬浮胶囊同样会提供新会话，但它在那里开始的是 Codex 会话，而不是 ChatGPT 对话。
- **新会话只能放在 Codex 项目里或不属于任何项目，不能放在任意文件夹。** Codex 没有公开的方式把文件夹添加为项目，而在其他文件夹新建的会话在 Codex 里不会归属任何项目。请先在 Codex 里把该文件夹添加为项目。
- **新会话在第一轮运行期间不会显示在 Codex 里。** 它在 auto-resume 里运行，之后才出现在侧边栏中，通常是 Codex 窗口下次被激活时。在 WSL 中运行的会话要重启 Codex 才会显示。旧版 Codex 中所有新会话都是如此：对这些版本，运行 `auto-resume config set restart-prompt true`，应用就会提示重启 Codex。
- **暂时还没有代码签名**，两个平台都是如此，所以第一次运行时系统会给出警告（见[获取方式](#获取方式)）。

## 常见问题

**怎样让 Codex 在用量额度重置后自动继续？** 在 Codex 应用里打开那个对话，点击 Codex 窗口上的 auto-resume 悬浮按钮，保留预设的提示（“从上次停下的地方继续这个任务。”）或者自己写一条，保持选中 **额度重置后**，然后点 **预约**。额度一重置，auto-resume 就会用 Codex 自己的 `codex queue` 命令把它发出去。

**可以在指定时间给 Codex 发提示吗？** 可以：把“额度重置后”换成 **指定时间…**，或者使用 `auto-resume schedule --thread <对话 ID> --message "…" --at "2026-12-01 09:30"`。

**可以在指定时间新建一个 Codex 会话吗？** 可以：在面板的对话列表里选 **+ 新建会话**，选择 Codex 项目（或无项目）和会话设置，然后照常预约。命令行：`auto-resume schedule --new-session --cwd <项目文件夹> --message "…" --after-reset`（或用 `--no-project` 代替 `--cwd`）。

**Codex 必须开着吗？** 是的，而且到时 auto-resume（桌面应用或 `auto-resume run`）必须在运行。对话本身不必打开：在 macOS 和 Windows 上，auto-resume 会请 Codex 加载它。在 Linux 上，请在发送前不久在 Codex 里打开该对话。它无法唤醒处于睡眠状态的电脑。新会话不需要 Codex 开着：它在 auto-resume 里运行。

**它会读取我的 Codex 登录信息或文件吗？** 不会。它使用 Codex 的公开接口，从不读取现有对话内容，也从不读取 Codex 的凭据、设置或内部文件。见[安全原则](#安全原则)。

**只用 Codex CLI 可以吗？ChatGPT 的对话呢？** 它为 Codex 桌面应用里的对话（会话）安排提示，并通过 Codex CLI 发送（见[你需要准备](#你需要准备)）。不支持 ChatGPT 的工作区或文档类会话。

**支持哪些系统？** macOS（Apple 芯片；Intel 芯片需从源码构建）和 Windows 10/11，包括 [WSL 对话](#wslwindows实验性)。

**AI 智能体能用它吗？** 可以，通过命令行工具：见[给 AI 智能体](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md#给-ai-智能体)。

## 故障排查

- **悬浮按钮没有出现：** 确认 Codex 是当前最前面的应用；在 macOS 上，还要确认 Auto Resume 已获得辅助功能权限（macOS 27.3 及以上版本中名为“系统与App保护覆盖”）。如果列表里已有 Auto Resume，但面板仍提示权限已关闭（macOS 刚更新后可能出现），请先退出并重新打开 Auto Resume；如果仍然无效，再用 **−** 把它从列表中移除，然后重新授予。数据文件夹（见[隐私](#隐私)）里有一个简短的日志 `desktop.log`，记录了启动情况、悬浮按钮何时显示或隐藏，以及未识别到对话的原因；其中不包含对话名称或提示内容，大小不超过 1 MB。
- **识别到了错误的对话，或者没有识别到：** 点击面板里的对话名称手动选择。想知道原因，可以运行 `auto-resume detect`（见[对话识别](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md#对话识别)）。
- **提示没有发出：** 检查当时本应用是否在运行、Codex 是否打开，再运行 `auto-resume list`；[命令行参考](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md#命令行参考)里的预约状态说明会告诉你发生了什么。

---

## 致谢

[@YanagionSabigi](https://github.com/YanagionSabigi) · [@Rethvick](https://github.com/Rethvick) · [@dmcallejo](https://github.com/dmcallejo) · [@FelipeEstevanatto](https://github.com/FelipeEstevanatto) · [@jgkme](https://github.com/jgkme) · [各自的贡献](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md#致谢)

---

*完整的源码、构建、发布、命令行、识别与测试文档在 [GitHub README](https://github.com/Rigel-Prometheus/auto-resume-for-codex/blob/main/README.zh-CN.md) 中。*

