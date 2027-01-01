//! 工作流领域的不透明字符串 ID 类型。
//!
//! 所有 ID 都是不透明 UTF-8 字符串；序列化为 JSON 字符串（transparent），
//! 调用方不得解析其内部结构。newtype 只用于避免节点/边/运行等 ID 混用。

use std::borrow::Borrow;
use std::fmt;
use std::ops::Deref;

use serde::{Deserialize, Serialize};

macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// 用任意字符串构造 ID。
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// 借用内部字符串。
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// 取出内部字符串。
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&String> for $name {
            fn from(value: &String) -> Self {
                Self(value.clone())
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl PartialEq<str> for $name {
            fn eq(&self, other: &str) -> bool {
                self.0 == other
            }
        }

        impl PartialEq<&str> for $name {
            fn eq(&self, other: &&str) -> bool {
                self.0 == *other
            }
        }
    };
}

define_id!(
    /// 节点 ID（在地图内唯一）。
    NodeId
);
define_id!(
    /// 边 ID（在地图内唯一）。
    EdgeId
);
define_id!(
    /// 节点类型 ID：内置为 `agent`/`loader`/...，插件为带插件前缀的 ID。
    NodeTypeId
);
define_id!(
    /// 一次 Run 的 ID。
    RunId
);
define_id!(
    /// 一个分发轮次的 ID（引擎内部对账用）。
    RoundId
);
define_id!(
    /// 一次节点尝试的稳定 ID（幂等键）。
    AttemptId
);
define_id!(
    /// 独立普通对话的 ID；Agent Node 通过它一对一绑定对话。
    ConversationId
);
