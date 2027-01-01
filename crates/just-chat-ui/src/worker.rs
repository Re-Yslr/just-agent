//! 聊天后台任务边界：GPUI 回调只做内存更新与非阻塞入队，所有可能阻塞的 store/pi 调用
//! （打开会话/读取选项、发送等待 prompt-ack、停止、回答交互、切换模型/思考/提示词/权限）
//! 都在专用 worker 线程执行，结果经通道或 `SessionEvent` 回到 UI 线程。

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use just_contracts::PermissionPreset;
use just_session::{InteractionResponse, SessionEvent, SessionOrchestrator, SessionSnapshot};
use just_settings::ApprovalAnswer;

use crate::model::{ChatOptions, ChatUiModel};

/// UI 发往后台 worker 的命令（立即入队返回，不等待结果）。
#[derive(Debug, Clone)]
pub enum ChatCommand {
    /// 发送用户消息（可能等待 pi 的 prompt-ack）。
    Send { text: String },
    /// 请求停止当前回合。
    Stop,
    /// 重新发送失败/中断回合的原始用户消息。
    Retry { text: String },
    /// 回答权限审批。
    AnswerApproval { interaction_id: String, answer: ApprovalAnswer },
    /// 回答通用扩展交互（select/confirm/input/editor）。
    RespondInteraction { interaction_id: String, response: InteractionResponse },
    /// 切换会话模型（成功才保存，worker 随后推送新快照与选项）。
    SetModel { model_ref: Option<String> },
    /// 切换会话思考强度。
    SetThinking { level: Option<String> },
    /// 切换会话提示词预设（运行中返回 Conflict）。
    SetPromptPreset { preset_id: Option<String> },
    /// 切换会话权限预设。
    SetPermission { permission: PermissionPreset },
    /// 重新读取快照与选项。
    Reload,
    /// 手动压缩当前会话上下文（/compact [补充指令]）；仅空闲时允许。
    Compact { instructions: Option<String> },
}

impl ChatCommand {
    /// 命令的中文操作名（用于错误前缀）。
    pub fn label_zh(&self) -> &'static str {
        match self {
            Self::Send { .. } => "发送消息",
            Self::Stop => "停止回合",
            Self::Retry { .. } => "重试消息",
            Self::AnswerApproval { .. } => "回答审批",
            Self::RespondInteraction { .. } => "回答交互",
            Self::SetModel { .. } => "切换模型",
            Self::SetThinking { .. } => "切换思考强度",
            Self::SetPromptPreset { .. } => "切换提示词预设",
            Self::SetPermission { .. } => "切换权限",
            Self::Reload => "刷新会话",
            Self::Compact { .. } => "压缩上下文",
        }
    }
}

/// 后台 worker 发回 UI 的结果通知（除事件流之外）。
#[derive(Debug)]
pub enum ChatWorkerNotice {
    /// 最新快照与选项（初始加载、切换偏好成功、显式 reload）。
    State { snapshot: Box<SessionSnapshot>, options: ChatOptions },
    /// 后台命令失败的中文可读错误（不改变会话元数据的失败不会污染状态）。
    Error { message: String },
    /// 轻量成功提示（如压缩上下文完成），不污染错误条。
    Compacted { message: String },
}

/// 每个聊天视图一个专用后台 worker。
///
/// `spawn` 本身只建立通道、订阅事件并启动线程；初始会话/选项加载在线程内完成，因此调用方
/// （GPUI 主线程）不会执行任何 SQLite/pi/文件系统阻塞操作。`submit` 仅做无界 channel send。
/// 不实现 `Drop` 中的 join：视图销毁时发送端关闭，worker 完成当前阻塞调用后自行退出，
/// 不会反向阻塞 UI 线程。
pub struct ChatWorker {
    conversation_id: String,
    commands: Option<Sender<ChatCommand>>,
    notices: Receiver<ChatWorkerNotice>,
    events: Receiver<SessionEvent>,
}

impl ChatWorker {
    /// 启动后台线程并立即返回。事件订阅在调用线程完成（仅加锁/分配 channel，不阻塞）。
    pub fn spawn(orchestrator: SessionOrchestrator, conversation_id: impl Into<String>) -> Self {
        let conversation_id = conversation_id.into();
        let events = orchestrator.subscribe();
        let (command_sender, command_receiver) = mpsc::channel::<ChatCommand>();
        let (notice_sender, notice_receiver) = mpsc::channel::<ChatWorkerNotice>();
        let startup_error_sender = notice_sender.clone();
        let worker_conversation = conversation_id.clone();
        let spawned =
            thread::Builder::new().name(format!("just-chat-worker-{worker_conversation}")).spawn(move || {
                run_worker(orchestrator, &worker_conversation, &command_receiver, &notice_sender);
            });
        match spawned {
            Ok(_handle) => {
                Self { conversation_id, commands: Some(command_sender), notices: notice_receiver, events }
            }
            Err(err) => {
                let _ = startup_error_sender.send(ChatWorkerNotice::Error {
                    message: format!("启动聊天后台线程失败：{err}"),
                });
                Self { conversation_id, commands: None, notices: notice_receiver, events }
            }
        }
    }

    /// 所属对话 id。
    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }

    /// 非阻塞入队一条命令。后台线程不可用时立即返回中文错误。
    pub fn submit(&self, command: ChatCommand) -> Result<(), String> {
        let Some(sender) = &self.commands else {
            return Err("聊天后台线程不可用".to_owned());
        };
        sender.send(command).map_err(|_| "聊天后台线程已停止；请重新打开该对话".to_owned())
    }

    /// 非阻塞取出运行状态事件（会话事件流由后台订阅，UI 只做投影）。
    pub fn try_recv_event(&self) -> Option<SessionEvent> {
        self.events.try_recv().ok()
    }

    /// 阻塞等待下一条会话事件（仅供后台测试/非 UI 调用方；GPUI 回调禁止调用）。
    pub fn recv_event_timeout(&self, timeout: Duration) -> Result<SessionEvent, RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    /// 非阻塞取出后台通知。
    pub fn try_recv_notice(&self) -> Option<ChatWorkerNotice> {
        self.notices.try_recv().ok()
    }

    /// 阻塞等待下一条后台通知（仅供后台测试/非 UI 调用方；GPUI 回调禁止调用）。
    pub fn recv_notice_timeout(&self, timeout: Duration) -> Result<ChatWorkerNotice, RecvTimeoutError> {
        self.notices.recv_timeout(timeout)
    }
}

fn run_worker(
    orchestrator: SessionOrchestrator,
    conversation_id: &str,
    commands: &Receiver<ChatCommand>,
    notices: &Sender<ChatWorkerNotice>,
) {
    push_state(&orchestrator, conversation_id, notices);
    while let Ok(command) = commands.recv() {
        match command {
            ChatCommand::Send { text } => {
                if let Err(err) = orchestrator.send(conversation_id, &text) {
                    send_error(notices, format!("发送失败：{err}"));
                }
            }
            ChatCommand::Stop => {
                if let Err(err) = orchestrator.stop(conversation_id) {
                    send_error(notices, format!("停止失败：{err}"));
                }
            }
            ChatCommand::Retry { text } => {
                if let Err(err) = orchestrator.send(conversation_id, &text) {
                    send_error(notices, format!("重试失败：{err}"));
                }
            }
            ChatCommand::AnswerApproval { interaction_id, answer } => {
                if let Err(err) = orchestrator.respond_approval(conversation_id, &interaction_id, answer) {
                    send_error(notices, format!("回答审批失败：{err}"));
                }
            }
            ChatCommand::RespondInteraction { interaction_id, response } => {
                if let Err(err) = orchestrator.respond_interaction(conversation_id, &interaction_id, response)
                {
                    send_error(notices, format!("回答交互失败：{err}"));
                }
            }
            ChatCommand::SetModel { model_ref } => {
                if let Err(err) = orchestrator.set_model(conversation_id, model_ref.as_deref()) {
                    send_error(notices, format!("切换模型失败：{err}"));
                } else {
                    push_state(&orchestrator, conversation_id, notices);
                }
            }
            ChatCommand::SetThinking { level } => {
                if let Err(err) = orchestrator.set_thinking(conversation_id, level.as_deref()) {
                    send_error(notices, format!("切换思考强度失败：{err}"));
                } else {
                    push_state(&orchestrator, conversation_id, notices);
                }
            }
            ChatCommand::SetPromptPreset { preset_id } => {
                if let Err(err) = orchestrator.set_prompt_preset(conversation_id, preset_id.as_deref()) {
                    send_error(notices, format!("切换提示词预设失败：{err}"));
                } else {
                    push_state(&orchestrator, conversation_id, notices);
                }
            }
            ChatCommand::SetPermission { permission } => {
                if let Err(err) = orchestrator.set_permission(conversation_id, permission) {
                    send_error(notices, format!("切换权限失败：{err}"));
                } else {
                    push_state(&orchestrator, conversation_id, notices);
                }
            }
            ChatCommand::Reload => push_state(&orchestrator, conversation_id, notices),
            ChatCommand::Compact { instructions } => {
                match orchestrator.compact(conversation_id, instructions.as_deref()) {
                    Ok(()) => {
                        push_state(&orchestrator, conversation_id, notices);
                        let _ = notices
                            .send(ChatWorkerNotice::Compacted { message: "已压缩上下文".to_owned() });
                    }
                    Err(err) => send_error(notices, format!("压缩失败：{}", err.message())),
                }
            }
        }
    }
}

fn push_state(orchestrator: &SessionOrchestrator, conversation_id: &str, notices: &Sender<ChatWorkerNotice>) {
    match load_state(orchestrator, conversation_id) {
        Ok((snapshot, options)) => {
            let _ = notices.send(ChatWorkerNotice::State { snapshot: Box::new(snapshot), options });
        }
        Err(message) => send_error(notices, message),
    }
}

fn load_state(
    orchestrator: &SessionOrchestrator,
    conversation_id: &str,
) -> Result<(SessionSnapshot, ChatOptions), String> {
    let snapshot =
        orchestrator.open_conversation(conversation_id).map_err(|err| format!("打开会话失败：{err}"))?;
    let options =
        orchestrator.session_options(conversation_id).map_err(|err| format!("读取会话选项失败：{err}"))?;
    Ok((snapshot, ChatOptions::from_session(options)))
}

fn send_error(notices: &Sender<ChatWorkerNotice>, message: String) {
    let _ = notices.send(ChatWorkerNotice::Error { message });
}

/// 供文档/测试使用的模型构造辅助：加载中占位（避免在 UI 线程读取会话）。
pub fn loading_model(conversation_id: &str) -> ChatUiModel {
    ChatUiModel::loading(conversation_id)
}
