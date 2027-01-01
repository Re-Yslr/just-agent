//! 管理页与宿主应用之间的回调边界。
//!
//! 视图自身不读数据库、不写文件、不启动连接。所有更改意图都经 [`CatalogUiHost`] 交给宿主；
//! 宿主用 just-catalog 的 [`just_catalog::Catalog`] 完成并返回 [`HostResult`]。
//!
//! - `Ok(Some(snapshot))`：操作成功并给出新的权威快照；
//! - `Ok(None)`：操作已受理、快照稍后异步刷新（视图提示等待宿主刷新，不关闭表单）；
//! - `Err(error)`：操作失败（Conflict / PermissionDenied / InvalidInput 等），视图显示真实
//!   中文错误并保留表单，不伪装成功。

use std::sync::Arc;

use just_catalog::{
    CatalogSnapshot, Id, McpConnectionStatus, McpServerDraft, Scope, ServiceError, ToolPermissionRecord,
};

/// 宿主回调结果：可返回新快照、等待异步刷新，或返回 [`ServiceError`] 真实错误。
pub type HostResult = Result<Option<CatalogSnapshot>, ServiceError>;

/// 显式覆盖所在的作用域层（旧 API 兼容；新视图使用 [`CatalogUiHost::set_capability_enabled_at`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToggleLayer {
    /// 当前工作区层（仅在快照有 workspace_id 时有意义）。
    Workspace,
    /// 全局层。
    Global,
}

impl ToggleLayer {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Workspace => "工作区显式",
            Self::Global => "全局显式",
        }
    }
}

/// 工作区下拉里的一个工作区条目（由宿主从 just-store 读取）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogWorkspaceItem {
    /// 工作区 id。
    pub id: Id,
    /// 显示名称。
    pub name: String,
    /// 工作区根目录路径。
    pub path: String,
    /// 是否已信任（未信任时项目技能只读跳过，也不能安装/迁移技能）。
    pub trusted: bool,
    /// 是否存在工作区级设置（override / 工作区组 / 工作区 MCP）。
    pub has_workspace_config: bool,
}

/// 技能添加来源类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddSkillKind {
    /// 单个 `.md` 文件。
    Markdown,
    /// 含 `SKILL.md` 的文件夹。
    Directory,
    /// `.zip` 技能包。
    Zip,
}

impl AddSkillKind {
    /// 中文标签。
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Markdown => "单文件 .md",
            Self::Directory => "文件夹",
            Self::Zip => "zip 压缩包",
        }
    }
}

/// 删除技能后的结果（含可撤销 token）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteOutcome {
    /// 操作后的新快照（可为空等待异步刷新）。
    pub snapshot: Option<CatalogSnapshot>,
    /// 撤销 token；宿主不支持撤销时为 None。
    pub undo_token: Option<String>,
    /// 附加说明（可选）。
    pub message: Option<String>,
}

/// 单条技能迁移/复制请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMigrationRequest {
    /// 源技能 capability id。
    pub capability_id: Id,
    /// 目标作用域。
    pub target_scope: Scope,
    /// true = 移动（删除源技能），false = 复制。
    pub move_source: bool,
}

/// 单条技能迁移结果（成功/失败明细）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMigrationOutcome {
    /// 技能展示名。
    pub skill_name: String,
    /// 源 capability id。
    pub source_capability_id: Id,
    /// 目标作用域。
    pub target_scope: Scope,
    /// 是否成功。
    pub ok: bool,
    /// 失败原因（成功时为 None）。
    pub error: Option<String>,
    /// 成功后的新 capability id（如有）。
    pub new_capability_id: Option<Id>,
}

/// 宿主回调接口。默认实现返回 `Ok(None)`（未接入具体持久化），方便预览或测试只覆盖需要的方法。
pub trait CatalogUiHost: Send + Sync {
    /// 点击“返回”。
    fn back(&self) {}

    /// 设置或清除某项在指定层的显式开关（`None` = 继承）。旧 API，保留兼容。
    fn set_capability_enabled(
        &self,
        _capability_id: &str,
        _layer: ToggleLayer,
        _enabled: Option<bool>,
    ) -> HostResult {
        Ok(None)
    }

    /// 在精确作用域设置/清除某项显式开关（None = 清除该层覆盖）。
    ///
    /// 默认实现退回旧 API：Global 写全局层；Workspace 交给宿主当前工作区。
    fn set_capability_enabled_at(
        &self,
        capability_id: &str,
        scope: &Scope,
        enabled: Option<bool>,
    ) -> HostResult {
        match scope {
            Scope::Global => self.set_capability_enabled(capability_id, ToggleLayer::Global, enabled),
            Scope::Workspace(_) => {
                self.set_capability_enabled(capability_id, ToggleLayer::Workspace, enabled)
            }
        }
    }

    /// 启用或停用分组（写入分组自身作用域）。
    fn set_group_enabled(&self, _group_id: &str, _enabled: bool) -> HostResult {
        Ok(None)
    }

    /// 新建分组；`scope` 为 Global 或 Workspace(id)。新视图默认传 Global。
    fn create_group(&self, _name: &str, _scope: Scope) -> HostResult {
        Ok(None)
    }

    /// 给分组改名。
    fn rename_group(&self, _group_id: &str, _new_name: &str) -> HostResult {
        Ok(None)
    }

    /// 批量替换分组成员（Skill 与 MCP 的 capability id 混合列表，可跨工作区）。
    fn replace_group_members(&self, _group_id: &str, _capability_ids: Vec<Id>) -> HostResult {
        Ok(None)
    }

    /// 删除分组。
    fn delete_group(&self, _group_id: &str) -> HostResult {
        Ok(None)
    }

    /// 新增（`server_id = None`）或编辑 MCP 服务器（写入宿主当前所选作用域或全局，由宿主决定）。
    fn save_mcp_server(&self, _server_id: Option<&str>, _draft: &McpServerDraft) -> HostResult {
        Ok(None)
    }

    /// 在指定作用域新增（`server_id = None`）或编辑 MCP 服务器。
    ///
    /// 默认实现退回 [`Self::save_mcp_server`]（旧宿主只支持全局/当前工作区）。
    fn save_mcp_server_at(
        &self,
        server_id: Option<&str>,
        draft: &McpServerDraft,
        _scope: &Scope,
    ) -> HostResult {
        self.save_mcp_server(server_id, draft)
    }

    /// 删除目录条目（应用技能库/工作区可写技能或任意 MCP）。旧 API。
    fn delete_capability(&self, _capability_id: &str) -> HostResult {
        Ok(None)
    }

    /// 删除技能并返回撤销 token（至少应用技能库技能可撤销）。
    ///
    /// 默认实现退回 [`Self::delete_capability`]，不提供撤销 token。
    fn delete_skill_with_undo(&self, capability_id: &str) -> Result<DeleteOutcome, ServiceError> {
        let snapshot = self.delete_capability(capability_id)?;
        Ok(DeleteOutcome { snapshot, undo_token: None, message: None })
    }

    /// 撤销一次技能删除（token 来自 [`Self::delete_skill_with_undo`]）。
    fn restore_deleted_skill(&self, _token: &str) -> HostResult {
        Err(ServiceError::unavailable("当前宿主未接入删除撤销"))
    }

    /// 宿主弹出文件选择并导入技能到应用技能库（旧 API）。
    fn import_skill(&self) -> HostResult {
        Ok(None)
    }

    /// 从指定路径安装技能到目标作用域（全局技能库或受信工作区技能目录）。
    fn install_skill_from_path(&self, _source_path: &str, _target_scope: &Scope) -> HostResult {
        Ok(None)
    }

    /// 宿主弹出文件/文件夹选择并安装到目标作用域；默认退回旧 `import_skill`（仅全局技能库）。
    fn pick_and_install_skill(&self, _kind: AddSkillKind, _target_scope: &Scope) -> HostResult {
        self.import_skill()
    }

    /// 批量迁移/复制技能到目标作用域，返回逐项成功/失败明细。
    fn migrate_skills(
        &self,
        _requests: &[SkillMigrationRequest],
    ) -> Result<Vec<SkillMigrationOutcome>, ServiceError> {
        Err(ServiceError::unavailable("当前宿主未接入技能迁移"))
    }

    /// 测试 MCP 连接（真实 Connector）。
    fn test_connection(&self, _capability_id: &str) -> HostResult {
        Ok(None)
    }

    /// 用当前草稿测试 MCP 连接，不落库、不改变已保存服务器状态。
    fn test_mcp_draft(&self, _draft: &McpServerDraft) -> Result<McpConnectionStatus, ServiceError> {
        Err(ServiceError::unavailable("当前宿主未接入草稿连接测试"))
    }

    /// 单服重启（真实 Connector）。
    fn restart_server(&self, _capability_id: &str) -> HostResult {
        Ok(None)
    }

    /// 设置/清除某 MCP 工具在指定层的显式开关（None 清除该层覆盖）。
    fn set_mcp_tool_enabled(
        &self,
        _capability_id: &str,
        _scope: &Scope,
        _tool_name: &str,
        _enabled: Option<bool>,
    ) -> HostResult {
        Ok(None)
    }

    /// 查询某 MCP 服务器最近发现工具的两层权限记录。
    fn mcp_tool_permissions(
        &self,
        _capability_id: &str,
        _workspace_id: Option<&str>,
    ) -> Result<Vec<ToolPermissionRecord>, ServiceError> {
        Ok(Vec::new())
    }

    /// 列出全部工作区（技能页左栏工作区下拉）。
    fn list_workspaces(&self) -> Vec<CatalogWorkspaceItem> {
        Vec::new()
    }

    /// 切换技能页左栏选中的工作区（`None` = 全局）；返回该作用域的最新快照。
    fn switch_workspace(&self, _workspace_id: Option<String>) -> HostResult {
        Ok(None)
    }

    /// 请求宿主打开现有的“新建工作区”模态；添加成功后宿主应留在设置页并自动选中新工作区。
    fn request_add_workspace(&self) -> HostResult {
        Ok(None)
    }

    /// 重新扫描技能根与 MCP 配置并返回权威快照。
    fn refresh(&self, _workspace_id: Option<String>) -> HostResult {
        Ok(None)
    }

    /// 持久化“显示插件/内置技能”偏好。
    fn set_show_plugin_skills(&self, _show: bool) -> HostResult {
        Ok(None)
    }

    /// 宿主打开某技能目录（资源管理器）；默认不操作。
    fn open_directory(&self, _path: &str) {}

    /// 添加自定义技能根（旧 API，保留兼容）。
    fn add_skill_root(&self, _workspace_id: Option<String>, _path: &str) -> HostResult {
        Ok(None)
    }

    /// 移除自定义技能根（旧 API，保留兼容）。
    fn remove_skill_root(&self, _workspace_id: Option<String>, _path: &str) -> HostResult {
        Ok(None)
    }
}

/// 全部回调为空实现的宿主（独立预览用）。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopCatalogUiHost;

impl CatalogUiHost for NoopCatalogUiHost {}

/// 把宿主实现包成 `Arc<dyn CatalogUiHost>`。
pub fn shared_host<H: CatalogUiHost + 'static>(host: H) -> Arc<dyn CatalogUiHost> {
    Arc::new(host)
}
