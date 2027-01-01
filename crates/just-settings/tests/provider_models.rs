mod common;

use common::{add_model, add_provider, workspace, TestEnv};
use just_contracts::{CredentialRef, InputModality, ProviderApi, ServiceError, ThinkingLevel};
use just_settings::{
    normalize_model_input, validate_base_url, validate_credential_ref, validate_provider_input, ModelInput,
    ModelSource, ProviderInput, MAX_BASE_URL_CHARS, MAX_MODEL_NAME_CHARS, MAX_UPSTREAM_MODEL_ID_CHARS,
};

fn assert_invalid(result: Result<impl std::fmt::Debug, ServiceError>, needle: &str) {
    let error = result.expect_err("应当校验失败");
    assert_eq!(error.code(), "invalid_input", "{error}");
    assert!(error.message().contains(needle), "期望错误信息包含 {needle:?}，实际：{}", error.message());
}

#[test]
fn provider_crud_validation_and_credential_refs() {
    let env = TestEnv::new();
    let service = &env.service;

    let input =
        ProviderInput::new("  本地网关  ", "  https://api.example.com/v1/  ", ProviderApi::OpenAiCompletions)
            .with_api_key_ref(Some(CredentialRef::environment("OPENAI_API_KEY")));
    validate_provider_input(&input).unwrap();
    let created = service.create_provider(input).unwrap();
    assert_eq!(created.name, "本地网关");
    assert_eq!(created.base_url, "https://api.example.com/v1/");
    assert_eq!(created.api, ProviderApi::OpenAiCompletions);
    assert_eq!(created.api_key_ref, Some(CredentialRef::environment("OPENAI_API_KEY")));
    assert!(created.enabled);
    assert!(created.default_model.is_none());
    assert!(!created.id.is_empty());
    assert_eq!(service.get_provider(&created.id).unwrap(), created);
    assert_eq!(service.list_providers().unwrap(), vec![created.clone()]);

    // 其他 API 类型也至少可以保存并读回。
    for (name, api) in
        [("Responses 网关", ProviderApi::OpenAiResponses), ("Anthropic 网关", ProviderApi::AnthropicMessages)]
    {
        let profile =
            service.create_provider(ProviderInput::new(name, "http://localhost:8080/v1", api)).unwrap();
        assert_eq!(service.get_provider(&profile.id).unwrap().api, api);
    }

    let model = add_model(service, &created.id, "模型甲", "upstream-a", true);
    let with_default = service.set_provider_default_model(&created.id, Some(&model.id)).unwrap();
    assert_eq!(with_default.default_model.as_deref(), Some(model.id.as_str()));

    // 更新：规范化输入、替换凭据引用、保留 created_at 与 provider 默认模型。
    let updated = service
        .update_provider(
            &created.id,
            ProviderInput::new("  新名字  ", " http://[::1]:11434/v1 ", ProviderApi::OpenAiCompletions)
                .with_api_key_ref(Some(CredentialRef::windows_credential_manager("just-agent/openai")))
                .with_enabled(false),
        )
        .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.name, "新名字");
    assert_eq!(updated.base_url, "http://[::1]:11434/v1");
    assert_eq!(updated.api_key_ref, Some(CredentialRef::windows_credential_manager("just-agent/openai")));
    assert!(!updated.enabled);
    assert_eq!(updated.default_model.as_deref(), Some(model.id.as_str()));
    assert_eq!(updated.created_at, created.created_at);
    assert_eq!(service.get_provider(&created.id).unwrap(), updated);

    // 其他名字可以创建；重复名字（存储层唯一约束）冲突。
    assert!(service
        .create_provider(ProviderInput::new(
            "响应网关",
            "https://other.example.com/v1",
            ProviderApi::OpenAiCompletions,
        ))
        .is_ok());
    let conflict = service
        .create_provider(ProviderInput::new(
            "新名字",
            "https://dup.example.com/v1",
            ProviderApi::OpenAiCompletions,
        ))
        .unwrap_err();
    assert_eq!(conflict.code(), "conflict", "{conflict}");

    // 必填与格式校验。
    assert_invalid(
        service.create_provider(ProviderInput::new(
            "   ",
            "https://api.example.com/v1",
            ProviderApi::OpenAiCompletions,
        )),
        "提供商名称不能为空",
    );
    let long_name = "名".repeat(81);
    assert_invalid(
        service.create_provider(ProviderInput::new(
            long_name,
            "https://api.example.com/v1",
            ProviderApi::OpenAiCompletions,
        )),
        "过长",
    );
    assert_invalid(
        service.create_provider(ProviderInput::new(
            "坏\n名字",
            "https://api.example.com/v1",
            ProviderApi::OpenAiCompletions,
        )),
        "控制字符",
    );
    for bad_url in [
        "",
        "   ",
        "ftp://example.com",
        "api.example.com",
        "https://",
        "http:///v1",
        "https://exa mple.com/v1",
        "https://user:pass@example.com/v1",
        "https://example.com:0",
        "https://example.com:65536",
        "https://example.com:abc",
        "https://[::1/v1",
        "https://[::1]x/v1",
        "https://example.com:80:90",
        "https://[::::]/v1",
        "https://[::1::2]/v1",
        "https://[gggg::1]/v1",
        "https://[::1%25eth0]/v1",
        "https://example..com/v1",
        "https://.example.com/v1",
        "https://example.com./v1",
        "https://-example.com/v1",
        "https://example-.com/v1",
        "https://exa_mple.com/v1",
        "https://例子.测试/v1",
        "https://999.999.999.999/v1",
        "https://1.2.3/v1",
    ] {
        assert_invalid(validate_base_url(bad_url), "");
    }
    let long_label = format!("https://{}.com/v1", "a".repeat(64));
    assert_invalid(validate_base_url(&long_label), "标签过长");
    let long_host =
        format!("https://{}.{}.{}.{}", "a".repeat(63), "b".repeat(63), "c".repeat(63), "d".repeat(62));
    assert_invalid(validate_base_url(&long_host), "主机名过长");
    for good_url in [
        "https://api.example.com/v1",
        "HTTP://LocalHost:8080/v1",
        "http://[::1]:8080/v1",
        "https://[2001:db8::1]/v1",
        "http://127.0.0.1:11434/v1",
        "https://sub-domain.example.co.uk/v1",
        "https://xn--fsqu00a.xn--0zwm56d/v1",
        "https://api.example.com:443",
    ] {
        assert_eq!(validate_base_url(&format!("  {good_url}  ")).unwrap(), good_url);
    }
    let long_url = format!("https://example.com/{}", "a".repeat(MAX_BASE_URL_CHARS));
    assert_invalid(validate_base_url(&long_url), "过长");

    // 凭据引用只做格式校验，不回显内容。
    assert!(validate_credential_ref(&CredentialRef::environment("OPENAI_API_KEY")).is_ok());
    assert!(validate_credential_ref(&CredentialRef::environment("_PRIVATE_2")).is_ok());
    assert!(validate_credential_ref(&CredentialRef::windows_credential_manager("just-agent/openai")).is_ok());
    for bad_ref in [
        CredentialRef::environment(""),
        CredentialRef::environment("1ABC"),
        CredentialRef::environment("BAD-NAME"),
        CredentialRef::environment("OPEN AI"),
        CredentialRef::windows_credential_manager("   "),
        CredentialRef::windows_credential_manager(" lead-space"),
        CredentialRef::windows_credential_manager("bad\nname"),
        CredentialRef::windows_credential_manager("x".repeat(257)),
    ] {
        let error = validate_credential_ref(&bad_ref).unwrap_err();
        assert_eq!(error.code(), "invalid_input", "{error}");
        assert!(error.message().contains("凭据引用无效"), "{}", error.message());
        assert!(!error.message().contains("BAD-NAME"), "错误信息不应回显引用名：{}", error.message());
    }
    assert_invalid(
        service.create_provider(
            ProviderInput::new("坏凭据", "https://api.example.com/v1", ProviderApi::OpenAiCompletions)
                .with_api_key_ref(Some(CredentialRef::environment("BAD-NAME"))),
        ),
        "凭据引用无效",
    );

    // 更新/读取不存在的提供商。
    let missing_update = service
        .update_provider(
            "provider-missing",
            ProviderInput::new("不存在", "https://api.example.com/v1", ProviderApi::OpenAiCompletions),
        )
        .unwrap_err();
    assert_eq!(missing_update.code(), "not_found");
    assert_eq!(service.get_provider("provider-missing").unwrap_err().code(), "not_found");

    // 删除提供商：级联删除模型。
    service.delete_provider(&created.id).unwrap();
    assert_eq!(service.get_provider(&created.id).unwrap_err().code(), "not_found");
    assert_eq!(service.get_model(&model.id).unwrap_err().code(), "not_found");
    assert_eq!(service.delete_provider(&created.id).unwrap_err().code(), "not_found");
}

#[test]
fn api_key_is_never_accepted_or_echoed_as_plain_text() {
    const CHILD_MARKER: &str = "JA05_RUNTIME_SECRET_CHILD";
    const SECRET_VAR: &str = "JA05_RUNTIME_SECRET_VALUE";

    if std::env::var_os(CHILD_MARKER).is_none() {
        // 父进程：在子进程的运行期环境中注入一个真实 secret，再运行本测试完成全部断言。
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let secret = format!("sk-ja05-runtime-secret-{}-{nonce}", std::process::id());
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "api_key_is_never_accepted_or_echoed_as_plain_text", "--nocapture"])
            .env(CHILD_MARKER, "1")
            .env(SECRET_VAR, &secret)
            .output()
            .expect("应能启动自身测试二进制");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "运行期凭据脱敏子进程未成功运行目标测试：\nstatus: {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
            output.status
        );
        return;
    }

    // 子进程：运行期环境变量里真实存在一个 secret 值，下面验证 API/存储/Debug 都只接触引用名。
    let secret_value = std::env::var(SECRET_VAR).expect("父进程应注入运行期 secret");
    assert!(secret_value.starts_with("sk-ja05-runtime-secret-"));
    assert_eq!(std::env::var(SECRET_VAR).unwrap(), secret_value);
    let env = TestEnv::new();
    let service = &env.service;
    let reference_name = SECRET_VAR;

    let input = ProviderInput::new("脱敏测试", "https://api.example.com/v1", ProviderApi::OpenAiCompletions)
        .with_api_key_ref(Some(CredentialRef::environment(reference_name)));

    // 1) ProviderInput 的 Debug 连引用名都不显示，更不会出现运行期 secret。
    let debug_input = format!("{input:?}");
    assert!(!debug_input.contains(&secret_value), "{debug_input}");
    assert!(!debug_input.contains(reference_name), "{debug_input}");
    assert!(debug_input.contains("已隐藏的凭据引用"), "{debug_input}");

    // 2) 设置服务的 Debug 不包含数据库路径或凭据数据。
    let debug_service = format!("{service:?}");
    assert!(!debug_service.contains(&secret_value));
    assert!(!debug_service.contains(reference_name));
    assert!(!debug_service.contains("settings.sqlite"));

    // 3) 只能保存 CredentialRef 引用；返回的 ProviderProfile 不含明文 key。
    let profile = service.create_provider(input).unwrap();
    assert_eq!(profile.api_key_ref, Some(CredentialRef::environment(reference_name)));
    let debug_profile = format!("{profile:?}");
    assert!(!debug_profile.contains(&secret_value), "{debug_profile}");
    let stored = service.get_provider(&profile.id).unwrap();
    assert_eq!(stored.api_key_ref, Some(CredentialRef::environment(reference_name)));
    let json = serde_json::to_string(&stored).unwrap();
    assert!(!json.contains(&secret_value));
    assert!(json.contains("api_key_ref"), "{json}");
    // 序列化字段只有引用（api_key_ref），没有明文 api_key / secret 字段。
    assert!(!json.contains("\"api_key\":"));
    assert!(!json.contains("secret"));

    // 4) 数据库文件（含 WAL/SHM）里没有运行期 secret 的字节。
    for suffix in ["", "-wal", "-shm"] {
        let path = format!("{}{suffix}", env.db_path.display());
        if let Ok(bytes) = std::fs::read(&path) {
            let needle = secret_value.as_bytes();
            assert!(
                !bytes.windows(needle.len()).any(|window| window == needle),
                "数据库文件 {path} 不应出现运行期 API key 明文"
            );
        }
    }

    // 5) 标签/说明与错误信息不回显 secret 或引用名。
    let kind_label = just_settings::credential_ref_kind_label_zh(&CredentialRef::environment(reference_name));
    assert!(!kind_label.contains(&secret_value));
    assert!(!kind_label.contains(reference_name));
    let invalid = CredentialRef::environment(format!("{secret_value} "));
    let error = validate_credential_ref(&invalid).unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    assert!(!error.message().contains(&secret_value), "{}", error.message());
    assert!(!error.message().contains(reference_name), "{}", error.message());

    // 6) Windows 凭据管理器引用同样只存引用名。
    let wcm = service
        .create_provider(
            ProviderInput::new("凭据管理器", "https://api.example.com/v1", ProviderApi::OpenAiCompletions)
                .with_api_key_ref(Some(CredentialRef::windows_credential_manager("just-agent/openai"))),
        )
        .unwrap();
    assert_eq!(
        service.get_provider(&wcm.id).unwrap().api_key_ref,
        Some(CredentialRef::windows_credential_manager("just-agent/openai"))
    );
    let _ = env.dir.path();
}

#[test]
fn model_validation_and_crud() {
    let env = TestEnv::new();
    let service = &env.service;
    let provider = add_provider(service, "模型提供商", true);
    let other_provider = add_provider(service, "其他提供商", true);

    let input = ModelInput::new("  Claude 测试  ", "  claude-x  ", 200_000, 8_000)
        .with_input(vec![InputModality::Image, InputModality::Text, InputModality::Text])
        .with_reasoning_levels(vec![
            ThinkingLevel::High,
            ThinkingLevel::Low,
            ThinkingLevel::High,
            ThinkingLevel::Off,
        ]);
    let normalized = normalize_model_input(input.clone()).unwrap();
    assert_eq!(normalized.name, "Claude 测试");
    assert_eq!(normalized.model_id, "claude-x");
    assert_eq!(normalized.input, vec![InputModality::Text, InputModality::Image]);
    assert_eq!(
        normalized.reasoning_levels,
        vec![ThinkingLevel::Off, ThinkingLevel::Low, ThinkingLevel::High]
    );

    let created = service.create_model(&provider.id, input).unwrap();
    assert_eq!(created.provider_id, provider.id);
    assert_eq!(created.name, "Claude 测试");
    assert_eq!(created.model_id, "claude-x");
    assert_eq!(created.context_window, 200_000);
    assert_eq!(created.max_output_tokens, 8_000);
    assert_eq!(created.input, vec![InputModality::Text, InputModality::Image]);
    assert_eq!(created.reasoning_levels, vec![ThinkingLevel::Off, ThinkingLevel::Low, ThinkingLevel::High]);
    assert!(created.enabled);
    assert!(!created.id.is_empty());
    assert_eq!(service.get_model(&created.id).unwrap(), created);
    assert_eq!(service.list_models_by_provider(&provider.id).unwrap(), vec![created.clone()]);
    assert_eq!(service.list_models_by_provider(&other_provider.id).unwrap(), Vec::new());
    assert_eq!(service.list_models_by_provider("provider-missing").unwrap_err().code(), "not_found");

    // 校验失败情况。
    assert_invalid(
        service.create_model(&provider.id, ModelInput::new(" ", "m", 100, 10)),
        "模型名称不能为空",
    );
    assert_invalid(
        service.create_model(&provider.id, ModelInput::new("N", "  ", 100, 10)),
        "上游 model_id不能为空",
    );
    assert_invalid(
        service.create_model(&provider.id, ModelInput::new("N", "m", 0, 10)),
        "context_window 必须大于 0",
    );
    assert_invalid(
        service.create_model(&provider.id, ModelInput::new("N", "m", 100, 0)),
        "max_output_tokens 必须大于 0",
    );
    assert_invalid(
        service.create_model(&provider.id, ModelInput::new("N", "m", 100, 101)),
        "不能大于 context_window",
    );
    assert_invalid(
        service.create_model(&provider.id, ModelInput::new("N", "m", 100, 100).with_input(vec![])),
        "至少需要一种输入类型",
    );
    assert_invalid(
        service.create_model(
            &provider.id,
            ModelInput::new("N", "m", 100, 100).with_input(vec![InputModality::Image]),
        ),
        "必须包含 text",
    );
    let long_name = "模".repeat(MAX_MODEL_NAME_CHARS + 1);
    assert_invalid(service.create_model(&provider.id, ModelInput::new(long_name, "m", 100, 100)), "过长");
    let long_upstream = "m".repeat(MAX_UPSTREAM_MODEL_ID_CHARS + 1);
    assert_invalid(service.create_model(&provider.id, ModelInput::new("N", long_upstream, 100, 100)), "过长");
    assert_invalid(service.create_model(&provider.id, ModelInput::new("N", "bad\nid", 100, 100)), "控制字符");
    // 没有推理档位也是合法能力（空列表）。
    let no_reasoning =
        service.create_model(&provider.id, ModelInput::new("无推理", "plain", 32_000, 4_000)).unwrap();
    assert!(no_reasoning.reasoning_levels.is_empty());
    assert_eq!(no_reasoning.input, vec![InputModality::Text]);

    // 不存在的提供商 / 同提供商重名。
    assert_eq!(
        service.create_model("provider-missing", ModelInput::new("N", "m", 100, 100)).unwrap_err().code(),
        "not_found"
    );
    let conflict = service
        .create_model(&provider.id, ModelInput::new("Claude 测试", "other-upstream", 100, 50))
        .unwrap_err();
    assert_eq!(conflict.code(), "conflict", "{conflict}");
    // 不同提供商可以同名。
    let same_name_other = service
        .create_model(&other_provider.id, ModelInput::new("Claude 测试", "other-upstream", 100, 50))
        .unwrap();
    assert_eq!(same_name_other.provider_id, other_provider.id);

    // 更新：保持 id / provider / created_at，其余按规范化输入更新。
    let updated = service
        .update_model(
            &created.id,
            ModelInput::new("改名的模型", "claude-y", 100_000, 16_000)
                .with_input(vec![InputModality::Text])
                .with_reasoning_levels(vec![ThinkingLevel::XHigh, ThinkingLevel::Minimal])
                .with_enabled(false),
        )
        .unwrap();
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.provider_id, provider.id);
    assert_eq!(updated.created_at, created.created_at);
    assert_eq!(updated.name, "改名的模型");
    assert_eq!(updated.model_id, "claude-y");
    assert_eq!(updated.context_window, 100_000);
    assert_eq!(updated.max_output_tokens, 16_000);
    assert_eq!(updated.input, vec![InputModality::Text]);
    assert_eq!(updated.reasoning_levels, vec![ThinkingLevel::Minimal, ThinkingLevel::XHigh]);
    assert!(!updated.enabled);
    assert_eq!(service.get_model(&created.id).unwrap(), updated);
    assert_eq!(
        service.update_model("model-missing", ModelInput::new("N", "m", 1, 1)).unwrap_err().code(),
        "not_found"
    );

    // provider.default_model 在模型删除后被 store 清空。
    let with_default = service.set_provider_default_model(&provider.id, Some(&created.id)).unwrap();
    assert_eq!(with_default.default_model.as_deref(), Some(created.id.as_str()));
    assert_eq!(
        service.set_provider_default_model(&provider.id, Some(&same_name_other.id)).unwrap_err().code(),
        "invalid_input",
        "模型必须属于该提供商"
    );
    service.delete_model(&created.id).unwrap();
    assert_eq!(service.get_model(&created.id).unwrap_err().code(), "not_found");
    assert_eq!(service.get_provider(&provider.id).unwrap().default_model, None);
    assert_eq!(service.delete_model(&created.id).unwrap_err().code(), "not_found");
    assert_eq!(service.list_models().unwrap().len(), 2);
}

#[test]
fn allowlist_default_and_fallback_resolution() {
    let env = TestEnv::new();
    let service = &env.service;
    let ws_a = workspace(service, "alpha");
    let ws_b = workspace(service, "beta");
    let p1 = add_provider(service, "P1", true);
    let p2 = add_provider(service, "P2", false);
    let m1 = add_model(service, &p1.id, "Alpha", "alpha-1", true);
    let m2 = add_model(service, &p1.id, "Beta", "beta-1", false);
    let m3 = add_model(service, &p1.id, "Gamma", "gamma-1", true);
    let m4 = add_model(service, &p2.id, "Delta", "delta-1", true);

    // 无配置时：全部启用的模型（且提供商启用）都可用，固定按名称再按 id 排序。
    assert_eq!(service.global_model_allowlist().unwrap(), None);
    assert_eq!(service.workspace_model_allowlist(&ws_a.id).unwrap(), None);
    assert_eq!(service.global_default_model().unwrap(), None);
    let ids = |models: &[just_contracts::ModelSpec]| -> Vec<String> {
        models.iter().map(|m| m.id.clone()).collect()
    };
    assert_eq!(ids(&service.available_models(None).unwrap()), vec![m1.id.clone(), m3.id.clone()]);
    assert_eq!(ids(&service.available_models(Some(&ws_a.id)).unwrap()), vec![m1.id.clone(), m3.id.clone()]);
    assert_eq!(service.available_models(Some("ws-missing")).unwrap_err().code(), "not_found");
    assert_eq!(service.workspace_model_allowlist("ws-missing").unwrap_err().code(), "not_found");

    // 全局允许列表：必须存在、去重并保留顺序；可用模型按名称排序返回。
    assert_eq!(
        service
            .set_global_model_allowlist(Some(
                &[m3.id.clone(), m1.id.clone(), m3.id.clone(), "  ".to_owned(),]
            ))
            .unwrap_err()
            .code(),
        "invalid_input"
    );
    let allow =
        service.set_global_model_allowlist(Some(&[m3.id.clone(), m1.id.clone(), m3.id.clone()])).unwrap();
    assert_eq!(allow, Some(vec![m3.id.clone(), m1.id.clone()]));
    assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![m3.id.clone(), m1.id.clone()]));
    assert_eq!(ids(&service.available_models(None).unwrap()), vec![m1.id.clone(), m3.id.clone()]);
    let missing_allow = service.set_global_model_allowlist(Some(&["model-missing".to_owned()])).unwrap_err();
    assert_eq!(missing_allow.code(), "not_found");
    assert!(missing_allow.message().contains("不存在"), "{missing_allow}");

    // 收紧全局允许列表：被排除的模型显式请求返回可读错误。
    service.set_global_model_allowlist(Some(std::slice::from_ref(&m1.id))).unwrap();
    assert_eq!(ids(&service.available_models(None).unwrap()), vec![m1.id.clone()]);
    let not_global = service.resolve_model(None, Some(&m3.id)).unwrap_err();
    assert_eq!(not_global.code(), "permission_denied", "{not_global}");
    assert!(not_global.message().contains("全局模型允许列表"), "{not_global}");
    assert!(not_global.message().contains("Gamma"), "{not_global}");
    let requested = service.resolve_model(None, Some(&m1.id)).unwrap();
    assert_eq!(requested.model.id, m1.id);
    assert_eq!(requested.source, ModelSource::Requested);
    assert_eq!(requested.provider.id, p1.id);
    assert!(requested.reason_zh.contains("显式指定"), "{}", requested.reason_zh);
    assert_eq!(service.resolve_model(None, Some("model-missing")).unwrap_err().code(), "not_found");
    assert_invalid(service.resolve_model(None, Some("  ")), "模型 ID不能为空");

    // 未被允许的模型不能设为全局默认；默认模型必须在允许列表内且启用。
    assert_invalid(service.set_global_default_model(Some(&m3.id)), "不在全局模型允许列表");
    service.set_global_model_allowlist(Some(&[m1.id.clone(), m2.id.clone(), m3.id.clone()])).unwrap();
    assert_invalid(service.set_global_default_model(Some(&m2.id)), "已停用");
    assert_invalid(service.set_global_default_model(Some(&m4.id)), "提供商");
    assert_eq!(service.set_global_default_model(Some("model-missing")).unwrap_err().code(), "not_found");
    assert_eq!(service.set_global_default_model(Some(&m3.id)).unwrap(), Some(m3.id.clone()));
    assert_eq!(service.global_default_model().unwrap(), Some(m3.id.clone()));

    // 全局默认模型在作用域可用时直接命中。
    let from_global = service.resolve_model(None, None).unwrap();
    assert_eq!(from_global.model.id, m3.id);
    assert_eq!(from_global.source, ModelSource::GlobalDefault);
    assert!(from_global.reason_zh.contains("全局默认模型"), "{}", from_global.reason_zh);
    let from_global_ws = service.resolve_model(Some(&ws_a.id), None).unwrap();
    assert_eq!(from_global_ws.model.id, m3.id);
    assert_eq!(from_global_ws.source, ModelSource::GlobalDefault);
    // 显式请求优先于全局默认。
    let explicit = service.resolve_model(Some(&ws_a.id), Some(&m1.id)).unwrap();
    assert_eq!(explicit.model.id, m1.id);
    assert_eq!(explicit.source, ModelSource::Requested);

    // 工作区级 allowlist 进一步收窄（与全局取交集）。
    let ws_allow =
        service.set_workspace_model_allowlist(&ws_a.id, Some(&[m1.id.clone(), m1.id.clone()])).unwrap();
    assert_eq!(ws_allow, Some(vec![m1.id.clone()]));
    assert_eq!(service.workspace_model_allowlist(&ws_a.id).unwrap(), Some(vec![m1.id.clone()]));
    assert_eq!(ids(&service.available_models(Some(&ws_a.id)).unwrap()), vec![m1.id.clone()]);
    // ws_b 未设置工作区列表 → 继承全局，仍可用 m3。
    assert_eq!(ids(&service.available_models(Some(&ws_b.id)).unwrap()), vec![m1.id.clone(), m3.id.clone()]);
    let ws_forbidden = service.resolve_model(Some(&ws_a.id), Some(&m3.id)).unwrap_err();
    assert_eq!(ws_forbidden.code(), "permission_denied", "{ws_forbidden}");
    assert!(ws_forbidden.message().contains("未授权给当前工作区"), "{ws_forbidden}");
    // 全局默认 m3 在 ws_a 不可用 → 回退到 ws_a 第一个可用模型 m1，并说明原因。
    let fallback = service.resolve_model(Some(&ws_a.id), None).unwrap();
    assert_eq!(fallback.model.id, m1.id);
    assert_eq!(fallback.source, ModelSource::Fallback);
    assert!(fallback.reason_zh.contains(&m3.id), "{}", fallback.reason_zh);
    assert!(fallback.reason_zh.contains("回退"), "{}", fallback.reason_zh);
    // 其他工作区不受 ws_a 列表影响。
    let ws_b_default = service.resolve_model(Some(&ws_b.id), None).unwrap();
    assert_eq!(ws_b_default.model.id, m3.id);
    assert_eq!(ws_b_default.source, ModelSource::GlobalDefault);

    // 工作区列表不能突破全局 allowlist（交集为空）。
    service.set_global_model_allowlist(Some(std::slice::from_ref(&m1.id))).unwrap();
    service.set_workspace_model_allowlist(&ws_a.id, Some(std::slice::from_ref(&m3.id))).unwrap();
    assert!(service.available_models(Some(&ws_a.id)).unwrap().is_empty());
    assert!(service.available_models(None).unwrap().iter().all(|m| m.id == m1.id));
    let outside_global = service.resolve_model(Some(&ws_b.id), Some(&m3.id)).unwrap_err();
    assert_eq!(outside_global.code(), "permission_denied");
    assert!(outside_global.message().contains("全局模型允许列表"), "{outside_global}");

    // 空的工作区列表：该工作区没有可用模型，显式请求也拒绝。
    service.set_global_model_allowlist(Some(&[m1.id.clone(), m3.id.clone()])).unwrap();
    service.set_workspace_model_allowlist(&ws_a.id, Some(&[])).unwrap();
    assert!(service.available_models(Some(&ws_a.id)).unwrap().is_empty());
    let none_available = service.resolve_model(Some(&ws_a.id), None).unwrap_err();
    assert_eq!(none_available.code(), "not_found");
    assert!(none_available.message().contains("没有可用模型"), "{none_available}");
    let ws_forbidden = service.resolve_model(Some(&ws_a.id), Some(&m1.id)).unwrap_err();
    assert_eq!(ws_forbidden.code(), "permission_denied");
    assert!(ws_forbidden.message().contains("未授权给当前工作区"), "{ws_forbidden}");
    // 清除工作区列表恢复继承。
    assert_eq!(service.set_workspace_model_allowlist(&ws_a.id, None).unwrap(), None);
    assert_eq!(service.workspace_model_allowlist(&ws_a.id).unwrap(), None);
    assert_eq!(service.resolve_model(Some(&ws_a.id), None).unwrap().model.id, m3.id);

    // 全局默认模型被停用后回退到第一个可用模型。
    let mut disabled_m3 = m3.clone();
    disabled_m3.enabled = false;
    let input_for = |model: &just_contracts::ModelSpec, enabled: bool| {
        ModelInput::new(
            model.name.clone(),
            model.model_id.clone(),
            model.context_window,
            model.max_output_tokens,
        )
        .with_input(model.input.clone())
        .with_reasoning_levels(model.reasoning_levels.clone())
        .with_enabled(enabled)
    };
    service.update_model(&m3.id, input_for(&disabled_m3, false)).unwrap();
    assert_eq!(ids(&service.available_models(None).unwrap()), vec![m1.id.clone()]);
    let fallback_disabled = service.resolve_model(None, None).unwrap();
    assert_eq!(fallback_disabled.model.id, m1.id);
    assert_eq!(fallback_disabled.source, ModelSource::Fallback);
    assert!(fallback_disabled.reason_zh.contains("回退"), "{}", fallback_disabled.reason_zh);
    // 显式请求已停用模型 / 提供商停用模型的可读错误。
    let model_off = service.resolve_model(None, Some(&m3.id)).unwrap_err();
    assert_eq!(model_off.code(), "permission_denied", "{model_off}");
    assert!(model_off.message().contains("已停用"), "{model_off}");
    assert!(model_off.message().contains("Gamma"), "{model_off}");
    let provider_off = service.resolve_model(None, Some(&m4.id)).unwrap_err();
    assert_eq!(provider_off.code(), "permission_denied", "{provider_off}");
    assert!(provider_off.message().contains("提供商"), "{provider_off}");
    assert!(provider_off.message().contains("已停用"), "{provider_off}");
    // 重新启用后默认恢复。
    service.update_model(&m3.id, input_for(&m3, true)).unwrap();
    assert_eq!(service.resolve_model(None, None).unwrap().model.id, m3.id);

    // 清除全局默认 → 回退到第一个可用模型。
    assert_eq!(service.set_global_default_model(None).unwrap(), None);
    assert_eq!(service.global_default_model().unwrap(), None);
    let fallback_none = service.resolve_model(None, None).unwrap();
    assert_eq!(fallback_none.model.id, m1.id);
    assert_eq!(fallback_none.source, ModelSource::Fallback);
    assert!(fallback_none.reason_zh.contains("未设置全局默认模型"), "{}", fallback_none.reason_zh);

    // 持久化：重新打开数据库后设置仍在。
    service.set_global_model_allowlist(Some(&[m1.id.clone(), m3.id.clone()])).unwrap();
    service.set_workspace_model_allowlist(&ws_a.id, Some(std::slice::from_ref(&m1.id))).unwrap();
    service.set_global_default_model(Some(&m3.id)).unwrap();
    let reopened = env.reopen();
    assert_eq!(reopened.global_model_allowlist().unwrap(), Some(vec![m1.id.clone(), m3.id.clone()]));
    assert_eq!(reopened.workspace_model_allowlist(&ws_a.id).unwrap(), Some(vec![m1.id.clone()]));
    assert_eq!(reopened.global_default_model().unwrap(), Some(m3.id.clone()));
    assert_eq!(reopened.resolve_model(Some(&ws_a.id), None).unwrap().model.id, m1.id);
    assert_eq!(reopened.resolve_model(Some(&ws_b.id), None).unwrap().model.id, m3.id);
}

#[test]
fn deleting_models_and_providers_cleans_settings_and_tolerates_external_deletes() {
    let env = TestEnv::new();
    let service = &env.service;
    let ws = workspace(service, "cleanup");
    let provider = add_provider(service, "清理提供商", true);
    let m1 = add_model(service, &provider.id, "Alpha", "alpha-1", true);
    let m2 = add_model(service, &provider.id, "Beta", "beta-1", true);
    let m3 = add_model(service, &provider.id, "Gamma", "gamma-1", true);
    service.set_global_model_allowlist(Some(&[m1.id.clone(), m2.id.clone()])).unwrap();
    service.set_workspace_model_allowlist(&ws.id, Some(&[m1.id.clone(), m2.id.clone()])).unwrap();
    service.set_global_default_model(Some(&m2.id)).unwrap();

    // 通过服务删除：默认与两个 allowlist 都会去掉该模型。
    service.delete_model(&m2.id).unwrap();
    assert_eq!(service.global_default_model().unwrap(), None);
    assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![m1.id.clone()]));
    assert_eq!(service.workspace_model_allowlist(&ws.id).unwrap(), Some(vec![m1.id.clone()]));
    assert_eq!(service.get_model(&m2.id).unwrap_err().code(), "not_found");

    // 绕过服务直接经 store 删除：getter 过滤悬空 id，解析按回退处理。
    service.store().delete_model(&m1.id).unwrap();
    assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![]));
    assert_eq!(service.workspace_model_allowlist(&ws.id).unwrap(), Some(vec![]));
    // m3 仍可用但不在显式空 allowlist 中 → 无可用模型；清空 allowlist 后可回退到 m3。
    assert!(service.available_models(None).unwrap().is_empty());
    service.set_global_model_allowlist(None).unwrap();
    service.set_workspace_model_allowlist(&ws.id, None).unwrap();
    let local = service.resolve_model(Some(&ws.id), None).unwrap();
    assert_eq!(local.model.id, m3.id);
    assert_eq!(local.source, ModelSource::Fallback);

    // 删除提供商：其模型 id 从 allowlist 中清理（空列表保留为显式空集）。
    service.set_global_model_allowlist(Some(std::slice::from_ref(&m3.id))).unwrap();
    service.set_workspace_model_allowlist(&ws.id, Some(std::slice::from_ref(&m3.id))).unwrap();
    service.set_global_default_model(Some(&m3.id)).unwrap();
    service.delete_provider(&provider.id).unwrap();
    assert_eq!(service.global_default_model().unwrap(), None);
    assert_eq!(service.global_model_allowlist().unwrap(), Some(vec![]));
    assert_eq!(service.workspace_model_allowlist(&ws.id).unwrap(), Some(vec![]));
    assert_eq!(service.list_models().unwrap(), Vec::new());
    let none = service.resolve_model(None, None).unwrap_err();
    assert_eq!(none.code(), "not_found");
    assert!(none.message().contains("没有可用模型"), "{none}");

    // 悬空的全局默认 id 由 getter 视为未设置。
    service.store().set_app_setting("settings.models.global_default", "\"model-gone\"").unwrap();
    assert_eq!(service.global_default_model().unwrap(), None);
    service.store().set_app_setting("settings.models.global_default", "\"model-gone\"").unwrap();
    service.set_global_model_allowlist(None).unwrap();
    assert!(service.resolve_model(None, None).is_err());

    // 设置值损坏 / 版本不匹配给出可读错误而不是 panic。
    service.store().set_app_setting("settings.models.global_allowlist", "123").unwrap();
    let corrupt = service.global_model_allowlist().unwrap_err();
    assert_eq!(corrupt.code(), "invalid_input", "{corrupt}");
    assert!(corrupt.message().contains("无法解析"), "{corrupt}");
    service.store().set_app_setting_versioned("settings.models.global_allowlist", "[]", 99).unwrap();
    let version = service.global_model_allowlist().unwrap_err();
    assert_eq!(version.code(), "invalid_input", "{version}");
    assert!(version.message().contains("schema_version=99"), "{version}");
}
