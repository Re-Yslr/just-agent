//! JudgeRuntime 的真实 pi 会话实现：独立无工具会话与严格 JSON 解析。
//!
//! - 模型解析失败直接报错，绝不默认 No；
//! - 判定使用独立临时会话与独立 session 文件，附加 --no-tools/--no-extensions/--no-mcp/--no-skills
//!   及禁 prompt 模板/上下文文件等隔离参数，不复用聊天会话、不注入工作流扩展或权限门；
//! - 只有收到 agent_settled（aborted=false）后的助手文本才参与解析；
//! - 每次 JudgeRuntime::judge 只调用模型一次：结构无效返回 InvalidInput；按 just-flow-core
//!   端口契约，“无效最多重试一次”由引擎换新 attempt 再调用一次实现（整张图最多两次模型调用）。

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use just_contracts::{ServiceError, ServiceResult};
use just_flow_core::{parse_judge_result, JudgeRequest, JudgeRuntime, JudgeVerdict};
use just_pi::{ErrorEvent, PiError, PiEventKind, RunState};
use just_session::EngineSession;
use serde_json::Value;

use crate::bridge::{snapshot_digest, FlowSessionBridge};

static JUDGE_SEQ: AtomicU64 = AtomicU64::new(1);

impl JudgeRuntime for FlowSessionBridge {
    fn judge(&mut self, request: &JudgeRequest) -> ServiceResult<JudgeVerdict> {
        self.judge_request(request)
    }
}

impl FlowSessionBridge {
    /// 执行一次判定请求（公开方法便于直接调用与测试）。
    pub fn judge_request(&self, request: &JudgeRequest) -> ServiceResult<JudgeVerdict> {
        let condition = request.condition.trim();
        if condition.is_empty() {
            return Err(ServiceError::invalid_input("Judge 判定条件不能为空"));
        }
        let workspace_id = self.orchestrator().store().load_run(&request.run_id)?.map(|run| run.workspace_id);
        let resolved = self
            .orchestrator()
            .settings()
            .resolve_model(workspace_id.as_deref(), request.model_ref.as_deref())?;
        let judges_dir = self.data_dir().join("judgements");
        fs::create_dir_all(&judges_dir).map_err(|error| {
            ServiceError::unavailable(format!("创建判定会话目录失败（{}）：{error}", judges_dir.display()))
        })?;
        let session = if self.orchestrator().is_native_kernel() {
            self.orchestrator().open_isolated_session(Some(&judges_dir))
        } else {
            let config = self.judge_legacy_config(request, &judges_dir)?;
            self.orchestrator().engine_supervisor().open_session(config)
        };
        if let Err(error) = session.ensure_started() {
            return Err(ServiceError::unavailable(format!("启动判定 pi 会话失败：{error}")));
        }
        let outcome = (|| -> ServiceResult<JudgeVerdict> {
            switch_judge_model(
                &session,
                &resolved.provider.name,
                &resolved.model.model_id,
                self.judge_timeout,
            )?;
            let prompt = build_judge_prompt(request);
            let raw = run_judge_attempt(&session, &prompt, self.judge_timeout)?;
            parse_judge_result(&raw).map_err(|error| {
                ServiceError::invalid_input(format!("Judge 判定结果无效：{}", error.message()))
            })
        })();
        let _ = session.shutdown(Duration::from_millis(800));
        outcome
    }
}

fn switch_judge_model(
    session: &EngineSession,
    provider: &str,
    model_id: &str,
    timeout: Duration,
) -> ServiceResult<()> {
    let handle = session
        .set_model(provider, model_id)
        .map_err(|error| ServiceError::unavailable(format!("无法向判定会话请求切换模型：{error}")))?;
    let response = handle
        .wait(timeout)
        .map_err(|error| ServiceError::unavailable(format!("等待判定会话切换模型超时/失败：{error}")))?;
    if !response.success {
        return Err(ServiceError::unavailable(format!(
            "判定会话切换模型失败：{}",
            response.error.unwrap_or_else(|| "pi 返回 success:false".to_owned())
        )));
    }
    Ok(())
}

fn build_judge_prompt(request: &JudgeRequest) -> String {
    let input = serde_json::to_string_pretty(&request.input)
        .unwrap_or_else(|_| String::from("（无法序列化待判输入）"));
    format!(
        "你是严格的工作流判定器。请只根据下面的判断条件和待判输入给出结论。\n\n【判断条件】\n{}\n\n【待判输入（FlowSignal JSON，保留来源）】\n{}\n\n【输出要求】\n只输出一个 JSON 对象，不要 Markdown 代码块，不要任何多余文字或解释。格式必须严格为：\n{{\"verdict\":\"yes\" 或 \"no\",\"reason\":\"非空的中文理由\"}}\nverdict 只能是 yes 或 no，reason 不能为空。",
        request.condition.trim(),
        input
    )
}

fn run_judge_attempt(session: &EngineSession, prompt: &str, timeout: Duration) -> ServiceResult<String> {
    let handle = session
        .prompt(prompt)
        .map_err(|error| ServiceError::unavailable(format!("无法向判定会话发送提示：{error}")))?;
    let response = handle
        .wait(timeout)
        .map_err(|error| ServiceError::unavailable(format!("等待判定会话确认提示失败：{error}")))?;
    if !response.success {
        return Err(ServiceError::unavailable(format!(
            "判定会话拒绝提示：{}",
            response.error.unwrap_or_else(|| "pi 返回 success:false".to_owned())
        )));
    }
    if response.data.as_ref().and_then(|data| data.get("disposition")).and_then(Value::as_str)
        == Some("handled")
    {
        return Err(ServiceError::unavailable("pi 将判定提示当作扩展命令处理（handled），未开始判定回合"));
    }
    let deadline = Instant::now() + timeout;
    let mut last_text = String::new();
    let mut last_error: Option<String> = None;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(ServiceError::timeout(format!(
                "等待判定回合到达 agent_settled 超时（{} ms）",
                timeout.as_millis()
            )));
        }
        let event = match session.next_event(deadline.saturating_duration_since(now)) {
            Ok(event) => event,
            Err(PiError::Timeout { .. }) => {
                return Err(ServiceError::timeout(format!(
                    "等待判定回合到达 agent_settled 超时（{} ms）",
                    timeout.as_millis()
                )));
            }
            Err(error) => {
                return Err(ServiceError::unavailable(format!("读取判定会话事件失败：{error}")));
            }
        };
        match event.kind {
            PiEventKind::MessageEnd { message } => {
                if message_role(&message) == "assistant" {
                    let text = message_text(&message);
                    if !text.trim().is_empty() {
                        last_text = text;
                    }
                }
            }
            PiEventKind::RunState(RunState::AgentSettled { aborted }) => {
                if aborted {
                    let suffix =
                        last_error.as_deref().map(|message| format!("：{message}")).unwrap_or_default();
                    return Err(ServiceError::unavailable(format!("判定回合被中止{suffix}")));
                }
                return Ok(last_text);
            }
            PiEventKind::Error(ErrorEvent::Extension { error, .. }) => {
                last_error = Some(format!("扩展错误：{error}"));
            }
            PiEventKind::Error(ErrorEvent::Provider { reason, error }) => {
                last_error =
                    Some(format!("模型错误：{}", error.or(reason).unwrap_or_else(|| "未知".to_owned())));
            }
            PiEventKind::Error(ErrorEvent::Other { message }) => {
                last_error = Some(message);
            }
            PiEventKind::ProcessExited(exit) => {
                return Err(ServiceError::unavailable(format!(
                    "判定 pi 进程在 agent_settled 前退出：{exit}"
                )));
            }
            _ => {}
        }
    }
}

impl FlowSessionBridge {
    /// legacy pi 后端的一次性 Judge 配置（独立会话文件 + 隔离参数，供存量测试使用）。
    fn judge_legacy_config(
        &self,
        request: &JudgeRequest,
        judges_dir: &std::path::Path,
    ) -> ServiceResult<just_session::EngineConfig> {
        let sequence = JUDGE_SEQ.fetch_add(1, Ordering::SeqCst);
        let key = format!("{}:{}:{}", request.run_id, request.node_id, request.attempt_id);
        let supervisor = match self.orchestrator().engine_supervisor() {
            just_session::EngineSupervisor::Pi(supervisor) => supervisor,
            just_session::EngineSupervisor::Kernel(_) => {
                return Err(ServiceError::internal("原生内核不应构建 legacy judge 配置"));
            }
        };
        let mut config = supervisor.base_config().clone();
        config.session_file =
            Some(judges_dir.join(format!("judge-{}-{sequence}.jsonl", &snapshot_digest(&key)[..16])));
        config.cwd = Some(judges_dir.to_path_buf());
        config.env.retain(|(name, _)| !name.starts_with("JUST_FLOW_"));
        config.extra_args.extend([
            "--no-tools".to_owned(),
            "--no-extensions".to_owned(),
            "--no-mcp".to_owned(),
            "--no-skills".to_owned(),
            "--no-prompt-templates".to_owned(),
            "--no-context-files".to_owned(),
            "--no-approve".to_owned(),
        ]);
        Ok(just_session::EngineConfig::Pi(config))
    }
}

fn message_role(message: &Value) -> &str {
    message.get("role").and_then(Value::as_str).unwrap_or("")
}

fn message_text(message: &Value) -> String {
    let Some(content) = message.get("content") else {
        return String::new();
    };
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let Some(blocks) = content.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                parts.push(text.to_owned());
            }
        }
    }
    parts.join("")
}

// 供测试/诊断读取判定会话文件目录路径。
impl FlowSessionBridge {
    /// 判定会话文件目录（data_dir/judgements；独立于聊天会话文件）。
    pub fn judgements_dir(&self) -> PathBuf {
        self.data_dir().join("judgements")
    }
}
