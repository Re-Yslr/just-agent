//! 会话级审批状态机（纯内存、确定性的时间输入；不触发工具、不访问文件系统）。
//!
//! 审批请求状态：`None`（尚未提出）→ `Pending` → `ApprovedOnce` / `ApprovedForSession` /
//! `ApprovedAlways` / `Denied` / `Expired`。Pending 请求有唯一 id，只能回答一次；到期未回答
//! 即视为拒绝（`Expired`），之后需要重新发起请求。
//!
//! 授权不自动升级：`ApprovedOnce` 不产生任何长期授权；`ApprovedForSession` 只在获批时的
//! 会话与权限预设计数（epoch）内生效；权限预设一旦变更，旧的会话授权与未处理请求全部失效。
//! `ApprovedAlways` 也只对获批时的权限预设与同一工具/目标类别生效，且永远不能越过策略的
//! `Deny`（例如只读模式下的写入始终拒绝）或 `Allow`（完全访问始终直接放行）。

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use just_contracts::{
    ApprovalDecision, ApprovalStatus, Id, PermissionPreset, ServiceError, ServiceResult, Timestamp,
};
use serde::{Deserialize, Serialize};

use crate::labels::approval_status_label_zh;
use crate::permission::{explain_tool_request, path_is_within_workspace, ToolKind, ToolTarget};

/// 用户对一次 Pending 审批的回答。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalAnswer {
    /// 仅批准这一次调用（`ApprovedOnce`），不产生后续授权。
    ApproveOnce,
    /// 批准本会话内匹配的工具/目标类别（`ApprovedForSession`）。
    ApproveForSession,
    /// 始终批准匹配的工具/目标类别（`ApprovedAlways`）。
    ApproveAlways,
    /// 拒绝本次请求（`Denied`）。
    Deny,
}

impl ApprovalAnswer {
    /// 回答的中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::ApproveOnce => "仅此次允许",
            Self::ApproveForSession => "本会话允许",
            Self::ApproveAlways => "始终允许",
            Self::Deny => "拒绝",
        }
    }

    /// 回答后请求记录进入的状态。
    pub const fn resulting_status(self) -> ApprovalStatus {
        match self {
            Self::ApproveOnce => ApprovalStatus::ApprovedOnce,
            Self::ApproveForSession => ApprovalStatus::ApprovedForSession,
            Self::ApproveAlways => ApprovalStatus::ApprovedAlways,
            Self::Deny => ApprovalStatus::Denied,
        }
    }
}

/// 授权种类：本会话或始终。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantKind {
    /// 仅在本会话、本权限预设计数内有效。
    Session,
    /// 在本会话内跨其他权限预设计数仍然保留，但只对获批时的权限预设生效。
    Always,
}

impl GrantKind {
    /// 授权种类的中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Session => "本会话",
            Self::Always => "始终",
        }
    }
}

/// 授权匹配的目标类别：只按粒度匹配，不按具体路径/命令文本匹配。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetClass {
    /// 位于当前工作区内的文件路径。
    InsideWorkspace,
    /// 位于工作区外（或没有工作区）的文件路径。
    OutsideWorkspace,
    /// 非文件目标（命令、URL 等）。
    NonFile,
}

impl TargetClass {
    /// 目标类别的中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::InsideWorkspace => "工作区内文件",
            Self::OutsideWorkspace => "工作区外文件",
            Self::NonFile => "非文件目标",
        }
    }
}

/// 一次审批请求（包括因已有授权而直接放行的记录）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// 请求的唯一 id（由调用方或用 `submit` 生成）。
    pub id: Id,
    /// 所属会话 id。
    pub session_id: Id,
    /// 工具类别。
    pub tool: ToolKind,
    /// 工具目标。
    pub target: ToolTarget,
    /// 目标类别（授权匹配粒度）。
    pub target_class: TargetClass,
    /// 提出请求时的中文原因。
    pub reason_zh: String,
    /// 当前状态；`ApprovedForSession` / `ApprovedAlways` 也可能是沿用旧授权自动放行产生的记录。
    pub status: ApprovalStatus,
    /// 提出请求时的权限预设。
    pub preset: PermissionPreset,
    /// 提出请求时的权限预设计数（每次权限预设变更递增）。
    pub preset_epoch: u64,
    /// 提出时间（UTC 毫秒）。
    pub created_at: Timestamp,
    /// 过期时间（UTC 毫秒）；`None` 表示不自动过期。
    pub expires_at: Option<Timestamp>,
    /// 处理完成时间（UTC 毫秒）；Pending 时为 `None`。
    pub resolved_at: Option<Timestamp>,
}

/// 由 `ApprovedForSession` / `ApprovedAlways` 产生的授权记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalGrant {
    /// 产生该授权的审批请求 id。
    pub request_id: Id,
    /// 所属会话 id。
    pub session_id: Id,
    /// 工具类别（精确匹配）。
    pub tool: ToolKind,
    /// 目标类别（精确匹配）。
    pub target_class: TargetClass,
    /// 获批时的权限预设。
    pub preset: PermissionPreset,
    /// 授权种类。
    pub kind: GrantKind,
    /// 获批时的权限预设计数；`Always` 跨计数保留，`Session` 只在相同计数内生效。
    pub epoch: u64,
    /// 获批时间（UTC 毫秒）。
    pub granted_at: Timestamp,
}

/// 提交一次工具请求后的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RequestOutcome {
    /// 策略直接允许（完全访问或只读查询），无需审批，也不产生请求记录。
    Allowed {
        /// 中文原因。
        reason_zh: String,
    },
    /// 由已有授权放行；产生一条状态为 `ApprovedForSession` / `ApprovedAlways` 的记录。
    Granted {
        /// 新请求记录的 id。
        request_id: Id,
        /// 沿用的授权状态（`ApprovedForSession` 或 `ApprovedAlways`）。
        status: ApprovalStatus,
        /// 中文原因。
        reason_zh: String,
    },
    /// 策略要求审批，已创建 Pending 请求等待用户回答。
    Pending {
        /// 新请求的 id。
        request_id: Id,
        /// 自动过期时间；`None` 表示需显式过期。
        expires_at: Option<Timestamp>,
        /// 中文原因。
        reason_zh: String,
    },
    /// 策略直接拒绝（只读写入、工作区外写入等），无需审批，也不产生请求记录。
    Denied {
        /// 中文原因。
        reason_zh: String,
    },
}

static NEXT_REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);

impl RequestOutcome {
    /// 调用方据此决定：直接执行（Allow）、挂起等审批（Ask）或拒绝（Deny）。
    pub fn decision(&self) -> ApprovalDecision {
        match self {
            Self::Allowed { .. } | Self::Granted { .. } => ApprovalDecision::Allow,
            Self::Pending { .. } => ApprovalDecision::Ask,
            Self::Denied { .. } => ApprovalDecision::Deny,
        }
    }

    /// 若产生/需要审批记录，返回对应请求 id。
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Self::Granted { request_id, .. } | Self::Pending { request_id, .. } => Some(request_id),
            Self::Allowed { .. } | Self::Denied { .. } => None,
        }
    }

    /// 中文原因。
    pub fn reason_zh(&self) -> &str {
        match self {
            Self::Allowed { reason_zh }
            | Self::Granted { reason_zh, .. }
            | Self::Pending { reason_zh, .. }
            | Self::Denied { reason_zh } => reason_zh,
        }
    }
}

/// 单个会话的审批状态机与授权台账（纯内存，可 `Clone` 后用于测试替身）。
///
/// 生命周期由调用方持有：一次会话一个 broker。持久化“始终允许”到磁盘不在本工单范围内；
/// 本结构保证在实例存活期间授权可查、不自动升级、不会越过策略拒绝。
#[derive(Debug, Clone)]
pub struct ApprovalBroker {
    session_id: Id,
    preset: PermissionPreset,
    epoch: u64,
    default_ttl_ms: Option<u64>,
    requests: Vec<ApprovalRequest>,
    grants: Vec<ApprovalGrant>,
}

impl ApprovalBroker {
    /// 为会话创建审批状态机；默认权限应为 [PermissionPreset::default]（FullAccess）。
    ///
    /// `session_id` 应为对话的 `ConversationMeta::id`（非空不透明字符串）。空/纯空白或带首尾空白的
    /// session id 返回 `InvalidInput`（中文错误），不会创建状态机。
    pub fn new(session_id: impl Into<Id>, preset: PermissionPreset) -> ServiceResult<Self> {
        let raw = session_id.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid_input("审批会话 ID 不能为空"));
        }
        if trimmed != raw {
            return Err(ServiceError::invalid_input(format!("审批会话 ID「{raw}」不能以空白开头或结尾")));
        }
        Ok(Self {
            session_id: raw,
            preset,
            epoch: 0,
            default_ttl_ms: None,
            requests: Vec::new(),
            grants: Vec::new(),
        })
    }

    /// 设置新 Pending 请求的默认有效期（毫秒）；`None` 表示不自动过期。
    ///
    /// 有效期加法使用 checked 运算：若 `ttl_ms` 无法由 `i64` 表示或 `now_ms + ttl_ms` 溢出，
    /// 新 Pending 请求按**立即过期**处理（`expires_at = now_ms`，fail-closed），绝不会变成“永不过期”。
    pub fn with_default_ttl_ms(mut self, ttl_ms: Option<u64>) -> Self {
        self.default_ttl_ms = ttl_ms;
        self
    }

    /// 会话 id。
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// 当前权限预设。
    pub fn preset(&self) -> PermissionPreset {
        self.preset
    }

    /// 当前权限预设计数（每次预设变更 +1）。
    pub fn preset_epoch(&self) -> u64 {
        self.epoch
    }

    /// 新 Pending 请求的默认有效期设置。
    pub fn default_ttl_ms(&self) -> Option<u64> {
        self.default_ttl_ms
    }

    /// 切换权限预设。
    ///
    /// 预设实际变化时：计数 +1，所有 Pending 请求立即转为 `Denied`（`resolved_at = now_ms`），
    /// 旧的会话级授权失效；`ApprovedAlways` 记录保留，但只在其获批时的预设重新生效后才匹配。
    /// 返回被自动拒绝的 Pending 请求 id；预设没变时不做任何事。
    pub fn set_preset(&mut self, preset: PermissionPreset, now_ms: Timestamp) -> Vec<Id> {
        if preset == self.preset {
            return Vec::new();
        }
        self.preset = preset;
        self.epoch += 1;
        let mut invalidated = Vec::new();
        for request in &mut self.requests {
            if request.status == ApprovalStatus::Pending {
                request.status = ApprovalStatus::Denied;
                request.resolved_at = Some(now_ms);
                invalidated.push(request.id.clone());
            }
        }
        invalidated
    }

    /// 提交一次工具请求，自动生成唯一请求 id。
    ///
    /// - 策略为 Allow：返回 `Allowed`，不产生审批记录（完全权限下普通工具不弹审批）。
    /// - 策略为 Deny：返回 `Denied`，即使存在旧授权也不会放行。
    /// - 策略为 Ask：命中有效授权时返回 `Granted`；否则创建 `Pending` 请求返回其 id。
    pub fn submit(&mut self, tool: ToolKind, target: ToolTarget, now_ms: Timestamp) -> RequestOutcome {
        let id = loop {
            let seq = NEXT_REQUEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = format!("approval-{now_ms}-{seq}");
            if !self.requests.iter().any(|request| request.id == candidate) {
                break candidate;
            }
        };
        self.submit_inner(id, tool, target, now_ms)
    }

    /// 用调用方指定的 id 提交工具请求；id 为空、前后有空白或与已有请求重复时返回错误。
    pub fn submit_with_id(
        &mut self,
        id: impl Into<Id>,
        tool: ToolKind,
        target: ToolTarget,
        now_ms: Timestamp,
    ) -> ServiceResult<RequestOutcome> {
        let raw = id.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::invalid_input("审批请求 ID 不能为空"));
        }
        if trimmed != raw {
            return Err(ServiceError::invalid_input(format!("审批请求 ID「{raw}」不能以空白开头或结尾")));
        }
        if self.requests.iter().any(|request| request.id == raw) {
            return Err(ServiceError::conflict(format!(
                "审批请求 ID「{raw}」已存在；每次请求都必须使用新的 id"
            )));
        }
        Ok(self.submit_inner(raw, tool, target, now_ms))
    }

    fn submit_inner(
        &mut self,
        id: Id,
        tool: ToolKind,
        target: ToolTarget,
        now_ms: Timestamp,
    ) -> RequestOutcome {
        let explanation = explain_tool_request(self.preset, tool, &target);
        let target_class = classify_target(&target);
        match explanation.decision {
            ApprovalDecision::Allow => RequestOutcome::Allowed { reason_zh: explanation.reason_zh },
            ApprovalDecision::Deny => RequestOutcome::Denied { reason_zh: explanation.reason_zh },
            ApprovalDecision::Ask => {
                let matching_grant = {
                    let broker = &*self;
                    self.grants
                        .iter()
                        .rev()
                        .find(|grant| broker.grant_matches(grant, tool, target_class))
                        .cloned()
                };
                if let Some(grant) = matching_grant {
                    let status = match grant.kind {
                        GrantKind::Session => ApprovalStatus::ApprovedForSession,
                        GrantKind::Always => ApprovalStatus::ApprovedAlways,
                    };
                    let prefix = match grant.kind {
                        GrantKind::Session => {
                            format!("已沿用本会话授权（来源请求「{}」）。", grant.request_id)
                        }
                        GrantKind::Always => {
                            format!("已沿用“始终允许”授权（来源请求「{}」）。", grant.request_id)
                        }
                    };
                    let reason_zh = format!("{prefix}{}", explanation.reason_zh);
                    self.requests.push(ApprovalRequest {
                        id: id.clone(),
                        session_id: self.session_id.clone(),
                        tool,
                        target,
                        target_class,
                        reason_zh: reason_zh.clone(),
                        status,
                        preset: self.preset,
                        preset_epoch: self.epoch,
                        created_at: now_ms,
                        expires_at: None,
                        resolved_at: Some(now_ms),
                    });
                    return RequestOutcome::Granted { request_id: id, status, reason_zh };
                }
                let expires_at = compute_expires_at(self.default_ttl_ms, now_ms);
                self.requests.push(ApprovalRequest {
                    id: id.clone(),
                    session_id: self.session_id.clone(),
                    tool,
                    target,
                    target_class,
                    reason_zh: explanation.reason_zh.clone(),
                    status: ApprovalStatus::Pending,
                    preset: self.preset,
                    preset_epoch: self.epoch,
                    created_at: now_ms,
                    expires_at,
                    resolved_at: None,
                });
                RequestOutcome::Pending { request_id: id, expires_at, reason_zh: explanation.reason_zh }
            }
        }
    }

    fn grant_matches(&self, grant: &ApprovalGrant, tool: ToolKind, target_class: TargetClass) -> bool {
        if grant.session_id != self.session_id
            || grant.preset != self.preset
            || grant.tool != tool
            || grant.target_class != target_class
        {
            return false;
        }
        match grant.kind {
            GrantKind::Session => grant.epoch == self.epoch,
            GrantKind::Always => true,
        }
    }

    /// 回答一个 Pending 审批请求。
    ///
    /// - 请求不存在 → `NotFound`。
    /// - 不是 Pending（已回答、已拒绝、已过期）→ `Conflict`，不能重复回答。
    /// - 已到或超过 `expires_at` → 记录转为 `Expired` 并返回 `Timeout`（过期即拒绝，需要重新询问）。
    /// - 成功 → 返回回答后的状态；`ApproveForSession` / `ApproveAlways` 同时写入授权台账。
    pub fn answer(
        &mut self,
        id: &str,
        answer: ApprovalAnswer,
        now_ms: Timestamp,
    ) -> ServiceResult<ApprovalStatus> {
        let index = self
            .requests
            .iter()
            .position(|request| request.id == id)
            .ok_or_else(|| ServiceError::not_found(format!("找不到审批请求「{id}」")))?;
        let current_status = self.requests[index].status;
        if current_status != ApprovalStatus::Pending {
            return Err(ServiceError::conflict(format!(
                "审批请求「{id}」已是“{}”，不能重复回答",
                approval_status_label_zh(current_status)
            )));
        }
        if let Some(expires_at) = self.requests[index].expires_at {
            if now_ms >= expires_at {
                self.requests[index].status = ApprovalStatus::Expired;
                self.requests[index].resolved_at = Some(now_ms);
                return Err(ServiceError::timeout(format!(
                    "审批请求「{id}」已过期并按拒绝处理；如需继续，请重新发起请求"
                )));
            }
        }
        if self.requests[index].preset_epoch != self.epoch {
            self.requests[index].status = ApprovalStatus::Denied;
            self.requests[index].resolved_at = Some(now_ms);
            return Err(ServiceError::permission_denied(format!(
                "权限预设已变更，审批请求「{id}」已失效；请重新发起请求"
            )));
        }
        let new_status = answer.resulting_status();
        let tool = self.requests[index].tool;
        let target_class = self.requests[index].target_class;
        let request_preset = self.requests[index].preset;
        {
            let request = &mut self.requests[index];
            request.status = new_status;
            request.resolved_at = Some(now_ms);
        }
        match answer {
            ApprovalAnswer::ApproveForSession => {
                self.grants.push(ApprovalGrant {
                    request_id: id.to_owned(),
                    session_id: self.session_id.clone(),
                    tool,
                    target_class,
                    preset: request_preset,
                    kind: GrantKind::Session,
                    epoch: self.epoch,
                    granted_at: now_ms,
                });
            }
            ApprovalAnswer::ApproveAlways => {
                self.grants.push(ApprovalGrant {
                    request_id: id.to_owned(),
                    session_id: self.session_id.clone(),
                    tool,
                    target_class,
                    preset: request_preset,
                    kind: GrantKind::Always,
                    epoch: self.epoch,
                    granted_at: now_ms,
                });
            }
            ApprovalAnswer::ApproveOnce | ApprovalAnswer::Deny => {}
        }
        Ok(new_status)
    }

    /// 把所有到期（`now_ms >= expires_at`）的 Pending 请求标记为 `Expired`，返回其 id。
    pub fn expire_stale(&mut self, now_ms: Timestamp) -> Vec<Id> {
        let mut expired = Vec::new();
        for request in &mut self.requests {
            if request.status == ApprovalStatus::Pending {
                if let Some(expires_at) = request.expires_at {
                    if now_ms >= expires_at {
                        request.status = ApprovalStatus::Expired;
                        request.resolved_at = Some(now_ms);
                        expired.push(request.id.clone());
                    }
                }
            }
        }
        expired
    }

    /// 全部审批记录（按创建顺序）。
    pub fn requests(&self) -> &[ApprovalRequest] {
        &self.requests
    }

    /// 按 id 查审批记录。
    pub fn get_request(&self, id: &str) -> ServiceResult<&ApprovalRequest> {
        self.requests
            .iter()
            .find(|request| request.id == id)
            .ok_or_else(|| ServiceError::not_found(format!("找不到审批请求「{id}」")))
    }

    /// 按 id 查当前状态。
    pub fn status(&self, id: &str) -> ServiceResult<ApprovalStatus> {
        self.get_request(id).map(|request| request.status)
    }

    /// 当前 Pending 请求（按创建顺序）。时间推进后请先调用 [Self::expire_stale]。
    pub fn pending_requests(&self) -> Vec<&ApprovalRequest> {
        self.requests.iter().filter(|request| request.status == ApprovalStatus::Pending).collect()
    }

    /// 会话级审批记录：状态为 `ApprovedForSession` 的请求（含沿用授权自动放行的记录）。
    pub fn session_approvals(&self) -> Vec<&ApprovalRequest> {
        self.requests.iter().filter(|request| request.status == ApprovalStatus::ApprovedForSession).collect()
    }

    /// 全部授权台账（包括已随预设变更失效的旧授权，便于审计）。
    pub fn grants(&self) -> &[ApprovalGrant] {
        &self.grants
    }

    /// 在当前权限预设与计数下真正生效的授权。
    pub fn active_grants(&self) -> Vec<&ApprovalGrant> {
        self.grants
            .iter()
            .filter(|grant| {
                grant.session_id == self.session_id
                    && grant.preset == self.preset
                    && match grant.kind {
                        GrantKind::Session => grant.epoch == self.epoch,
                        GrantKind::Always => true,
                    }
            })
            .collect()
    }
}

impl fmt::Display for RequestOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.reason_zh())
    }
}

/// 计算 Pending 请求的过期时间。
///
/// `None` 仅在未设置 TTL 时返回；超出可表示范围或加法溢出时返回 `Some(now_ms)`（立即过期，fail-closed），
/// 避免溢出/转换失败悄悄变成“永不过期”。
fn compute_expires_at(ttl_ms: Option<u64>, now_ms: Timestamp) -> Option<Timestamp> {
    let ttl_ms = ttl_ms?;
    let Ok(ttl) = i64::try_from(ttl_ms) else {
        return Some(now_ms);
    };
    Some(now_ms.checked_add(ttl).unwrap_or(now_ms))
}

fn classify_target(target: &ToolTarget) -> TargetClass {
    match target {
        ToolTarget::File { path, workspace_root: Some(root) } if path_is_within_workspace(path, root) => {
            TargetClass::InsideWorkspace
        }
        ToolTarget::File { .. } => TargetClass::OutsideWorkspace,
        ToolTarget::Other { .. } => TargetClass::NonFile,
    }
}
