//! Minimal line icons from **Lucide** (https://lucide.dev).
//!
//! Source: https://github.com/lucide-icons/lucide (`icons/<name>.svg`), copied verbatim
//! from Lucide icons pages. License: ISC, Copyright (c) 2026 Lucide Icons and Contributors;
//! see `crates/just-ui/LICENSE-LUCIDE.txt` for the full notice.
//!
//! Every icon uses the same Lucide grid: viewBox 0 0 24 24, fill none, stroke currentColor,
//! stroke-width 2, round caps and joins. They are embedded as SVG data and rendered by
//! GPUI's `svg().data(...)`; no new runtime dependency and no asset source is needed.

use gpui::{Pixels, Styled, Svg, px, svg};

/// Lucide project home.
pub const LUCIDE_SOURCE: &str = "https://github.com/lucide-icons/lucide";
/// Lucide license (short identifier).
pub const LUCIDE_LICENSE: &str = "ISC";
/// All icons share this 24px viewBox edge (the display size is [`ICON_SIZE`]).
pub const LUCIDE_GRID: u32 = 24;
/// Uniform display size for every icon in the shell.
pub const ICON_SIZE: f32 = 16.0;
/// Display size for a glyph that sits inside a smaller control (for example the check
/// mark in a task-list checkbox). Still a Lucide SVG at the same 24-unit grid.
pub const ICON_SIZE_SMALL: f32 = 12.0;

/// A small, hand-picked subset of the Lucide icon set used by the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    PanelLeftClose,
    PanelLeftOpen,
    PanelRight,
    Plus,
    Search,
    Folder,
    Box,
    Blocks,
    Sparkles,
    Workflow,
    Settings,
    Moon,
    Sun,
    Info,
    ChevronDown,
    ArrowUp,
    X,
    ArrowLeft,
    SlidersHorizontal,
    Palette,
    Cpu,
    Shield,
    FileText,
    Plug,
    Monitor,
    Keyboard,
    CircleHelp,
    Minus,
    Square,
    Copy,
    Bell,
    BellRing,
    BellOff,
    Paperclip,
    Pin,
    PinOff,
    MoreHorizontal,
    RefreshCw,
    Archive,
    ArchiveRestore,
    GitFork,
    FolderOpen,
    Download,
    ArrowRightLeft,
    MessageSquarePlus,
    Target,
    Gauge,
    CircleCheck,
    CircleAlert,
    CircleX,
    LoaderCircle,
    History,
    Undo2,
    RotateCcw,
    FilePlus,
    FileCode,
    Terminal,
    Brain,
    Wrench,
    ChevronRight,
    ChevronUp,
    Check,
    ExternalLink,
    Globe,
    CirclePause,
    CirclePlay,
    Play,
    SquarePen,
    FolderTree,
    Paintbrush,
    Volume2,
    MessageSquare,
    Bot,
    Send,
    ListTree,
    Flag,
    Sparkle,
    Zap,
    ShieldAlert,
}

impl Icon {
    /// The Lucide icon name (also its source file stem).
    pub const fn name(self) -> &'static str {
        match self {
            Self::PanelLeftClose => "panel-left-close",
            Self::PanelLeftOpen => "panel-left-open",
            Self::PanelRight => "panel-right",
            Self::Plus => "plus",
            Self::Search => "search",
            Self::Folder => "folder",
            Self::Box => "box",
            Self::Blocks => "blocks",
            Self::Sparkles => "sparkles",
            Self::Workflow => "workflow",
            Self::Settings => "settings",
            Self::Moon => "moon",
            Self::Sun => "sun",
            Self::Info => "info",
            Self::ChevronDown => "chevron-down",
            Self::ArrowUp => "arrow-up",
            Self::X => "x",
            Self::ArrowLeft => "arrow-left",
            Self::SlidersHorizontal => "sliders-horizontal",
            Self::Palette => "palette",
            Self::Cpu => "cpu",
            Self::Shield => "shield",
            Self::FileText => "file-text",
            Self::Plug => "plug",
            Self::Monitor => "monitor",
            Self::Keyboard => "keyboard",
            Self::CircleHelp => "circle-help",
            Self::Minus => "minus",
            Self::Square => "square",
            Self::Copy => "copy",
            Self::Bell => "bell",
            Self::BellRing => "bell-ring",
            Self::BellOff => "bell-off",
            Self::Paperclip => "paperclip",
            Self::Pin => "pin",
            Self::PinOff => "pin-off",
            Self::MoreHorizontal => "more-horizontal",
            Self::RefreshCw => "refresh-cw",
            Self::Archive => "archive",
            Self::ArchiveRestore => "archive-restore",
            Self::GitFork => "git-fork",
            Self::FolderOpen => "folder-open",
            Self::Download => "download",
            Self::ArrowRightLeft => "arrow-right-left",
            Self::MessageSquarePlus => "message-square-plus",
            Self::Target => "target",
            Self::Gauge => "gauge",
            Self::CircleCheck => "circle-check",
            Self::CircleAlert => "circle-alert",
            Self::CircleX => "circle-x",
            Self::LoaderCircle => "loader-circle",
            Self::History => "history",
            Self::Undo2 => "undo-2",
            Self::RotateCcw => "rotate-ccw",
            Self::FilePlus => "file-plus",
            Self::FileCode => "file-code",
            Self::Terminal => "terminal",
            Self::Brain => "brain",
            Self::Wrench => "wrench",
            Self::ChevronRight => "chevron-right",
            Self::ChevronUp => "chevron-up",
            Self::Check => "check",
            Self::ExternalLink => "external-link",
            Self::Globe => "globe",
            Self::CirclePause => "circle-pause",
            Self::CirclePlay => "circle-play",
            Self::Play => "play",
            Self::SquarePen => "square-pen",
            Self::FolderTree => "folder-tree",
            Self::Paintbrush => "paintbrush",
            Self::Volume2 => "volume-2",
            Self::MessageSquare => "message-square",
            Self::Bot => "bot",
            Self::Send => "send",
            Self::ListTree => "list-tree",
            Self::Flag => "flag",
            Self::Sparkle => "sparkle",
            Self::Zap => "zap",
            Self::ShieldAlert => "shield-alert",
        }
    }

    /// Inner SVG markup copied verbatim from the Lucide source.
    pub const fn body(self) -> &'static str {
        match self {
            Self::PanelLeftClose => {
                r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/><path d="m16 15-3-3 3-3"/>"#
            }
            Self::PanelLeftOpen => {
                r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/><path d="m14 9 3 3-3 3"/>"#
            }
            Self::PanelRight => r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M15 3v18"/>"#,
            Self::Plus => r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#,
            Self::Search => r#"<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/>"#,
            Self::Folder => {
                r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
            }
            Self::Box => {
                r#"<path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z"/><path d="m3.3 7 8.7 5 8.7-5"/><path d="M12 22V12"/>"#
            }
            Self::Blocks => {
                r#"<path d="M10 22V7a1 1 0 0 0-1-1H4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-5a1 1 0 0 0-1-1H2"/><rect width="8" height="8" x="14" y="2" rx="1"/>"#
            }
            Self::Sparkles => {
                r#"<path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z"/><path d="M20 2v4"/><path d="M22 4h-4"/><circle cx="4" cy="20" r="2"/>"#
            }
            Self::Workflow => {
                r#"<rect width="8" height="8" x="3" y="3" rx="2"/><path d="M7 11v4a2 2 0 0 0 2 2h4"/><rect width="8" height="8" x="13" y="13" rx="2"/>"#
            }
            Self::Settings => {
                r#"<path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"/><circle cx="12" cy="12" r="3"/>"#
            }
            Self::Moon => {
                r#"<path d="M20.985 12.486a9 9 0 1 1-9.473-9.472c.405-.022.617.46.402.803a6 6 0 0 0 8.268 8.268c.344-.215.825-.004.803.401"/>"#
            }
            Self::Sun => {
                r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/>"#
            }
            Self::Info => r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>"#,
            Self::ChevronDown => r#"<path d="m6 9 6 6 6-6"/>"#,
            Self::ArrowUp => r#"<path d="m5 12 7-7 7 7"/><path d="M12 19V5"/>"#,
            Self::X => r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#,
            Self::ArrowLeft => r#"<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>"#,
            Self::SlidersHorizontal => {
                r#"<path d="M10 5H3"/><path d="M12 19H3"/><path d="M14 3v4"/><path d="M16 17v4"/><path d="M21 12h-9"/><path d="M21 19h-5"/><path d="M21 5h-7"/><path d="M8 10v4"/><path d="M8 12H3"/>"#
            }
            Self::Palette => {
                r#"<path d="M12 22a1 1 0 0 1 0-20a10 9 0 0 1 10 9a5 5 0 0 1-5 5h-2.25a1.75 1.75 0 0 0-1.4 2.8l.3.4a1.75 1.75 0 0 1-1.4 2.8z"/><circle cx="13.5" cy="6.5" r=".5" fill="currentColor"/><circle cx="17.5" cy="10.5" r=".5" fill="currentColor"/><circle cx="6.5" cy="12.5" r=".5" fill="currentColor"/><circle cx="8.5" cy="7.5" r=".5" fill="currentColor"/>"#
            }
            Self::Cpu => {
                r#"<path d="M12 20v2m0-20v2m5 16v2m0-20v2M2 12h2m-2 5h2M2 7h2m16 5h2m-2 5h2M20 7h2M7 20v2M7 2v2"/><rect width="16" height="16" x="4" y="4" rx="2"/><rect width="8" height="8" x="8" y="8" rx="1"/>"#
            }
            Self::Shield => {
                r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/>"#
            }
            Self::FileText => {
                r#"<path d="M10 9H8"/><path d="M14 2v5a1 1 0 0 0 1 1h5"/><path d="M16 13H8"/><path d="M16 17H8"/><path d="M6 22a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h8a2.4 2.4 0 0 1 1.704.706l3.588 3.588A2.4 2.4 0 0 1 20 8v12a2 2 0 0 1-2 2z"/>"#
            }
            Self::Plug => {
                r#"<path d="M12 22v-5"/><path d="M9 8V2"/><path d="M15 8V2"/><path d="M17 8a1 1 0 0 1 1 1v4a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V9a1 1 0 0 1 1-1z"/>"#
            }
            Self::Monitor => r#"<rect width="20" height="14" x="2" y="3" rx="2"/><path d="M8 21h8m-4-4v4"/>"#,
            Self::Keyboard => {
                r#"<path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/>"#
            }
            Self::CircleHelp => {
                r#"<circle cx="12" cy="12" r="10"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3m.08 4h.01"/>"#
            }
            Self::Minus => r#"<path d="M5 12h14"/>"#,
            Self::Square => r#"<rect width="18" height="18" x="3" y="3" rx="2"/>"#,
            Self::Copy => {
                r#"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"#
            }
            Self::Bell => {
                r#"<path d="M10.268 21a2 2 0 0 0 3.464 0" /><path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" />"#
            }
            Self::BellRing => {
                r#"<path d="M10.268 21a2 2 0 0 0 3.464 0" /><path d="M22 8c0-2.3-.8-4.3-2-6" /><path d="M3.262 15.326A1 1 0 0 0 4 17h16a1 1 0 0 0 .74-1.673C19.41 13.956 18 12.499 18 8A6 6 0 0 0 6 8c0 4.499-1.411 5.956-2.738 7.326" /><path d="M4 2C2.8 3.7 2 5.7 2 8" />"#
            }
            Self::BellOff => {
                r#"<path d="M10.268 21a2 2 0 0 0 3.464 0" /><path d="M17 17H4a1 1 0 0 1-.74-1.673C4.59 13.956 6 12.499 6 8a6 6 0 0 1 .258-1.742" /><path d="m2 2 20 20" /><path d="M8.668 3.01A6 6 0 0 1 18 8c0 2.687.77 4.653 1.707 6.05" />"#
            }
            Self::Paperclip => {
                r#"<path d="m16 6-8.414 8.586a2 2 0 0 0 2.829 2.829l8.414-8.586a4 4 0 1 0-5.657-5.657l-8.379 8.551a6 6 0 1 0 8.485 8.485l8.379-8.551" />"#
            }
            Self::Pin => {
                r#"<path d="M12 17v5" /><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />"#
            }
            Self::PinOff => {
                r#"<path d="M12 17v5" /><path d="M15 9.34V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H7.89" /><path d="m2 2 20 20" /><path d="M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h11" />"#
            }
            Self::MoreHorizontal => {
                r#"<circle cx="12" cy="12" r="1" /><circle cx="19" cy="12" r="1" /><circle cx="5" cy="12" r="1" />"#
            }
            Self::RefreshCw => {
                r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" /><path d="M21 3v5h-5" /><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" /><path d="M8 16H3v5" />"#
            }
            Self::Archive => {
                r#"<rect width="20" height="5" x="2" y="3" rx="1" /><path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8" /><path d="M10 12h4" />"#
            }
            Self::ArchiveRestore => {
                r#"<rect width="20" height="5" x="2" y="3" rx="1" /><path d="M4 8v11a2 2 0 0 0 2 2h2" /><path d="M20 8v11a2 2 0 0 1-2 2h-2" /><path d="m9 15 3-3 3 3" /><path d="M12 12v9" />"#
            }
            Self::GitFork => {
                r#"<circle cx="12" cy="18" r="3" /><circle cx="6" cy="6" r="3" /><circle cx="18" cy="6" r="3" /><path d="M18 9v2c0 .6-.4 1-1 1H7c-.6 0-1-.4-1-1V9" /><path d="M12 12v3" />"#
            }
            Self::FolderOpen => {
                r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2" />"#
            }
            Self::Download => {
                r#"<path d="M12 15V3" /><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" /><path d="m7 10 5 5 5-5" />"#
            }
            Self::ArrowRightLeft => {
                r#"<path d="m16 3 4 4-4 4" /><path d="M20 7H4" /><path d="m8 21-4-4 4-4" /><path d="M4 17h16" />"#
            }
            Self::MessageSquarePlus => {
                r#"<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z" /><path d="M12 8v6" /><path d="M9 11h6" />"#
            }
            Self::Target => {
                r#"<circle cx="12" cy="12" r="10" /><circle cx="12" cy="12" r="6" /><circle cx="12" cy="12" r="2" />"#
            }
            Self::Gauge => r#"<path d="m12 14 4-4" /><path d="M3.34 19a10 10 0 1 1 17.32 0" />"#,
            Self::CircleCheck => r#"<circle cx="12" cy="12" r="10" /><path d="m9 12 2 2 4-4" />"#,
            Self::CircleAlert => {
                r#"<circle cx="12" cy="12" r="10" /><line x1="12" x2="12" y1="8" y2="12" /><line x1="12" x2="12.01" y1="16" y2="16" />"#
            }
            Self::CircleX => {
                r#"<circle cx="12" cy="12" r="10" /><path d="m15 9-6 6" /><path d="m9 9 6 6" />"#
            }
            Self::LoaderCircle => r#"<path d="M21 12a9 9 0 1 1-6.219-8.56" />"#,
            Self::History => {
                r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" /><path d="M3 3v5h5" /><path d="M12 7v5l4 2" />"#
            }
            Self::Undo2 => {
                r#"<path d="M9 14 4 9l5-5" /><path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11" />"#
            }
            Self::RotateCcw => {
                r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" /><path d="M3 3v5h5" />"#
            }
            Self::FilePlus => {
                r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" /><path d="M14 2v4a2 2 0 0 0 2 2h4" /><path d="M9 15h6" /><path d="M12 18v-6" />"#
            }
            Self::FileCode => {
                r#"<path d="M10 12.5 8 15l2 2.5" /><path d="m14 12.5 2 2.5-2 2.5" /><path d="M14 2v4a2 2 0 0 0 2 2h4" /><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7z" />"#
            }
            Self::Terminal => r#"<path d="M12 19h8" /><path d="m4 17 6-6-6-6" />"#,
            Self::Brain => {
                r#"<path d="M12 18V5" /><path d="M15 13a4.17 4.17 0 0 1-3-4 4.17 4.17 0 0 1-3 4" /><path d="M17.598 6.5A3 3 0 1 0 12 5a3 3 0 1 0-5.598 1.5" /><path d="M17.997 5.125a4 4 0 0 1 2.526 5.77" /><path d="M18 18a4 4 0 0 0 2-7.464" /><path d="M19.967 17.483A4 4 0 1 1 12 18a4 4 0 1 1-7.967-.517" /><path d="M6 18a4 4 0 0 1-2-7.464" /><path d="M6.003 5.125a4 4 0 0 0-2.526 5.77" />"#
            }
            Self::Wrench => {
                r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.106-3.105c.32-.322.863-.22.983.218a6 6 0 0 1-8.259 7.057l-7.91 7.91a1 1 0 0 1-2.999-3l7.91-7.91a6 6 0 0 1 7.057-8.259c.438.12.54.662.219.984z" />"#
            }
            Self::ChevronRight => r#"<path d="m9 18 6-6-6-6" />"#,
            Self::ChevronUp => r#"<path d="m18 15-6-6-6 6" />"#,
            Self::Check => r#"<path d="M20 6 9 17l-5-5" />"#,
            Self::ExternalLink => {
                r#"<path d="M15 3h6v6" /><path d="M10 14 21 3" /><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />"#
            }
            Self::Globe => {
                r#"<circle cx="12" cy="12" r="10" /><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" /><path d="M2 12h20" />"#
            }
            Self::CirclePause => {
                r#"<circle cx="12" cy="12" r="10" /><line x1="10" x2="10" y1="15" y2="9" /><line x1="14" x2="14" y1="15" y2="9" />"#
            }
            Self::CirclePlay => {
                r#"<path d="M9 9.003a1 1 0 0 1 1.517-.859l4.997 2.997a1 1 0 0 1 0 1.718l-4.997 2.997A1 1 0 0 1 9 14.996z" /><circle cx="12" cy="12" r="10" />"#
            }
            Self::Play => {
                r#"<path d="M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z" />"#
            }
            Self::SquarePen => {
                r#"<path d="M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" /><path d="M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z" />"#
            }
            Self::FolderTree => {
                r#"<path d="M20 10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2.5a1 1 0 0 1-.8-.4l-.9-1.2A1 1 0 0 0 15 3h-2a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z" /><path d="M20 21a1 1 0 0 0 1-1v-3a1 1 0 0 0-1-1h-2.9a1 1 0 0 1-.88-.55l-.42-.85a1 1 0 0 0-.92-.6H13a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z" /><path d="M3 5a2 2 0 0 0 2 2h3" /><path d="M3 3v13a2 2 0 0 0 2 2h3" />"#
            }
            Self::Paintbrush => {
                r#"<path d="m14.622 17.897-10.68-2.913" /><path d="M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0z" /><path d="M9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15" />"#
            }
            Self::Volume2 => {
                r#"<path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z" /><path d="M16 9a5 5 0 0 1 0 6" /><path d="M19.364 18.364a9 9 0 0 0 0-12.728" />"#
            }
            Self::MessageSquare => {
                r#"<path d="M22 17a2 2 0 0 1-2 2H6.828a2 2 0 0 0-1.414.586l-2.202 2.202A.71.71 0 0 1 2 21.286V5a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2z" />"#
            }
            Self::Bot => {
                r#"<path d="M12 8V4H8" /><rect width="16" height="12" x="4" y="8" rx="2" /><path d="M2 14h2" /><path d="M20 14h2" /><path d="M15 13v2" /><path d="M9 13v2" />"#
            }
            Self::Send => {
                r#"<path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z" /><path d="m21.854 2.147-10.94 10.939" />"#
            }
            Self::ListTree => {
                r#"<path d="M8 5h13" /><path d="M13 12h8" /><path d="M13 19h8" /><path d="M3 10a2 2 0 0 0 2 2h3" /><path d="M3 5v12a2 2 0 0 0 2 2h3" />"#
            }
            Self::Flag => {
                r#"<path d="M4 22V4a1 1 0 0 1 .4-.8A6 6 0 0 1 8 2c3 0 5 2 7.333 2q2 0 3.067-.8A1 1 0 0 1 20 4v10a1 1 0 0 1-.4.8A6 6 0 0 1 16 16c-3 0-5-2-8-2a6 6 0 0 0-4 1.528" />"#
            }
            Self::Sparkle => {
                r#"<path d="M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z" />"#
            }
            Self::Zap => {
                r#"<path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z" />"#
            }
            Self::ShieldAlert => {
                r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" /><path d="M12 8v4" /><path d="M12 16h.01" />"#
            }
        }
    }

    /// Complete SVG document for GPUI's `svg().data(...)` renderer.
    pub fn svg(self) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="lucide lucide-{}" aria-hidden="true">{}</svg>"#,
            self.name(),
            self.body()
        )
    }
}

/// Render one Lucide icon at the shared 16px display size.
pub fn icon(icon: Icon) -> Svg {
    icon_sized(icon, px(ICON_SIZE))
}

/// Render one Lucide icon at an explicit display size.
///
/// Prefer [`icon`] (16 px) for buttons, rows and inline text. Only glyphs inside a
/// smaller fixed box (such as a 16 px checkbox) should pass a smaller size so the
/// stroke never clips.
pub fn icon_sized(icon: Icon, size: Pixels) -> Svg {
    let source = icon.svg();
    svg().data(source.as_bytes()).size(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_a_24_grid_lucide_svg() {
        let all = [
            Icon::PanelLeftClose,
            Icon::PanelLeftOpen,
            Icon::PanelRight,
            Icon::Plus,
            Icon::Search,
            Icon::Folder,
            Icon::Box,
            Icon::Blocks,
            Icon::Sparkles,
            Icon::Workflow,
            Icon::Settings,
            Icon::Moon,
            Icon::Sun,
            Icon::Info,
            Icon::ChevronDown,
            Icon::ArrowUp,
            Icon::X,
            Icon::ArrowLeft,
            Icon::SlidersHorizontal,
            Icon::Palette,
            Icon::Cpu,
            Icon::Shield,
            Icon::FileText,
            Icon::Plug,
            Icon::Monitor,
            Icon::Keyboard,
            Icon::CircleHelp,
            Icon::Minus,
            Icon::Square,
            Icon::Copy,
            Icon::Bell,
            Icon::BellRing,
            Icon::BellOff,
            Icon::Paperclip,
            Icon::Pin,
            Icon::PinOff,
            Icon::MoreHorizontal,
            Icon::RefreshCw,
            Icon::Archive,
            Icon::ArchiveRestore,
            Icon::GitFork,
            Icon::FolderOpen,
            Icon::Download,
            Icon::ArrowRightLeft,
            Icon::MessageSquarePlus,
            Icon::Target,
            Icon::Gauge,
            Icon::CircleCheck,
            Icon::CircleAlert,
            Icon::CircleX,
            Icon::LoaderCircle,
            Icon::History,
            Icon::Undo2,
            Icon::RotateCcw,
            Icon::FilePlus,
            Icon::FileCode,
            Icon::Terminal,
            Icon::Brain,
            Icon::Wrench,
            Icon::ChevronRight,
            Icon::ChevronUp,
            Icon::Check,
            Icon::ExternalLink,
            Icon::Globe,
            Icon::CirclePause,
            Icon::CirclePlay,
            Icon::Play,
            Icon::SquarePen,
            Icon::FolderTree,
            Icon::Paintbrush,
            Icon::Volume2,
            Icon::MessageSquare,
            Icon::Bot,
            Icon::Send,
            Icon::ListTree,
            Icon::Flag,
            Icon::Sparkle,
            Icon::Zap,
            Icon::ShieldAlert,
        ];
        for icon in all {
            let svg = icon.svg();
            assert!(svg.contains("viewBox=\"0 0 24 24\""), "{}", icon.name());
            assert!(svg.contains("stroke-width=\"2\""), "{}", icon.name());
            assert!(svg.contains("stroke-linecap=\"round\""), "{}", icon.name());
            assert!(svg.contains("lucide-"), "{}", icon.name());
            assert!(!icon.body().is_empty(), "{}", icon.name());
        }
    }

    #[test]
    fn icon_source_and_license_are_declared() {
        assert!(LUCIDE_SOURCE.contains("lucide-icons/lucide"));
        assert_eq!(LUCIDE_LICENSE, "ISC");
        assert_eq!(LUCIDE_GRID, 24);
        assert_eq!(ICON_SIZE, 16.0);
        assert_eq!(ICON_SIZE_SMALL, 12.0);
        // Both constructors build a Lucide element without needing a window.
        let _base = icon(Icon::Check);
        let _small = icon_sized(Icon::Check, px(ICON_SIZE_SMALL));
    }
}
