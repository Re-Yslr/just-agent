# Just Agent 扩展能力完善总体方案（JA-32）

> 状态：四轮 grilling 已收敛（用户确认“按你推荐的来”），本文是待最终确认的完整方案；确认后按阶段实施。未确认前不改业务代码。
> 范围：Hook（对标 Codex，14 事件）、just-runtime 宿主桥与 TS 扩展治理、技能发现与按项目启用 Skill/MCP（含设置页重做与真实 MCP）、@ 与 / 命令（DSH 对齐 + 基础宿主命令/手动压缩）、pwsh7 强制接入、子代理（模型管理工具 + 设置 + 会话面板/幽灵/标题）、DSH 任务时间线/todo 完整复刻、设置缺失补齐、右栏布局调整（删上下文入口、旧任务 tab 合并）。
> 明确不做：执行节点、Prompt 分段注册表、OS 沙箱、Provider/Auth 运行时契约与辅助模型路由、长期记忆、SDK/headless、全文搜索、跨平台、性能专项、Git 集成/工作树/浏览器使用/工作流默认项实装（保持诚实空态）。

---

## 0. 已确认决策速览

| 主题 | 决策 |
|---|---|
| 运行时接入 | 混合：能用 pi 原生就用原生（--no-skills+--skill、registerMcpServer、pi 模板/技能展开），加一个内置 just-runtime pi 扩展负责事件桥/工具/通知；普通聊天与工作流 Agent 统一走这套；不写用户 ~/.pi 配置 |
| Hook | 两层：声明式 hooks 为一等（Codex 风格 hooks.json + 命令由宿主 PwshService 执行）；pi TS 扩展为高级层，同一份信任/启停/日志；体验对标 Codex（14 事件、信任哈希、启动审查、/hooks、运行状态、历史、大输出落盘、async、matcher） |
| 技能发现 | 补齐 pi/Agent Skills 默认根 + ~/.agents/skills + 祖先 .agents/skills + 设置里自定义技能文件夹；跟随符号链接/junction（防环去重）；项目同名技能覆盖全局同名；启动扫描/打开页面/切工作区/添加目录重扫 + 手动刷新 + 文件监听；读取 disable-model-invocation；修复本机“找不到技能” |
| 按项目启用 Skill/MCP | Just 目录为普通聊天与工作流的唯一权威源；沿用“工作区显式 > 工作区组 > 全局显式 > 全局组 > 默认关”；首次迁移提示把 pi 当前生效的技能/MCP 写成 Just 显式启用；运行时 --no-skills+--skill 与 --no-mcp+扩展注册真实 MCP；真实 MCP 连接/状态替换 StubConnector |
| Skill/MCP 设置页 | 顶部 Skill｜MCP 切换；共用面板；左侧导航“发现技能 / 全局 / 项目▾”（MCP 页签第一项为“服务器”）；项目悬停下拉：已设置 + 全部工作区 + 添加工作区（添加后留在设置页）；勾选组=启用整组（组可跨 Skill/MCP，勾选状态两 tab 同步）；界面舒适 |
| @ 与 / | @ 完全对齐 DSH：仅文件/文件夹（@path、@"带空格"、目录尾 / 下钻、确定转绝对路径、不读内容、路径引用）；技能走 / 菜单的 /技能名（kebab-case），发送时在任意空白后展开为技能内容（同 DSH），无 @技能；/ 只做基础命令（/compact 手动压缩等）+ pi prompt 模板；未知 / 按普通消息发送 |
| pwsh7 | 模型必须用 pwsh7：Windows 会话默认且唯一命令工具 = pi 内置 powershell（会话级 --tools +powershell,-bash，不写 ~/.pi），PATH 前置已验证 pwsh7 目录，启动前 PwshService 预检；缺失时阻塞并提示，绝不回退 5.1、不偷偷用 Git Bash；Just 自身脚本走 PwshService；设置→环境可配置 pwsh7 路径并检测 |
| 子代理 | DSH 式异步基础 5 件套：subagent（立即返回 id/name）、list_agents、send_message、wait_agent、interrupt_agent；完成通知注入父会话；继承父会话模型/思考/预设/权限/技能/MCP/工作区（默认模型/思考/深度/并发可配）；子代理内审批自动拒绝（不可提权）；持久化为子会话（不进侧栏主列表/Goal/文件检查点）；会话面板“子智能体”列表 + 地图幽灵 + 标题“父/子”面包屑 |
| 设置里的子代理 | 设置→配置→新增子页“子代理”：启用、默认模型（继承/指定）、默认思考强度（继承/指定）、最大嵌套深度（0/1/2/3，默认 1）、最大并发（2/4/8/16，默认 8） |
| 任务时间线 | 完整复刻 DSH 时间线/todo（截图 1）：5 个模型工具 timeline_tree/timeline_tasks/timeline_pull/timeline_read/timeline_reply + 任务树（六态、权重、note、优先级、history）+ 进度/耗时/预计/筛选/主任务折叠/已完成分组 + 时间脉络（任务演进+周期报告+讨论）+ 待操作 + 导入导出 .timeline.json + 详情/讨论/暂停继续/优先级；周期报告用“时间线总结默认模型”；旧“任务”tab 合并移除，旧 tasks 迁移 |
| 右栏布局 | tabs：会话（DSH 式：环境 + 子智能体，无上下文）/ 审阅 / 文件 / 时间线（任务/时间脉络）/ 侧边对话；删除上下文 tab（聊天输入区上下文圆环保留）；左栏旁新增会话面板开关按钮（保留顶栏现有按钮）；面板开关/宽度/当前 tab 持久化；点击子代理进入子会话，顶栏标题“父会话名称/子会话名称”，父名可点返回 |
| 设置缺失 | 新增“Hooks 与扩展”分类（声明式 Hooks + TS 扩展治理，/hooks 同视图）；配置新增“子代理”子页；环境页真实工具链检测（pwsh7/node/pi/Just 版本、pwsh7 路径设置、当前模型命令工具状态）；技能与插件页重做；修正 13→14 类/真实描述/过时“占位”文案/README；Git/工作树/浏览器/工作流默认项保持诚实空态 |

---

## 1. 总体架构

### 1.1 现状骨架（复用）

- pi 子进程：SessionOrchestrator（Arc<OrchestratorInner>，可跨线程 Clone）；每会话独立 pi RPC 进程；send 只等到 pi 确认，send_and_wait/wait_turn 等终态并取 TurnReport.assistant_text；subscribe() 事件广播；ConversationRuntimeOptions{extensions, env, extra_args} 按对话注入 pi 扩展/环境/参数（仅 flow-bridge 在用）。
- 工作流桥：just-flow-bridge 的 std TcpListener HTTP（127.0.0.1 随机端口、token、每连接线程）专用于 workflow 的 /flow/turn-context 与 /flow/dispatch，与 workflow 类型强耦合（pub(crate)），不直接复用。
- 权限门：just-permission-gate.js 固定 -e 加载，非只读工具（read/grep/find/ls 之外，含扩展工具）走 ctx.ui.confirm → 宿主 ApprovalBroker；未知工具名归 ToolKind::Other（FullAccess 放行，ReadOnly/WorkspaceWrite 弹审批）。
- 存储：SQLite schema v7；app_settings 存偏好/设置/会话状态；tasks 表（旧任务板）；capabilities/scope_overrides/groups/group_members（目录）；flow_maps/flow_runs。
- UI：GPUI；右栏 ReviewTab（审阅/文件/时间线/任务/侧边对话/上下文）；左 sidebar；顶栏标题；just-chat-ui 自研 TextInput；just-catalog-ui 单视图 CatalogView；just-workbench-ui TaskBoard/Activity Timeline；无通用 segmented/checkbox/popover 组件（choice_button/tag_button/switch_control 可复用）。

### 1.2 目标架构

    GPUI（just-app / just-*-ui）
      左侧栏 │ 会话面板（tabs：会话[环境+子智能体]/审阅/文件/时间线/侧边对话） │ 聊天/地图
      设置：技能与插件 / Hooks 与扩展 / 配置→子代理 / 环境 …
    AppBackend（单线程 worker）+ SessionOrchestrator（多会话、每会话 pi 进程）
      ├─ just-runtime（新 crate）：SessionRuntimeProvider / RuntimeHost / SubagentManager / HookRuntime / TimelineBridge / ReportScheduler / Notification inbox
      ├─ just-hooks（新 crate）：hooks.json 解析/归一化哈希/匹配/命令执行/输出解析/信任
      ├─ just-catalog：技能发现 + 真实 MCP Connector（替换 StubConnector）
      ├─ just-workbench：TaskTimelineService（新）+ 既有活动投影（内部）
      └─ just-settings：新键（子代理/pwsh 路径/…）+ 既有模型/权限/提示词
    pi 子进程（每会话/每子代理一个）
      -e 权限门（supervisor 固定） + -e just-runtime（base） + -e 受信 TS 扩展 + flow-tools
      --no-extensions --no-skills --skill … --no-mcp --tools +powershell,-bash
      just-runtime 扩展：14 Hook 事件桥 / 10 个宿主工具 / MCP 注册 / 技能命令展开 / 通知轮询

### 1.3 新 crate / 模块

| 名称 | 职责 |
|---|---|
| crates/just-hooks（新） | 声明式 hooks 配置模型（Codex hooks.json 兼容子集）、归一化与 SHA-256 身份、matcher、事件→handler 调度、并发/async/超时、stdin/stdout JSON 协议、输出解析与 2500 token 落盘、Issues、信任状态计算；纯逻辑 + PwshService 执行 |
| crates/just-runtime（新） | ① std-only 回环 HTTP 桥服务器（token、会话绑定、每连接线程、stop-aware）；② SessionRuntimeProvider 实现（按对话计算 base ConversationRuntimeOptions）；③ RuntimeHost 路由（/runtime/config、/runtime/event、/runtime/tool、/runtime/poll）；④ SubagentManager；⑤ HookRuntime；⑥ TimelineBridge；⑦ 报告调度线程 |
| extensions/just-runtime/index.js（新） | pi 扩展：注册 10 个工具（defaultActive:false，按 /runtime/config 启停）；转发 14 类事件到宿主；应用决策；session_start 注册 MCP；before_agent_start 注入隐藏上下文与 guidance；轮询 /runtime/poll 注入完成通知；技能命令展开 |
| crates/just-workbench/src/task_timeline.rs（新） | TaskTimelineService：树/任务/历史/讨论/报告/优先级/暂停继续/导入导出/派生度量 |
| crates/just-workbench-ui/src/task_timeline.rs（新） | 任务时间线 GPUI 视图（复刻截图 1） |
| crates/just-app/src/runtime_wiring.rs（或 app.rs 模块） | 构造 just-runtime、注入 orchestrator provider、订阅事件、维护子代理/时间线快照、迁移向导、Hooks 启动审查 |
| crates/just-chat-ui/src/composer/（新模块） | DSH 对齐的输入触发：detect（@ /）、文件引用、/ 命令与技能源、菜单状态与渲染、技能展开预处理 |

### 1.4 分层运行时选项（解决 flow-bridge 覆盖问题）

现状 set_conversation_runtime_options 是整包替换，flow-bridge 每回合设置并在结束后清空——会覆盖新的 base 选项。改为两层：

    pub struct ConversationRuntimeOptions { extensions: Vec<PathBuf>, env: Vec<(String,String)>, extra_args: Vec<String> }
    // just-session 内：
    base_runtime_options: Mutex<HashMap<Id, ConversationRuntimeOptions>>,   // 由 SessionRuntimeProvider 计算并缓存
    overlay_runtime_options: Mutex<HashMap<Id, ConversationRuntimeOptions>> // flow-bridge 使用
    pub trait SessionRuntimeProvider: Send + Sync {
        fn base_options(&self, conversation_id: &str) -> Result<ConversationRuntimeOptions, String>;
        fn on_conversation_closed(&self, conversation_id: &str);
    }

- 有效选项 = merge(base, overlay)：extensions 顺序 = base.extensions → overlay.extensions（去重）；env 同名 overlay 覆盖 base；extra_args = base.extra_args + overlay.extra_args。PiSupervisor.build_config_with_session 仍先放权限门 -e。
- build_pi_config 调 provider 取 base（缓存；若 provider 返回变更则关闭空闲旧进程，下次发送重启同一 session_file）。
- SessionOrchestrator::invalidate_runtime(conversation_id) / invalidate_workspace(workspace_id)：清除缓存并关闭空闲 pi 进程；运行中的会话下一回合/下次启动生效。
- flow-bridge 改调 set_conversation_overlay_options（旧名保留为兼容别名）；清理只清 overlay。flow 的 --no-skills/--skill 参数移到 base，flow 不再生成（Loader Skill 仍贡献全文隐藏上下文；context.rs 相应简化）。
- 既有 runtime_options 测试同步更新；新增 base+overlay 合并测试。

### 1.5 just-runtime 扩展与宿主桥协议

扩展环境（base env，按对话）：JUST_RUNTIME_URL、JUST_RUNTIME_TOKEN、JUST_RUNTIME_CONVERSATION_ID、JUST_RUNTIME_TIMEOUT_MS（默认 15000；wait_agent 单独用更长 HTTP 超时）。不要复用 JUST_FLOW_* 前缀（orchestrator 用它判断工作流会话）。

HTTP 路由（全部 POST JSON；头 x-just-runtime-token + x-just-runtime-conversation；body 带 conversation_id；校验 token、会话存在与 header/body 一致；协议 version 1）：

| 路由 | 请求 | 响应 | 说明 |
|---|---|---|---|
| /runtime/config | {conversation_id} | RuntimeConfig { tools:{subagent,timeline,list_agents,send_message,wait_agent,interrupt_agent}, guidance:{timeline_planning?, subagent?}, pending_context:Vec<String>, mcp_servers:[{name,config}], skill_commands:[{name,description,model_invocable}], max_depth, depth, enabled } | session_start/before_agent_start 拉取；扩展据此 setActiveTools、registerMcpServer、注入 guidance/隐藏上下文 |
| /runtime/event | {conversation_id, event:CodexEventName, payload:JSON, turn_id?} | HookDecision { block?, reason?, updated_input?, additional_context?, system_message?, cancel?, continue?, status? } | 同步 Hook 调度；运行状态由宿主另发 SessionEvent |
| /runtime/tool | {conversation_id, tool, tool_call_id, params} | {ok, data?, error?:{code,message}} | 宿主执行 10 个工具；wait_agent 可长阻塞（连接线程内，stop-aware，不占 AppBackend） |
| /runtime/poll | {conversation_id, wait_ms?} | {notifications:[{id, kind:"subagent_completion"|"hook_context"|"timeline_event", ...}]} | 长轮询（≤25s）；扩展 session_start 后循环调用；收到完成通知则 pi.sendMessage（user 可见 custom，deliverAs followUp，triggerTurn）或 sendUserMessage；session_shutdown 停止 |

安全：token 随机生成（复用 flow-bridge 的 capability token 生成或更佳 CSPRNG）；仅绑定 127.0.0.1；请求体 4 MiB 上限；连接线程 5s IO 超时（长轮询写响应另计）；服务器 Drop 时 stop-aware join（长阻塞 handler 每 50ms 检查 stop）。

工具清单（10）：子代理 5 个（subagent、list_agents、send_message、wait_agent、interrupt_agent，详见 §6）；任务时间线 5 个（timeline_tree、timeline_tasks、timeline_pull、timeline_read、timeline_reply，详见 §8）。

工具可见性：全部 defaultActive:false，注册后由扩展在 session_start/before_agent_start 用 getActiveTools() 减去自己注册名 + 按 config 加回 → setActiveTools（与 flow-tools 写法一致，互不覆盖）。子代理会话：timeline 工具全部隐藏；深度到上限的子代理：subagent 相关工具隐藏；启用开关关闭时隐藏。扩展工厂约定：不在工厂内做 IO；session_start 拉 config/启动 poll；session_shutdown 清理定时器与轮询。

---

## 2. Hook 系统（对标 Codex）

### 2.1 配置位置与格式

- 全局：%LOCALAPPDATA%/Just/hooks.json（data_dir 下 hooks.json）。
- 项目：<workspace>/.just/hooks.json，仅 workspace.trusted == true 时加载/列出/参与信任审查。
- 不读写 ~/.codex；不支持 config.toml / system / managed / requirements.toml / 插件 manifest hooks（后续可加）。
- 结构（与 Codex hooks.json 兼容子集）：

    {
      "description": "optional",
      "hooks": {
        "PreToolUse": [
          { "matcher": "powershell|write",
            "hooks": [
              { "type": "command", "command": "…PowerShell 7 脚本…", "timeout": 30,
                "async": false, "statusMessage": "检查命令", "additionalContextLimit": 5000 }
            ] }
        ]
      }
    }

- handler 字段：type:"command"（唯一类型）、command、timeout（秒；默认 600；SessionEnd/Interrupt 默认 1、上限 3）、async（默认 false）、statusMessage、additionalContextLimit（省略=2500 tokens；0=不限；>0 自定义）。commandWindows 视为 command 别名；onFailure 可选（continue 默认 fail-open / block 仅同步可控事件生效）。未知字段/非法 regex/未知事件/不支持的 type → Issues（不阻止其它 hook）。
- matcher 规则同 Codex：省略/*/"" 全匹配；仅 [A-Za-z0-9_|]+ 时按 | 精确候选；否则 Rust regex（非锚定）is_match。不支持 matcher 的事件忽略之。
- command 由宿主 PwshService（严格 pwsh7）执行：PwshService::execute 新增 stdin: Option<String>（写 stdin 后关闭）；cwd = 会话工作目录；继承宿主环境；脚本临时文件 + pwsh -NoLogo -NoProfile -NonInteractive -Command …；超时/取消用 Job Object 杀进程树；stdout/stderr 各 1 MiB 有界 UTF-8。

### 2.2 14 个事件与 pi 映射

事件名与顺序用 Codex 名；payload 采用 Codex 风格字段（session_id=当前会话 id；子代理 hooks 用父会话 id；transcript_path=pi session 文件；cwd；hook_event_name；model；turn_id；permission_mode 映射：ReadOnly→dontAsk、WorkspaceWrite→acceptEdits、FullAccess→bypassPermissions；tool_name 用 pi 真实工具名如 powershell/edit/write/read/grep/find/ls/subagent/timeline_*/mcp__server__tool，不映射成 Codex 的 Bash/apply_patch）。

| Codex 事件 | pi 触发点（just-runtime 扩展） | 控制能力（Just 实现） |
|---|---|---|
| SessionStart | session_start（reason startup/reload/new/resume/fork → source startup/clear/resume/fork）；压缩后补发 source=compact（session_compact 后、下次模型请求前） | additionalContext → pending_context，在下一次 before_agent_start 作为 display:false custom message 注入；continue:false → 记录并尽力中止当前自动续跑 |
| SessionEnd | session_shutdown（同步执行，1s 上限 3s；通知型） | 仅告知；不阻塞；退出时取消未完成后台 hook |
| UserPromptSubmit | input（skill/模板展开前；source rpc/extension 也过） | block/exit 2 → {action:"handled"}（宿主显示阻断原因，不启动回合）；transform → {action:"transform", text}；additionalContext → pending_context；continue:false → handled |
| PreToolUse | tool_call（所有工具，含扩展工具；由权限门在 confirm 前转发，见 §2.6） | {block:true, reason} 阻断；原地改 event.input（updatedInput；不重新校验，与 pi 一致）；additionalContext → pending_context；permissionDecision allow/deny 兼容：deny→block；allow+updatedInput→改 input；ask 不支持（记 failed 继续） |
| PermissionRequest | 宿主审批管线：ApprovalBroker 判定该工具在当前预设下会 Ask 时、创建 Pending UI 之前调用；自动 Allow/Deny 的调用不触发 | hookSpecificOutput.decision.behavior=allow → 自动批准；deny(+message) → 自动拒绝并提示；不决定 → 走原审批 UI；任一 deny 优先 |
| PostToolUse | tool_result（可改结果；被 block/abort 的调用不触发） | decision:block/exit 2 → 工具结果 content 替换为 reason、isError:true（副作用不可撤销）；additionalContext → 追加到工具结果文本（模型可见）；continue:false → 结果改为反馈并停止后续（尽力） |
| PreCompact | session_before_compact（manual/threshold/overflow → trigger manual/auto） | continue:false/exit 2 → {cancel:true}；其它输出仅记录 |
| PostCompact | session_compact / session_compact_failed（通知型） | 记录；continue:false 无法阻止已完成压缩（近似） |
| Stop | agent_before_settle（aborted 不触发；turn_end 仅补充观察不重复触发） | block/exit 2 → 以 reason 作为新 user 消息继续一轮：{entries:[{type:"custom_message",customType:"just-hook-stop",content:reason,display:true}], continue:true}；宿主维护 stop_hook_active 防循环；continue:false 优先 |
| PreModelRequest | before_provider_request（每次 provider 请求含重试；仅诊断） | 记录/系统消息；忽略任何替换 payload |
| PostModelRequest | after_provider_response（status+headers；诊断） | 记录；token_usage 尽力从最近 message_end 补（文档注明差异） |
| Interrupt | agent_settled{aborted:true} / agent_end aborted（事后触发；无前置事件） | 仅 systemMessage warning；不能阻止打断 |
| SubagentStart | 宿主 SubagentManager 在子代理发送前调用（不依赖 pi 事件） | additionalContext → 注入子代理 before_agent_start 隐藏上下文；continue:false 不阻止启动；matcher 对 agent_type（固定 "subagent"） |
| SubagentStop | 宿主在子代理回合 settle 后、完成通知前调用 | block/exit 2 → 以 reason 作为新用户消息继续该子代理（stop_hook_active 防循环）；continue:false 优先；exit 0 必须有 JSON（纯文本无效，同 Codex） |

说明：SubagentStart/Stop 的 agent_id=子会话 id、agent_type="subagent"、agent_transcript_path=子会话 pi JSONL；session_id=父会话 id。

### 2.3 协议（输入/退出码/输出）

- stdin：单个 JSON（公共字段 session_id/transcript_path/cwd/hook_event_name/model + turn_id + permission_mode（SessionEnd 无）+ 事件字段：PreToolUse tool_name/tool_use_id/tool_input；PermissionRequest tool_name/tool_input；PostToolUse 另加 tool_response；Pre/PostCompact trigger；UserPromptSubmit prompt；SubagentStart agent_id/agent_type；SubagentStop 另加 agent_transcript_path/stop_hook_active/last_assistant_message；Stop stop_hook_active/last_assistant_message；Interrupt turn_id；SessionStart source；SessionEnd reason:"other"；Pre/PostModelRequest model/turn_id + status/error/token_usage）。
- exit code：0 成功（stdout 解析：支持纯文本的 SessionStart/SubagentStart/UserPromptSubmit 等作为 additionalContext；可解析 JSON 的事件解析 JSON；exit 0 但非法 JSON → failed）；2 = 阻断/继续（仅 PreToolUse/PostToolUse/UserPromptSubmit/Stop/SubagentStop；stderr 为 reason；stderr 空 → failed 不阻断）；其它非零/超时/启动失败 → failed，默认 fail-open；onFailure:"block"（同步且事件可阻断时）→ 按阻断处理。
- stdout JSON：通用 {continue?, stopReason?, systemMessage?, suppressOutput?} + 事件专属 hookSpecificOutput{hookEventName, permissionDecision?, permissionDecisionReason?, updatedInput?, additionalContext?, decision?} / 顶层 {decision:"block", reason}；未实现字段按 Codex：返回即记 failed 并继续。deny_unknown_fields 解析失败按 failed（fail-open，除非 onFailure block）。
- 并发/超时/async：同一事件所有匹配 hook 并发启动（std 线程）；默认超时 600s（SessionEnd/Interrupt 1s 上限 3s）；async:true 后台线程池每会话最多 8 并发、不能 block/rewrite、完成后把 additionalContext/systemMessage 入通知队列（经 /runtime/poll 或下次 /runtime/event 响应下发）；会话结束取消未完成异步 hook。
- 大输出：模型可见文本默认约 2500 tokens 阈值，超出保存 %TEMP%/just-hook-outputs/<session_id>/<uuid>.txt 并给头尾预览+路径；additionalContextLimit 只作用于 additionalContext（0=不限，其他正整数自定义）。
- 默认 fail-open；错误/超时/畸形输出记 failed 并在 UI 可见（历史条目 error:、Issues）。

### 2.4 信任与审查（Codex 同款）

- 身份哈希：对归一化定义（事件名 + 有效 matcher + handler 字段按规范排序/默认值归一）做 SHA-256，前缀 sha256:；key = file:<绝对路径>:<事件snake>:<groupIndex>:<handlerIndex>。状态：Untrusted(new) / Modified / Trusted。存 SQLite app_settings 键 hooks.state.<key> JSON {enabled:bool, trusted_hash:string?}（不写 hooks.json/不写 ~/.pi）。项目 hooks 只有工作区 trusted 时才列出/加载；状态仍只存用户层。
- 只有 enabled && Trusted 才执行；Modified/Untrusted 跳过并计入待审查。t 信任写入当前 hash；定义变化自动变 Modified。
- 启动审查：应用启动加载 hooks 后，若存在 Untrusted/Modified（项目 hooks 仅受信任工作区）→ 进入主界面前弹模态三选项：Review hooks（打开 Hooks 管理视图）/ Trust all and continue / Continue without trusting（hooks 不运行）。选择后本次启动继续。
- 管理视图（/hooks 命令打开；设置→“Hooks 与扩展”复用同一视图）：
  - 顶部提示（⚠ N hook needs review）与 Issues 区（⚠ warning / ■ error 带路径）；
  - 事件总表列：Event / Installed / Active / Review / Description（14 事件中文描述）；
  - 点击事件 → 事件详情：标题“<Event> hooks”、副标题“Turn hooks on or off. Your changes are saved automatically.”、handler 行（[!]待审/[x]启用已激活/[ ]禁用；标题取 statusMessage 或“Unnamed hook”；后缀 · new / · modified）；详情面板字段 Event/Matcher/Source/Command/Mode(Sync/Async)/Timeout/Context/Trust；操作：t trust（单个）、启用/禁用 toggle（待审不可 toggle）、trust all；受管不适用。
  - 不做 managed/admin/requirements.toml/--dangerously-bypass-hook-trust。

### 2.5 运行时可观测性

- 新 SessionEventKind：HookStarted{conversation_id, run_id, event, status_message}、HookCompleted{conversation_id, run_id, event, status(completed|blocked|failed|stopped), duration_ms, summary}、HookNotice{...}（warning/stop/feedback/hook context/error 文本）→ 后端转发给 ChatView 与 app。
- ChatView：composer 上方运行区：• Running <Event> hook: <statusMessage>（延迟 300ms 显示、完成最多停留 600ms、>5s 显示耗时、同名同 statusMessage 折叠计数）；有输出的完成/阻断/失败才进会话内 hook 历史条目（• <Event> hook (completed|blocked|failed|stopped) + 前缀），快速成功无输出不留痕；模型可见 additionalContext 在 UI 标注「hook context:」。
- 日志：每次 hook run 记录（event/handler/source/mode/outcome/duration）到内存环形缓冲（每会话 256 条）并可导出；慢/失败计时写 tracing 日志。

### 2.6 与权限门/审批的顺序

- 扩展加载顺序：权限门（supervisor 固定第一）→ just-runtime → 受信 TS 扩展 → flow-tools（overlay）。
- PreToolUse 需要在权限确认之前运行：权限门保留为独立内嵌扩展，但在 ctx.ui.confirm 之前先调用 /runtime/event PreToolUse（宿主返回 block→直接 block；allow+updatedInput→先改 input 再走确认）；just-runtime 不重复注册 PreToolUse。PostToolUse 由 just-runtime 的 tool_result 处理。
- PermissionRequest：orchestrator handle_interaction 在 ApprovalBroker 判定为 Pending（Ask）时，调用注入的 PermissionRequestHooks（just-runtime 实现，同步走 HookRuntime）；allow→自动 Confirmed(true) 不弹 UI；deny→Confirmed(false)+Notice；undecided→原 Pending UI。子代理内：审批请求由 SubagentManager 自动拒绝（§6.2），仍可先跑 PermissionRequest hooks（allow 可放行），deny/undecided→自动拒绝。
- Judge/polish 不加载 just-runtime，无 hooks。

### 2.7 TS 扩展治理（第二层）

- 普通聊天/工作流 Agent 会话 base args 加 --no-extensions（显式 -e 仍加载）：只加载 1) 内嵌权限门（supervisor 固定）；2) 内置 just-runtime；3) 受信且启用的 TS 扩展：扫描 ~/.pi/agent/extensions（以及 PI_CODING_AGENT_DIR 对应目录）与项目 .pi/extensions（仅 workspace.trusted）、以及 just-plugin-host 插件 manifest 的 contributes.piExtensions（现在可执行：解析路径、校验存在与插件内相对路径、记录来源/插件 id/内容哈希）；4) 工作流 overlay 的 just-flow-tools。
- 身份/信任：对扩展文件内容（目录扩展取入口+依赖清单哈希，或按文件 SHA-256）计算 hash；存 app_settings 键 extensions.state.<id> JSON {enabled, trusted_hash}；状态 new/modified/trusted；未受信不加载（并列出待审查）。插件扩展同时绑定插件内容指纹。
- 管理 UI：设置→“Hooks 与扩展”内第二个子页“TS 扩展”：列表（名称/来源/路径/类型：用户/项目/插件/内置、信任状态、启用开关、查看详情、信任）；待审查计数；Trust all；Issues。未在 Just 受信的 pi 扩展不再被 pi 自动加载（--no-extensions 生效），必须在本页审查信任；首次升级迁移弹窗列出发现项供审查。
- 一次性会话（Judge/polish）继续用各自的 --no-extensions 隔离参数，不加载用户扩展。
- 说明：--no-extensions 同时关闭 pi 包的扩展发现；本轮不支持 pi package 扩展（后续可加）。

---

## 3. 技能发现、按项目启用 Skill/MCP 与真实 MCP

### 3.1 技能发现（修复“找不到技能”）

根因（本机实测）：42 个库技能全部有效但 DB 从未扫描（无启动扫描/无文件监视，只在打开技能页时扫描一次；快照过期）；Just 的 5 类根不含 ~/.pi/agent/skills、~/.agents/skills 等；skill.rs 静默跳过符号链接（仓库 .agents/skills 35 个全是链接）；默认关 + 普通聊天不消费目录 + 23/42 带 disable-model-invocation 被 pi 隐藏且无 / 技能入口。

修复：

1. 扫描根（顺序 = 优先级，first-wins within scope）：
   - 全局：Library（<data_dir>/skills）→ AppDirectory（<exe dir>/skills）→ GlobalAgent（~/.agent）→ PiAgentSkills（PI_CODING_AGENT_DIR 或 ~/.pi/agent 下的 skills）→ UserAgentsSkills（~/.agents/skills）→ 自定义全局根（设置，按添加顺序）。
   - 工作区（仅 workspace.trusted）：workspace .agents/skills → workspace .pi/skills → 祖先 .agents/skills（从 workspace 向上到仓库根/家目录，去重）→ 自定义工作区根。
   - 不自动扫描 ~/.claude/skills、.claude/skills、.opencode/skills、~/.dsh/skills（可在设置里添加为自定义根）。
   - 自定义根存储：app_settings 键 catalog.skill_roots.global、catalog.skill_roots.workspace.<workspace_id>（JSON 字符串数组）；Catalog 发现函数接受额外 roots。
2. 符号链接/junction：collect_candidates 跟随链接（fs::metadata 判断真实类型），记录 canonical 路径到 visited 防环、去重；链接失效 → diagnostic（Warning，不致命）；仍保留深度上限 12、排除目录名（node_modules/target/…；隐藏子目录仍跳过，但根本身可隐藏）；根目录有 SKILL.md 不再下钻。
3. 同名裁决：同一 scope 内 first-wins + DuplicateName 诊断（沿用）。跨 scope：工作区同名技能覆盖全局同名——发现阶段为 workspace 根生成独立 capability（键 name@workspace_id，已有模型）；effective_skills(workspace) 先按 name 选候选：存在 workspace-scoped capability 时只用它（全局同名仅服务其它工作区），否则用全局；再按现有 effective 规则判定启用。快照 items 同时显示全局与工作区两条（工作区条目标“覆盖全局同名”），运行时只用胜出者。运行时文件路径取对应 SkillEntry.entry_path。
4. frontmatter：新增解析 disable-model-invocation（bool）→ SkillEntry.model_invocable: bool（默认 true；为 false 时不进模型自动索引/但可经 / 技能显式调用）；allowed-tools/compatibility 仍忽略；metadata 容错（已修列表项，继续容忍嵌套对象/非字符串标量）。
5. 刷新：启动后后台扫描一次全部根（写 DB capabilities）；打开技能页/切换工作区/添加删除自定义根/工作区信任变化 → 重新 discover + snapshot；页面“刷新”按钮；文件变更监听（notify 或轻量 mtime 轮询；防抖 300–500ms）对已配置根重扫；CatalogView 的 host workspace_id 不再冻结：所有宿主回调使用当前视图 workspace；切换作用域/工作区时宿主重建/刷新快照；独立目录页同样修复（或移除生产不可达入口）。
6. 数据清理：discover/snapshot 时清理不存在来源的孤儿 capability（仅当无组/override 引用或一并清理引用）。

### 3.2 Just 目录为权威源（运行时消费）

- 对所有 Agent 会话（普通聊天、工作流 Agent、子代理）base options 按 workspace 计算：
  - Skills：--no-skills + 每个 effective 启用且胜出的技能 --skill <entry_path>（绝对路径）；不再依赖 pi 自身发现；disable-model-invocation 技能仍加载（pi 隐藏自动索引，但可显式调用；Just 的 / 技能也可见）。
  - MCP：--no-mcp；effective 启用 MCP（工作区同名按归一化名覆盖全局）由 just-runtime 在 session_start（及 config 刷新时）pi.registerMcpServer(name, config) / unregisterMcpServer；配置由 Catalog to_pi_json 生成（$VAR 保留给 pi 解析）。
  - 工作区是否读项目资源：只看 Just workspace.trusted（不依赖 pi project trust；pi 的 project 配置因 --no-skills/--no-mcp/--no-extensions 大多被关；context files 仍由 pi 默认加载，可接受）。
- 生效变更：catalog 开关/分组/信任/自定义根/设置变化 → invalidate_workspace（关闭该工作区空闲 pi 进程；运行中的会话下次启动生效）；设置页提示“将在下次会话/下一回合生效”。
- 首次迁移向导：新版本首次启动（app_settings 标志 just-agent.catalog.migrated 不存在）时弹出：扫描 pi 当前默认会加载的技能根（~/.pi/agent/skills、~/.agents/skills、受信任项目 .pi/skills/.agents/skills）与 pi 的 MCP 配置（~/.pi/agent/mcp.json、项目 .pi/mcp.json）；列出清单，默认勾选“迁移为 Just 全局启用（技能）/导入 MCP 服务器并全局启用”；用户可取消或跳过；应用：为技能写全局显式 On override（必要时 upsert capability）；把 pi mcp.json 条目导入 Just catalog（保留 $VAR 引用）并设全局 On；之后可随时在技能页调整；迁移不删除 pi 原文件。

### 3.3 真实 MCP 连接器与状态

- just-catalog::Connector 的生产实现由 StubConnector 改为 RealMcpConnector（保留 Stub 供测试注入）：
  - stdio：解析 command/args/env/cwd（env 值中的 $VAR/${VAR} 从进程环境展开；不落盘明文）；启动子进程（CREATE_NO_WINDOW、超时杀树）；发送 MCP JSON-RPC：initialize（protocolVersion 取当前稳定版，兼容 2025-06-18 / 2026-07-28 协商）→ notifications/initialized → tools/list（分页）→ 可选 resources/list；关闭 stdin/终止进程；返回工具列表/协议版本/错误。
  - streamable HTTP：POST JSON-RPC（Accept: application/json, text/event-stream）；用 just-platform-win 的 WinHTTP 能力新增轻量 JSON POST（或复用 provider_probe 内部）；解析 JSON 或 SSE 响应；支持 headers/$VAR；OAuth 复杂流程暂不支持（明确报错）。
  - 超时默认 20s；错误信息中文；结果缓存于 Catalog.connection_status（内存）并写入 snapshot 供 CatalogView 显示“已连接 · N 个工具 / 失败原因”。
  - test_connection/restart_server 走真实 connector；不再有离线假成功。
- 运行时实际连接由 pi 的 MCP 客户端（registerMcpServer）负责；Catalog 的测试/状态是独立的真实探测；两处使用同一份 Just 配置（单一事实源）。

### 3.4 Skill/MCP 设置页重做（设置 →“技能与插件”）

布局：内容区顶部固定分段切换 Skill｜MCP；下方是一个共用面板（同一套组件按 kind 渲染）：左侧纵向导航（约 200 宽）：发现技能 / 全局 / 项目▾（MCP tab：服务器 / 全局 / 项目▾）；右侧为共用列表 + 详情区域。

- 发现技能（Skill）：列出全部扫描到的技能（全局 + 当前/所选项目；含未启用）；行首复选框 = 全局显式开启/关闭（写 set_capability_enabled_at(Global)，checked=On，unchecked=Off；继承/组生效状态用徽标显示）；显示来源、分组标签、覆盖关系（项目同名覆盖全局）；可多选/按分组勾选；顶部按钮“添加技能文件夹”（目录选择器 → 加入自定义根：全局或当前项目）；“分组管理”入口；搜索框；刷新按钮；空态/加载态/诊断（无效技能、未信任工作区等，警告用非危险色）。
- 发现技能（MCP tab 第一项“服务器”）：列出已配置 MCP（全局 + 项目）；行首复选框 = 全局显式开关；显示传输方式、连接状态（真实探测）、工具数；新增 MCP / 编辑 / 删除；测试连接 / 重启（真实）；添加分组。
- 全局：全局作用域视图：所有条目 + 生效状态/来源 + 显式三态控件（继承/开启/关闭，沿用详情里的三段按钮样式，列表行可快捷勾选 = 全局显式 On/Off）；分组区：每个全局组一行，复选框勾选 = 启用/停用整组（写 group override On/Off），勾选即整组生效（成员被更高层显式关闭除外），勾选时显示影响范围（N 个成员，含 Skill/MCP 时提示两类都生效）；组可新建/改名/编辑成员/删除。
- 项目▾：当前项目作用域视图（同全局布局，写 workspace 层 override/组）；悬停“项目”出现下拉（浮层）：两段——“已设置”（存在工作区级 override / 工作区组 / 工作区 MCP 配置的工作区）+“全部工作区”，每项显示工作区图标/颜色点/名称/路径；底部/顶部“添加工作区…”（打开现有新建工作区模态，添加后留在设置页并自动选中新工作区刷新，不再关闭设置）；选择工作区切换面板内容（host 重新加载该工作区快照）。
- 分组语义：沿用现有模型（一个组可同时含 Skill 与 MCP；组作用域固定 Global 或 Workspace 创建后不可改）；勾选组 = 写该组自身 scope 的 group override On/Off；另一 tab 的勾选状态同步；组 checkbox 的 checked = 该 scope 组启用；成员 effective 仍按“工作区显式 > 工作区组 > 全局显式 > 全局组 > 默认关”。
- Host/接口改动：CatalogUiHost 增加 list_workspaces()（或由 App 推入 CatalogWorkspaceItem{id,name,path,color,icon,has_workspace_config}）、switch_workspace(Option<Id>)、request_add_workspace()、refresh()、add_skill_root(scope)/remove_skill_root；AppCatalogHost 不再冻结 workspace_id；AppNotice::WorkspaceCreated 在设置内创建时保持设置页并刷新；CatalogSnapshot 增加自定义根/刷新时间等。
- 组件：新增可复用 GPUI 小件（segmented tabs、checkbox、hover dropdown/popover、tooltip、info notice）放到 just-ui 或 just-catalog-ui 内部；保持主题 token（中性色为主，状态色少量语义色）。
- 清理：移除旧 CatalogView 左栏顶部 Skill/MCP 药丸、作用域下拉（被新导航替代）；修复“切换工作区不刷新”；嵌入高度自适应设置内容区（不再固定 560）；MCP 服务器旧隐藏分类保持隐藏。

---

## 4. @ 与 / 命令（DSH 对齐）

### 4.1 输入基础（just-chat-ui）

- TextInput 扩展（input.rs）：公开光标/选区读取、insert_text/replace_range（UTF-16 与 GPUI 坐标一致）、IME composing 状态、滚动到光标、set_content 保持；引用 chip 可选：本轮先做纯文本插入（与 DSH 发送文本一致），渲染层可对 @path 或 /name 简单高亮（后续可升级原子 chip）；键盘仲裁：菜单打开时 ↑/↓/Enter/Tab/Esc/Shift+Tab 由菜单消费（IME 组合中全部放行）；其余原有键位不变。
- 触发检测（新模块 composer/trigger.rs，纯函数 + 单测）：
  - @：仅整段草稿开头或空白后（(?:^|\s)@）；引号形式 @"([^"]*)$（允许空白、无转义、遇 " 结束）；普通形式 @([^\s]*)$（遇任意空白结束）；query 为 trigger 到光标文本；位置 leading/inline（draft 首个非空白 == start）。
  - /：光标向左找 token，词边界规则同 DSH：行首/空白/非字母数字下划线标点可触发（/ 在 // 第二个斜杠、scheme:/ 不触发）；中文等 \p{L}\p{N}_ 后不触发。
  - 档位：plain（@ 与 /）/ claimed（前导 / 命令后只留 @）/ frozen（提交中全关）。
- 菜单（ChatView 渲染，composer 上方 4px、同宽、最大高 400px 且按可用高度 clamp、内部滚动、行高 ≥34、无空态（全空自动关）、Esc/Shift+Tab 记住 dismissed、↑↓ 跨组循环、Enter 选高亮（pending 组高亮时吞掉不选）、Tab 目录下钻、鼠标 mousedown 选/悬停高亮、scrollIntoView）。
  - 分组标题：@ →“文件/文件夹”；/ →“指令”“技能”“模板”；pending 时保留旧候选置灰（可简化：旧候选保留、不闪骨架）。
  - 行：icon、label（文件名/目录名+/；命令名；技能名）、description（父目录/说明）、drill 提示（Tab 键帽+chevron，仅高亮目录行）。

### 4.2 @ 文件/文件夹引用（与 DSH 一致）

- 候选来源：新增 WorkspaceFileIndex（just-app/backend 或 just-runtime 提供）：每个工作区一个；查询含 / 或为空 → 实时列目录（目录相对工作区根，逐段 lstat 不跟随 symlink 越界、不进排除目录；隐藏项在 fragment 以 . 开头时列出）；否则 BFS 全树索引（上限 50,000 条；排除 .git,node_modules,dist,build,out,coverage,target,.next,.nuxt,.turbo,.venv,__pycache__,.pytest_cache,.mypy_cache,.gradle；跳过 symlink/特殊项；按名字码点排序；每层 readdir）；软失效：会话工具结果/文件变更事件后 invalidate（保留旧索引后台重建）；上限 20 条结果。
- 打分（lowercase）：basename 全等 1000+25(dir) → 前缀 900+25 → basename includes 700+25 → 整路径 includes 500+25 → 字符子序列 300+max(0,100-gap)+25；排序：分数降序 → 目录优先 → 非空 query 路径短优先 → 码点；隐藏规则：裸查询任一路径段以 . 开头则隐藏，除非 query 以 . 开头或含 /.。
- 插入：format_file_mention(path, kind, preserve_quote) 同 DSH：目录加尾 /；含控制字符或 " 非法丢候选；含空白或 preserveQuote → @"<path>"（文件闭合；目录开放引号 @"<dir>/ 用于下钻）；否则 @<path>。下钻：替换 token 为 mention 文本并补空格/继续菜单；确定选择：用会话 cwd 把相对路径转绝对路径再格式化，替换 [span.start, caret) 为引用文本，若后一字符不是空格补一个空格。不读文件内容、不加附件。提交时文本原样（@path）进入消息（compose_outgoing_text 只 trim + 附件行）。
- 附件与 @ 并存：+ 附件路径行保留；@ 只是路径文本引用。

### 4.3 / 命令

- 解析（宿主侧/聊天侧统一 parse_slash_command）：整段 trim 后首字符 /；名称 ^[a-z][a-z0-9_-]*$；名称后必须字符串尾或空白；rawInput = 名称后原文（保留分隔空白）。// 不转义，只是非命令。输入中间行的 /x 只弹菜单不执行，按普通消息发送。
- 基础宿主命令（Q8 已确认清单）：
  - /compact [补充指令]：手动压缩（见下）。
  - /model [provider/model]：打开现有模型菜单（或按参数切换，复用 set_model）。
  - /thinking [level]：打开/切换思考强度。
  - /permission [read-only|workspace-write|full-access]：切换本会话权限预设（复用现有 setter/确认）。
  - /export：导出当前会话（复用复制 Markdown / 下载 JSONL；或弹选择菜单）。
  - /restart：重启会话进程（复用现有确认模态）。
  - /settings：打开设置。
  - /help：弹出/切换显示可用命令与技能列表。
  - /hooks：打开设置→Hooks 与扩展（Hooks 管理视图）。
- 其他来源：pi prompt 模板（~/.pi/agent/prompts、.pi/prompts 等 pi 仍加载的模板；通过 pi get_commands 或 Just 直接扫描模板目录获取 name/description/argument-hint；发送时交给 pi 原生展开——文本以 /<模板名> 开头时）；技能（Just 目录中 effective 启用且 user-invocable 的技能，/ 菜单列为“技能”组；选中插入 /<kebab-name> 纯文本）。
- 技能展开（DSH 一致）：对直接用户消息（普通聊天 send；不含 goal 保留提示/工作流内部消息）在任意空白/行首后匹配 /([a-z0-9]+(?:-[a-z0-9]+)*)(?=\s|$)；若名字命中 effective 启用的技能（允许显式调用，即 userInvocable），把该技能全文以 <skill_content name="…">…</skill_content>（含 resources 路径）形式作为该轮上下文注入（由 just-runtime input 钩子或宿主预处理：把展开块追加到用户文本末尾/独立 custom message；多次出现去重保序；未知名字保持普通文本）。模型自动索引仍由 pi 的 --skill 机制提供（disable-model-invocation 的技能不进索引但仍可显式调用）。
- 手动压缩：SessionOrchestrator::compact(conversation_id, instructions: Option<&str>)：仅空闲（无运行回合/无待交互）允许，否则返回 Conflict“会话正在运行，稍后再试”；调用 pi.compact(instructions) RPC（just-pi 已有 compact() 封装）；成功后刷新快照/上下文并给轻提示（“已压缩上下文”）；pi 返回 Nothing to compact/Already compacted 等错误 → 中文提示；运行中不可用。ChatWorker 新增 Compact{instructions} 命令与 ChatViewEvent::SlashCommand 路由；宿主命令由 app/worker 执行（不发送给模型）。
- 未知 /xxx：按 DSH——作为普通用户消息发送（不报错不吞掉）；只有已知命令被拦截执行。/skill:name 不再是 Just 推荐写法（pi 原生仍可识别，但菜单用 /技能名）。
- 模板/技能菜单数据：模板来自 pi 目录扫描（与 pi loadPromptTemplates 规则一致：直接 .md 子项、frontmatter description/argument-hint、项目模板需 workspace.trusted）；技能来自 catalog；命令来自内置表。

---

## 5. pwsh7 强制接入

- 发现与验证：PwshService::discover(override_path)（已有，主版本必须 7；override 来自新设置 settings.shell.pwsh7_path，存 app_settings）；启动时探测（异步，不阻塞窗口创建；修正注释矛盾）；设置保存路径时立即验证（discover_pwsh7(Some(path))），失败保留旧值并显示结构化原因（Missing/Invalid）。
- 模型工具：
  - Windows 下所有 Agent 会话（普通聊天/工作流 Agent/子代理）base extra_args 加 --tools +powershell,-bash（修饰符形态，只改默认工具选择，不设 allowlist，不影响扩展工具/flow_dispatch_*）；模型唯一命令工具 = pi 内置 powershell。不写 ~/.pi/agent/settings.json 的 defaultTools。
  - base env 注入完整 PATH = <已验证 pwsh7 所在目录>;<原 PATH>（保留 System32 等；PiConfig.env 覆盖同名）。pi 的 getPowerShellConfig 先 where pwsh.exe 命中已验证 7.x。
  - 缺失 pwsh7 时：不加入 +powershell（或显式 --exclude-tools powershell）并且不启用 bash（无 shell 工具）；宿主在发送前检查：Windows 上 pwsh7 不可用时阻止发送并给出明确提示+“打开 设置→环境”按钮（不启动 pi 回合、绝不回退 5.1、不偷偷用 Git Bash）。Chat 输入区可显示一条环境警告条。
  - 会话设置变更（pwsh7 路径/可用性）：invalidate base options → 关闭空闲 pi 进程；运行中的会话下一回合/下次启动生效。
  - 子代理/工作流 Agent 同样遵守；Judge/polish 不暴露工具。
- Just 自身脚本：hook command 由 PwshService 执行（严格 7）；未来任何宿主脚本统一用 PwshService。
- 设置→环境：显示 PowerShell 7 路径/版本/来源/状态、Node 版本、pi 版本、Just 版本、当前模型命令工具状态（PowerShell 7 强制）；pwsh7 路径输入 + 保存/恢复自动检测 + 验证反馈。
- 注意：pi 的 ! 用户 shell 未使用；pi 的 powershell 工具仍带 5.1 回退代码，但因为我们只在 pwsh7 验证通过时暴露工具且 PATH 第一命中已验证路径，正常运行不会走到 5.1；如检测到异常（PATH 被外部改写）由宿主预检兜底。

---

## 6. 子代理（DSH 式异步 + 基础管理）

### 6.1 模型工具（just-runtime 注册，经宿主执行）

| 工具 | 参数 | 行为/返回 |
|---|---|---|
| subagent | {description: string(3–5 词), prompt: string, name?: string}；本轮不支持模型工具改模型/思考（统一由设置/继承） | 校验启用/深度/并发/名字；创建子会话并后台启动；立即返回 {agent_id, name}（receipt）；超出深度/并发返回 isError 并给出可操作说明 |
| list_agents | {} | {running, limit, agents:[{id, name, description, status:"running"|"done"|"inactive", depth, parent_id, last_turn_completed?}]}（当前树可达后代；前序） |
| send_message | {agent: string(子代理 id 或唯一 name), message: string} | 运行中 → orchestrator.send_with_mode(child, message, Steer)（失败回退 FollowUp/排队）；已完成/空闲 → 以 message 作为新用户提示继续同一子会话（后台跑，受深度/并发约束）；返回 {message_id, status}；完成后再次通知父会话 |
| wait_agent | {timeout_ms?: int}（默认 30000；限制 10000–3600000） | 等调用者收件箱中的任一子代理完成通知；返回 {timedOut, notifications:[{agent_id, name, status, result_text}]}（消费这些通知，不再由 poll 重复注入）；超时返回 timedOut=true |
| interrupt_agent | {agent: string} | 仅在线祖先可中断后代；orchestrator.stop(child) 停当前回合（保留会话，可再 send_message 继续）；返回 {accepted:true} |

- 名字：每段 1–32 小写字母/数字/连字符、字母开头、lead 保留；省略取第一个空闲 agent-N；同父直接子级唯一（创建前预留）。
- 完成通知：子代理活动结束且 SubagentStop 不再继续 → 写父收件箱；若父有 wait_agent 在等 → 由 wait_agent 返回消费；否则 /runtime/poll 取走，扩展注入 user 可见消息（首行“Background subagent <name> finished and will do no further work unless you send it more.”+ 最终文本/诊断），deliverAs:"followUp" + triggerTurn 触发父继续（父在运行中则排队）。会话结束/父取消 → 取消未完成后台任务并丢弃未投递通知。

### 6.2 生命周期、继承与限制

- 深度：根主会话 depth=0；子代理 depth=父+1；允许派生当 depth+1 <= max_depth（默认 max_depth=1：主可派一层，子不能再派）；深度到限时子会话不暴露任何 subagent 工具，宿主也强制拒绝。
- 并发：同一棵树（同一根主会话）同时处于运行中的子代理数 ≤ max_concurrent（默认 8；满额返回错误、不排队）；已完成/空闲子代理不占运行名额；再次 send_message 唤醒时重新占名额。
- 继承（默认）：workspace/cwd、Agent 预设（父的 prompt_preset_id）、Just 技能/MCP effective 集、hooks（含 SubagentStart/Stop）、权限预设、模型/思考（父当前值）；设置覆盖：若配置了子代理默认模型/思考强度，则子代理用指定值（模型必须是已启用/允许列表内；思考为指定档位），否则继承父会话当前模型/思考（父 meta.model_ref / thinking）。不继承父对话历史（fresh 上下文）。不继承父的临时 runtime 状态（flow overlay 等）。子代理不参与 Goal 自动续跑/文件检查点/工作流轮次/Dispatch/Merge；不出现在左侧主会话列表/归档列表/工作流可选对话。
- 权限与审批（Q3 A）：子代理继承父权限预设；子代理内工具调用需要审批（ReadOnly/WorkspaceWrite 下非只读工具）→ 先跑 PermissionRequest hooks（allow 可放行），否则自动拒绝并返回中文工具错误（“子代理无法请求审批，已被拒绝…”）；不能弹父 UI、不能提权。FullAccess 下照常执行。
- 父停止/关闭：用户停止父回合（AppCommand::Stop 等）→ 中断所有运行中后代；关闭/删除父会话/工作区/应用退出 → 停止并关闭所有后代 pi 进程（复用 orchestrator.close_conversation）。子代理失败/取消/aborted 以错误/取消结果通知父（isError 或通知文本），不阻塞父继续。
- Hooks：SubagentStart（启动前，additionalContext 注入子会话 before_agent_start 隐藏消息；continue:false 不阻止）；SubagentStop（子回合 settle 后；block/exit2 → 继续子代理一轮，stop_hook_active 防循环；continue:false 优先）。子代理会话中其它 hooks 与普通会话一致（SessionStart/UserPromptSubmit/PreToolUse/PostToolUse/Stop/... 作用于子会话自身；Codex 的 session_id 用父会话 id 的约定在 payload 中体现，宿主可同时给 child_conversation_id 字段）。timeline_* 工具对子代理隐藏且宿主拒绝（与 DSH 一致）。
- 模型/思考切换：子代理创建时写死自己的 model_ref/thinking（之后父切换不影响子）。

### 6.3 持久化与 schema v8

新表（迁移 v8；不改 conversations 的 CHECK）：

    CREATE TABLE subagents (
      conversation_id TEXT PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
      root_conversation_id TEXT NOT NULL,
      parent_conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
      name TEXT NOT NULL,
      description TEXT NOT NULL DEFAULT '',
      depth INTEGER NOT NULL,
      agent_type TEXT NOT NULL DEFAULT 'subagent',
      created_at INTEGER NOT NULL,
      updated_at INTEGER NOT NULL,
      last_turn_completed INTEGER,
      last_turn_ended_at INTEGER,
      UNIQUE(parent_conversation_id, name)
    );
    CREATE INDEX idx_subagents_parent ON subagents(parent_conversation_id);
    CREATE INDEX idx_subagents_root ON subagents(root_conversation_id);

- 子会话仍为 conversations 行：origin_kind='subagent'（现有 CHECK 允许，origin_conversation_id 保持 NULL），title = 创建描述/label；session_path 独立 pi JSONL；messages 持久化照常（可查看/继续）。
- Store 新方法：create_subagent(...)、get_subagent(conversation_id)、list_subagents(parent/root)、update_subagent(...)、delete_subagent（随会话级联）；list_main_conversations 不变（自动排除子代理）。
- Orchestrator：新增 create_subagent_conversation(parent_id, name, description, depth, model_ref, thinking, preset_id, permission)（不写地图同步、不发侧栏会话更新；写 subagents 表）；compact 等通用方法对子会话可用。
- 现有守卫：Goal 自动续跑仅 Main（保持）；文件检查点仅 Main（保持）；sidechat 拒绝 Subagent 来源（保持）；list_conversations 只列 Main（保持）。

### 6.4 设置（设置 → 配置 →“子代理”子页）

| 设置 | 存储键 | 默认 | 取值 |
|---|---|---|---|
| 启用子代理 | settings.subagents.enabled | true | bool |
| 子代理默认模型 | settings.models.subagent_default | None=继承父会话 | 已启用模型 ModelSpec.id（复用默认模型校验/清理/allowlist 规则） |
| 子代理默认思考强度 | settings.subagents.default_thinking | None=继承父会话 | off/minimal/low/medium/high/xhigh/max |
| 最大嵌套深度 | settings.subagents.max_depth | 1 | 0/1/2/3（0=禁用派生） |
| 最大并发子代理数 | settings.subagents.max_concurrent | 8 | 2/4/8/16（校验 1–32） |

- 存储：just-settings 新键（app_settings versioned JSON）；模型键纳入 snapshot.rs 的 ManagedSettings/cleanup（删模型时清理引用）；其它键简单读写/clamp。设置页用 choice_button 行/卡片；新增搜索锚点与条目（Config 子页 Subagent），过 layout_probe。
- 设置变更：SubagentManager 每次 spawn 读取最新设置（或缓存+失效）；默认模型/思考只影响新派生的子代理；深度/并发对新派生生效（调低不杀已有）；启用关闭只阻止新派生（已有继续/可查看）。
- 运行时消费：SubagentManager 直接读 SettingsService；不依赖 UiPreferences。

### 6.5 UI：侧栏子智能体列表、幽灵、标题

- 会话面板“会话”tab 的“子智能体”分栏（见 §7）：列出当前会话可达的全部子代理（前序遍历、平铺；运行中→已完成→未运行）；行字段：状态图标（running 旋转环 / done 绿色环对勾 / inactive 灰色环减号；last_turn_completed 为 true 且非运行才算 done）、创建描述（label，缺省 title/name）、尾部时间（运行中每秒耗时；done 相对时间如“5 分钟前”；inactive 不显示）、右箭头（点击同样打开子会话）。整行点击 → select_conversation(child_id) 打开子代理对话。
- 选中与标题：AppUiState.selected_conversation_id 允许为子代理会话（app 的 all_conversations 之外新增 subagent_conversations 或 conversation_titles 映射；State 校验允许子代理；切换工作区仍清空）；顶栏标题在选中子代理时渲染面包屑：父会话名称（可点按钮，返回父会话）+ / + 子会话名称（当前，不可点）；父会话不存在时回退 title/id。左侧主会话列表仍不列子代理（可高亮其根祖先）。
- ChatView：打开子代理会话复用现有 ChatView（可继续发送/停止；子代理自己也有上下文、工具、hooks；其 subagent 工具按深度可能隐藏）。子代理的模型/思考可在会话内照常切换（影响它自己）。
- 地图幽灵：当父会话绑定某个 Agent Node 且有运行中的子代理时，app 将 SubagentActivity::new(node_id, names) 传给 WorkflowMapView::set_subagent_activities（names=运行中子代理的 name/description；已有渲染链路）；运行状态变化时刷新；普通聊天无地图不显示幽灵。
- 数据快照：just-runtime 发布 SessionEventKind::SubagentChanged{...} 或新事件总线；backend 订阅后重建 SubagentsSnapshot{root_conversation_id, items: Vec<SubagentEntry>} 经 AppNotice 推给 app；app 维护当前会话的列表与幽灵数据。
- 旧任务板：见 §8.7（旧“任务”tab 移除）。

---

## 7. 会话面板与右栏布局（DSH 复刻）

### 7.1 右栏 tabs 与开关

- ReviewTab 新枚举：Session, Review, Files, Timeline, SideChat（顺序/标签：会话 / 审阅 / 文件 / 时间线 / 侧边对话）；删除 Tasks、Context。默认 tab = Session。旧 Timeline 变体保留名但渲染新任务时间线（§8）；旧 pi 活动时间线不再作为右栏 tab（workbench 活动投影仍内部用于 Files/审阅数据）。
- 会话面板开关：① 保留顶栏右侧现有“展开/收起会话面板”按钮（含更多/刷新）；② 在主区域顶栏最左侧（紧邻左侧 sidebar）新增一个 Icon::PanelRight 切换按钮（展开/收起右栏），两处同步；左栏自身折叠按钮不变。
- 持久化：UiPreferencesSnapshot 新增 review_open: bool（默认 false 保持现状）、review_tab: String（默认 "session"）、review_width: f32（clamp 280..640，默认 336）；启动恢复；拖动结束保存；关闭/切换同步。
- 删除上下文入口：从 ReviewTab 移除 Context 及其渲染分支/自检/测试/文档；聊天输入区上下文圆环+浮层（chat-context-ring/chat-context-panel）与后端 context_usage 保留不变。更新 main.rs 自检 tab 文案、e2e/文档断言。

### 7.2 “会话”tab（DSH 会话面板复刻）

分栏（section）通用：标题行 12px/500 次要色 + 悬停显示折叠箭头（已折叠常显）+ 可选数量胶囊（16px 高、11px）；点击标题折叠为仅标题行（状态不持久化）；相邻分栏细分隔线；空内容分栏隐藏；整面板内部滚动；默认全部展开。

1. 环境（固定第一；允许折叠）：
   - 工作区行：立方体图标 + 工作区 display_name（无工作区显示“临时工作区”）；行尾齿轮按钮（aria“编辑工作区”）→ 打开现有工作区目录编辑模态（open_workspace_directory_modal）；hover 显示名称提示。
   - 主目录行：文件夹图标 + 目录名 + 灰色父目录（家目录缩写 ~，省略截断）；hover 显示完整路径；点击/更多可复制路径（toast）。只显示当前会话工作区目录（+N 其它目录本轮不做）。
2. 子智能体（活动分栏；无子代理时不渲染）：
   - 标题“子智能体”+ 灰色胶囊总数（全部可达子代理数，含已完成）。
   - 排序：运行中（按开始时间新→旧）→ 已完成（按结束时间新→旧）→ 未运行（按最近活动）。
   - 行：状态图标 14px（running=旋转呼吸环；done=绿色细环+对勾；inactive=灰细环+减号；失败/取消暂归 inactive）→ 创建描述（单行省略）→ 尾部（running 实时耗时 / done 相对时间）→ 右箭头（打开子会话；与整行点击一致）。整行点击打开子会话；hover 背景。
   - 自动折叠（DSH 规则简化实现）：活动项总数 ≤10 → 全部显示、无折叠按钮；>10 → 默认只显示前 4 条“活跃项”（running），随后一行“展开”按钮；点击展开显示全部（含已完成），按钮变“收起”。若折叠态无活跃项，只显示“展开”行。手动展开状态保留到面板重挂载；分栏标题折叠独立。
   - 无子代理：整个分栏不渲染（不占空间）。
3. 不包含“上下文”分栏（按用户要求删除；上下文只在聊天输入区圆环浮层查看）。

### 7.3 顶栏标题

- 普通会话：保持现状（当前会话 title，max_w 220）。
- 子代理会话：render_top_bar 渲染面包屑：[父会话名称]（button，点击 select 父会话）+ / + 子会话名称（span，当前；省略时中间截断，max 总宽 ~320）；父/子名称来自 app 的 conversation 标题映射（主列表 + 子代理快照）；找不到父时回退为子标题。

---

## 8. 任务时间线（DSH timeline/todo 完整复刻）

### 8.1 定位与术语

- Task Timeline（任务时间线）：模型驱动的任务树 + 进度/时间/报告/讨论，对应 UI 右栏“时间线”tab（任务 / 时间脉络）。与既有 pi 活动时间线（Activity Timeline，内部保留给 Files/审阅）区分；与 Goal（单目标/轮次自动续跑）独立、互不耦合；与旧 TaskBoard（TaskService/tasks 表）独立（旧 UI 移除，旧数据迁移见 8.7）。
- 子代理不能调用 timeline_*（工具隐藏 + 宿主拒绝）；工作流 Agent 会话/普通聊天均可使用；子代理的进度只体现在父会话时间线的任务 note 里（由父模型负责更新）。

### 8.2 模型工具（just-runtime 注册，宿主执行；参数/语义与 DSH 同名）

1. timeline_tree：{action:"start"|"select", title?(start 必填 1–120), description?(≤320), id?(select)} → start 分配 tree-xxxx 并设为 active；返回 {activeTree, trees:[{id,title}]}（content JSON）。上限每会话 30 棵树、500 任务。
2. timeline_tasks：{tree?, tasks:[{id, parent?, title?, description?, status?, done?:[completed,total], weight?, note?, details?, subtree?}]} 原子批量 patch；规则同 DSH：新任务必填 title；id 1–80；parent 可空；省略字段保持不变；更新 status/done/parent/weight 必须有非空 note；进入 blocked/paused/retired 需理由（note）；retired 恢复需显式 status；有非 retired 子任务的任务（组）不能直接设置 status/done/remaining（由叶子推导）；status:"done" 强制 done=[total,total]；done 仅叶子、0≤completed≤total、total>0；weight>0（默认 1，存 timeShare）；subtree:true 仅配合 status:"retired"+note；每次语义变化追加 history 修订；写回后返回 {tree, progress:{progress,status}, priorities:[...], receipt}。模型不能设置 progress/priority/mode/remaining（不在 schema；priority 仅 UI 用户设置；mode/remaining 本轮保持 serial/null，UI 对 remaining 为空的叶子不显示 ≈，预计剩余按进度反推）。
3. timeline_pull：{tree?, limit?} → {tree, next:"work"|"recheck-blocked"|"paused"|"done"|"plan", counts:{active,pending,blocked,paused,done}, tasks:[候选叶子], total, hasMore, error?}；优先 active/pending，按 effectivePriority（P0>P1>P2>P3>null）再 active 优先；无可运行才给 blocked；paused 只计数不建议。
4. timeline_read：{tree?, task?, report?, annotation?, status?, limit?} → 可读树（含 description/note/details/weight/priority/effectivePriority/kind/status/progress、叶子 done）、树列表、最近 3 份报告、当前树 annotations、error；task 加任务详情；status（unfinished + 六态）返回叶子列表+openAnnotations；report/annotation 单独读取。
5. timeline_reply：{id, text(1–4000)} → 保存回复（不可覆盖不同文本）；返回 {annotation:id, resolved:true}；若带 control 则返回 {replied:true, planState: outcome.status|"unconfirmed"}；仅回复不改变任务状态；暂停/继续请求要求模型先更新受影响叶子再确认。

Guidance（just-runtime 在 before_agent_start 注入系统提示/隐藏消息）：timeline:planning（多步工作先建树/复用、按交付物分组、检查点更新、完成前 timeline_pull、最终答复带 Timeline: tree=<id>; tasks=<ids>）；timeline:state（每轮把当前选中树的未完成顶层任务/组、priorities、openAnnotations 注入上下文）；工具描述带默认 taskPrompt（短结果导向标题、note 写结果/阻塞、details 写证据/限制）；可选 24 次迭代无 timeline_tasks 的维护提醒（实现简版）；子代理不注入这些指导、工具隐藏。

### 8.3 数据模型与派生（just-workbench::task_timeline）

- 结构（Rust）：TimelineTree{id, conversation_id, title, description, tasks, created_at, updated_at}、TimelineTask{id, parent, title, description, status: TaskTimelineStatus(pending/active/paused/blocked/done/retired), done: Option<[u32;2]>, weight: f64, remaining_ms: Option<i64>, mode: serial|parallel, note, details, priority: Option<P0..P3>, history: Vec<TaskRevision>, created_at, updated_at}、Annotation、Report、TimelineView{active_tree_id, trees, annotations, reports, error}。
- 派生函数（纯函数 + 单测）：measure_tasks（叶子进度 done→1 else completed/total；组状态优先级 全done→done / any active→active / any blocked→blocked / any paused→paused / else pending；组进度=min(0.9999, Σ(w·p)/Σw)；组 remaining serial=sum/parallel=max，任一 null→null；parts 四段按状态加权，paused 并入 pending）；effective_priority（祖先继承，子显式覆盖）；leaves（非 retired 且无未 retired 子）；estimate_timing（elapsed：active+running 用 now，否则最新 updated_at；显式 remaining 优先，否则 elapsed×(1-progress)/progress；activeWorkMs 用报告 workMs/ranges + 20 分钟聚簇时间戳估算，elapsed>3×activeWork 时用 activeWork 作基数；estimatedEndAt=now+remaining；格式 ≈54m / 1h 7m 等）；chronicle_model（报告 + 任务演进 5 分钟聚簇 + 讨论，合并排序，报告有效窗口 ±2 分钟去重，日分组/30 分钟休止等）；format_progress（2 位小数；<100 封顶 99.99；done=100.00）。
- 持久化（schema v8）：表 timeline_trees / timeline_tasks / timeline_annotations / timeline_reports；conversations 加列 active_timeline_tree_id TEXT（ALTER ADD COLUMN）；tasks 的 history 存 history_json；reports 的 children/ranges/summary 存 JSON。详见 §8.8。

### 8.4 服务 API（TaskTimelineService）

start_tree / select_tree / active_tree / list_trees / delete_tree / patch_tasks / pull / read / reply / add_annotation / set_priority / request_control / reconcile_control / add_report / list_reports / import_checkpoint / export_checkpoint / view；所有写操作按 conversation 串行（SQLite 事务）并发布 TimelineChanged{conversation_id, tree_id} 事件，backend 收到后重建当前会话的时间线视图快照推给 app（防抖 ≤100ms）。

- 事件/刷新：模型工具调用 → service 写库 → 发 TimelineChanged → backend → AppNotice::TimelineState → app 更新 TaskTimelineView（实时，无需轮询）。
- 权限：优先级（P0–P3/无）仅 UI 用户可改；暂停/继续请求 = annotation(control{action:pause|resume})，模型通过 timeline_reply 确认；reconcile_control 根据叶子状态推导 outcome。

### 8.5 周期报告与“待操作”

- 调度：just-runtime 后台线程每 60s tick 正在运行（有活动回合）的主会话；周期默认 intervalMs=15min，rollupFactors=[4,4] → 15m/1h/4h；有活动（工具调用/任务更新）才生成；无活动可生成 no-activity 报告（不参与待操作）；报告保留 7 天/最多 50,400 条（裁剪）。
- 生成：用一次性 pi 会话（无工具，类似 polish/judge），模型 = 设置 settings.models.timeline_summary_default（现有“时间线总结默认模型”；未设置回退全局默认；再无可解析模型则跳过并记录 notice）；输入：捕获的主会话前缀/时间窗口 + 任务树摘要 + 子报告 JSON（上层汇总）；提示要求只输出 JSON {progress:[1-4], uncertainties:[≤2], userActions:[≤2]}，无换行/反引号；解析失败重试一次；成功写 report；失败写 failure 记录并 UI notice（“最近一次报告生成失败：…”）。
- UI：待操作行 = 最新非 no-activity 报告的 summary.userActions[0]（点击打开该报告详情）；时间脉络的“周期报告”卡显示周期徽标/周期报告/N 次调用/progress 前两条/待操作或待确认事项/关联任务/下级汇总；无活动切换按钮。
- 与现有未消费的“时间线总结默认模型”接通；设置页文案/搜索同步（说明它用于时间线周期报告）。

### 8.6 UI 规格（复刻截图 1）

新增 just-workbench-ui/src/task_timeline.rs（TaskTimelineView），在右栏“时间线”tab 渲染（size_full + 内部滚动），主题沿用 just-ui token，新增语义状态色（success/warning/info，暗/亮两套，仅少量用于状态/进度/徽标）。

- 顶部栏（高 36）：左 tabs“任务”“时间脉络 N”（N=全部脉络计数，不随筛选变）；右侧（树>1 时）计划分页/选择；整棵计划暂停/继续按钮（有 control 请求时）；“计划操作”菜单：计划详情与讨论、全部展开/全部收起、导入任务树、导出任务树、删除任务树（运行中禁用导入/删除）。
- 根计划头部：标题（点击打开计划详情）；状态徽标（待开始/进行中/已暂停/已阻塞/已完成）；百分比（2 位，封顶 99.99）；分段进度条（done 绿/active 蓝/pending 灰/blocked 红，4px，active 可加轻微 shimmer；reduce_motion 关闭动画）；doneLeafCount/leaves.length 项叶子任务；已用 1h 7m · 预计剩余 ≈54m（未完成；活跃时显示“活跃 …”；完成显示“总耗时 …”；有 estimatedEndAt 显示“预计 HH:mm 完成”）；问号提示（有效工作时长/日历跨度/预计剩余时间/计算说明）。
- 筛选条：“全部 N”“未完成 N”“进行中 N”（“阻塞/暂停 N”有则显示）；右侧“主任务折叠”菜单（主任务折叠/叶子折叠/全部展开；默认主任务折叠；仅全部筛选且有已完成叶子时显示）。
- 待操作行：warn 徽标“待操作”+ 文本单行省略 + 右箭头；点击打开最新报告详情。
- 任务树：
  - L1 阶段/组行（depth 0 的组）：浅底色 section、标题 600、展开箭头、done 绿勾、底部 2px 进度发丝线；
  - 串行子项：左侧 1px 竖线+肘形线、缩进；并行组（mode=parallel）可渲染为网格卡片“第 N 路”+“并行”徽标（模型工具暂不暴露 mode，但数据结构支持）；
  - 叶子行：状态图标 14px（done 绿勾 / active 旋转环 / paused 琥珀点 / blocked 红点 / pending 灰点 / retired 过滤）；标题单行省略（active 加粗）；第二行 note（仅叶子且非空且 active/blocked/paused，11px 次要色）；右侧元数据：优先级徽标 P0–P3（色 error/warn/business/neutral）、叶子 done 计数（total>1 时 n/total）、显式 remaining 的 ≈时间（无则不显示）、讨论数（pen 图标+未回复高亮）、组进度%+doneLeaf/totalLeaf、组权重%（同级权重不等时）；hover 快速操作（暂停/继续、快速讨论——可先做 hover 背景+点击详情；快速操作可选）；
  - 自动折叠：默认 stage：已完成 L1 组折叠其子任务（除非手动展开）、已完成叶子兄弟连续 ≥2 聚合为“已完成 N 项 · 前两个标题 / +N · 展开已完成的节点”fold 行；leaf：只折叶子；none：全展开；筛选非 all 时强制展开/不生成 fold/隐藏折叠菜单与待操作行；
  - 行点击：普通行打开详情；已自动折叠的已完成 L1 主任务整行点击先展开。
- 时间脉络（子标签）：筛选条“全部脉络 N / 周期报告 / 任务演进 / 讨论”（有则显示）+“显示无活动时段 (N)”；按本地日历日分组（今天/昨天/月日星期）；条目两栏（时间 HH:mm + 竖轴 + 卡片）：
  - 周期报告卡（周期徽标、周期报告、N 次调用、progress 前两条 bullet、待操作/待确认事项、关联任务链接、下级汇总展开）；
  - 任务演进卡（任务演进、推进 N 项任务、最多 3 条事件 + 展开其余 N 项/收起；点事件切任务并开详情）；
  - 讨论卡（讨论、目标标签、状态徽标、文本、回复）；
  - 相邻条目 ≥30 分钟显示“休止 {duration}”；空态“当前筛选下暂无时间脉络记录。”；
  - 顶部 Notice：最近一次报告生成失败。
- 详情窗（模态/抽屉）：计划/任务详情（标题、description“目标说明”、note、details、状态、进度、权重、优先级菜单 P0–P3/无、history/时间线、暂停/继续请求按钮、讨论列表与输入框（保存并通知模型）、导出/删除）；报告详情（progress/uncertainties/userActions、周期、工具调用数、下级报告）；讨论详情。
- 导入/导出：.timeline.json DSH 兼容格式（format:"dsh-timeline-tree", version:1, title, description?, tasks[]（id/title/parent?/description?/status?/done?/weight?/note?/details?/priority?/history?）, discussions?）；导出下载到 Downloads（复用现有导出冲突命名）；导入选择文件（≤2 MiB）→ 预览标题/任务数/进度 → 选项“导入后通知智能体继续执行”“创建新副本” → 事务导入（活动叶子置 paused + note；新副本生成新树 id）；运行中禁用导入/删除。
- 空/加载态：加载中…；暂无任务计划（“智能体规划多步骤任务后，任务树和进度会实时显示在这里。”+ 导入按钮）；所选计划不可用；当前筛选下暂无任务。
- 自动打开：首次出现任务树且右栏收起时自动展开右栏并切到时间线（固定开启；reduce_motion 不做动画）。
- 键盘/可达性：树容器焦点导航（↑↓/Home/End/→/←/Enter/Space 可选）；按钮 aria_label；hover 提示用简单 tooltip；动效短促，reduce_motion 关闭。

### 8.7 旧任务板与 just-tasks 的处理

- 删除右栏“任务”tab 与 TaskBoard 的挂载；just-workbench-ui::TaskBoard 代码可保留但不再挂载（或后续清理）；extensions/just-tasks 不再加载/文档标为废弃（保留文件避免破坏测试，或一并移除注册）。
- 旧 tasks 表数据：v8 迁移时为每个有任务的会话生成一棵时间线树（title“历史任务”；旧任务按 parent_id 建树；状态映射 pending→pending、in_progress→active、blocked→blocked、done→done 且 done=[total,total]、否则 done=[done,total]；weight=1；note=旧 note；details=旧 details）；旧表保留只读（工作流抽屉等既有读取不破坏；后续可清理）。just_task_* 工具不再暴露给模型。
- 旧 Activity Timeline（pi 活动投影）：从右栏移除；backend WorkbenchSnapshot.timeline 保留（Files tab 与内部使用）；相关 debug 场景/测试更新。

### 8.8 迁移与表结构（schema v8）

    ALTER TABLE conversations ADD COLUMN active_timeline_tree_id TEXT;
    CREATE TABLE timeline_trees (
      id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
      title TEXT NOT NULL, description TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
    );
    CREATE INDEX idx_timeline_trees_conv ON timeline_trees(conversation_id);
    CREATE TABLE timeline_tasks (
      tree_id TEXT NOT NULL REFERENCES timeline_trees(id) ON DELETE CASCADE,
      id TEXT NOT NULL, parent_id TEXT, title TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
      status TEXT NOT NULL CHECK(status IN ('pending','active','paused','blocked','done','retired')),
      done_completed INTEGER NOT NULL DEFAULT 0, done_total INTEGER NOT NULL DEFAULT 1,
      weight REAL NOT NULL DEFAULT 1.0, remaining_ms INTEGER, mode TEXT NOT NULL DEFAULT 'serial' CHECK(mode IN ('serial','parallel')),
      note TEXT NOT NULL DEFAULT '', details TEXT NOT NULL DEFAULT '',
      priority TEXT CHECK(priority IN ('P0','P1','P2','P3') OR priority IS NULL),
      history_json TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
      PRIMARY KEY(tree_id, id)
    );
    CREATE INDEX idx_timeline_tasks_parent ON timeline_tasks(tree_id, parent_id);
    CREATE TABLE timeline_annotations (
      id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
      target_kind TEXT NOT NULL CHECK(target_kind IN ('tree','task','report')),
      target_tree_id TEXT, target_task_id TEXT, target_report_id TEXT,
      text TEXT NOT NULL, created_at INTEGER NOT NULL, reply_text TEXT, reply_created_at INTEGER,
      control_action TEXT CHECK(control_action IN ('pause','resume') OR control_action IS NULL),
      control_delivery TEXT, control_outcome_json TEXT
    );
    CREATE INDEX idx_timeline_annotations_conv ON timeline_annotations(conversation_id);
    CREATE TABLE timeline_reports (
      id TEXT PRIMARY KEY, conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
      tree_id TEXT NOT NULL, level INTEGER NOT NULL, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
      created_at INTEGER NOT NULL, policy TEXT NOT NULL DEFAULT '', children_json TEXT NOT NULL DEFAULT '[]',
      source TEXT NOT NULL DEFAULT 'model' CHECK(source IN ('model','no-activity')),
      tool_count INTEGER NOT NULL DEFAULT 0, covered INTEGER NOT NULL DEFAULT 0, context_seq INTEGER,
      work_ms INTEGER, ranges_json TEXT NOT NULL DEFAULT '[]', summary_json TEXT NOT NULL DEFAULT '{}'
    );
    CREATE INDEX idx_timeline_reports_conv ON timeline_reports(conversation_id, end_ms);

（v8 迁移 apply：建表 + ALTER + 旧 tasks 迁移 + 可选清理孤儿 capability；SCHEMA_VERSION=8；升级测试沿用 v7 范式。）

---

## 9. 设置中心补齐

### 9.1 新分类“Hooks 与扩展”（第 14 个可见分类）

- 位置：SettingsSection 新增 Hooks（排在 Extensions 之后/Config 之后；图标用现有 Lucide，如 Shield/Webhook）；ALL 变为 14；更新自检/测试/文档。
- 内容：两个子页切换“Hooks”“TS 扩展”，共用 §2.4 / §2.7 管理视图；Issues 区；待审查计数；/hooks 可直接导航到这里（open_settings_section(SettingsSection::Hooks)）。
- 搜索锚点/条目（hooks.list、hooks.trust、extensions.list 等）；layout_probe 覆盖。

### 9.2 配置 →“子代理”子页

- ConfigSubpage 新增 Subagent（ALL 变 6；id subagent；label“子代理”；icon）；from_anchor 前缀 subagents.；渲染见 §6.4；搜索条目必须带 config_subpage=Subagent；测试/README 更新。

### 9.3 环境页做实

- 保留只读运行信息卡（平台/架构/Just 版本），新增：
  - 工具链：PowerShell 7（路径/版本/来源/状态，来自 PwshService::discover；可覆盖路径输入 + 保存/恢复自动检测；保存时验证，失败内联错误并保留旧值）；Node 版本（运行 <pi runtime>/node/node.exe --version 或读文件；后台）；pi 版本（读 .runtime/pi/.../package.json）；Just 版本。
  - 模型命令工具：当前状态“PowerShell 7（强制）”/“未找到 PowerShell 7：模型无法执行命令（阻止发送）”；说明不回退 5.1。
  - “按工作区配置环境变量”仍不做（诚实说明后续）。
- 存储键 settings.shell.pwsh7_path（just-settings 新键/getter/setter；空=自动发现）；SettingsPage 状态字段/回调（宿主保存时验证并刷新 PwshService/discover 缓存与 orchestrator provider 失效）。可能需要宿主回调 on_pwsh7_path_saved 或直接走 AppCommand。

### 9.4 技能与插件页

- 见 §3.4 重做；移除旧“插件（等待宿主接入）”占位卡（插件扩展管理并入 Hooks 与扩展）；旧 MCP 隐藏分类保持隐藏；Config 的“工作流默认项”占位保持诚实空态；Git/工作树/浏览器保持诚实空态。

### 9.5 文案/搜索/分类修正

- README：14 类设置、技能页新结构、Hooks、子代理、时间线、@ /、pwsh7、真实 MCP；修正 docs/acceptance/29、31 等过期描述（14 类、MCP 页签、搜索数量等）。
- 设置搜索：新增 anchors/条目（Hooks、子代理、环境工具链、pwsh7 路径、时间线总结模型说明、技能与 MCP 页面重构后的锚点）；移除/调整过时“占位”描述（模型页搜索）；更新 tests/settings_page.rs 期望（ALL 14、ConfigSubpage 6、builtin 数量）与 layout_probe。
- 文档：crates/just-settings-ui/README、just-app/README、README、GLOSSARY、ADR。

---

## 10. 数据与接口变更汇总

### 10.1 SQLite（schema v8）

- 新表：subagents、timeline_trees、timeline_tasks、timeline_annotations、timeline_reports；conversations 加列 active_timeline_tree_id。
- app_settings 新键：hooks.state.<key>、extensions.state.<id>、catalog.skill_roots.global、catalog.skill_roots.workspace.<ws>、just-agent.catalog.migrated、just-agent.runtime.extensions_migrated。
- 迁移 v8 apply：建表/加列/旧 tasks→时间线树/清理孤儿 capability。

### 10.2 just-settings 新键

- settings.models.subagent_default（纳入 ManagedSettings/cleanup/skip 列表）
- settings.subagents.enabled / .default_thinking / .max_depth / .max_concurrent
- settings.shell.pwsh7_path
- 既有 settings.models.timeline_summary_default 接线消费（报告辅助模型）。

### 10.3 just-session / just-pi

- ConversationRuntimeOptions 双层（base/overlay）+ SessionRuntimeProvider trait + invalidate_runtime/invalidate_workspace；flow-bridge 改用 overlay；flow 移除技能参数。
- SessionOrchestrator::compact(conversation_id, instructions) 手动压缩（仅空闲）。
- create_subagent_conversation(...) + subagent 元数据查询（store）。
- SessionEventKind 新增：HookStarted/HookCompleted/HookNotice、SubagentChanged、TimelineChanged（或独立 EventBus；保持 mpsc 广播风格）。
- PiSupervisor 无需大改（base args 由 options 传入）；PwshService 新增 stdin 支持；just-pi 无需新 RPC（compact/get_commands 已有）。

### 10.4 just-catalog / just-flow-bridge / just-platform-win

- catalog：SkillEntry 加 model_invocable；发现根/链接/同名覆盖/自定义根/刷新清理；snapshot 带自定义根/刷新信息；Connector 真实实现；effective_skills(workspace) 辅助；import_pi_mcp_config（迁移）。
- flow-bridge：context.rs 去掉 --no-skills/--skill 生成；bridge.rs 用 overlay setter/清理；测试更新。
- platform-win：ExecuteRequest.stdin: Option<String>；新增 WinHTTP JSON POST 辅助（或 MCP HTTP 实现放 just-catalog 调用现有 WinHTTP 封装）；无其它。

### 10.5 关键 UI/类型

- just-ui::shell::ReviewTab → {Session, Review, Files, Timeline, SideChat}；标签/空态/测试/自检/e2e 更新。
- UiPreferencesSnapshot 加 review_open/review_tab/review_width（默认 false/"session"/336；to_settings_ui/apply 忽略或保留）；子代理设置不放这里。
- SettingsSection::ALL 14（+Hooks）；ConfigSubpage::ALL 6（+Subagent）；搜索锚点/测试。
- 主题：新增语义状态色 success/warning/info（暗/亮），用于时间线/子代理状态；其余保持中性。

---

## 11. 实施阶段、顺序与验收

> 每个阶段结束跑 cargo fmt --all -- --check、cargo check/clippy --workspace --all-targets --offline -- -D warnings、cargo test --workspace --offline；UI 相关跑 just-settings-ui layout_probe 与现有纯状态测试；关键路径用 fake-pi E2E。真实 pi/模型门禁尽量跑（本机有 .runtime/pi；无真实凭据时如实标未测）。

### P0 基础设施（schema v8 + 设置键 + runtime 桥 + pwsh7 强制）

- 迁移 v8（空表/旧 tasks 迁移/active 列）；store 新 API；just-settings 新键与 snapshot cleanup；just-platform-win stdin/WinHTTP helper。
- just-runtime 桥服务器 + extensions/just-runtime 骨架（config/tool/event/poll 路由、token、工具可见性）；orchestrator 双层 runtime options + provider trait；flow-bridge 改 overlay；just-app 装配 runtime；pwsh7 预检/PATH/--tools +powershell,-bash/缺失阻塞/环境设置。
- 验收：单测（迁移、合并、bridge 路由、pwsh 工具参数）；fake-pi 验证普通聊天/工作流启动参数（--no-extensions/--no-skills/--no-mcp/--tools/-e just-runtime/受信扩展/PATH）；缺失 pwsh7 时发送被阻止；环境页显示真实检测。

### P1 技能与 MCP 运行面 + 设置页重做

- catalog 发现修复（根/链接/同名覆盖/frontmatter/刷新/监听/自定义根/孤儿清理/真实 Connector/迁移导入）；runtime provider 生成 skills/mcp 配置；just-runtime 注册 MCP；首次迁移向导；CatalogView 重做 + AppCatalogHost 扩展 + 设置页嵌入 + 工作区不冻结/添加不退出；搜索/测试。
- 验收：本机 42 库技能 + 仓库链接技能可被发现；同名项目覆盖全局单测；普通聊天启动参数含正确 --skill/--no-mcp；fake pi/真实 pi 能列出已注册 MCP；迁移向导测试；CatalogView 状态/布局测试（发现/全局/项目、组勾选、项目下拉、添加工作区留在设置）；真实 MCP stdio 连接测试（本地假 MCP server fixture）。

### P2 Hook 系统 + TS 扩展治理

- just-hooks 全量；HookRuntime + pi 事件映射（14）；权限门/审批管线集成（PreToolUse/PermissionRequest）；SubagentStart/Stop 接口预留（P4 接）；信任存储/启动审查/管理视图（/hooks + 设置页）；运行状态/历史事件 + ChatView 展示；TS 扩展扫描/信任/显式加载/插件 piExtensions 可执行 + 管理 UI；--no-extensions 改造。
- 验收：hooks.json 解析/哈希/修改重审/信任测试；14 事件 fake-pi 集成测试（block/改写/注入/Stop 继续/PreCompact 取消/PostToolUse 替换/async 输出/大输出落盘/超时 fail-open）；启动审查/管理视图纯状态测试；TS 扩展未受信不加载、受信加载、插件 piExtensions 运行；工作流/普通聊天均生效；Judge/polish 不触发。

### P3 @ 与 / 输入体验

- TextInput 光标/替换/IME 状态；trigger 检测纯函数；文件索引（后台、缓存、排除、打分）；@ 菜单/插入/下钻/引号/绝对路径；/ 菜单（内置命令/技能/模板）；宿主命令路由与 /compact 手动压缩；DSH 技能展开（input 钩子/预处理）；未知 / 普通发送；测试。
- 验收：trigger 单测覆盖 DSH 正则/边界/引号/中文/邮箱/URL；文件索引/打分/上限测试；GPUI 状态测试（菜单开合/键位/IME 放行/插入结果）；/compact fake-pi 测试（成功/无可压缩/运行中拒绝）；技能展开测试（任意位置、多技能、去重、未知不变）；未知 / 发送为普通消息；聊天 UI 走查场景。

### P4 子代理

- subagents 表/服务/编排 create；SubagentManager（spawn/list/send/wait/interrupt、通知、并发/深度、审批自动拒绝、父停止级联）；just-runtime 5 工具；SubagentStart/Stop hooks；设置页“子代理”；会话面板子智能体列表（DSH 样式/自动折叠/状态/时间）；选中子会话/标题面包屑/父返回；地图幽灵；迁移/快照；测试。
- 验收：fake-pi 多子代理并发/深度/并发上限/名字冲突/继续/中断/自动拒绝审批/完成通知触发父继续/父停止取消；DB 迁移/父子查询；SubagentStart/Stop hook 单测；设置页测试；UI 纯状态测试（列表排序/折叠/标题面包屑）；地图幽灵数据测试。

### P5 任务时间线（完整复刻）

- TaskTimelineService + 表/派生度量/报告调度/辅助模型；just-runtime 5 工具 + guidance + state 注入 + 维护提醒；子代理禁用；TaskTimelineView UI（任务/时间脉络/筛选/折叠/待操作/详情/讨论/导入导出/空态）；自动打开；旧 Tasks tab/just-tasks 移除与旧 tasks 迁移；旧活动时间线从右栏移除。
- 验收：DSH 模型派生单测（权重进度 5/9=55%、状态优先级、parts、timing/ETA、chronicle 聚簇/去重、format）；服务 patch 校验（note 必填/组不可设 status/retired subtree/原子回滚/上限）；fake-pi 工具集成（建树/批量更新/拉取/读取/回复/子代理拒绝）；报告生成 fake 模型测试（JSON 校验/重试/失败 notice/待操作来源）；UI 状态测试（筛选/折叠/已完成分组/待操作/时间脉络/详情）；导入导出 roundtrip（DSH 格式样例）；旧 tasks 迁移测试。

### P6 右栏布局/设置收尾/文档与全量验收

- ReviewTab 改版、会话 tab（环境+子智能体）、开关按钮、持久化、上下文 tab 删除（聊天浮层保留）；设置 Hooks 分类、环境页工具链、配置子代理子页、文案/搜索修正；README/docs/GLOSSARY/ADR；自检/布局探针/E2E/acceptance；debug 视觉场景新增/更新（hooks、skills 页面、session panel、timeline、subagent、composer 菜单、settings 新页）。
- 验收：--self-check 更新通过；layout_probe 960×600 通过；全工作区测试/clippy；fake-pi E2E；真实 pi 手工/自动走查（本机 pi 1.12 + 无真实凭据时标注未测）；README 与实际一致。

---

## 12. 风险、限制与未测项

- pi 版本依赖：依赖 pi 1.12 的 --tools 修饰符、--no-extensions 仍加载显式 -e、before_agent_start 可改 systemPromptOptions、registerMcpServer、agent_before_settle 等；升级 pi 需回归（写版本契约测试/文档）。
- Hook 映射近似：Stop 用 agent_before_settle（aborted 跳过）、Interrupt 为事后、Pre/PostModelRequest 为 provider 级诊断且 token_usage 不完整、PostCompact 不能阻止已完成压缩；PermissionRequest 仅在我们自己的审批管线判定 Ask 时触发；tool_name 用 pi 真实工具名而非 Codex 的 Bash/apply_patch。文档与 UI 说明这些差异。
- 异步子代理复杂度：长轮询/通知去重/父停止级联/进程数（每子代理一个 pi 进程）；需要充分的 fake-pi 并发测试与资源上限（并发默认 8）。
- 时间线报告消耗模型调用：默认 15m 周期；使用现有时间线总结模型（未设置回退全局默认）；无可用模型时跳过并提示；后续可加开关/周期设置。
- MCP HTTP 连接器：OAuth/SSE 复杂流暂不支持（明确报错）；stdio 为优先路径。
- 真实模型/真实 pi 验收：本机有 pi 1.12 与 pwsh 7.6.7；真实 provider 凭据未知，相关项如实标未测；E2E 以 fake pi 为主。
- 不做的项：执行节点、Prompt 分段注册表、OS 沙箱、Provider/Auth 与辅助模型路由、长期记忆、SDK/headless、全文搜索、跨平台、性能、Git/工作树/浏览器/工作流默认项实装、插件 hooks / pi package 扩展治理。
- 范围大：建议按 P0→P6 分批提交，每阶段独立可验证；UI 走查需真实窗口（debug 场景 + 截图）。

---

## 13. 文档与术语更新

- GLOSSARY.md 新增/修订：Hook（声明式 Hook）、Runtime Bridge（运行时桥）、Task Timeline（任务时间线）、Subagent 管理工具、Session Panel（会话面板）（改为：右侧可收起面板；“会话”tab 含环境/子智能体；审阅/文件/时间线/侧边对话；不再含任务/上下文）、Task Board 旧任务板（历史/废弃）。
- 新增 ADR 建议：docs/adr/0003-hook-platform-and-runtime-bridge.md（声明式 hooks + just-runtime 宿主桥 + TS 扩展治理）、docs/adr/0004-subagents-and-task-timeline.md（异步子代理与 DSH 对齐任务时间线；含旧任务板合并取舍）。
- 更新 README、crates README、docs/acceptance/29-settings.md、31-app-integration.md 等与实现一致。

---

## 14. 请确认

- 若以上与你的预期一致，回复“确认方案”或“开始实施”；我将从 P0 基础设施开始按阶段实现并持续跑测试/汇报。
- 若任何一处需要调整（默认值、命名、布局细节、时间线报告是否默认开启等），请直接指出。
