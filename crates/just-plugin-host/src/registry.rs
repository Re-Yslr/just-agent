//! 贡献注册表：注册、列目录、按 id 查找，以及把 UI 的 action 路由到回调或插件方法。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::contribution::{Contribution, ContributionKind};
use crate::manifest::PluginManifest;

/// 注册表里的一条贡献：全局 id、所属插件、贡献本身。
#[derive(Debug, Clone, PartialEq)]
pub struct RegisteredContribution {
    pub id: String,
    pub plugin_id: String,
    pub contribution: Contribution,
}

impl RegisteredContribution {
    /// 贡献类别。
    pub fn kind(&self) -> ContributionKind {
        self.contribution.kind()
    }
}

/// 注册表操作的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistryError {
    EmptyContributionId { plugin_id: String },
    IdPrefixViolation { plugin_id: String, id: String },
    DuplicateContributionId { id: String },
    Conflict { id: String, existing_plugin: String },
    UnknownContribution { id: String },
    NotActionable { id: String, kind: ContributionKind },
    CallbackError { id: String, message: String },
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyContributionId { plugin_id } => {
                write!(f, "插件 `{plugin_id}` 的贡献缺少 id")
            }
            Self::IdPrefixViolation { plugin_id, id } => {
                write!(f, "贡献 id `{id}` 必须以 `{plugin_id}.` 开头")
            }
            Self::DuplicateContributionId { id } => write!(f, "贡献 id `{id}` 重复"),
            Self::Conflict { id, existing_plugin } => {
                write!(f, "贡献 id `{id}` 已被插件 `{existing_plugin}` 占用")
            }
            Self::UnknownContribution { id } => write!(f, "未找到贡献 `{id}`"),
            Self::NotActionable { id, kind } => {
                write!(f, "贡献 `{id}`（{kind}）不是可路由的 action")
            }
            Self::CallbackError { id, message } => {
                write!(f, "贡献 `{id}` 的 action 回调失败：{message}")
            }
        }
    }
}

impl std::error::Error for RegistryError {}

/// action 路由时的上下文（工作区、会话都是不透明字符串）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionContext {
    pub workspace: Option<String>,
    pub session: Option<String>,
}

impl ActionContext {
    /// 带工作区的上下文。
    pub fn with_workspace(mut self, workspace: impl Into<String>) -> Self {
        self.workspace = Some(workspace.into());
        self
    }

    /// 带会话的上下文。
    pub fn with_session(mut self, session: impl Into<String>) -> Self {
        self.session = Some(session.into());
        self
    }
}

/// 一条可发给插件宿主的 action 路由。
#[derive(Debug, Clone, PartialEq)]
pub struct ActionRoute {
    pub contribution_id: String,
    pub plugin_id: String,
    pub kind: ContributionKind,
    /// 要发给插件的协议 method，例如 `command.run`。
    pub method: String,
    /// 协议 params（已经带上 `command` 等字段）。
    pub params: Value,
}

/// 由注册表处理的结果：本地回调已返回，或者需要发给插件。
#[derive(Debug, Clone, PartialEq)]
pub enum ActionDispatch {
    Handled(Value),
    Routed(ActionRoute),
}

/// 本地 action 回调：`(contribution_id, context) -> result`。
pub type ActionCallback = Arc<dyn Fn(&str, &ActionContext) -> Result<Value, String> + Send + Sync>;

/// 贡献注册表。重复注册同一个插件是幂等的：旧的 id 被替换而不是追加。
pub struct ContributionRegistry {
    entries: BTreeMap<String, RegisteredContribution>,
    by_plugin: BTreeMap<String, Vec<String>>,
    callbacks: HashMap<String, ActionCallback>,
}

impl Default for ContributionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ContributionRegistry {
    /// 空注册表。
    pub fn new() -> Self {
        Self { entries: BTreeMap::new(), by_plugin: BTreeMap::new(), callbacks: HashMap::new() }
    }

    /// 注册表里的贡献数。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按全局 id 查找。
    pub fn get(&self, id: &str) -> Option<&RegisteredContribution> {
        self.entries.get(id)
    }

    /// 按 id 排序的全部贡献。
    pub fn list(&self) -> Vec<&RegisteredContribution> {
        self.entries.values().collect()
    }

    /// 某类别的全部贡献。
    pub fn list_by_kind(&self, kind: ContributionKind) -> Vec<&RegisteredContribution> {
        self.entries.values().filter(|entry| entry.kind() == kind).collect()
    }

    /// 某插件的全部贡献（按 id 排序）。
    pub fn list_by_plugin(&self, plugin_id: &str) -> Vec<&RegisteredContribution> {
        self.by_plugin
            .get(plugin_id)
            .map(|ids| ids.iter().filter_map(|id| self.entries.get(id)).collect())
            .unwrap_or_default()
    }

    /// 已注册贡献的插件 id。
    pub fn plugin_ids(&self) -> Vec<&str> {
        self.by_plugin.iter().filter(|(_, ids)| !ids.is_empty()).map(|(id, _)| id.as_str()).collect()
    }

    /// 把一份 manifest 的全部 `contributes` 注册进来。幂等：重复调用不增加条目。
    pub fn register_manifest(&mut self, manifest: &PluginManifest) -> Result<usize, RegistryError> {
        self.register_contributions(&manifest.id, manifest.contributions())
    }

    /// 注册一个插件的一批贡献。会原子地替换该插件之前的全部贡献。
    pub fn register_contributions(
        &mut self,
        plugin_id: &str,
        contributions: Vec<Contribution>,
    ) -> Result<usize, RegistryError> {
        let prefix = format!("{plugin_id}.");
        let mut fresh: BTreeMap<String, RegisteredContribution> = BTreeMap::new();

        for contribution in contributions {
            let id = contribution.id().to_string();
            if id.is_empty() {
                return Err(RegistryError::EmptyContributionId { plugin_id: plugin_id.to_string() });
            }
            if !id.starts_with(&prefix) || id.len() == prefix.len() {
                return Err(RegistryError::IdPrefixViolation { plugin_id: plugin_id.to_string(), id });
            }
            if fresh.contains_key(&id) {
                return Err(RegistryError::DuplicateContributionId { id });
            }
            fresh.insert(
                id.clone(),
                RegisteredContribution { id, plugin_id: plugin_id.to_string(), contribution },
            );
        }

        for id in fresh.keys() {
            if let Some(existing) = self.entries.get(id) {
                if existing.plugin_id != plugin_id {
                    return Err(RegistryError::Conflict {
                        id: id.clone(),
                        existing_plugin: existing.plugin_id.clone(),
                    });
                }
            }
        }

        if let Some(old_ids) = self.by_plugin.remove(plugin_id) {
            for old in old_ids {
                if !fresh.contains_key(&old) {
                    self.entries.remove(&old);
                    self.callbacks.remove(&old);
                }
            }
        }
        let ids: Vec<String> = fresh.keys().cloned().collect();
        for (id, entry) in fresh {
            self.entries.insert(id, entry);
        }
        self.by_plugin.insert(plugin_id.to_string(), ids.clone());
        Ok(ids.len())
    }

    /// 注销一个插件的全部贡献，返回被删掉的条数。
    pub fn unregister_plugin(&mut self, plugin_id: &str) -> usize {
        let Some(ids) = self.by_plugin.remove(plugin_id) else {
            return 0;
        };
        let mut removed = 0;
        for id in ids {
            if self.entries.remove(&id).is_some() {
                removed += 1;
            }
            self.callbacks.remove(&id);
        }
        removed
    }

    /// 清空注册表。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.by_plugin.clear();
        self.callbacks.clear();
    }

    /// 给某条贡献注册本地 action 回调（内置页面走这条路）。
    pub fn set_action_callback<F>(&mut self, contribution_id: &str, callback: F) -> Result<(), RegistryError>
    where
        F: Fn(&str, &ActionContext) -> Result<Value, String> + Send + Sync + 'static,
    {
        if !self.entries.contains_key(contribution_id) {
            return Err(RegistryError::UnknownContribution { id: contribution_id.to_string() });
        }
        self.callbacks.insert(contribution_id.to_string(), Arc::new(callback));
        Ok(())
    }

    /// 移除 action 回调，返回是否存在过。
    pub fn remove_action_callback(&mut self, contribution_id: &str) -> bool {
        self.callbacks.remove(contribution_id).is_some()
    }

    /// 把一条贡献路由成要发给插件的协议调用（不执行回调）。
    pub fn route_action(
        &self,
        contribution_id: &str,
        context: &ActionContext,
    ) -> Result<ActionRoute, RegistryError> {
        let entry = self
            .entries
            .get(contribution_id)
            .ok_or_else(|| RegistryError::UnknownContribution { id: contribution_id.to_string() })?;

        let (method, params) = match &entry.contribution {
            Contribution::Command(command) => {
                ("command.run".to_string(), with_context(json!({ "command": command.id }), context))
            }
            Contribution::ComposerAction(action) => {
                ("composer.action".to_string(), with_context(json!({ "action": action.id }), context))
            }
            Contribution::SidebarItem(item) => {
                ("sidebar.activate".to_string(), with_context(json!({ "item": item.id }), context))
            }
            Contribution::RightPanelTab(tab) => {
                ("rightPanel.open".to_string(), with_context(json!({ "tab": tab.id }), context))
            }
            Contribution::SettingsSection(section) => {
                ("settings.open".to_string(), with_context(json!({ "section": section.id }), context))
            }
            Contribution::Keybinding(binding) => {
                ("command.run".to_string(), with_context(json!({ "command": binding.command }), context))
            }
            Contribution::StatusItem(item) => {
                ("status.invoke".to_string(), with_context(json!({ "item": item.id }), context))
            }
            Contribution::ToolView(view) => {
                ("toolView.open".to_string(), with_context(json!({ "view": view.id }), context))
            }
            Contribution::PiExtension(_) => {
                return Err(RegistryError::NotActionable {
                    id: contribution_id.to_string(),
                    kind: ContributionKind::PiExtension,
                })
            }
        };

        Ok(ActionRoute {
            contribution_id: entry.id.clone(),
            plugin_id: entry.plugin_id.clone(),
            kind: entry.kind(),
            method,
            params,
        })
    }

    /// 分发一个 action：有本地回调就调用它，否则返回要发给插件的路由。
    pub fn dispatch_action(
        &self,
        contribution_id: &str,
        context: &ActionContext,
    ) -> Result<ActionDispatch, RegistryError> {
        if let Some(callback) = self.callbacks.get(contribution_id) {
            return match callback(contribution_id, context) {
                Ok(value) => Ok(ActionDispatch::Handled(value)),
                Err(message) => {
                    Err(RegistryError::CallbackError { id: contribution_id.to_string(), message })
                }
            };
        }
        self.route_action(contribution_id, context).map(ActionDispatch::Routed)
    }
}

fn with_context(params: Value, context: &ActionContext) -> Value {
    let mut map = match params {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("value".to_string(), other);
            map
        }
    };
    if let Some(workspace) = &context.workspace {
        map.insert("workspace".to_string(), Value::String(workspace.clone()));
    }
    if let Some(session) = &context.session {
        map.insert("session".to_string(), Value::String(session.clone()));
    }
    Value::Object(map)
}
