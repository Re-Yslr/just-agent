//! 同步驱动器：把引擎产出的动作交给三个 runtime，并把结果回填。
//!
//! 这是测试与简单嵌入的便利层；真实应用可以只使用 [crate::Engine] 的事件式 API，
//! 在网关/后台线程中执行动作，以便支持异步代理回合与即时 Dispatch 工具反馈。

use just_contracts::ServiceError;
use just_flow_core::{AgentRuntime, JudgeRuntime, PluginRuntime, RunId};

use crate::{Engine, EngineAction, RunProjection, StartRequest};

/// 持有 [Engine] 与三个运行时端口的同步驱动器。
pub struct FlowDriver {
    /// 事件式引擎；测试可在驱动器外直接向它提交 Dispatch 草稿或检查点。
    pub engine: Engine,
    /// 代理回合运行时。
    pub agent: Box<dyn AgentRuntime>,
    /// 判定运行时。
    pub judge: Box<dyn JudgeRuntime>,
    /// 插件节点运行时。
    pub plugin: Box<dyn PluginRuntime>,
}

impl FlowDriver {
    /// 组装驱动器。
    pub fn new(
        engine: Engine,
        agent: Box<dyn AgentRuntime>,
        judge: Box<dyn JudgeRuntime>,
        plugin: Box<dyn PluginRuntime>,
    ) -> Self {
        Self { engine, agent, judge, plugin }
    }

    /// 启动并驱动到静止（无 Queued/InFlight 动作，或到达等待/中断/终态）。
    pub fn start(&mut self, request: StartRequest) -> Result<RunProjection, ServiceError> {
        let run_id = request.run_id.clone();
        self.engine.start(request)?;
        self.drain(&run_id)
    }

    /// 继续并驱动到静止。
    pub fn continue_run(&mut self, run_id: &RunId) -> Result<RunProjection, ServiceError> {
        self.engine.continue_run(run_id)?;
        self.drain(run_id)
    }

    /// 依次认领动作、调用对应 runtime 并交付结果，直到没有排队动作或 Run 离开 Running。
    pub fn drain(&mut self, run_id: &RunId) -> Result<RunProjection, ServiceError> {
        while let Some(action) = self.engine.claim_next_action(run_id)? {
            match action {
                EngineAction::Agent(request) => {
                    let outcome = self.agent.execute_turn(&request);
                    self.engine.deliver_agent_outcome(run_id, &request.attempt_id, outcome)?;
                }
                EngineAction::Judge(request) => {
                    let outcome = self.judge.judge(&request);
                    self.engine.deliver_judge_outcome(run_id, &request.attempt_id, outcome)?;
                }
                EngineAction::Plugin(request) => {
                    let outcome = self.plugin.invoke(&request);
                    self.engine.deliver_plugin_outcome(run_id, &request.attempt_id, outcome)?;
                }
            }
        }
        self.engine.projection(run_id)
    }
}
