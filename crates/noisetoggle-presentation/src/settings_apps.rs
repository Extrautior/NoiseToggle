//! Layout specification for the redesigned App rules settings page.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub at: Point,
    pub size: Size,
}

const fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect {
        at: Point { x, y },
        size: Size { w, h },
    }
}

/// Page-local card surfaces painted by the Settings shell.
pub(crate) const CARDS: &[Rect] = &[
    AppsPageGeometry::AUTO_SWITCH_CARD,
    AppsPageGeometry::RULES_CARD,
];

/// Page-local rules separating the saved-list controls from the rule editor.
pub(crate) const DIVIDERS: &[Rect] = &[AppsPageGeometry::DIVIDER];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidgetId {
    AutoSwitchTitle,
    AutoSwitchHint,
    AutoSwitchToggle,
    RulesTitle,
    RuleList,
    EditButton,
    RemoveButton,
    RunningButton,
    ScanButton,
    Divider,
    ProcessLabel,
    ProcessBox,
    ActionLabel,
    ActionBox,
    UpdateButton,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidgetSpec {
    pub id: WidgetId,
    pub rect: Rect,
}

pub struct AppsPageGeometry;

impl AppsPageGeometry {
    pub const TITLE: &'static str = "App rules";
    pub const SUBTITLE: &'static str =
        "Switch Broadcast and Krisp automatically for selected apps.";
    pub const AUTO_SWITCH_CARD: Rect = r(28, 172, 714, 60);
    pub(crate) const AUTO_SWITCH_TITLE_BOUNDS: Rect = r(52, 182, 360, 20);
    pub(crate) const AUTO_SWITCH_HINT_BOUNDS: Rect = r(52, 204, 570, 18);
    pub(crate) const AUTO_SWITCH_TOGGLE_BOUNDS: Rect = r(672, 189, 46, 26);
    pub const RULES_CARD: Rect = r(28, 248, 714, 320);
    pub const DIVIDER: Rect = r(52, 470, 658, 1);

    /// Retained for callers that refer to the former single card. The page now
    /// uses separate automatic-switching and saved-rules surfaces.
    pub const CARD: Rect = Self::RULES_CARD;

    pub const AUTO_SWITCH_TITLE: &'static str = "Automatic switching";
    pub const AUTO_SWITCH_HINT: &'static str =
        "Apply a saved audio mode while a matching process is running.";

    pub const EDIT_LABEL: &'static str = "Edit";
    pub const REMOVE_LABEL: &'static str = "Remove";
    pub const RUNNING_LABEL: &'static str = "Add running app";
    pub const SCAN_LABEL: &'static str = "Scan installed apps";
    pub const UPDATE_LABEL: &'static str = "Add or update";
    pub const RULES_TITLE: &'static str = "Saved rules";
    pub const EMPTY_RULES: &'static str =
        "No saved rules yet\nAdd an app below or scan for installed apps.";

    pub const PROCESS_LABEL: &'static str = "Process";
    pub const PROCESS_PLACEHOLDER: &'static str = "cs2.exe";
    pub const ACTION_LABEL: &'static str = "Action";

    pub const ACTION_ITEMS: [&'static str; 4] = [
        "Broadcast off, Krisp on",
        "Broadcast on, Krisp off",
        "Broadcast off, Krisp off",
        "Broadcast on, Krisp on",
    ];
    pub const ACTION_DEFAULT_INDEX: usize = 0;

    pub const WIDGETS: [WidgetSpec; 15] = [
        WidgetSpec {
            id: WidgetId::AutoSwitchTitle,
            rect: Self::AUTO_SWITCH_TITLE_BOUNDS,
        },
        WidgetSpec {
            id: WidgetId::AutoSwitchHint,
            rect: Self::AUTO_SWITCH_HINT_BOUNDS,
        },
        WidgetSpec {
            id: WidgetId::AutoSwitchToggle,
            rect: Self::AUTO_SWITCH_TOGGLE_BOUNDS,
        },
        WidgetSpec {
            id: WidgetId::RulesTitle,
            rect: r(52, 272, 300, 22),
        },
        WidgetSpec {
            id: WidgetId::RuleList,
            rect: r(52, 300, 472, 166),
        },
        WidgetSpec {
            id: WidgetId::EditButton,
            rect: r(544, 300, 166, 30),
        },
        WidgetSpec {
            id: WidgetId::RemoveButton,
            rect: r(544, 338, 166, 30),
        },
        WidgetSpec {
            id: WidgetId::RunningButton,
            rect: r(544, 376, 166, 30),
        },
        WidgetSpec {
            id: WidgetId::ScanButton,
            rect: r(544, 414, 166, 30),
        },
        WidgetSpec {
            id: WidgetId::Divider,
            rect: Self::DIVIDER,
        },
        WidgetSpec {
            id: WidgetId::ProcessLabel,
            rect: r(52, 478, 200, 18),
        },
        WidgetSpec {
            id: WidgetId::ProcessBox,
            rect: r(52, 502, 200, 36),
        },
        WidgetSpec {
            id: WidgetId::ActionLabel,
            rect: r(260, 478, 276, 18),
        },
        WidgetSpec {
            id: WidgetId::ActionBox,
            rect: r(260, 502, 276, 36),
        },
        WidgetSpec {
            id: WidgetId::UpdateButton,
            rect: r(544, 502, 166, 36),
        },
    ];
}

/// Data-only readonly mapping of persisted state into the page view.
/// No mutation: the caller owns all settings writes.
#[derive(Clone, Copy, Debug)]
pub struct AppsPageView<'a> {
    pub auto_switch_checked: bool,
    pub rule_rows: &'a [&'a str],
    pub selected_rule_index: Option<usize>,
    pub process_text: &'a str,
    pub action_items: &'static [&'static str; 4],
    pub selected_action_index: usize,
}

impl<'a> AppsPageView<'a> {
    pub fn new(
        auto_switch_for_games: bool,
        rule_rows: &'a [&'a str],
        selected_rule_index: Option<usize>,
        process_text: &'a str,
    ) -> Self {
        Self {
            auto_switch_checked: auto_switch_for_games,
            rule_rows,
            selected_rule_index,
            process_text,
            action_items: &AppsPageGeometry::ACTION_ITEMS,
            selected_action_index: AppsPageGeometry::ACTION_DEFAULT_INDEX,
        }
    }
}
