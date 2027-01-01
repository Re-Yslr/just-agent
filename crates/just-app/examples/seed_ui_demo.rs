//! Seed an isolated data directory with realistic demo content for visual review.
//!
//! Usage: cargo run -p just-app --example seed_ui_demo -- <isolated-data-dir>
//!
//! This never touches the real user data directory: the caller passes an explicit path.
//! It writes the same SQLite rows the app itself writes (workspaces, conversations,
//! persisted session state, tasks, settings) so the UI reads real data through the
//! normal backend — nothing here is injected into the view layer.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use just_contracts::{
    ConversationStatus, CredentialRef, InputModality, ProviderApi, TaskStatus, ThinkingLevel,
};
use just_session::{
    EntryStatus, NoticeLevel, PiSupervisor, SessionOrchestrator, ToolStatus, TranscriptEntry,
};
use just_settings::{ModelInput, PromptPresetInput, ProviderInput, SettingsService};
use just_store::SqliteStore;
use just_workbench::task_timeline::{
    AnnotationTarget, ControlAction, NewTimelineTask, ReportSource, ReportSummary, TaskPriority,
    TaskTimelineService, TaskTimelineStatus, TimelinePatchInput, TimelineReport,
};
use just_workbench::{NewTask, TaskService};
use serde_json::json;

#[allow(clippy::too_many_arguments)]
fn timeline_task(
    id: &str,
    parent: Option<&str>,
    title: &str,
    status: Option<TaskTimelineStatus>,
    done: Option<[u32; 2]>,
    weight: f64,
    note: &str,
    details: &str,
) -> NewTimelineTask {
    NewTimelineTask {
        id: id.to_owned(),
        parent: parent.map(str::to_owned),
        title: title.to_owned(),
        description: None,
        status,
        done,
        weight: Some(weight),
        note: note.to_owned(),
        details: details.to_owned(),
        priority: None,
        history: Vec::new(),
    }
}

fn main() {
    let Some(data_dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: seed_ui_demo <isolated-data-dir>");
        std::process::exit(2);
    };
    let data_dir = data_dir.canonicalize().unwrap_or(data_dir);
    // Windows canonicalize() adds a \\?\ prefix; store clean display paths instead.
    let data_dir = data_dir.to_string_lossy().strip_prefix(r"\\?\").map(PathBuf::from).unwrap_or(data_dir);
    if data_dir.join("just-agent.sqlite").exists() {
        eprintln!("refusing to seed a non-empty data dir: {}", data_dir.display());
        std::process::exit(2);
    }
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    let workspaces_root = data_dir.join("workspaces");
    for folder in ["just-agent", "atlas-notes", "legacy-archive"] {
        std::fs::create_dir_all(workspaces_root.join(folder)).expect("create workspace folder");
    }
    let store = SqliteStore::open(data_dir.join("just-agent.sqlite")).expect("open store");
    let settings = SettingsService::new(store.clone());
    let pi = PiSupervisor::from_runtime_root(data_dir.join("unused-pi"), data_dir.join("pi"));
    let orchestrator = SessionOrchestrator::new(store.clone(), settings.clone(), pi);

    let ws_main = store
        .create_workspace(workspaces_root.join("just-agent").to_str().unwrap(), "Just Agent", true)
        .expect("workspace");
    let ws_notes = store
        .create_workspace(workspaces_root.join("atlas-notes").to_str().unwrap(), "Atlas 笔记", true)
        .expect("workspace");
    let ws_legacy = store
        .create_workspace(
            workspaces_root.join("legacy-archive").to_str().unwrap(),
            "未信任的旧项目（设计稿归档）",
            false,
        )
        .expect("workspace");

    let map_conv = orchestrator
        .create_conversation(Some(&ws_main.id), "重构工作流地图的布局与缩放")
        .expect("conversation");
    let settings_conv = orchestrator
        .create_conversation(Some(&ws_main.id), "给设置页补上搜索与锚点跳转")
        .expect("conversation");
    let draft_conv = orchestrator
        .create_conversation(Some(&ws_main.id), "修复会话恢复后输入框丢失草稿")
        .expect("conversation");
    let archived_conv =
        orchestrator.create_conversation(Some(&ws_main.id), "整理发布前的验收清单").expect("conversation");
    let notes_conv =
        orchestrator.create_conversation(Some(&ws_notes.id), "Atlas 周报摘要").expect("conversation");
    let _ = orchestrator.create_conversation(Some(&ws_notes.id), "整理读书笔记与灵感").expect("conversation");
    let _ = ws_legacy;
    store.set_conversation_pinned(&map_conv.id, true).expect("pin");
    store.set_conversation_archived(&archived_conv.id, true).expect("archive");
    store.set_conversation_status(&notes_conv.id, ConversationStatus::Suspended).expect("status");

    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let entries = vec![
        TranscriptEntry::User {
            id: "demo-user-1".to_owned(),
            turn_id: 1,
            text: "请帮我梳理一下工作流地图在 960×600 最小窗口下的布局问题，并给出修复顺序。".to_owned(),
            at_ms: now.saturating_sub(180_000),
        },
        TranscriptEntry::Thinking {
            id: "demo-think-1".to_owned(),
            turn_id: 1,
            text: "先看布局预算：侧栏 248、审阅 336、中心最小 360。工具栏必须允许换行，\nInspector 的字段标签要保持单行截断，右键菜单需要参与边界钳制。".to_owned(),
            status: EntryStatus::Complete,
            at_ms: now.saturating_sub(178_000),
            updated_at: now.saturating_sub(177_000),
        },
        TranscriptEntry::ToolCall {
            id: "demo-tool-1".to_owned(),
            turn_id: 1,
            tool_call_id: "call_demo_1".to_owned(),
            name: "read".to_owned(),
            arguments: json!({ "path": "crates/just-flow-ui/src/view.rs" }),
            summary: "读取 crates/just-flow-ui/src/view.rs".to_owned(),
            status: ToolStatus::Succeeded,
            result_text: Some("已读取 2307 行（节选）".to_owned()),
            error: None,
            duration_ms: Some(42),
            at_ms: now.saturating_sub(176_000),
            updated_at: now.saturating_sub(175_000),
        },
        TranscriptEntry::Assistant {
            id: "demo-assistant-1".to_owned(),
            turn_id: 1,
            text: "我先按「重叠 → 截断 → 对比度」的顺序处理：\n\n1. 地图工具栏在最小宽度下允许换行，运行按钮不再被挤出视口；\n2. Inspector 的标题与字段标签统一单行截断，错误信息放在正文流里；\n3. 低对比的小字统一改用主题的 text_secondary，并保留 4.5:1 以上的对比度。\n\n```rust\nlet bar_height = theme.metrics.top_bar;\nlet row_height = theme.metrics.row;\n```\n\n完成后我会在 1280×820 与 960×600 各走查一遍。".to_owned(),
            status: EntryStatus::Complete,
            at_ms: now.saturating_sub(174_000),
            updated_at: now.saturating_sub(170_000),
        },
        TranscriptEntry::Notice {
            id: "demo-notice-1".to_owned(),
            turn_id: Some(1),
            level: NoticeLevel::Info,
            text: "已保存检查点；继续时不会重发已完成的提示。".to_owned(),
            at_ms: now.saturating_sub(169_000),
        },
        TranscriptEntry::User {
            id: "demo-user-2".to_owned(),
            turn_id: 2,
            text: "把审阅栏里的任务板也顺手看一眼，标题很长时不要撑破 336px。".to_owned(),
            at_ms: now.saturating_sub(90_000),
        },
        TranscriptEntry::Assistant {
            id: "demo-assistant-2".to_owned(),
            turn_id: 2,
            text: "任务板标题按两行截断，进度与状态徽标固定不收缩；空态与错误条沿用同一套间距。".to_owned(),
            status: EntryStatus::Complete,
            at_ms: now.saturating_sub(88_000),
            updated_at: now.saturating_sub(86_000),
        },
    ];
    store
        .set_app_setting_versioned(
            &format!("session.state.{}", map_conv.id),
            &json!({
                "entries": entries,
                "next_entry_seq": 20,
                "next_turn_seq": 3,
                "next_event_seq": 1,
                "journal": [],
                "reports": [],
                "updated_at": now,
            })
            .to_string(),
            1,
        )
        .expect("persist transcript");
    let settings_entries = vec![
        TranscriptEntry::User {
            id: "demo-user-settings".to_owned(),
            turn_id: 1,
            text: "设置页搜索结果的锚点跳转在 960×600 下会被底部版本号遮住吗？".to_owned(),
            at_ms: now.saturating_sub(600_000),
        },
        TranscriptEntry::Assistant {
            id: "demo-assistant-settings".to_owned(),
            turn_id: 1,
            text: "不会：内容滚动区独立于导航底部版本号，锚点跳转后会滚动到视口内并留出 16px 呼吸空间。"
                .to_owned(),
            status: EntryStatus::Complete,
            at_ms: now.saturating_sub(598_000),
            updated_at: now.saturating_sub(597_000),
        },
    ];
    store
        .set_app_setting_versioned(
            &format!("session.state.{}", settings_conv.id),
            &json!({
                "entries": settings_entries,
                "next_entry_seq": 20,
                "next_turn_seq": 2,
                "next_event_seq": 1,
                "journal": [],
                "reports": [],
                "updated_at": now,
            })
            .to_string(),
            1,
        )
        .expect("persist transcript");
    let _ = draft_conv;

    let tasks = TaskService::new(store.clone());
    let mut first = NewTask::new(&map_conv.id, "梳理地图页在 960×600 下的布局预算");
    first.status = TaskStatus::InProgress;
    first.done = 1;
    first.total = 3;
    first.note = "侧栏 248 + 审阅 336 时中心只剩 376px".to_owned();
    first.details =
        "逐项核对工具栏、Inspector、右键菜单与对话框的边界，记录需要换行或截断的位置。".to_owned();
    let first = tasks.create(first).expect("task");
    let mut follow_up = NewTask::new(&map_conv.id, "复测 Inspector 字段在窄宽度下的截断与对齐");
    follow_up.parent_id = Some(first.id.clone());
    follow_up.status = TaskStatus::Pending;
    tasks.create(follow_up).expect("task");
    let mut composer = NewTask::new(&map_conv.id, "修复聊天 Composer 工具栏在最小窗口下的换行");
    composer.status = TaskStatus::Done;
    composer.done = 1;
    composer.total = 1;
    composer.note = "允许 flex_wrap，按钮不再溢出".to_owned();
    tasks.create(composer).expect("task");
    let mut blocked = NewTask::new(&map_conv.id, "统一空态、模态与 toast 的层次与品牌图标");
    blocked.status = TaskStatus::Blocked;
    blocked.done = 0;
    blocked.total = 2;
    blocked.note = "等待确认图标资源与标题栏配色".to_owned();
    tasks.create(blocked).expect("task");

    // 任务时间线（JA-32）演示数据：通过真实 TaskTimelineService 写入 SQLite，供隔离数据目录的
    // 视觉走查使用；内容为合成演示数据，不代表真实模型执行结果。
    let timeline = TaskTimelineService::new(store.clone());
    let started = timeline
        .start_tree(
            &map_conv.id,
            "发布 0.4：任务时间线验收",
            Some("在 960×600 与 1280×820 下完成右栏时间线的暗/亮走查，并验证导入导出与周期报告。"),
        )
        .expect("timeline tree");
    let main_tree = started.active_tree_id.clone().expect("active timeline tree");
    let drafts = vec![
        timeline_task(
            "layout",
            None,
            "布局与密度走查",
            None,
            None,
            2.0,
            "",
            "核对右栏 336px 宽度下的层级、节奏与可扫读性。",
        ),
        timeline_task(
            "layout-header",
            Some("layout"),
            "核对右栏根头部、分段进度条与预计时间",
            Some(TaskTimelineStatus::Active),
            Some([1, 2]),
            2.0,
            "已核对暗色 336px 宽度；浅色对比度待复测",
            "对照设计稿检查 2 位百分比、4px 分段条、叶子计数与问号提示。",
        ),
        timeline_task(
            "layout-tree",
            Some("layout"),
            "验证串行肘线、并行卡片与折叠聚合",
            Some(TaskTimelineStatus::Pending),
            Some([0, 1]),
            1.5,
            "",
            "覆盖主任务折叠/叶子折叠/全部展开，以及连续已完成叶子的聚合行。",
        ),
        timeline_task(
            "layout-done",
            Some("layout"),
            "工具栏与筛选条在 960×600 下换行",
            Some(TaskTimelineStatus::Done),
            Some([1, 1]),
            1.0,
            "按钮不再挤出视口",
            "最小宽度复测通过，筛选计数与折叠菜单保持单行。",
        ),
        timeline_task(
            "a11y",
            None,
            "主题与可访问性",
            None,
            None,
            1.5,
            "",
            "暗/亮两套主题 token、键盘路径与克制动效。",
        ),
        timeline_task(
            "a11y-contrast",
            Some("a11y"),
            "核对暗色/亮色语义色与徽标对比度",
            Some(TaskTimelineStatus::Active),
            Some([0, 1]),
            1.0,
            "暗色通过，亮色 warning 待确认",
            "success/warning/info 仅用于状态、进度与徽标，正文保持 text_primary/secondary。",
        ),
        timeline_task(
            "a11y-keyboard",
            Some("a11y"),
            "键盘遍历任务树与详情 overlay",
            Some(TaskTimelineStatus::Blocked),
            Some([0, 1]),
            1.0,
            "等待确认 Esc 关闭层级",
            "上下/Home/End/Enter/Left/Right/Esc 的焦点顺序与 aria_label。",
        ),
        timeline_task(
            "a11y-motion",
            Some("a11y"),
            "reduce_motion 下关闭旋转与过渡",
            Some(TaskTimelineStatus::Paused),
            Some([0, 1]),
            1.0,
            "等待产品确认是否保留呼吸点",
            "reduce_motion 开启时活动环停在静态终态，不播放 shimmer。",
        ),
        timeline_task(
            "release-notes",
            None,
            "整理发布说明与迁移重编号提示",
            Some(TaskTimelineStatus::Pending),
            Some([0, 1]),
            1.0,
            "",
            "在 handoff 标明本分支 v8，合并时在 03 的 v8 之后重编号为 v9。",
        ),
        timeline_task(
            "release-evidence",
            None,
            "补充 960×600 与暗/亮主题截图证据",
            Some(TaskTimelineStatus::Active),
            Some([0, 1]),
            1.0,
            "已采集暗色 1280×820，待采集最小窗口",
            "截图与日志放工单根目录 evidence/，并记录未测项。",
        ),
    ];
    timeline
        .patch_tasks(
            &map_conv.id,
            TimelinePatchInput {
                tree: Some(main_tree.clone()),
                create: drafts,
                patches: Vec::new(),
                source_from_checkpoint: false,
            },
        )
        .expect("timeline tasks");
    timeline
        .set_priority(&map_conv.id, &main_tree, "a11y-contrast", Some(TaskPriority::P0))
        .expect("priority");
    timeline.set_priority(&map_conv.id, &main_tree, "layout", Some(TaskPriority::P1)).expect("priority");
    timeline
        .set_priority(&map_conv.id, &main_tree, "release-notes", Some(TaskPriority::P2))
        .expect("priority");

    let history_tree = timeline
        .start_tree(
            &map_conv.id,
            "历史任务：地图与设置页走查",
            Some("旧任务板迁移后的历史记录，供计划分页切换走查。"),
        )
        .expect("history tree");
    let history_tree_id = history_tree.active_tree_id.clone().expect("history tree id");
    timeline
        .patch_tasks(
            &map_conv.id,
            TimelinePatchInput {
                tree: Some(history_tree_id),
                create: vec![
                    timeline_task(
                        "legacy-layout",
                        None,
                        "梳理地图页在 960×600 下的布局预算",
                        Some(TaskTimelineStatus::Done),
                        Some([1, 1]),
                        1.0,
                        "已完成旧任务板迁移",
                        "侧栏 248 + 审阅 336 时中心只剩 376px。",
                    ),
                    timeline_task(
                        "legacy-inspector",
                        None,
                        "复测 Inspector 字段截断与对齐",
                        Some(TaskTimelineStatus::Pending),
                        Some([0, 1]),
                        1.0,
                        "",
                        "旧任务板历史记录，保留供对照。",
                    ),
                ],
                patches: Vec::new(),
                source_from_checkpoint: false,
            },
        )
        .expect("history tasks");
    timeline.select_tree(&map_conv.id, &main_tree).expect("select main tree");

    let tree_note = timeline
        .add_annotation(
            &map_conv.id,
            AnnotationTarget::Tree { tree: main_tree.clone() },
            "根计划标题在 336px 下最多两行截断，不要挤掉右侧百分比。",
        )
        .expect("tree annotation");
    timeline
        .reply(&map_conv.id, &tree_note.id, "已按两行截断并在 336px 下复测百分比可见。")
        .expect("tree annotation reply");
    timeline
        .add_annotation(
            &map_conv.id,
            AnnotationTarget::Task { tree: main_tree.clone(), task: "layout-tree".to_owned() },
            "这里是否需要在 336px 下固定显示权重占比？",
        )
        .expect("task annotation");
    timeline
        .request_control(
            &map_conv.id,
            AnnotationTarget::Task { tree: main_tree.clone(), task: "a11y-motion".to_owned() },
            ControlAction::Pause,
            "先暂停动效走查，等我把暗色对比度确认完。",
        )
        .expect("control request");

    let reports = [
        TimelineReport {
            id: "report-demo-1".to_owned(),
            conversation_id: map_conv.id.clone(),
            tree_id: main_tree.clone(),
            level: 0,
            start_ms: now.saturating_sub(70 * 60_000),
            end_ms: now.saturating_sub(55 * 60_000),
            created_at: now.saturating_sub(54 * 60_000),
            policy: String::new(),
            children: Vec::new(),
            source: ReportSource::Model,
            tool_count: 3,
            covered: 3,
            context_seq: 1,
            work_ms: Some(9 * 60_000),
            ranges: Some(vec![[now.saturating_sub(70 * 60_000), now.saturating_sub(61 * 60_000)]]),
            summary: ReportSummary {
                progress: vec!["搭好时间线表结构与迁移测试".to_owned()],
                uncertainties: Vec::new(),
                user_actions: Vec::new(),
            },
        },
        TimelineReport {
            id: "report-demo-2".to_owned(),
            conversation_id: map_conv.id.clone(),
            tree_id: main_tree.clone(),
            level: 0,
            start_ms: now.saturating_sub(15 * 60_000),
            end_ms: now,
            created_at: now.saturating_sub(2 * 60_000),
            policy: String::new(),
            children: Vec::new(),
            source: ReportSource::Model,
            tool_count: 5,
            covered: 8,
            context_seq: 2,
            work_ms: Some(11 * 60_000),
            ranges: Some(vec![[now.saturating_sub(15 * 60_000), now.saturating_sub(4 * 60_000)]]),
            summary: ReportSummary {
                progress: vec![
                    "完成任务树、时间脉络与详情视图接线".to_owned(),
                    "暗色 1280×820 下确认 336px 右栏不溢出".to_owned(),
                ],
                uncertainties: vec!["浅色主题 warning 徽标对比度仍待人工确认".to_owned()],
                user_actions: vec!["请确认浅色主题下阻塞/暂停文案的对比度是否达到验收标准".to_owned()],
            },
        },
    ];
    for report in reports {
        timeline.add_report(report).expect("timeline report");
    }

    let provider = settings
        .create_provider(
            ProviderInput::new(
                "本地演示提供商",
                "https://api.example.com/v1",
                ProviderApi::OpenAiCompletions,
            )
            .with_api_key_ref(Some(CredentialRef::environment("DEMO_API_KEY"))),
        )
        .expect("provider");
    let model = settings
        .create_model(
            &provider.id,
            ModelInput::new("演示模型", "demo-model", 128_000, 16_000)
                .with_input(vec![InputModality::Text, InputModality::Image])
                .with_reasoning_levels(vec![ThinkingLevel::Medium, ThinkingLevel::High]),
        )
        .expect("model");
    settings.set_provider_default_model(&provider.id, Some(&model.id)).expect("provider default");
    settings.set_global_default_model(Some(&model.id)).expect("global default");
    settings
        .create_prompt_preset(PromptPresetInput {
            name: "发布检查助手".to_owned(),
            description: "用于视觉走查的演示预设".to_owned(),
            text: "在回答前先列出布局预算，再按 1280×820 与 960×600 两个尺寸核对。".to_owned(),
            mode: Default::default(),
        })
        .expect("prompt preset");

    // 可选：让隔离演示库以指定外观启动（用于暗/亮主题截图走查）。
    if let Ok(appearance) = std::env::var("JUST_AGENT_SEED_APPEARANCE") {
        let preferences = just_app::backend::UiPreferencesSnapshot { appearance, ..Default::default() };
        preferences.save(&store).expect("seed ui preferences");
    }

    println!("seeded {}", data_dir.display());
    println!("  main conversation: {} ({})", map_conv.id, map_conv.title);
    println!("  workspaces: {} / {} / {}", ws_main.id, ws_notes.id, ws_legacy.id);
}
