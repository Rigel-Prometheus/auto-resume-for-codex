# New Features Technical Proposal (`v0.2.1-rc`+)

> 本文档面向后续交由 GPT 执行开发使用，基于 `auto-resume-for-codex` `v0.2.0`（分支 `test/0.2.1-rc`）源码及实测 `codex-cli 0.171.0` 的 `codex app-server` 完整协议 Schema（由 `codex app-server generate-ts --experimental` 导出）编写。
> 所有接口名称、字段结构与限制均为实测核验结果。

---

## 0. 可行性总览与推荐实施顺序

| # | 功能需求 | 可行性结论 | 协议支持情况（`codex-cli 0.171.0`） | 推荐优先级 |
| :-: | :--- | :--- | :--- | :-: |
| **2A** | **`$` 引用技能（SKILL）** | **完全可行（原生支持）** | `skills/list` + `thread/queue/add` 原生 `UserInput::skill` | **P0（最先做）** |
| **1** | **预约开新会话（含按重置周期重复）** | **可行（需选定执行引擎）** | `project/list` + `thread/start` + `turn/start` 或 `codex exec` | **P1** |
| **2B** | **`/` 计划模式、目标模式、MCP 操作** | **部分原生 / 部分受限** | `collaborationMode/list`、`thread/goal/set`、`mcpServerStatus/list`、`UserInput::mention`（但 `thread/queue/add` 本身无模式/MCP 开关字段） | **P2** |
| **3** | **ChatGPT 模式支持** | **无官方公共接口（高风险/受限）** | Codex CLI 与 `app-server` 均不暴露 ChatGPT 云端/文档会话；仅存实验性 UIA 注入或浏览器桥接 | **P3（暂缓或实验开关）** |

### 与上游安全边界（`README.md`）的关系提醒
`v0.2.0` 当前坚持的核心安全原则：
1. 仅使用公开 Codex 接口（`codex queue` 与 `codex app-server`），不读取 Codex 内部文件/凭据/历史正文；
2. 对已有会话仅做队列插入（`codex queue` / `thread/queue/add`），**不调用 `turn/start`、不修改已有会话设置**；
3. UIA / Accessibility 仅做只读检测，不模拟键鼠输入。

以下新功能中：
- **2A（`$` 技能引用）**：**完全遵守**现有安全边界。
- **1（预约开新会话）** 与 **2B（`/` 计划模式、目标模式）**：涉及创建新会话/启动首轮或修改目标会话配置，需在 UI/CLI 上作为**用户显式勾选/触发的能力**，不可静默改动已有会话。
- **3（ChatGPT 模式）**：若采用 UIA 输入注入，会突破“只读 UIA”原则，必须放入独立编译特性开关（如 `--features experimental-chatgpt-ui`）并仅限个人分支使用，不混入上游 PR。

---

## 1. 功能一：预约开新会话（Scheduled New Session）

### 1.1 背景与需求
当前 `auto-resume` 只能向**已存在的 `thread_id`** 投递消息；而定时巡检、日报/汇总、或额度重置后自动开启独立任务等场景，需要在触发时**自动创建一个干净上下文的新会话**，并且常希望在**每次额度重置后周期性开新会话**。

上游在 `v0.2.0`（commit `fa65e48`）将此能力标记为 pending，核心卡点在于：**仅通过 `thread/start` + `thread/queue/add` 创建的新会话，在 Codex 桌面端尚未打开加载该线程前，桌面端不会自动消费其队列。**

### 1.2 实测可用的两条技术路径对比

#### 路径 A（推荐，最稳定）：`codex exec` 非交互持久化会话
`codex exec` 实测支持以下关键参数（`codex exec --help`）：
- `-C, --cd <DIR>`：指定工作区根目录
- `-i, --image <FILE>...`：支持直接附带图片
- `-m, --model <MODEL>` / `-s, --sandbox <read-only|workspace-write|danger-full-access>` / `--approve-for-me`
- `--worktree`：可选在托管 Git worktree 中开启新会话
- `--skip-git-repo-check`：允许非 Git 目录运行
- `--json` / `-o <FILE>`：可读取事件流解析新生成的 `thread_id`
- **持久化特性**：只要**不传 `--ephemeral`**，`codex exec` 会把新会话持久化到 Codex 本地会话库中，Codex 桌面端侧边栏可直接看到该新会话并继续对话！

- **优点**：不依赖 Codex 桌面端是否打开了该线程；天然支持文本+文件块+图片；进程生命周期清晰（退出即完成首轮或返回明确错误）。
- **缺点**：属于直接执行 turn（而非仅排队），无法弹出桌面端交互审批窗（因此必须让用户为新会话模板显式选择沙箱/审批策略，默认保守使用 `workspace-write` 或 `read-only`）。

#### 路径 B（备选，纯 `app-server` 协议）：`thread/start` + `turn/start`（或 `thread/queue/add`）
`codex app-server` v2 已提供完整 RPC：
- 项目列表：`project/list`（`ProjectListParams { limit, sortKey, sortDirection }`）→ 用于 UI 下拉选择工作区/项目，复用用户已在 Codex 注册的项目目录。
- 创建会话：`thread/start`（`ThreadStartParams`）：
  ```json
  {
    "cwd": "<target_dir>",
    "projectId": "<optional_project_id>",
    "ephemeral": false,
    "model": "<optional_model>",
    "sandbox": "workspace-write",
    "approvalPolicy": "<optional>",
    "threadSource": "auto-resume"
  }
  ```
- 命名会话：`thread/name/set`（可选，给新开的定时会话设可辨识标题）。
- 投递首轮：
  - 若要**真正自动开跑**：必须调用 `turn/start`（支持 `input: Array<UserInput>`、`collaborationMode`、`disabledPluginIds` 等全部高级特性！）并监听到 `turn/started` / `turn/completed`（或连接本机 daemon `codex app-server proxy` 让后台持续执行）。
  - 若要**只建空会话并把消息放进队列等用户点开再跑**：调用 `thread/start` + `thread/queue/add`（适合“严格不自动跑 turn”模式，但必须明确告知用户“打开该新会话后才会执行”）。

> **推荐组合策略**：
> 优先采用 **路径 B（`app-server`: `thread/start` + `turn/start`）** 或 **路径 A（`codex exec`）**：
> - 若同时要做 **功能 2B（`/` 计划模式、`collaborationMode`、`UserInput::skill`）**，**路径 B 的 `thread/start` + `turn/start`** 协议最统一，一次打通技能、图片、文件、计划模式与目标模式；
> - 若担心短生命周期 `app-server` 进程在首轮未完成前退出，可采用**路径 A（`codex exec`）**作为第一版落地，或在 `Scheduler` 中为 `turn/start` 保持后台任务句柄直至 `turn/completed`（或接入 `codex app-server daemon`）。

### 1.3 数据模型与 SQLite Schema 变更（`src/model.rs`, `src/store.rs`）

在 `schedules` 表中通过幂等 `migrate()` 增加列（保持对现有数据库 100% 向后兼容）：

```sql
ALTER TABLE schedules ADD COLUMN target_kind TEXT NOT NULL DEFAULT 'existing_thread';
-- 'existing_thread' | 'new_session'

ALTER TABLE schedules ADD COLUMN target_cwd TEXT;
-- 新会话工作目录（target_kind = 'new_session' 时必填）

ALTER TABLE schedules ADD COLUMN target_project_id TEXT;
-- 可选，来自 Codex project/list

ALTER TABLE schedules ADD COLUMN session_title TEXT;
-- 可选，新会话标题模板（支持如 {date} 占位符）

ALTER TABLE schedules ADD COLUMN new_session_policy TEXT;
-- JSON：{"sandbox":"workspace-write","approvalPolicy":null,"model":null,"worktree":false,"execution":"turn_start"|"exec"|"queue_only"}

ALTER TABLE schedules ADD COLUMN recurrence TEXT NOT NULL DEFAULT 'once';
-- 'once' | 'every_reset' | 'daily:HH:MM'

ALTER TABLE schedules ADD COLUMN last_reset_epoch INTEGER;
-- 记录上一次触发所对应的 usage reset 时间戳，防止同一重置窗口内重复开多个新会话
```

在 `runs` 表中增加列记录本次创建出来的新线程 ID：
```sql
ALTER TABLE runs ADD COLUMN created_thread_id TEXT;
```

### 1.4 调度器防重逻辑（`src/scheduler.rs`）
针对 `recurrence = 'every_reset'`（每次额度重置定期开新会话）：
1. 读取 `limits = app.limits()?`，获取当前绑定窗口的重置时间戳 `reset_epoch = binding_resets_at`。
2. 若 `schedule.last_reset_epoch == Some(reset_epoch)`，说明本重置周期已触发过，跳过并等待下一个重置周期。
3. 触发成功后：
   - 写入 `runs` 记录（含 `created_thread_id`）；
   - 将 `last_reset_epoch = Some(reset_epoch)`、`fire_at = None`、`stagger_at = None`，状态重置回 `pending`（而不是终态 `queued`），等待下一次重置自动重新计算 `gate_at`；
   - **注意图片清理**：`recurrence != 'once'` 的模板型排程在一次触发后**不能删除**其 `attachments.data` BLOB，仅在用户主动删除/取消该周期排程时清理！

### 1.5 CLI 与 UI 交互设计
- **CLI（`src/main.rs`）**：
  ```text
  auto-resume schedule --new-session --cd <DIR> [--project-id <ID>] [--title <NAME>]
                       [--repeat once|every-reset] --message <TEXT> [--after-reset | --at ... | --in-min ...]
  ```
- **Desktop UI（`desktop/ui/index.html`, `app.js`）**：
  - 在顶部会话选择器（`#chooser`）最上方新增固定入口：**`+ New session…`**。
  - 选中 `+ New session…` 后，顶部显示目标目录芯片（可从 `project/list` 快速挑选或点文件夹图标浏览目录）。
  - 在时间菜单（`#when-menu`）新增一个开关/选项：**`Every reset`（每次重置重复）**，仅在新会话或用户显式开启周期模式时显示。

---

## 2. 功能二：精细化提示词编辑器（`$` 技能引用 + `/` 计划模式、目标模式与 MCP 操作）

### 2.1 子功能 2A：`$` 引用技能（SKILL）—— 原生协议完全支持

#### 协议核验结果
1. **技能发现（只读 RPC）**：
   - 方法：`skills/list`
   - 参数：`SkillsListParams { cwds?: string[], forceReload?: boolean }`（传入目标会话或新会话的 `cwd`，返回当前工作区与全局可用的全部技能）。
   - 返回：`SkillMetadata { name, description, shortDescription?, interface?, path, scope, enabled, pluginId }`。
   - 过滤掉 `enabled == false` 的技能。
2. **技能发送（原生 `UserInput`）**：
   - `codex-cli 0.171.0` 的 `UserInput` 联合类型**原生支持**：
     ```json
     { "type": "skill", "name": "<skill_name>", "path": "<skill_path>" }
     ```
   - `thread/queue/add` 和 `turn/start` 都接收 `input: Array<UserInput>`！
   - 同时文本元素支持 `text_elements: Array<TextElement>`（`{ byteRange: { start, end }, placeholder: "$<skill_name>" }`），可在 Codex 历史 UI 中高亮渲染为技能徽章。
3. **投递路由调整（`src/scheduler.rs`, `src/codex.rs`）**：
   - `v0.2.0` 目前仅在包含 `Image` 附件时走 `thread/queue/add`，纯文本/文件走 `codex queue`。
   - 新增规则：**当排程包含 `Image` 或 `Skill`（或 `Mention`）时，统一走 `thread/queue/add`**（并将 `codex::queue_with_images` 泛化为 `codex::queue_rich_input(thread, text, text_elements, attachments)`）。
   - 预检复用 `ensure_image_queue_supported`（重命名为 `ensure_rich_queue_supported`），检查 `thread/queue/list`。

#### 存储复用（`src/attach.rs`, `src/store.rs`）
`v0.2.0` 的 `attachments` 表与 `Attachment` 枚举几乎无需改表结构即可承接：
- 在 `src/attach.rs` 的 `Attachment` 枚举新增变体：
  ```rust
  Skill { name: String, path: String },
  ```
- SQLite `attachments` 表直接存入 `kind = 'skill'`, `name = skill.name`, `path = Some(skill.path)`, `mime = None`, `data = None`。
- `compose()` 保持不变（只把 `File` 渲染成 `# Files mentioned by the user:` 块，不把 `Skill` 混进文件块）；构建 `UserInput` 数组时遍历 `Attachment::Skill` 生成 `{ "type": "skill", "name", "path" }`。

#### 编辑器交互（`desktop/ui/app.js`, `style.css`）
- 在 `#message`（`<textarea>`）监听 `input` / `keydown` / `selectionchange`：
  - 当光标前匹配 `(^|\s)\$([a-zA-Z0-9_.:-]*)$` 时，弹出浮层菜单 `#composer-menu`（带键盘 `↑`/`↓`/`Enter`/`Tab`/`Esc` 导航）。
  - 首次打开面板或切换会话（`cwd` 变化）时异步调用 Tauri 命令 `list_skills(cwd)` 缓存结果，输入时在前端即时模糊过滤 `name` 与 `shortDescription`。
  - 选中技能后：
    1. 将光标前的 `$<query>` 替换为 `$<skill.name> `；
    2. 在草稿状态 `draft.skills`（或统一 `draft.attachments`）中记录 `{ kind: "skill", name, path }`，并在 `.att-row` 渲染可删除的技能芯片（带 `$` 图标）；
    3. 若用户从正文删掉了 `$<skill.name>`，同步或提示移除对应芯片（反之点芯片 `×` 同步移除正文中的 `$<skill.name>`）。

---

### 2.2 子功能 2B：`/` 斜杠命令（计划模式、目标模式、MCP 操作）

#### 协议边界核验（非常关键！）

实测 `codex-cli 0.171.0` 协议显示：**`thread/queue/add` 的入参只有 `{ threadId, input, clientUserMessageId, responsesapiClientMetadata }`，不支持在单条队列消息里携带 `collaborationMode`、Goal 或 MCP 开关。**

因此 `/` 命令在协议层必须按能力拆分为三类精准实现：

| `/` 命令 | 发现/读取 RPC | 生效 RPC / 载荷 | 协议生效机制与约束 |
| :--- | :--- | :--- | :--- |
| **`/plan` / `/default`**（计划模式 / 默认模式） | `collaborationMode/list` → 返回 `CollaborationModeMask[]`（含 `mode: "plan" \| "default"`, `name`, `model`, `reasoning_effort`） | - 已有会话：`thread/settings/update`（设置 `collaborationMode`）后再 `thread/queue/add`<br>- 新会话：`turn/start` 直接传 `collaborationMode` | `thread/settings/update` 会改变该线程后续轮次的协作模式；需在 UI 明确提示“触发时将把该会话切换为 Plan 模式”。 |
| **`/goal`**（目标模式） | `thread/goal/get`（读取当前目标，只读） | `thread/goal/set`（`{ threadId, origin: "user", objective, tokenBudget? }`）或 `thread/goal/clear` | `ThreadGoalSetParams` 明确要求 `origin: "user"` 才代表用户授权；在触发排程前先执行 `thread/goal/set`，再投递消息。需在保存排程前做一次只读能力检测，若旧版 CLI 不支持则提前报错提示。 |
| **`/mcp`**（选 MCP 操作） | `mcpServerStatus/list` → 返回 `McpServerStatus[]`（含 `name`, `runtimeStatus`, `pluginId`, `tools`, `resources`, `authStatus`） | 分两层：<br>1. **引用层（通用）**：向 `UserInput` 插入 `{ "type": "mention", "name", "path" }`（针对 resource/tool）或在提示词插入明确的 MCP 指令片段；<br>2. **启停层（受限）**：仅对带 `pluginId` 的 MCP 可通过 `TurnStartParams.disabledPluginIds` / `ThreadSettingsUpdateParams.disabledPluginIds` 控制；新会话使用 `codex exec` 时也可传 `-c mcp_servers.<name>.enabled=true/false` | `thread/queue/add` 无法做“仅本条消息启用某个独立非插件 MCP”。因此 `/mcp` 的核心价值应聚焦在：**列出已配置 MCP 及其在线/鉴权状态（提前预警断连或未登录）+ 一键插入 MCP server/tool/resource 引用 +（新会话模式下）限定启用范围**。 |

#### 排程元数据存储（`src/model.rs`, `src/store.rs`）
在 `schedules` 表增加一个结构化 JSON 列 `directives_json`（避免频繁加列，易于向前兼容）：

```json
{
  "collaborationMode": {
    "mode": "plan",
    "model": null,
    "reasoningEffort": null
  },
  "goal": {
    "action": "set",
    "objective": "Finish refactor without breaking tests",
    "tokenBudget": null
  },
  "mcp": {
    "mentions": [
      { "server": "github", "tool": null, "resourceUri": null }
    ],
    "disabledPluginIds": []
  }
}
```

#### 触发执行顺序（`src/scheduler.rs`）
当包含 `directives_json` 的排程到期触发时：
1. 若为**已有会话**：
   - 如存在 `collaborationMode` → 调用 `thread/settings/update`；
   - 如存在 `goal` → 调用 `thread/goal/set`（`origin: "user"`）或 `thread/goal/clear`；
   - 调用 `thread/queue/add`（带上 `text`、`text_elements`、`image`、`skill`、`mention`）。
   - 若前置设置 RPC 失败，**中止入队**并标记 `failed` + 记录清晰错误（避免在错误模式下误执行昂贵操作）。
2. 若为**新会话**（结合功能一）：
   - 调用 `thread/start` 创建线程；
   - 如有 `goal` → 调用 `thread/goal/set`；
   - 调用 `turn/start` 直接携带 `collaborationMode`、`disabledPluginIds` 与完整 `input` 数组（完全不污染其他已有会话）。

#### 编辑器 UI 交互（`desktop/ui/index.html`, `app.js`）
- 在 `#message` 中，当行首或空白后输入 `/` 时弹出命令浮层：
  - `/plan` — 切换为计划模式（徽章显示 `Plan`）
  - `/default` — 恢复默认模式（徽章显示 `Default`）
  - `/goal <目标描述>` — 设置/清除会话目标（弹出紧凑内联输入框，保存后显示 `Goal` 徽章）
  - `/mcp` — 展开二级列表展示 `mcpServerStatus/list` 返回的 MCP 服务器、在线状态绿/黄/红点、工具/资源，选择后插入引用芯片（并标出未登录警告）
- 选中的模式/目标/MCP 指令以紧凑芯片栏（`.directive-bar`，位于 `.att-bar` 上方或合并）可视化展示，点 `×` 即可取消，点击编辑已有排程时完整回填。
- **面板高度与窗口裁切注意**：`#composer-menu` 弹层在窗口较矮或靠近屏幕底部时需复用现有的 `reportHeight()` 动态撑开逻辑（并限制最大高度可滚动），避免被透明 WebView 窗口裁切。

---

## 3. 功能三：支持 ChatGPT 模式（ChatGPT Desktop / Web）

### 3.1 核验结论：无公共协议路径
经核实 `codex-cli 0.171.0` 协议与 `auto-resume` 实测结果：
1. `codex app-server` 的 `thread/list`（`ThreadSourceKind` 枚举仅有 `cli | vscode | exec | appServer | subAgent* | unknown`）**不包含** ChatGPT 桌面端/网页端的普通聊天、Workspace 或 Canvas/Document 会话（已在 Windows 阶段 2 实测验证）。
2. OpenAI **没有提供**面向 ChatGPT 消费级订阅会话的本地 CLI、本地 IPC 或官方写消息 API（OpenAI Developer API 走独立计费，与 ChatGPT 客户端聊天记录完全隔离）。
3. ChatGPT 自身已提供云端原生 **Scheduled Tasks** 功能；本地工具难以在不触碰非公开接口的前提下实现同等稳定度。

### 3.2 可选路线评估

| 方案 | 实现方式 | 能否精准选会话 | 能否锁屏/后台运行 | 能否读真实重置时间 | 稳定性与合规风险 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **3A：维持 Codex 专属范围（推荐）** | 保持当前范围，等待 OpenAI 开放公共接口（已开 Issue #1 询问上游） | — | — | — | 无风险 |
| **3B：实验性桌面 UIA 注入模式** | 复用 `src/platform/uia.rs` / `macos.rs`，到期时激活 `ChatGPT.exe` 前台窗口，查找输入框控件，通过剪贴板+`SendInput` 发送回车 | **不能**（只能发到当前已打开的 ChatGPT 会话，或脆弱地点击侧边栏） | **不能**（锁屏/最小化/全屏遮挡即失败，且抢焦点与剪贴板） | **不能**（仅能按固定时间 `--at`/`--in-min`，或借用 Codex 限额近似） | 中高（UI 改版易失效；违背上游只读 UIA 原则） |
| **3C：浏览器扩展 / CDP 桥接 `chatgpt.com`** | 开发配套浏览器插件监听本地端口，在 `chatgpt.com` DOM 中填表提交 | 可按 URL 会话 ID 定位 | 需浏览器保持打开且登录有效 | 不能直接读 | 高（DOM 频繁变动、Cloudflare/反爬拦截、潜在 ToS 风险） |

### 3.3 若决定个人分支尝试方案 3B 的最小安全蓝图（默认关闭）
如果后续确认要在个人实验分支验证方案 3B，务必遵循以下隔离约束：
1. **独立 Cargo feature**：`--features experimental-chatgpt-ui`，默认不编译进发布版。
2. **明确模式切换与红字提示**：仅允许选择 `At time…`（不支持声称精确读取 ChatGPT 限额重置），明确告知用户“到期将临时切到 ChatGPT 前台窗口并向当前打开的聊天发送”。
3. **安全护栏（Pre-send Guards）**：
   - 发送前检查系统未锁屏、ChatGPT 窗口可见且非最小化；
   - 若通过 UIA 校验顶部会话标题与预约时记录的标题不一致，**拒绝发送**并标记 `refused`（防止发错聊天！）；
   - 发送前后备份并恢复系统剪贴板文本；
   - 仅定位主输入框控件并发送，绝不模拟点击任意按钮或自动确认弹窗。

---

## 4. 给 GPT 的分阶段实施与验收清单

建议按以下 4 个独立 PR/Commit 阶段推进，每阶段完成后独立测试，最后合入 `test/0.2.1-rc` 并打包测试：

### Phase 1：`$` 技能引用（最高性价比，100% 契合 `v0.2.0`）
- **改动文件**：
  - `src/codex.rs`：新增 `AppServer::skills_list(cwds)`；将 `queue_with_images` 泛化为 `queue_rich_input`（支持 `UserInput::skill` + `text_elements`）。
  - `src/attach.rs` / `src/store.rs`：新增 `Attachment::Skill { name, path }` 持久化与序列化。
  - `src/service.rs` / `src/scheduler.rs`：暴露 `list_skills(cwd)`；当存在 `Image` 或 `Skill` 时统一走 `thread/queue/add`。
  - `desktop/src/main.rs`：注册 Tauri command `list_skills`。
  - `desktop/ui/app.js` / `index.html` / `style.css` / `locales/*.json`：实现 `$` 自动补全弹层、技能芯片与编辑回填。
- **验收标准**：
  - 单元测试：`Attachment::Skill` 存取往返、`UserInput` JSON 载荷构造测试。
  - 实机验证：输入 `$` 列出当前项目可用技能 → 选中并排程 → 到期后 Codex 聊天中技能被正确识别并执行。

### Phase 2：预约开新会话（含每次重置重复）
- **改动文件**：
  - `src/model.rs` / `src/store.rs`：新增 `target_kind`、`target_cwd`、`target_project_id`、`session_title`、`new_session_policy`、`recurrence`、`last_reset_epoch` 与 `runs.created_thread_id` 幂等迁移。
  - `src/codex.rs`：新增 `project_list()`、`start_new_session_and_run(...)`（先验证本机 `codex exec` vs `app-server thread/start + turn/start` 哪条路径在 Windows 上能稳定持久化并出现在 Codex 桌面端侧边栏）。
  - `src/scheduler.rs`：实现 `new_session` 分支执行与 `every_reset` 周期防重（不清除周期模板附件）。
  - `src/main.rs` / `src/service.rs` / `desktop/src/main.rs` / `desktop/ui/*`：CLI `--new-session` 参数与 UI `+ New session…` 选择器及 `Every reset` 选项。
- **验收标准**：
  - 单元测试：SQLite 迁移兼容性、`every_reset` 同周期去重与跨周期重置回 `pending`、周期排程不误删图片附件。
  - 实机验证：预约 2 分钟后在空测试目录开新会话 → 到期自动出现全新聊天并完成首轮；验证取消周期排程后不再触发。

### Phase 3：`/` 命令菜单（Plan 模式、Goal 模式、MCP 引用）
- **改动文件**：
  - `src/codex.rs`：新增 `collaboration_modes()`、`mcp_server_status_list()`、`thread_settings_update(...)`、`thread_goal_set(...)`。
  - `src/model.rs` / `src/store.rs`：新增 `directives_json` 字段与迁移。
  - `src/scheduler.rs`：在投递前按序应用 `collaborationMode` / `goal`，失败时中止入队并报错；为 `UserInput` 追加 `mention`。
  - `desktop/src/main.rs` / `desktop/ui/*`：实现 `/` 浮层菜单、MCP 状态指示与指令芯片栏。
- **验收标准**：
  - 单元测试：`directives_json` 序列化/反序列化、前置 RPC 失败不触发入队的行为测试。
  - 实机验证：分别测试 `/plan`、`/goal`、`/mcp` 在“已有会话”和“新会话”两种模式下的实机效果与错误提示。

### Phase 4（可选）：ChatGPT 模式
- 待上游 [Issue #1](https://github.com/Rigel-Prometheus/auto-resume-for-codex/issues/1) 回复后再定；若仍需本地实验版，严格按第 3.3 节在独立 feature flag 下实现。

### 通用构建与回归要求（交付前必跑）
1. `cargo test --locked`（含 `platform::windows::tests::platform_vtable_loads_without_comctl32_v6_manifest`）
2. `cargo test --locked --manifest-path desktop/Cargo.toml`（含 `windows_task_dialog_resolves_with_tauri_manifest`）
3. `cargo build --locked --release` 且实测 `target\release\auto-resume.exe --version` 与 `m1b-detect.exe --help` 退出码为 `0`
4. 合并到 `test/0.2.1-rc` 后，按 `packaging/windows/` + `.github/workflows/ci.yml` 逻辑打包本地 Windows 便携版供真机验收。
