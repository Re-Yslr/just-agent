//! 宿主回调边界：三个工作台视图不直接访问数据库或网络，而是把用户意图交给可注入的宿主。
//!
//! JA-12 负责用 `TaskService` / `SidechatService` 实现本 trait；独立预览可使用
//! `NoopWorkbenchHost` 或自己的内存实现。方法返回 `ServiceResult`，视图只有在成功后才会
//! 更新本地快照并清除错误提示。

use just_contracts::{ServiceError, ServiceResult};
use just_workbench::{NewTask, Task, TaskPatch};

fn unavailable(what: &str) -> ServiceError {
    ServiceError::unavailable(format!("未接入工作台宿主：无法{what}"))
}

/// 工作台视图与宿主应用之间的回调契约。
///
/// 所有方法默认返回 `Unavailable`，因此独立预览可以只覆盖自己需要的回调。
pub trait WorkbenchHost: Send + Sync {
    /// 新建任务（`draft` 已带 conversation_id 与所有字段）；成功时返回保存后的任务。
    fn create_task(&self, _draft: &NewTask) -> ServiceResult<Task> {
        Err(unavailable("创建任务"))
    }

    /// 局部更新任务；成功时返回更新后的任务。
    fn update_task(&self, _task_id: &str, _patch: &TaskPatch) -> ServiceResult<Task> {
        Err(unavailable("更新任务"))
    }

    /// 删除任务（子任务由 TaskService 级联删除）。
    fn delete_task(&self, _task_id: &str) -> ServiceResult<()> {
        Err(unavailable("删除任务"))
    }

    /// 重新读取某对话的任务列表，用于刷新。
    fn reload_tasks(&self, _conversation_id: &str) -> ServiceResult<Vec<Task>> {
        Err(unavailable("刷新任务"))
    }

    /// 发送侧边对话的一条用户消息；实际调用 pi 与更新消息列表由宿主完成。
    fn send_sidechat_message(&self, _conversation_id: &str, _text: &str) -> ServiceResult<()> {
        Err(unavailable("发送侧边对话消息"))
    }

    /// 把侧边对话保存为主会话（对应 `SidechatService::save_as_main`）。
    fn save_sidechat_as_main(&self, _conversation_id: &str) -> ServiceResult<()> {
        Err(unavailable("保存侧边对话为主会话"))
    }
}

/// 所有回调都返回 `Unavailable` 的空宿主，便于独立预览与默认构造。
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopWorkbenchHost;

impl WorkbenchHost for NoopWorkbenchHost {}
