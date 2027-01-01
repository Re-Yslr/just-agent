//! 可选的布局探针：只用于真实 GPUI 离屏布局验证程序，不参与正常页面逻辑。
//!
//! 通过设置页的 absolute canvas 记录根、导航、滚动视口、内容区、模态和当前高亮锚点的
//! 实际布局边界；正常嵌入不安装探针时不会产生额外元素。

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Bounds, Pixels};

/// 布局边界记录器；由验证程序创建并传给 SettingsPage::with_layout_probe。
#[derive(Clone, Default)]
pub struct LayoutProbe {
    bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
}

impl LayoutProbe {
    /// 创建空的布局探针。
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record(&self, name: impl Into<String>, bounds: Bounds<Pixels>) {
        self.bounds.borrow_mut().insert(name.into(), bounds);
    }

    /// 读取指定探针名称的布局边界。
    pub fn bounds(&self, name: &str) -> Option<Bounds<Pixels>> {
        self.bounds.borrow().get(name).copied()
    }

    /// 返回当前记录的全部探针（按名称排序），用于诊断输出。
    pub fn entries(&self) -> Vec<(String, Bounds<Pixels>)> {
        let mut entries: Vec<(String, Bounds<Pixels>)> =
            self.bounds.borrow().iter().map(|(name, bounds)| (name.clone(), *bounds)).collect();
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        entries
    }

    /// 清空当前记录（每次重新渲染前调用）。
    pub fn clear(&self) {
        self.bounds.borrow_mut().clear();
    }
}
