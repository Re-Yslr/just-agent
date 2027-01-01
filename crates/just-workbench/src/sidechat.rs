//! 侧边对话语义服务：从主对话的已完成消息或回合边界派生侧边对话，隔离主列表，并可保存为主会话。
//!
//! 持久化复用 `just_store::SqliteStore` 的 conversation API，`ConversationOrigin::Side` 记录来源；
//! 真正的 pi fork 命令由可注入的 `SidechatForker` 回调完成，本模块不直接启动进程或调用模型。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use just_contracts::{ConversationMeta, ConversationOrigin, Id, ServiceError, ServiceResult};
use just_store::SqliteStore;
use serde::{Deserialize, Serialize};

/// 侧边对话的合法来源锚点。
///
/// `CompletedUserMessage` / `CompletedAssistantMessage` 表示调用者确认该消息已完成；服务本身不持有
/// 消息日志，不会猜测未完成消息。`TurnBoundary` 对应回合边界：`after_entry_id = None` 表示从当前
/// 末端（最近回合之后）派生。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SidechatAnchor {
    /// 从一条已完成的用户消息之后派生。
    CompletedUserMessage {
        /// 消息对应的 pi 条目 id。
        entry_id: String,
    },
    /// 从一条已完成的助手消息之后派生。
    CompletedAssistantMessage {
        /// 消息对应的 pi 条目 id。
        entry_id: String,
    },
    /// 从一个回合边界派生。
    TurnBoundary {
        /// 边界之前的最后一条条目；`None` 表示当前末端。
        after_entry_id: Option<String>,
    },
}

impl SidechatAnchor {
    /// 映射到 `ConversationOrigin::Side::after_entry_id` 的值。
    pub fn after_entry_id(&self) -> Option<&str> {
        match self {
            Self::CompletedUserMessage { entry_id } | Self::CompletedAssistantMessage { entry_id } => {
                Some(entry_id.as_str())
            }
            Self::TurnBoundary { after_entry_id } => after_entry_id.as_deref(),
        }
    }

    /// 中文标签，适合在“来源”提示中展示。
    pub const fn label_zh(&self) -> &'static str {
        match self {
            Self::CompletedUserMessage { .. } => "已完成用户消息",
            Self::CompletedAssistantMessage { .. } => "已完成助手消息",
            Self::TurnBoundary { .. } => "回合边界",
        }
    }

    fn validate(&self) -> ServiceResult<()> {
        match self {
            Self::CompletedUserMessage { entry_id } | Self::CompletedAssistantMessage { entry_id } => {
                if entry_id.trim().is_empty() {
                    return Err(ServiceError::invalid_input("侧边对话来源消息条目 id 不能为空"));
                }
            }
            Self::TurnBoundary { after_entry_id: Some(entry_id) } if entry_id.trim().is_empty() => {
                return Err(ServiceError::invalid_input("侧边对话回合边界的条目 id 不能为空"));
            }
            _ => {}
        }
        Ok(())
    }
}

/// 侧边对话的来源信息（对话 id + 锚点）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidechatSource {
    /// 原始主对话 id。
    pub conversation_id: Id,
    /// 来源锚点。
    pub anchor: SidechatAnchor,
}

/// 传给 fork 回调的请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkRequest {
    /// 原始主对话 id。
    pub origin_conversation_id: Id,
    /// 原始主对话的 pi 会话文件路径（若已有）。
    pub origin_session_path: Option<String>,
    /// 用户选择的来源锚点。
    pub anchor: SidechatAnchor,
}

impl ForkRequest {
    /// 调用方用于 `PiSession::fork` 的条目 id（回合边界可为 `None`）。
    pub fn after_entry_id(&self) -> Option<&str> {
        self.anchor.after_entry_id()
    }
}

/// fork 回调返回的新会话信息。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForkedSession {
    /// 新 pi 会话文件路径（若 fork 产生）。
    pub session_path: Option<String>,
}

/// 可注入的 pi fork 回调边界；真实实现通常包装 `PiSession::fork` / `clone_session` 并等待响应。
pub trait SidechatForker: Send + Sync {
    /// 在主对话的指定锚点执行 fork，并返回新会话信息。
    fn fork(&self, request: &ForkRequest) -> ServiceResult<ForkedSession>;
}

impl<F> SidechatForker for F
where
    F: Fn(&ForkRequest) -> ServiceResult<ForkedSession> + Send + Sync,
{
    fn fork(&self, request: &ForkRequest) -> ServiceResult<ForkedSession> {
        self(request)
    }
}

/// 创建或保存后返回的侧边对话记录（包含来源，即使已保存为主会话仍保留）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sidechat {
    /// 当前对话元数据（已保存为主会话时 `origin == Main`）。
    pub conversation: ConversationMeta,
    /// 来源对话与锚点。
    pub source: SidechatSource,
    /// 是否已经转换为普通主会话。
    pub saved_as_main: bool,
}

#[derive(Debug, Clone)]
struct Tracked {
    source: SidechatSource,
    saved_as_main: bool,
}

/// 侧边对话服务。
///
/// 克隆共享同一个内存来源登记表；持久化的 origin 始终由 `SqliteStore` 保存。服务只使用
/// store 的既有 conversation API，不改 schema。
#[derive(Clone)]
pub struct SidechatService {
    store: SqliteStore,
    forker: Option<Arc<dyn SidechatForker>>,
    tracked: Arc<Mutex<HashMap<Id, Tracked>>>,
}

impl SidechatService {
    /// 用 store 创建服务（不配置 fork 回调时只做元数据语义，不实际 fork pi 会话）。
    pub fn new(store: SqliteStore) -> Self {
        Self { store, forker: None, tracked: Arc::new(Mutex::new(HashMap::new())) }
    }

    /// 注入 fork 回调。
    pub fn with_forker(mut self, forker: Arc<dyn SidechatForker>) -> Self {
        self.forker = Some(forker);
        self
    }

    /// 注入闭包形式的 fork 回调。
    pub fn with_fork_callback<F>(mut self, callback: F) -> Self
    where
        F: Fn(&ForkRequest) -> ServiceResult<ForkedSession> + Send + Sync + 'static,
    {
        self.forker = Some(Arc::new(callback));
        self
    }

    /// 底层 store 只读引用。
    pub fn store(&self) -> &SqliteStore {
        &self.store
    }

    /// 从主对话的指定锚点创建侧边对话，默认标题为「侧边对话 · 原标题」。
    ///
    /// 顺序：校验锚点与来源主对话 → 调用可选的 fork 回调 → 写入 store（`Side` origin）→
    /// 若回调返回 `session_path` 则回填。侧边对话不会出现在 `list_main_conversations` 中。
    pub fn create_sidechat(
        &self,
        origin_conversation_id: &str,
        anchor: SidechatAnchor,
    ) -> ServiceResult<Sidechat> {
        self.create_sidechat_inner(origin_conversation_id, anchor, None)
    }

    /// 与 `create_sidechat` 相同，但使用调用者给出的侧边对话标题。
    pub fn create_sidechat_with_title(
        &self,
        origin_conversation_id: &str,
        anchor: SidechatAnchor,
        title: impl Into<String>,
    ) -> ServiceResult<Sidechat> {
        self.create_sidechat_inner(origin_conversation_id, anchor, Some(title.into()))
    }

    fn create_sidechat_inner(
        &self,
        origin_conversation_id: &str,
        anchor: SidechatAnchor,
        title: Option<String>,
    ) -> ServiceResult<Sidechat> {
        anchor.validate()?;
        if origin_conversation_id.trim().is_empty() {
            return Err(ServiceError::invalid_input("侧边对话来源对话 id 不能为空"));
        }
        let parent = self.store.get_conversation(origin_conversation_id)?;
        if !matches!(parent.origin, ConversationOrigin::Main) {
            return Err(ServiceError::invalid_input(format!(
                "只能从主对话创建侧边对话；{origin_conversation_id} 不是主对话"
            )));
        }

        let fork_request = ForkRequest {
            origin_conversation_id: parent.id.clone(),
            origin_session_path: parent.session_path.clone(),
            anchor: anchor.clone(),
        };
        let forked = match &self.forker {
            Some(forker) => forker.fork(&fork_request)?,
            None => ForkedSession::default(),
        };

        let title = title.unwrap_or_else(|| default_sidechat_title(&parent.title));
        let origin = ConversationOrigin::Side {
            origin_conversation_id: parent.id.clone(),
            after_entry_id: anchor.after_entry_id().map(str::to_owned),
        };
        let created = self.store.new_conversation(parent.workspace_id.as_deref(), &title, origin)?;

        let conversation = if let Some(session_path) = forked.session_path {
            let mut with_path = created;
            with_path.session_path = Some(session_path);
            match self.store.update_conversation(&with_path) {
                Ok(updated) => updated,
                Err(error) => {
                    // 避免留下没有回填 session_path 的半成品侧边对话。
                    let _ = self.store.delete_conversation(&with_path.id);
                    return Err(error);
                }
            }
        } else {
            created
        };

        let source = SidechatSource { conversation_id: parent.id.clone(), anchor };
        self.remember(&conversation.id, source.clone(), false);
        Ok(Sidechat { conversation, source, saved_as_main: false })
    }

    /// 把侧边对话保存为主会话（把 `origin` 改为 `Main`），之后它会出现在主对话列表中。
    ///
    /// 已保存过的同一对话再次调用是幂等的；来源在服务内存登记表中继续保留（数据库 `origin`
    /// 按契约变为 `Main`）。不是侧边对话也没有保存记录的对话返回 `InvalidInput`。
    pub fn save_as_main(&self, side_conversation_id: &str) -> ServiceResult<Sidechat> {
        let mut meta = self.store.get_conversation(side_conversation_id)?;
        let tracked = self.tracked_snapshot(side_conversation_id);
        match &meta.origin {
            ConversationOrigin::Side { origin_conversation_id, after_entry_id } => {
                let source = tracked.map(|record| record.source).unwrap_or_else(|| SidechatSource {
                    conversation_id: origin_conversation_id.clone(),
                    anchor: SidechatAnchor::TurnBoundary { after_entry_id: after_entry_id.clone() },
                });
                meta.origin = ConversationOrigin::Main;
                let updated = self.store.update_conversation(&meta)?;
                self.remember(&updated.id, source.clone(), true);
                Ok(Sidechat { conversation: updated, source, saved_as_main: true })
            }
            ConversationOrigin::Main => {
                if let Some(record) = tracked.filter(|record| record.saved_as_main) {
                    Ok(Sidechat { conversation: meta, source: record.source, saved_as_main: true })
                } else {
                    Err(ServiceError::invalid_input(format!(
                        "对话 {side_conversation_id} 不是侧边对话，无法保存为主会话"
                    )))
                }
            }
            ConversationOrigin::Subagent => Err(ServiceError::invalid_input(format!(
                "对话 {side_conversation_id} 是子代理对话，不能作为侧边对话保存为主会话"
            ))),
        }
    }

    /// 查询侧边对话的来源；主会话若曾由侧边对话保存而来，返回内存登记表中的来源。
    ///
    /// 已知限制（R2）：对已保存为主会话的对话，来源只保留在当前服务实例及其克隆的进程内
    /// 登记表中，不跨进程重启持久化；重启后此类主会话会返回 `None`（数据库 schema 未改）。
    pub fn source_of(&self, conversation_id: &str) -> ServiceResult<Option<SidechatSource>> {
        let meta = self.store.get_conversation(conversation_id)?;
        let tracked = self.tracked_snapshot(conversation_id);
        match meta.origin {
            ConversationOrigin::Side { origin_conversation_id, after_entry_id } => {
                Ok(Some(tracked.map(|record| record.source).unwrap_or(SidechatSource {
                    conversation_id: origin_conversation_id,
                    anchor: SidechatAnchor::TurnBoundary { after_entry_id },
                })))
            }
            _ => Ok(tracked.map(|record| record.source)),
        }
    }

    /// 列出侧边对话；可按来源主对话过滤。返回 `ConversationMeta` 原始顺序。
    pub fn list_sidechats_for(
        &self,
        origin_conversation_id: Option<&str>,
    ) -> ServiceResult<Vec<ConversationMeta>> {
        let all = self.store.list_conversations()?;
        Ok(all
            .into_iter()
            .filter(|meta| match &meta.origin {
                ConversationOrigin::Side { origin_conversation_id: origin, .. } => {
                    match origin_conversation_id {
                        Some(wanted) => origin == wanted,
                        None => true,
                    }
                }
                _ => false,
            })
            .collect())
    }

    /// 委托 store 的主对话列表（不含 `Side` / `Subagent`）。
    pub fn main_conversations(&self, workspace_id: Option<&str>) -> ServiceResult<Vec<ConversationMeta>> {
        self.store.list_main_conversations(workspace_id)
    }

    fn tracked_snapshot(&self, conversation_id: &str) -> Option<Tracked> {
        self.tracked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(conversation_id).cloned()
    }

    fn remember(&self, conversation_id: &str, source: SidechatSource, saved_as_main: bool) {
        self.tracked
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(conversation_id.to_owned(), Tracked { source, saved_as_main });
    }
}

fn default_sidechat_title(parent_title: &str) -> String {
    let trimmed = parent_title.trim();
    if trimmed.is_empty() { "侧边对话".to_owned() } else { format!("侧边对话 · {trimmed}") }
}
