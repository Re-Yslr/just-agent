//! 通知偏好模型：事件、音效、提醒时机与默认值（跟随用户当前 DSH 设置）。

use serde::{Deserialize, Deserializer, Serialize};

use crate::sound::{SoundKind, normalize_volume};

/// 需要提醒的桌面事件（中文标签见 [`DesktopEvent::label`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopEvent {
    /// 会话回合正常完成。
    TurnCompleted,
    /// 会话回合出错或异常终止。
    TurnFailed,
    /// 等待用户授权审批。
    ApprovalRequested,
    /// 等待用户回答追问 / 提供输入 / 执行操作。
    QuestionAsked,
}

impl DesktopEvent {
    /// 四类事件，顺序固定：完成、出错、授权、提问。
    pub const ALL: [DesktopEvent; 4] =
        [Self::TurnCompleted, Self::TurnFailed, Self::ApprovalRequested, Self::QuestionAsked];

    /// 中文标签（供设置页与通知标题使用）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::TurnCompleted => "任务完成",
            Self::TurnFailed => "任务出错",
            Self::ApprovalRequested => "等待授权",
            Self::QuestionAsked => "等待回答",
        }
    }

    /// 该事件的默认音效（用户 DSH 设置：完成 `Alert`、失败 `Fault`、授权/提问 `Bell`）。
    pub const fn default_sound(self) -> SoundKind {
        match self {
            Self::TurnCompleted => SoundKind::Alert,
            Self::TurnFailed => SoundKind::Fault,
            Self::ApprovalRequested | Self::QuestionAsked => SoundKind::Bell,
        }
    }
}

/// 调用方观察到的 Just Agent 窗口前台状态，用来判定 [`SoundTrigger`]。
///
/// 由 `just-app`（JA-31）根据 GPUI 窗口状态计算后传入；本 crate 不查询全局窗口状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppAlertState {
    /// 应用窗口在前台，用户正在看（包括正在看的会话）。
    Foreground,
    /// 应用窗口可见，但当前不在前台（其它应用在前台、或本应用未激活）。
    BackgroundVisible,
    /// 应用窗口最小化或隐藏到托盘。
    MinimizedOrHidden,
}

impl AppAlertState {
    /// 中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Foreground => "应用在前台",
            Self::BackgroundVisible => "应用可见但不在前台",
            Self::MinimizedOrHidden => "应用最小化或隐藏",
        }
    }
}

/// 提醒时机。默认 [`SoundTrigger::Always`]，对应用户 DSH 设置「始终提醒（当前正在看的会话也提醒）」。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundTrigger {
    /// 始终提醒：无论应用是否在前台、会话是否正在查看。
    #[default]
    Always,
    /// 仅当应用不在前台时提醒（前台时静音；可见但失焦、最小化、隐藏都会提醒）。
    WhenUnfocused,
    /// 仅当应用在后台（窗口最小化或隐藏）时提醒；应用可见但失焦时不提醒。
    BackgroundOnly,
}

impl SoundTrigger {
    /// 三种提醒时机，顺序固定。
    pub const ALL: [SoundTrigger; 3] = [Self::Always, Self::WhenUnfocused, Self::BackgroundOnly];

    /// 中文标签（供设置页单选使用）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Always => "始终提醒",
            Self::WhenUnfocused => "仅当应用不在前台",
            Self::BackgroundOnly => "仅当应用最小化或隐藏",
        }
    }

    /// 在给定前台状态下是否允许提醒。
    pub const fn allows(self, state: AppAlertState) -> bool {
        match self {
            Self::Always => true,
            Self::WhenUnfocused => !matches!(state, AppAlertState::Foreground),
            Self::BackgroundOnly => matches!(state, AppAlertState::MinimizedOrHidden),
        }
    }
}

fn default_true() -> bool {
    true
}

/// 单个事件的提醒偏好：是否启用 + 使用哪个内置音效。
///
/// `Default` 为 `enabled: true, sound: Alert`（仅在单独反序列化 `EventPreference` 且缺少字段时兜底；
/// 完整默认值见 [`NotificationPreferences::default`] / 其反序列化实现，按事件给出正确音效）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPreference {
    /// 是否启用该事件的声音与提醒。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 该事件使用的声音。
    #[serde(default)]
    pub sound: SoundKind,
}

impl Default for EventPreference {
    fn default() -> Self {
        Self { enabled: true, sound: SoundKind::Alert }
    }
}

/// 通知偏好（可序列化进应用设置）。
///
/// 默认值严格跟随用户当前 DSH 设置：
///
/// * 四类事件全部启用（音频 + 提醒）；
/// * 全局音量 `1.0`（100%）；
/// * 完成 = `Alert`、失败 = `Fault`、授权 = `Bell`、提问 = `Bell`；
/// * 系统通知开、任务栏徽标开、任务栏闪烁开；
/// * 提醒时机 = [`SoundTrigger::Always`]（当前正在看的会话也提醒）。
///
/// 字段使用 snake_case JSON 键。反序列化时缺少的字段回落到上面的默认值；某个事件对象只写了部分字段
/// （例如 `{"turn_failed": {"enabled": false}}`）时，缺少的 `enabled` 取 `true`、缺少的 `sound` 取**该事件**的默认音效
/// （`TurnFailed` → `Fault`，`ApprovalRequested`/`QuestionAsked` → `Bell`，`TurnCompleted` → `Alert`）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NotificationPreferences {
    /// 全局音量 `0.0..=1.0`，默认 `1.0`；越界值由 [`NotificationPreferences::sanitize`] 或播放路径夹取。
    pub volume: f32,
    /// 是否发送系统通知（默认开）。
    pub system_notifications: bool,
    /// 是否在任务栏图标上显示未读角标（默认开）。
    pub taskbar_badge: bool,
    /// 是否让任务栏按钮闪烁提醒（默认开）。
    pub taskbar_flash: bool,
    /// 提醒时机（默认 [`SoundTrigger::Always`]）。
    pub trigger: SoundTrigger,
    /// 会话完成事件。
    pub turn_completed: EventPreference,
    /// 会话出错 / 异常终止事件。
    pub turn_failed: EventPreference,
    /// 等待授权审批事件。
    pub approval_requested: EventPreference,
    /// 等待回答 / 追问事件。
    pub question_asked: EventPreference,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            volume: 1.0,
            system_notifications: true,
            taskbar_badge: true,
            taskbar_flash: true,
            trigger: SoundTrigger::Always,
            turn_completed: EventPreference { enabled: true, sound: SoundKind::Alert },
            turn_failed: EventPreference { enabled: true, sound: SoundKind::Fault },
            approval_requested: EventPreference { enabled: true, sound: SoundKind::Bell },
            question_asked: EventPreference { enabled: true, sound: SoundKind::Bell },
        }
    }
}

/// 反序列化中间表示：每个事件用 `Option` 区分「没写」与「写了默认值」，从而在 `resolve` 时套用事件自己的默认音效。
#[derive(Deserialize)]
#[serde(default)]
struct NotificationPreferencesRaw {
    volume: f32,
    system_notifications: bool,
    taskbar_badge: bool,
    taskbar_flash: bool,
    trigger: SoundTrigger,
    turn_completed: EventPreferenceRaw,
    turn_failed: EventPreferenceRaw,
    approval_requested: EventPreferenceRaw,
    question_asked: EventPreferenceRaw,
}

impl Default for NotificationPreferencesRaw {
    fn default() -> Self {
        let defaults = NotificationPreferences::default();
        Self {
            volume: defaults.volume,
            system_notifications: defaults.system_notifications,
            taskbar_badge: defaults.taskbar_badge,
            taskbar_flash: defaults.taskbar_flash,
            trigger: defaults.trigger,
            turn_completed: EventPreferenceRaw::default(),
            turn_failed: EventPreferenceRaw::default(),
            approval_requested: EventPreferenceRaw::default(),
            question_asked: EventPreferenceRaw::default(),
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct EventPreferenceRaw {
    enabled: Option<bool>,
    sound: Option<SoundKind>,
}

impl EventPreferenceRaw {
    fn resolve(self, event: DesktopEvent) -> EventPreference {
        EventPreference {
            enabled: self.enabled.unwrap_or(true),
            sound: self.sound.unwrap_or_else(|| event.default_sound()),
        }
    }
}

impl<'de> Deserialize<'de> for NotificationPreferences {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = NotificationPreferencesRaw::deserialize(deserializer)?;
        Ok(Self {
            volume: raw.volume,
            system_notifications: raw.system_notifications,
            taskbar_badge: raw.taskbar_badge,
            taskbar_flash: raw.taskbar_flash,
            trigger: raw.trigger,
            turn_completed: raw.turn_completed.resolve(DesktopEvent::TurnCompleted),
            turn_failed: raw.turn_failed.resolve(DesktopEvent::TurnFailed),
            approval_requested: raw.approval_requested.resolve(DesktopEvent::ApprovalRequested),
            question_asked: raw.question_asked.resolve(DesktopEvent::QuestionAsked),
        })
    }
}

impl NotificationPreferences {
    /// 读取某个事件的偏好（拷贝）。
    pub fn event(&self, event: DesktopEvent) -> EventPreference {
        match event {
            DesktopEvent::TurnCompleted => self.turn_completed,
            DesktopEvent::TurnFailed => self.turn_failed,
            DesktopEvent::ApprovalRequested => self.approval_requested,
            DesktopEvent::QuestionAsked => self.question_asked,
        }
    }

    /// 取得某个事件偏好的可变引用（供设置页修改）。
    pub fn event_mut(&mut self, event: DesktopEvent) -> &mut EventPreference {
        match event {
            DesktopEvent::TurnCompleted => &mut self.turn_completed,
            DesktopEvent::TurnFailed => &mut self.turn_failed,
            DesktopEvent::ApprovalRequested => &mut self.approval_requested,
            DesktopEvent::QuestionAsked => &mut self.question_asked,
        }
    }

    /// 该事件是否启用。
    pub fn is_enabled(&self, event: DesktopEvent) -> bool {
        self.event(event).enabled
    }

    /// 把全局音量夹到 `0.0..=1.0`（NaN → `1.0`）。
    pub fn sanitize(&mut self) {
        self.volume = normalize_volume(self.volume);
    }

    /// 当前音量（已夹取）。
    pub fn effective_volume(&self) -> f32 {
        normalize_volume(self.volume)
    }

    /// 此刻是否应当为该事件发出提醒（声音、系统通知、任务栏提醒的统一闸门）。
    ///
    /// 返回 `事件已启用 && trigger.allows(app_state)`。调用方拿到 `true` 后再按
    /// `system_notifications` / `taskbar_badge` / `taskbar_flash` 与 `event.sound` 决定具体动作。
    pub fn should_alert(&self, event: DesktopEvent, app_state: AppAlertState) -> bool {
        self.event(event).enabled && self.trigger.allows(app_state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_user_dsh_settings() {
        let prefs = NotificationPreferences::default();
        assert_eq!(prefs.volume, 1.0);
        assert!(prefs.system_notifications);
        assert!(prefs.taskbar_badge);
        assert!(prefs.taskbar_flash);
        assert_eq!(prefs.trigger, SoundTrigger::Always);
        for event in DesktopEvent::ALL {
            let pref = prefs.event(event);
            assert!(pref.enabled, "{event:?} 默认应启用");
            assert_eq!(pref.sound, event.default_sound());
        }
        assert_eq!(prefs.turn_completed.sound, SoundKind::Alert);
        assert_eq!(prefs.turn_failed.sound, SoundKind::Fault);
        assert_eq!(prefs.approval_requested.sound, SoundKind::Bell);
        assert_eq!(prefs.question_asked.sound, SoundKind::Bell);
        // 四类事件全部启用：Always 且任意前台状态都提醒。
        for event in DesktopEvent::ALL {
            for state in [
                AppAlertState::Foreground,
                AppAlertState::BackgroundVisible,
                AppAlertState::MinimizedOrHidden,
            ] {
                assert!(prefs.should_alert(event, state), "{event:?} 在 {state:?} 默认应提醒");
            }
        }
    }

    #[test]
    fn labels_are_chinese_and_non_empty() {
        assert_eq!(
            DesktopEvent::ALL.map(DesktopEvent::label),
            ["任务完成", "任务出错", "等待授权", "等待回答"]
        );
        assert_eq!(SoundTrigger::ALL[0].label(), "始终提醒");
        for event in DesktopEvent::ALL {
            assert!(!event.label().is_empty());
        }
        for trigger in SoundTrigger::ALL {
            assert!(!trigger.label().is_empty());
        }
        for state in
            [AppAlertState::Foreground, AppAlertState::BackgroundVisible, AppAlertState::MinimizedOrHidden]
        {
            assert!(!state.label().is_empty());
        }
    }

    #[test]
    fn trigger_semantics_match_documented_matrix() {
        use AppAlertState::{BackgroundVisible, Foreground, MinimizedOrHidden};
        assert!(SoundTrigger::Always.allows(Foreground));
        assert!(SoundTrigger::Always.allows(BackgroundVisible));
        assert!(SoundTrigger::Always.allows(MinimizedOrHidden));

        assert!(!SoundTrigger::WhenUnfocused.allows(Foreground));
        assert!(SoundTrigger::WhenUnfocused.allows(BackgroundVisible));
        assert!(SoundTrigger::WhenUnfocused.allows(MinimizedOrHidden));

        assert!(!SoundTrigger::BackgroundOnly.allows(Foreground));
        assert!(!SoundTrigger::BackgroundOnly.allows(BackgroundVisible));
        assert!(SoundTrigger::BackgroundOnly.allows(MinimizedOrHidden));
    }

    #[test]
    fn should_alert_respects_enabled_switch_and_trigger() {
        let prefs = NotificationPreferences {
            turn_failed: EventPreference { enabled: false, sound: SoundKind::Fault },
            ..NotificationPreferences::default()
        };
        assert!(!prefs.is_enabled(DesktopEvent::TurnFailed));
        assert!(!prefs.should_alert(DesktopEvent::TurnFailed, AppAlertState::MinimizedOrHidden));
        assert!(prefs.should_alert(DesktopEvent::TurnCompleted, AppAlertState::Foreground));

        let prefs = NotificationPreferences { trigger: SoundTrigger::WhenUnfocused, ..prefs };
        assert!(!prefs.should_alert(DesktopEvent::TurnCompleted, AppAlertState::Foreground));
        assert!(prefs.should_alert(DesktopEvent::TurnCompleted, AppAlertState::BackgroundVisible));
        let prefs = NotificationPreferences { trigger: SoundTrigger::BackgroundOnly, ..prefs };
        assert!(!prefs.should_alert(DesktopEvent::TurnCompleted, AppAlertState::BackgroundVisible));
        assert!(prefs.should_alert(DesktopEvent::TurnCompleted, AppAlertState::MinimizedOrHidden));
    }

    #[test]
    fn each_event_can_be_reconfigured_independently() {
        let mut prefs = NotificationPreferences::default();
        prefs.event_mut(DesktopEvent::QuestionAsked).sound = SoundKind::Chime;
        prefs.event_mut(DesktopEvent::ApprovalRequested).enabled = false;
        assert_eq!(prefs.question_asked.sound, SoundKind::Chime);
        assert!(prefs.question_asked.enabled);
        assert!(!prefs.approval_requested.enabled);
        assert_eq!(prefs.approval_requested.sound, SoundKind::Bell);
        assert_eq!(prefs.turn_completed, EventPreference { enabled: true, sound: SoundKind::Alert });
        assert_eq!(prefs.turn_failed, EventPreference { enabled: true, sound: SoundKind::Fault });
    }

    #[test]
    fn sanitize_clamps_volume_including_nan_and_infinity() {
        let sanitized = |volume: f32| {
            let mut prefs = NotificationPreferences { volume, ..NotificationPreferences::default() };
            prefs.sanitize();
            prefs.volume
        };
        assert_eq!(sanitized(2.5), 1.0);
        assert_eq!(sanitized(-1.0), 0.0);
        assert_eq!(sanitized(0.42), 0.42);
        assert_eq!(sanitized(f32::NAN), 1.0);
        assert_eq!(sanitized(f32::INFINITY), 1.0);
        assert_eq!(sanitized(f32::NEG_INFINITY), 0.0);

        let prefs = NotificationPreferences { volume: f32::NAN, ..NotificationPreferences::default() };
        assert_eq!(prefs.effective_volume(), 1.0);
        let prefs = NotificationPreferences { volume: 7.0, ..NotificationPreferences::default() };
        assert_eq!(prefs.effective_volume(), 1.0);
        let prefs = NotificationPreferences { volume: -7.0, ..NotificationPreferences::default() };
        assert_eq!(prefs.effective_volume(), 0.0);
    }

    #[test]
    fn serde_roundtrip_preserves_all_fields() {
        let mut prefs = NotificationPreferences {
            volume: 0.35,
            system_notifications: false,
            taskbar_badge: false,
            taskbar_flash: false,
            trigger: SoundTrigger::BackgroundOnly,
            ..NotificationPreferences::default()
        };
        prefs.event_mut(DesktopEvent::TurnFailed).sound = SoundKind::Bell;
        prefs.event_mut(DesktopEvent::QuestionAsked).enabled = false;

        let json = serde_json::to_string(&prefs).expect("序列化偏好失败");
        let back: NotificationPreferences = serde_json::from_str(&json).expect("反序列化偏好失败");
        assert_eq!(back, prefs);
        // JSON 键固定为 snake_case，便于应用设置落盘。
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["turn_completed"]["sound"], "alert");
        assert_eq!(value["turn_failed"]["sound"], "bell");
        assert_eq!(value["trigger"], "background_only");
        assert_eq!(value["volume"], 0.35);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let empty: NotificationPreferences = serde_json::from_str("{}").expect("空对象应回落到默认值");
        assert_eq!(empty, NotificationPreferences::default());

        // 只覆写个别字段：其它字段（含未提及的事件音效）仍按完整默认值补全。
        let partial: NotificationPreferences = serde_json::from_str(
            r#"{"volume": 0.5, "trigger": "when_unfocused", "turn_failed": {"enabled": false}}"#,
        )
        .expect("部分字段应可反序列化");
        assert_eq!(partial.volume, 0.5);
        assert_eq!(partial.trigger, SoundTrigger::WhenUnfocused);
        assert!(!partial.turn_failed.enabled);
        assert_eq!(partial.turn_failed.sound, SoundKind::Fault);
        assert_eq!(partial.approval_requested.sound, SoundKind::Bell);
        assert_eq!(partial.question_asked.sound, SoundKind::Bell);
        assert_eq!(partial.turn_completed.sound, SoundKind::Alert);
        // 残缺事件对象缺 sound 时，按该事件自己的默认音效补全（授权 → Bell，失败 → Fault）。
        let partial_sound: NotificationPreferences = serde_json::from_str(
            r#"{"approval_requested": {"enabled": true}, "turn_failed": {"enabled": false}}"#,
        )
        .expect("残缺事件对象应可反序列化");
        assert_eq!(partial_sound.approval_requested.sound, SoundKind::Bell);
        assert_eq!(partial_sound.turn_failed.sound, SoundKind::Fault);
        assert!(!partial_sound.turn_failed.enabled);
        assert_eq!(partial_sound.turn_completed, EventPreference { enabled: true, sound: SoundKind::Alert });
        assert_eq!(partial_sound.question_asked, EventPreference { enabled: true, sound: SoundKind::Bell });
    }

    #[test]
    fn all_events_serde_names_are_stable() {
        let names: Vec<String> =
            DesktopEvent::ALL.iter().map(|e| serde_json::to_string(e).unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "\"turn_completed\"".to_owned(),
                "\"turn_failed\"".to_owned(),
                "\"approval_requested\"".to_owned(),
                "\"question_asked\"".to_owned(),
            ]
        );
    }
}
