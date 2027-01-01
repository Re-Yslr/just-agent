//! Composer 触发/引用/斜杠命令/菜单纯逻辑模块。

pub mod file_ref;
pub mod menu;
pub mod slash;
pub mod trigger;

pub use file_ref::{
    DEFAULT_FILE_SEARCH_MAX_ENTRIES, DEFAULT_FILE_SEARCH_MAX_RESULTS, EXCLUDED_DIRECTORIES, FileCandidate,
    FileKind, MentionEdit, absolute_mention_path, apply_directory_drill, apply_mention_selection,
    candidate_description, candidate_label, format_dropped_path, format_file_mention, insert_mentions,
    is_excluded_directory, rank_candidates, score_candidate, visible_for_global_query,
};
pub use menu::{
    ComposerMenuKey, ComposerMenuState, ComposerSkill, ComposerSources, ComposerTemplate, MenuGroup,
    MenuGroupKind, MenuGroupStatus, MenuItem, MenuKeyOutcome, MenuPosition, MenuValue, TriggerIdentity,
    file_menu_items, slash_groups,
};
pub use slash::{
    BuiltinCommand, ExportFormat, HostCommand, ParsedSlashCommand, builtin_command, parse_slash_command,
    resolve_host_command, resolve_model_argument,
};
pub use trigger::{
    ComposerTier, TriggerChar, TriggerHit, TriggerPosition, byte_range_to_utf16, byte_to_utf16, derive_tier,
    detect_trigger,
};

/// 命令名是否已知（内置宿主命令、技能或模板）；用于 claimed 档位。
pub fn is_known_command(name: &str, sources: &ComposerSources) -> bool {
    slash::builtin_command(name).is_some()
        || sources.skills.iter().any(|skill| skill.name == name)
        || sources.templates.iter().any(|template| template.name == name)
}
