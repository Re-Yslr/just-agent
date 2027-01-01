//! # just-catalog-ui
//!
//! 技能与 MCP 管理页（GPUI，参照 dsh-skill-mcp-panel 的交互重做）：可嵌入主区中部的整页视图，
//! 顶部「技能 | MCP」页签；左栏（技能 320px / MCP 304px）+ 右侧单列工作区（最大 840/760px），
//! 窄容器 ≤ 1000px 时列表/右栏单栏切换。
//!
//! 视图只用 `just-ui` 的主题 token 与基础组件，不访问数据库/文件系统/网络；所有更改通过
//! [`CatalogUiHost`] 交给宿主，并用宿主返回的 [`CatalogSnapshot`] 刷新。
//!
//! ```
//! use just_catalog::CatalogSnapshot;
//! use just_catalog_ui::CatalogView;
//! let view = CatalogView::new(CatalogSnapshot::default());
//! assert_eq!(view.theme_mode(), just_ui::ThemeMode::Dark);
//! ```

#![forbid(unsafe_code)]

gpui::actions!(just_catalog_ui, [DismissCatalogOverlay]);

mod editors;
pub mod host;
mod render;
pub mod view;

pub use host::{
    AddSkillKind, CatalogUiHost, CatalogWorkspaceItem, DeleteOutcome, HostResult, NoopCatalogUiHost,
    SkillMigrationOutcome, SkillMigrationRequest, ToggleLayer, shared_host,
};
pub use view::{
    CatalogLayout, CatalogPane, CatalogTab, CatalogView, GroupChip, GroupScopeChoice, McpCreateInput,
    McpDetailTab, McpField, McpRightMode, SkillRightMode, SkillSourceFilter, parse_mcp_json, view,
};
