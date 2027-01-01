mod common;

use common::{workspace, TestEnv};
use just_contracts::{
    ConversationMeta, ConversationOrigin, PromptMode, PromptPreset, ServiceError, PI_DEFAULT_PROMPT_PRESET_ID,
};
use just_settings::{
    preview_prompt_preset_value, prompt_mode_label_zh, prompt_mode_warning_zh, render_system_prompt,
    PromptPresetInput, PromptSource, ResolvedPromptPreset, MAX_PRESET_DESCRIPTION_CHARS,
    MAX_PRESET_NAME_CHARS, MAX_PRESET_TEXT_CHARS, MAX_SYSTEM_PROMPT_CHARS, REPLACE_MODE_WARNING_ZH,
};

fn assert_invalid(result: Result<impl std::fmt::Debug, ServiceError>, needle: &str) {
    let error = result.expect_err("应当校验失败");
    assert_eq!(error.code(), "invalid_input", "{error}");
    assert!(error.message().contains(needle), "期望错误信息包含 {needle:?}，实际：{}", error.message());
}

fn conversation(
    env: &TestEnv,
    workspace_id: Option<&str>,
    preset_id: Option<&str>,
    title: &str,
) -> ConversationMeta {
    let service = &env.service;
    let mut meta = service.store().new_conversation(workspace_id, title, ConversationOrigin::Main).unwrap();
    meta.prompt_preset_id = preset_id.map(str::to_owned);
    service.store().update_conversation(&meta).unwrap()
}

#[test]
fn pi_default_is_builtin_and_never_overridden() {
    let env = TestEnv::new();
    let service = &env.service;
    let all = service.list_prompt_presets().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0], PromptPreset::pi_default());
    assert_eq!(PI_DEFAULT_PROMPT_PRESET_ID, "pi-default");
    let builtin = service.get_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap();
    assert_eq!(builtin.id, "pi-default");
    assert_eq!(builtin.name, "Just 默认");
    assert_eq!(builtin.description, "使用 Just 自带的系统提示词，不做覆写。");
    assert!(builtin.is_builtin);
    assert!(builtin.text.is_empty());
    assert_eq!(builtin.mode, PromptMode::Append);

    // 内置 Just 默认永远不可修改/删除。
    let update = service
        .update_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID, PromptPresetInput::append("改名", "注入内容"))
        .unwrap_err();
    assert_eq!(update.code(), "permission_denied", "{update}");
    assert_eq!(update.message(), "内置的“Just 默认”提示词预设不可修改；它永远不覆写 Just 默认的系统提示词");
    let delete = service.delete_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap_err();
    assert_eq!(delete.code(), "permission_denied", "{delete}");
    assert_eq!(delete.message(), "内置的“Just 默认”提示词预设不可删除");
    assert_eq!(service.get_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap(), PromptPreset::pi_default());
    assert_eq!(service.list_prompt_presets().unwrap(), vec![PromptPreset::pi_default()]);

    // 即使会话显式选择 Just 默认，解析结果也是无覆写，渲染逐字返回 Just 默认系统提示词。
    let resolved = service.resolve_prompt_preset_for(Some(PI_DEFAULT_PROMPT_PRESET_ID), None).unwrap();
    assert_eq!(resolved.source, PromptSource::Conversation);
    assert!(!resolved.is_override);
    assert_eq!(resolved.preset, PromptPreset::pi_default());
    let base = "Just 默认系统提示词：\n你是 Just Agent。";
    let rendered = render_system_prompt(base, &resolved).unwrap();
    assert_eq!(rendered.text, base);
    assert_eq!(rendered.preset_id, "pi-default");
    assert_eq!(rendered.preset_name, "Just 默认");
    assert_eq!(rendered.summary_zh, "未覆写 Just 默认系统提示词（来源：会话显式预设）。");
    assert!(!rendered.summary_zh.to_lowercase().contains("pi"));
    assert!(!rendered.override_applied);
    assert!(rendered.pi_default_preserved);
    assert!(rendered.warning_zh.is_none());
    assert_eq!(rendered.mode, PromptMode::Append);
    assert_eq!(rendered.source, PromptSource::Conversation);
    assert!(rendered.summary_zh.contains("未覆写"), "{}", rendered.summary_zh);

    assert_eq!(PromptSource::PiDefault.label_zh(), "Just 默认（无覆写）");
    let preview = service.preview_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap();
    assert_eq!(preview.preset_id, "pi-default");
    assert_eq!(preview.name, "Just 默认");
    assert_eq!(preview.description, "使用 Just 自带的系统提示词，不做覆写。");
    assert_eq!(preview.mode_label_zh, "无覆写（Just 默认）");
    assert_eq!(preview.summary_zh, "Just 默认：不覆写，直接使用 Just 自带的系统提示词。");
    assert!(!preview.overrides_pi_default);
    assert!(preview.warning_zh.is_none());
    assert_eq!(preview.char_count, 0);
    assert!(preview.text.is_empty());
    assert!(!preview.summary_zh.to_lowercase().contains("pi"));

    assert_eq!(prompt_mode_label_zh(PromptMode::Append), "追加（推荐）");
    assert!(prompt_mode_warning_zh(PromptMode::Append).is_none());
    assert_eq!(prompt_mode_label_zh(PromptMode::Replace), "整体替换（高级）");
    assert_eq!(prompt_mode_warning_zh(PromptMode::Replace), Some(REPLACE_MODE_WARNING_ZH));
    assert!(REPLACE_MODE_WARNING_ZH.contains("高级模式"));
    assert_eq!(
        REPLACE_MODE_WARNING_ZH,
        "高级模式：整体替换会覆盖 Just 默认的系统提示词；除非你明确知道 Just 默认提示词的内容，否则推荐使用“追加”。"
    );
}

#[test]
fn preset_validation_crud_preview_and_persistence() {
    let env = TestEnv::new();
    let service = &env.service;

    let append = service
        .create_prompt_preset(
            PromptPresetInput::append("  安全追加  ", "  额外规则一\n额外规则二  ")
                .with_description("  补充规则  "),
        )
        .unwrap();
    assert!(!append.id.is_empty());
    assert_eq!(append.id, append.id.trim());
    assert_eq!(append.name, "安全追加");
    assert_eq!(append.description, "补充规则");
    assert_eq!(append.text, "额外规则一\n额外规则二");
    assert_eq!(append.mode, PromptMode::Append);
    assert!(!append.is_builtin);
    assert_eq!(service.get_prompt_preset(&append.id).unwrap(), append);
    assert_eq!(service.list_prompt_presets().unwrap().len(), 2);
    assert_eq!(service.list_prompt_presets().unwrap()[0], PromptPreset::pi_default());

    // 预览：追加模式推荐、无警告、字数与正文可读。
    let append_preview = service.preview_prompt_preset(&append.id).unwrap();
    assert_eq!(append_preview.preset_id, append.id);
    assert_eq!(append_preview.name, "安全追加");
    assert_eq!(append_preview.mode, PromptMode::Append);
    assert_eq!(append_preview.mode_label_zh, "追加（推荐）");
    assert!(append_preview.warning_zh.is_none());
    assert_eq!(append_preview.text, "额外规则一\n额外规则二");
    assert_eq!(append_preview.char_count, "额外规则一\n额外规则二".chars().count());
    assert!(append_preview.overrides_pi_default);
    assert_eq!(
        append_preview.summary_zh,
        format!(
            "追加模式（推荐）：在 Just 默认系统提示词末尾追加 {} 字。",
            "额外规则一\n额外规则二".chars().count()
        )
    );
    assert!(!append_preview.summary_zh.to_lowercase().contains("pi"));

    // 替换模式：高级警告、整体替换预览。
    let replace_text = "你是代码评审员。";
    let replace =
        service.create_prompt_preset(PromptPresetInput::replace("整体替换者", replace_text)).unwrap();
    assert_eq!(replace.mode, PromptMode::Replace);
    let replace_preview = preview_prompt_preset_value(&replace);
    assert_eq!(replace_preview.mode, PromptMode::Replace);
    assert_eq!(replace_preview.mode_label_zh, "整体替换（高级）");
    assert_eq!(replace_preview.warning_zh.as_deref(), Some(REPLACE_MODE_WARNING_ZH));
    assert!(replace_preview.warning_zh.as_deref().unwrap().contains("整体替换"));
    assert_eq!(replace_preview.text, replace_text);
    assert_eq!(replace_preview.char_count, replace_text.chars().count());
    assert!(replace_preview.overrides_pi_default);
    assert_eq!(
        replace_preview.summary_zh,
        format!(
            "整体替换（高级）：用 {} 字的预设正文替换 Just 默认系统提示词。",
            replace_text.chars().count()
        )
    );
    assert_eq!(replace_preview.warning_zh.as_deref(), Some(REPLACE_MODE_WARNING_ZH));
    assert!(!replace_preview.summary_zh.to_lowercase().contains("pi"));

    // 重名冲突（含与内置名冲突）。
    let conflict =
        service.create_prompt_preset(PromptPresetInput::append("安全追加", "另一份正文")).unwrap_err();
    assert_eq!(conflict.code(), "conflict", "{conflict}");
    let builtin_conflict =
        service.create_prompt_preset(PromptPresetInput::append("Just 默认", "另一份正文")).unwrap_err();
    assert_eq!(builtin_conflict.code(), "conflict", "{builtin_conflict}");

    // 更新：保留 id/created_at，可改名称、说明、正文与模式。
    let updated = service
        .update_prompt_preset(
            &append.id,
            PromptPresetInput::replace("安全追加（已改）", "新的规则正文").with_description("新说明"),
        )
        .unwrap();
    assert_eq!(updated.id, append.id);
    assert_eq!(updated.created_at, append.created_at);
    assert_eq!(updated.name, "安全追加（已改）");
    assert_eq!(updated.description, "新说明");
    assert_eq!(updated.text, "新的规则正文");
    assert_eq!(updated.mode, PromptMode::Replace);
    assert!(!updated.is_builtin);
    assert_eq!(service.get_prompt_preset(&append.id).unwrap(), updated);
    assert_eq!(
        service.preview_prompt_preset(&append.id).unwrap().warning_zh.as_deref(),
        Some(REPLACE_MODE_WARNING_ZH)
    );

    // 校验：空串/空白/超长/控制字符；错误为可读中文 InvalidInput。
    assert_invalid(service.create_prompt_preset(PromptPresetInput::append("空正文", "")), "正文不能为空");
    assert_invalid(
        service.create_prompt_preset(PromptPresetInput::append("空白正文", "  \n\t  ")),
        "正文不能为空",
    );
    assert_invalid(service.create_prompt_preset(PromptPresetInput::append("含 NUL", "规则\0注入")), "NUL");
    let empty_text_err = service.create_prompt_preset(PromptPresetInput::append("空正文", "")).unwrap_err();
    assert_eq!(
        empty_text_err.message(),
        "提示词预设「空正文」的正文不能为空；请填写正文，如需使用 Just 默认系统提示词请选择 Just 默认"
    );
    let nul_text_err =
        service.create_prompt_preset(PromptPresetInput::append("含 NUL", "规则\0注入")).unwrap_err();
    assert_eq!(
        nul_text_err.message(),
        "提示词预设「含 NUL」的正文包含无效字符（NUL）；请修正或改用 Just 默认"
    );
    assert_invalid(service.create_prompt_preset(PromptPresetInput::append("   ", "正文")), "名称不能为空");
    assert_invalid(
        service
            .create_prompt_preset(PromptPresetInput::append("名".repeat(MAX_PRESET_NAME_CHARS + 1), "正文")),
        "过长",
    );
    assert_invalid(service.create_prompt_preset(PromptPresetInput::append("坏\n名字", "正文")), "控制字符");
    assert_invalid(
        service.create_prompt_preset(
            PromptPresetInput::append("长说明", "正文")
                .with_description("说".repeat(MAX_PRESET_DESCRIPTION_CHARS + 1)),
        ),
        "过长",
    );
    assert_invalid(
        service.create_prompt_preset(PromptPresetInput::append(
            "超长正文",
            "字".repeat(MAX_PRESET_TEXT_CHARS + 1),
        )),
        "过长",
    );
    // 恰好在字数上限内可以保存。
    let max_text = "字".repeat(MAX_PRESET_TEXT_CHARS);
    let max_preset =
        service.create_prompt_preset(PromptPresetInput::append("最大正文", max_text.clone())).unwrap();
    assert_eq!(max_preset.text.chars().count(), MAX_PRESET_TEXT_CHARS);
    assert_eq!(service.preview_prompt_preset(&max_preset.id).unwrap().char_count, MAX_PRESET_TEXT_CHARS);

    assert_eq!(
        service
            .update_prompt_preset("preset-missing", PromptPresetInput::append("x", "y"))
            .unwrap_err()
            .code(),
        "not_found"
    );
    assert_eq!(service.delete_prompt_preset("preset-missing").unwrap_err().code(), "not_found");

    // 持久化：重新打开数据库后预设与模式保持。
    let reopened = env.reopen();
    assert_eq!(reopened.get_prompt_preset(&append.id).unwrap(), updated);
    assert_eq!(reopened.get_prompt_preset(&replace.id).unwrap(), replace);
    assert_eq!(
        reopened.preview_prompt_preset(&append.id).unwrap().warning_zh.as_deref(),
        Some(REPLACE_MODE_WARNING_ZH)
    );

    // 删除：自定义预设可删除，之后引用均清理。
    service.delete_prompt_preset(&replace.id).unwrap();
    assert_eq!(service.get_prompt_preset(&replace.id).unwrap_err().code(), "not_found");
    assert_eq!(service.delete_prompt_preset(&replace.id).unwrap_err().code(), "not_found");
    assert_eq!(service.list_prompt_presets().unwrap().len(), 3); // Just 默认 + 已改 append + 最大正文
    assert_eq!(service.get_prompt_preset(&append.id).unwrap(), updated);
}

#[test]
fn four_layer_precedence_and_dangling_references() {
    let env = TestEnv::new();
    let service = &env.service;
    let ws_a = workspace(service, "prompt-a");
    let ws_b = workspace(service, "prompt-b");
    let g = service.create_prompt_preset(PromptPresetInput::append("全局 G", "全局规则")).unwrap();
    let w = service.create_prompt_preset(PromptPresetInput::append("工作区 W", "工作区规则")).unwrap();
    let c = service.create_prompt_preset(PromptPresetInput::append("会话 C", "会话规则")).unwrap();
    let conv_explicit = conversation(&env, Some(&ws_a.id), Some(&c.id), "显式预设");
    let conv_in_a = conversation(&env, Some(&ws_a.id), None, "继承工作区");
    let conv_in_b = conversation(&env, Some(&ws_b.id), None, "继承全局");
    let conv_pi = conversation(&env, Some(&ws_a.id), Some(PI_DEFAULT_PROMPT_PRESET_ID), "显式 Just 默认");

    // 第 4 层：什么都没设置 → Just 默认，无覆写。
    let resolved = service.resolve_prompt_preset_for_conversation(&conv_in_a.id).unwrap();
    assert_eq!(resolved.source, PromptSource::PiDefault);
    assert!(!resolved.is_override);
    assert_eq!(resolved.preset, PromptPreset::pi_default());
    let resolved = service.resolve_prompt_preset_for(None, None).unwrap();
    assert_eq!(resolved.source, PromptSource::PiDefault);
    assert!(!resolved.is_override);

    // 第 3 层：全局默认。
    assert_eq!(service.set_global_default_prompt_preset(Some(&g.id)).unwrap(), Some(g.id.clone()));
    assert_eq!(service.global_default_prompt_preset().unwrap(), Some(g.id.clone()));
    let from_global = service.resolve_prompt_preset_for_conversation(&conv_in_a.id).unwrap();
    assert_eq!(from_global.source, PromptSource::GlobalDefault);
    assert_eq!(from_global.preset.id, g.id);
    assert!(from_global.is_override);
    let from_global_b = service.resolve_prompt_preset_for_conversation(&conv_in_b.id).unwrap();
    assert_eq!(from_global_b.source, PromptSource::GlobalDefault);
    assert_eq!(from_global_b.preset.id, g.id);
    assert_eq!(
        service.resolve_prompt_preset_for(None, Some(&ws_b.id)).unwrap().source,
        PromptSource::GlobalDefault
    );

    // 第 2 层：工作区默认压过全局默认；只影响本工作区。
    assert_eq!(
        service.set_workspace_default_prompt_preset(&ws_a.id, Some(&w.id)).unwrap(),
        Some(w.id.clone())
    );
    assert_eq!(service.workspace_default_prompt_preset(&ws_a.id).unwrap(), Some(w.id.clone()));
    assert_eq!(service.workspace_default_prompt_preset(&ws_b.id).unwrap(), None);
    let from_workspace = service.resolve_prompt_preset_for_conversation(&conv_in_a.id).unwrap();
    assert_eq!(from_workspace.source, PromptSource::WorkspaceDefault);
    assert_eq!(from_workspace.preset.id, w.id);
    assert!(from_workspace.is_override);
    assert_eq!(service.resolve_prompt_preset_for(None, Some(&ws_a.id)).unwrap().preset.id, w.id);
    assert_eq!(
        service.resolve_prompt_preset_for_conversation(&conv_in_b.id).unwrap().source,
        PromptSource::GlobalDefault
    );

    // 第 1 层：会话显式压过工作区与全局默认。
    let from_conversation = service.resolve_prompt_preset_for_conversation(&conv_explicit.id).unwrap();
    assert_eq!(from_conversation.source, PromptSource::Conversation);
    assert_eq!(from_conversation.preset.id, c.id);
    assert!(from_conversation.is_override);
    // 显式 pi-default 也算显式层，但无覆写，仍然压过工作区默认。
    let explicit_pi = service.resolve_prompt_preset_for_conversation(&conv_pi.id).unwrap();
    assert_eq!(explicit_pi.source, PromptSource::Conversation);
    assert!(!explicit_pi.is_override);
    assert_eq!(explicit_pi.preset, PromptPreset::pi_default());

    // 工作区默认设为 Just 默认：压过全局自定义预设，无覆写。
    service.set_workspace_default_prompt_preset(&ws_a.id, Some(PI_DEFAULT_PROMPT_PRESET_ID)).unwrap();
    let ws_pi = service.resolve_prompt_preset_for_conversation(&conv_in_a.id).unwrap();
    assert_eq!(ws_pi.source, PromptSource::WorkspaceDefault);
    assert!(!ws_pi.is_override);
    assert_eq!(ws_pi.preset, PromptPreset::pi_default());
    service.set_workspace_default_prompt_preset(&ws_a.id, Some(&w.id)).unwrap();

    // 全局默认设为 Just 默认：作用域回退到无覆写。
    service.set_global_default_prompt_preset(Some(PI_DEFAULT_PROMPT_PRESET_ID)).unwrap();
    let global_pi = service.resolve_prompt_preset_for_conversation(&conv_in_b.id).unwrap();
    assert_eq!(global_pi.source, PromptSource::GlobalDefault);
    assert!(!global_pi.is_override);
    assert_eq!(global_pi.preset, PromptPreset::pi_default());
    service.set_global_default_prompt_preset(Some(&g.id)).unwrap();

    // 悬空引用容错：删除会话显式预设 → store 清空会话引用 → 回退到工作区默认。
    service.delete_prompt_preset(&c.id).unwrap();
    let refreshed = service.store().get_conversation(&conv_explicit.id).unwrap();
    assert_eq!(refreshed.prompt_preset_id, None);
    let after_delete = service.resolve_prompt_preset_for_conversation(&conv_explicit.id).unwrap();
    assert_eq!(after_delete.source, PromptSource::WorkspaceDefault);
    assert_eq!(after_delete.preset.id, w.id);

    // 删除工作区默认预设 → 默认设置被清理 → 回退到全局默认。
    let temp = service.create_prompt_preset(PromptPresetInput::append("临时工作区预设", "临时规则")).unwrap();
    service.set_workspace_default_prompt_preset(&ws_a.id, Some(&temp.id)).unwrap();
    service.delete_prompt_preset(&temp.id).unwrap();
    assert_eq!(service.workspace_default_prompt_preset(&ws_a.id).unwrap(), None);
    let after_ws_delete = service.resolve_prompt_preset_for_conversation(&conv_in_a.id).unwrap();
    assert_eq!(after_ws_delete.source, PromptSource::GlobalDefault);
    assert_eq!(after_ws_delete.preset.id, g.id);

    // 删除全局默认预设 → 全局设置被清理 → 回退到 Just 默认。
    service.delete_prompt_preset(&g.id).unwrap();
    assert_eq!(service.global_default_prompt_preset().unwrap(), None);
    let after_global_delete = service.resolve_prompt_preset_for_conversation(&conv_in_a.id).unwrap();
    assert_eq!(after_global_delete.source, PromptSource::PiDefault);
    assert!(!after_global_delete.is_override);

    // 悬空/不存在的显式 id 也会被跳过并继续回退；未知对话/工作区报错。
    service.set_global_default_prompt_preset(Some(&w.id)).unwrap();
    let skipped = service.resolve_prompt_preset_for(Some("preset-missing"), None).unwrap();
    assert_eq!(skipped.source, PromptSource::GlobalDefault);
    assert_eq!(skipped.preset.id, w.id);
    assert_eq!(
        service.resolve_prompt_preset_for_conversation("conv-missing").unwrap_err().code(),
        "not_found"
    );
    assert_eq!(service.resolve_prompt_preset_for(None, Some("ws-missing")).unwrap_err().code(), "not_found");
    assert_eq!(
        service.set_global_default_prompt_preset(Some("preset-missing")).unwrap_err().code(),
        "not_found"
    );
    assert_eq!(
        service.set_workspace_default_prompt_preset("ws-missing", Some(&w.id)).unwrap_err().code(),
        "not_found"
    );
    assert_eq!(
        service.set_workspace_default_prompt_preset(&ws_b.id, Some("preset-missing")).unwrap_err().code(),
        "not_found"
    );
    assert_eq!(service.workspace_default_prompt_preset("ws-missing").unwrap_err().code(), "not_found");

    // 持久化：全局/工作区默认在重开后保持，解析顺序一致。
    let ws_conv = conversation(&env, Some(&ws_a.id), None, "持久化工作区继承");
    service.set_global_default_prompt_preset(Some(&w.id)).unwrap();
    service.set_workspace_default_prompt_preset(&ws_a.id, Some(&w.id)).unwrap();
    let reopened = env.reopen();
    assert_eq!(reopened.global_default_prompt_preset().unwrap(), Some(w.id.clone()));
    assert_eq!(reopened.workspace_default_prompt_preset(&ws_a.id).unwrap(), Some(w.id.clone()));
    assert_eq!(
        reopened.resolve_prompt_preset_for_conversation(&ws_conv.id).unwrap().source,
        PromptSource::WorkspaceDefault
    );
    // 清除默认：None 表示无设置。
    service.set_workspace_default_prompt_preset(&ws_a.id, None).unwrap();
    assert_eq!(service.workspace_default_prompt_preset(&ws_a.id).unwrap(), None);
    service.set_global_default_prompt_preset(None).unwrap();
    assert_eq!(service.global_default_prompt_preset().unwrap(), None);
    assert_eq!(
        service.resolve_prompt_preset_for_conversation(&ws_conv.id).unwrap().source,
        PromptSource::PiDefault
    );
}

#[test]
fn append_only_appends_and_replace_replaces() {
    let env = TestEnv::new();
    let service = &env.service;
    let base = "你是 Just 默认系统提示词。\n遵循默认规则。";
    let append_text = "追加规则：先读代码。";
    let replace_text = "你是完全替换后的提示词。";
    let append = service.create_prompt_preset(PromptPresetInput::append("末尾追加", append_text)).unwrap();
    let replace = service.create_prompt_preset(PromptPresetInput::replace("整体替换", replace_text)).unwrap();

    // Append：Just 默认系统提示词原样作为前缀保留，只在末尾追加。
    service.set_global_default_prompt_preset(Some(&append.id)).unwrap();
    let resolved = service.resolve_prompt_preset_for(None, None).unwrap();
    assert_eq!(resolved.preset.id, append.id);
    assert!(resolved.is_override);
    let rendered = render_system_prompt(base, &resolved).unwrap();
    assert_eq!(rendered.text, format!("{base}\n\n{append_text}"));
    assert!(rendered.text.starts_with(base));
    assert_eq!(rendered.text.find(base), Some(0));
    assert!(rendered.override_applied);
    assert!(rendered.pi_default_preserved);
    assert!(rendered.warning_zh.is_none());
    assert_eq!(rendered.mode, PromptMode::Append);
    assert_eq!(rendered.preset_id, append.id);
    assert_eq!(rendered.preset_name, "末尾追加");
    assert_eq!(rendered.source, PromptSource::GlobalDefault);
    assert_eq!(
        rendered.summary_zh,
        format!(
            "已在 Just 默认系统提示词末尾追加 {} 字（预设「末尾追加」，来源：全局默认预设）。",
            append_text.chars().count()
        )
    );
    assert!(!rendered.summary_zh.to_lowercase().contains("pi"));

    // 末尾已有换行的 Just 默认系统提示词也不会被裁剪或改写。
    let base_with_newline = "默认提示词\n";
    let rendered_nl = render_system_prompt(base_with_newline, &resolved).unwrap();
    assert_eq!(rendered_nl.text, format!("{base_with_newline}\n\n{append_text}"));
    assert!(rendered_nl.text.starts_with(base_with_newline));
    // 空的基础提示词：追加结果就是预设正文。
    let rendered_empty = render_system_prompt("", &resolved).unwrap();
    assert_eq!(rendered_empty.text, append_text);
    assert!(rendered_empty.pi_default_preserved);

    // Replace：整体替换，原 Just 默认系统提示词不参与最终文本，并带高级警告。
    service.set_global_default_prompt_preset(Some(&replace.id)).unwrap();
    let resolved_replace = service.resolve_prompt_preset_for(None, None).unwrap();
    assert_eq!(resolved_replace.preset.id, replace.id);
    let replaced = render_system_prompt(base, &resolved_replace).unwrap();
    assert_eq!(replaced.text, replace_text);
    assert!(!replaced.text.contains("Just 默认系统提示词"));
    assert!(replaced.override_applied);
    assert!(!replaced.pi_default_preserved);
    assert_eq!(replaced.mode, PromptMode::Replace);
    assert_eq!(replaced.warning_zh.as_deref(), Some(REPLACE_MODE_WARNING_ZH));
    assert!(replaced.warning_zh.as_deref().unwrap().contains("高级模式"));
    assert_eq!(replaced.preset_name, "整体替换");
    assert_eq!(
        replaced.summary_zh,
        format!(
            "已用预设「整体替换」整体替换 Just 默认系统提示词（{} 字，来源：全局默认预设）。",
            replace_text.chars().count()
        )
    );
    assert!(!replaced.summary_zh.to_lowercase().contains("pi"));

    // 预览文本可读：Append 无警告，Replace 带警告与标签。
    let append_preview = preview_prompt_preset_value(&append);
    assert_eq!(append_preview.mode, PromptMode::Append);
    assert_eq!(append_preview.mode_label_zh, "追加（推荐）");
    assert!(append_preview.warning_zh.is_none());
    assert_eq!(append_preview.text, append_text);
    assert_eq!(append_preview.char_count, append_text.chars().count());
    assert!(append_preview.overrides_pi_default);
    assert_eq!(
        append_preview.summary_zh,
        format!("追加模式（推荐）：在 Just 默认系统提示词末尾追加 {} 字。", append_text.chars().count())
    );
    assert!(!append_preview.summary_zh.to_lowercase().contains("pi"));
    let replace_preview = service.preview_prompt_preset(&replace.id).unwrap();
    assert_eq!(replace_preview.mode, PromptMode::Replace);
    assert_eq!(replace_preview.mode_label_zh, "整体替换（高级）");
    assert_eq!(replace_preview.warning_zh.as_deref(), Some(REPLACE_MODE_WARNING_ZH));
    assert_eq!(replace_preview.text, replace_text);
    assert_eq!(replace_preview.char_count, replace_text.chars().count());
    assert!(replace_preview.overrides_pi_default);
    assert_eq!(
        replace_preview.summary_zh,
        format!(
            "整体替换（高级）：用 {} 字的预设正文替换 Just 默认系统提示词。",
            replace_text.chars().count()
        )
    );
    assert_eq!(replace_preview.warning_zh.as_deref(), Some(REPLACE_MODE_WARNING_ZH));
    assert!(!replace_preview.summary_zh.to_lowercase().contains("pi"));

    // 拼接字数上限：预设本身在上限内，但基础提示词过长导致拼接超限 → 可读错误。
    let big_text = "字".repeat(MAX_PRESET_TEXT_CHARS);
    let big = service.create_prompt_preset(PromptPresetInput::append("最大预设", big_text.clone())).unwrap();
    service.set_global_default_prompt_preset(Some(&big.id)).unwrap();
    let resolved_big = service.resolve_prompt_preset_for(None, None).unwrap();
    let huge_base = "甲".repeat(MAX_SYSTEM_PROMPT_CHARS - 100);
    let too_long = render_system_prompt(&huge_base, &resolved_big).unwrap_err();
    assert_eq!(too_long.code(), "invalid_input", "{too_long}");
    assert!(too_long.message().contains("拼接后的系统提示词过长"), "{too_long}");
    // 恰好达到上限可渲染。
    let exact_base = "甲".repeat(MAX_SYSTEM_PROMPT_CHARS - big_text.chars().count() - 2);
    let exact = render_system_prompt(&exact_base, &resolved_big).unwrap();
    assert_eq!(exact.text.chars().count(), MAX_SYSTEM_PROMPT_CHARS);
    assert!(exact.text.starts_with(&exact_base));

    // 防御性校验：绕过服务直接写入 store 的空正文预设，在渲染时同样报可读错误。
    let tampered = service.store().create_prompt_preset("空预设", "", "   ", PromptMode::Append).unwrap();
    let bad_resolved =
        ResolvedPromptPreset { preset: tampered, source: PromptSource::GlobalDefault, is_override: true };
    let empty_error = render_system_prompt(base, &bad_resolved).unwrap_err();
    assert_eq!(empty_error.code(), "invalid_input", "{empty_error}");
    assert!(empty_error.message().contains("正文不能为空"), "{empty_error}");
    let nul_base_error = render_system_prompt("坏\0基础", &resolved).unwrap_err();
    assert_eq!(nul_base_error.code(), "invalid_input");
    assert_eq!(nul_base_error.message(), "Just 默认系统提示词包含无效字符（NUL）");
}
#[test]
fn padded_workspace_id_uses_normalized_key_for_defaults() {
    let env = TestEnv::new();
    let service = &env.service;
    let ws = workspace(service, "padded");
    let w = service.create_prompt_preset(PromptPresetInput::append("填充工作区 W", "工作区规则")).unwrap();
    let padded = format!("  {}  ", ws.id);
    assert_eq!(
        service.set_workspace_default_prompt_preset(&padded, Some(&w.id)).unwrap(),
        Some(w.id.clone())
    );
    assert_eq!(service.workspace_default_prompt_preset(&padded).unwrap(), Some(w.id.clone()));
    let resolved = service.resolve_prompt_preset_for(None, Some(&padded)).unwrap();
    assert_eq!(resolved.source, PromptSource::WorkspaceDefault);
    assert_eq!(resolved.preset.id, w.id);
    // 会话继承同一工作区默认（查询参数带空白也命中同一键）。
    let conv = conversation(&env, Some(&ws.id), None, "填充工作区继承");
    assert_eq!(service.resolve_prompt_preset_for_conversation(&conv.id).unwrap().preset.id, w.id);
    // 模型 allowlist 同样使用规范化键。
    let provider = common::add_provider(service, "填充提供商", true);
    let model = common::add_model(service, &provider.id, "Alpha", "alpha", true);
    assert_eq!(
        service.set_workspace_model_allowlist(&padded, Some(std::slice::from_ref(&model.id))).unwrap(),
        Some(vec![model.id.clone()])
    );
    assert_eq!(service.workspace_model_allowlist(&padded).unwrap(), Some(vec![model.id.clone()]));
    assert_eq!(
        service.available_models(Some(&padded)).unwrap().iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
        vec![model.id.clone()]
    );
    // 删除预设时也按规范化键清理带空白的设置记录。
    service.delete_prompt_preset(&w.id).unwrap();
    assert_eq!(service.workspace_default_prompt_preset(&padded).unwrap(), None);
}

#[test]
fn no_override_pi_default_still_checks_max_system_prompt_chars() {
    let env = TestEnv::new();
    let service = &env.service;
    let resolved = service.resolve_prompt_preset_for(None, None).unwrap();
    assert_eq!(resolved.source, PromptSource::PiDefault);
    assert!(!resolved.is_override);

    // 恰好达到上限可原样返回；超过 1 个字符即拒绝（无覆写路径同样校验）。
    let exact = "甲".repeat(MAX_SYSTEM_PROMPT_CHARS);
    let rendered = render_system_prompt(&exact, &resolved).unwrap();
    assert_eq!(rendered.text, exact);
    assert!(!rendered.override_applied);
    assert!(rendered.pi_default_preserved);

    let too_long = "甲".repeat(MAX_SYSTEM_PROMPT_CHARS + 1);
    let error = render_system_prompt(&too_long, &resolved).unwrap_err();
    assert_eq!(error.code(), "invalid_input", "{error}");
    assert_eq!(
        error.message(),
        format!(
            "系统提示词过长：{} 字，最多 {MAX_SYSTEM_PROMPT_CHARS} 字（Just 默认提示词未覆写）；请缩短 Just 默认提示词",
            "甲".repeat(MAX_SYSTEM_PROMPT_CHARS + 1).chars().count()
        )
    );
    // 显式选择 Just 默认同样受限。
    let explicit_pi = service.resolve_prompt_preset_for(Some(PI_DEFAULT_PROMPT_PRESET_ID), None).unwrap();
    assert_eq!(render_system_prompt(&too_long, &explicit_pi).unwrap_err().code(), "invalid_input");
    // 手动构造 is_override=false 的解析结果也不会绕过上限校验。
    let manual = ResolvedPromptPreset {
        preset: PromptPreset::pi_default(),
        source: PromptSource::Conversation,
        is_override: false,
    };
    assert_eq!(render_system_prompt(&too_long, &manual).unwrap_err().code(), "invalid_input");
}
#[test]
fn prompt_branding_copy_uses_just_default_everywhere() {
    let env = TestEnv::new();
    let service = &env.service;
    assert_eq!(PromptPreset::pi_default().name, "Just 默认");
    assert_eq!(PromptPreset::pi_default().description, "使用 Just 自带的系统提示词，不做覆写。");
    assert_eq!(PromptSource::PiDefault.label_zh(), "Just 默认（无覆写）");
    assert_eq!(
        REPLACE_MODE_WARNING_ZH,
        "高级模式：整体替换会覆盖 Just 默认的系统提示词；除非你明确知道 Just 默认提示词的内容，否则推荐使用“追加”。"
    );
    let resolved = service.resolve_prompt_preset_for(None, None).unwrap();
    let base = "Just 自带的基础提示词";
    let rendered = render_system_prompt(base, &resolved).unwrap();
    assert_eq!(rendered.preset_id, "pi-default");
    assert_eq!(rendered.preset_name, "Just 默认");
    assert_eq!(rendered.summary_zh, "未覆写 Just 默认系统提示词（来源：Just 默认（无覆写））。");
    let preview = service.preview_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap();
    assert_eq!(preview.preset_id, "pi-default");
    assert_eq!(preview.name, "Just 默认");
    assert_eq!(preview.description, "使用 Just 自带的系统提示词，不做覆写。");
    assert_eq!(preview.mode_label_zh, "无覆写（Just 默认）");
    assert_eq!(preview.summary_zh, "Just 默认：不覆写，直接使用 Just 自带的系统提示词。");

    let append_preset =
        service.create_prompt_preset(PromptPresetInput::append("团队追加", "规则一")).unwrap();
    let append_preview = preview_prompt_preset_value(&append_preset);
    assert_eq!(append_preview.summary_zh, "追加模式（推荐）：在 Just 默认系统提示词末尾追加 3 字。");
    let resolved_append = ResolvedPromptPreset {
        preset: append_preset,
        source: PromptSource::GlobalDefault,
        is_override: true,
    };
    let rendered_append = render_system_prompt(base, &resolved_append).unwrap();
    assert_eq!(
        rendered_append.summary_zh,
        "已在 Just 默认系统提示词末尾追加 3 字（预设「团队追加」，来源：全局默认预设）。"
    );

    let replace_preset =
        service.create_prompt_preset(PromptPresetInput::replace("团队替换", "规则二")).unwrap();
    let replace_preview = preview_prompt_preset_value(&replace_preset);
    assert_eq!(replace_preview.mode_label_zh, "整体替换（高级）");
    assert_eq!(replace_preview.summary_zh, "整体替换（高级）：用 3 字的预设正文替换 Just 默认系统提示词。");
    assert_eq!(replace_preview.warning_zh.as_deref(), Some(REPLACE_MODE_WARNING_ZH));
    let resolved_replace = ResolvedPromptPreset {
        preset: replace_preset,
        source: PromptSource::WorkspaceDefault,
        is_override: true,
    };
    let rendered_replace = render_system_prompt(base, &resolved_replace).unwrap();
    assert_eq!(
        rendered_replace.summary_zh,
        "已用预设「团队替换」整体替换 Just 默认系统提示词（3 字，来源：工作区默认预设）。"
    );

    // 所有用户可见提示词文案不再残留旧品牌（内部稳定 id 与内部字段名不在检查范围）。
    for copy in [
        rendered.summary_zh.clone(),
        preview.mode_label_zh.clone(),
        preview.description.clone(),
        preview.summary_zh.clone(),
        append_preview.summary_zh.clone(),
        replace_preview.summary_zh.clone(),
        rendered_append.summary_zh.clone(),
        rendered_replace.summary_zh.clone(),
        REPLACE_MODE_WARNING_ZH.to_owned(),
    ] {
        assert!(!copy.to_lowercase().contains("pi"), "旧品牌残留：{copy}");
    }

    // 空正文/NUL 校验错误提示也使用 Just 默认。
    let empty = service.create_prompt_preset(PromptPresetInput::append("空正文", "")).unwrap_err();
    assert_eq!(
        empty.message(),
        "提示词预设「空正文」的正文不能为空；请填写正文，如需使用 Just 默认系统提示词请选择 Just 默认"
    );
    let nul = service.create_prompt_preset(PromptPresetInput::append("含 NUL", "规则\0注入")).unwrap_err();
    assert_eq!(nul.message(), "提示词预设「含 NUL」的正文包含无效字符（NUL）；请修正或改用 Just 默认");

    // 内置不可改/不可删的保护错误文案同步为 Just 默认。
    let update = service
        .update_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID, PromptPresetInput::append("改名", "规则"))
        .unwrap_err();
    assert_eq!(update.message(), "内置的“Just 默认”提示词预设不可修改；它永远不覆写 Just 默认的系统提示词");
    let delete = service.delete_prompt_preset(PI_DEFAULT_PROMPT_PRESET_ID).unwrap_err();
    assert_eq!(delete.message(), "内置的“Just 默认”提示词预设不可删除");
}
