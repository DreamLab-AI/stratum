//! Combine rows of several tables into one design recommendation.
//!
//! The method follows the design-system generator of the project the tables
//! come from (`design_system.py` and `reasoning_contract.py` at the commit in
//! `data/SOURCE`, MIT): find the product type, take that type's row of the
//! rules table, apply its decision rules to the query, and choose a style, a
//! palette, a font pairing and a page pattern that agree on light or dark.
//! `NOTICE` lists what follows that generator, what differs and what is left
//! out. Every search here is this command's own ranking, not that script's.

use crate::{rank, search, tables, Rows};
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;

/// The colour roles of a palette: the label printed, the column of the
/// colour table, and the CSS custom property.
pub const ROLES: &[(&str, &str, &str)] = &[
    ("Primary", "Primary", "--color-primary"),
    ("On Primary", "On Primary", "--color-on-primary"),
    ("Secondary", "Secondary", "--color-secondary"),
    ("On Secondary", "On Secondary", "--color-on-secondary"),
    ("Accent/CTA", "Accent", "--color-accent"),
    ("On Accent/CTA", "On Accent", "--color-on-accent"),
    ("Background", "Background", "--color-background"),
    ("Foreground", "Foreground", "--color-foreground"),
    ("Card", "Card", "--color-card"),
    (
        "Card Foreground",
        "Card Foreground",
        "--color-card-foreground",
    ),
    ("Muted", "Muted", "--color-muted"),
    (
        "Muted Foreground",
        "Muted Foreground",
        "--color-muted-foreground",
    ),
    ("Border", "Border", "--color-border"),
    ("Destructive", "Destructive", "--color-destructive"),
    ("On Destructive", "On Destructive", "--color-on-destructive"),
    ("Ring", "Ring", "--color-ring"),
];

/// The query words that switch on each condition of a decision rule.
const SIGNALS: &[(&str, &[&str])] = &[
    ("if_booking", &["booking", "appointment", "calendar"]),
    ("if_boutique", &["boutique"]),
    ("if_casual", &["casual", "playful"]),
    ("if_checkout", &["checkout", "payment", "purchase"]),
    ("if_children", &["child", "children", "kids"]),
    (
        "if_collaboration",
        &["collaboration", "multiplayer", "co-edit"],
    ),
    ("if_competitive", &["competitive", "leaderboard"]),
    (
        "if_content_focused",
        &["content", "article", "reading", "documentation"],
    ),
    (
        "if_conversion_focused",
        &["conversion", "sales", "signup", "purchase"],
    ),
    ("if_creative_field", &["creative", "artist", "portfolio"]),
    ("if_crop_focused", &["crop", "farm", "agriculture"]),
    ("if_dashboard", &["dashboard", "operations", "monitoring"]),
    (
        "if_data_heavy",
        &["data heavy", "data-heavy", "analytics", "large dataset"],
    ),
    ("if_delivery", &["delivery", "courier", "shipping"]),
    (
        "if_discovery_focused",
        &["discover", "discovery", "browse", "directory"],
    ),
    (
        "if_engagement_metric",
        &["engagement", "retention", "contribution"],
    ),
    (
        "if_experience_focused",
        &["experience", "immersive", "journey"],
    ),
    ("if_gamification", &["gamification", "badges", "streak"]),
    ("if_health", &["health", "medical", "patient"]),
    ("if_hero_needed", &["hero", "showcase", "launch"]),
    (
        "if_large_dataset",
        &["large dataset", "thousands", "millions"],
    ),
    ("if_light_mode_needed", &["light mode", "light theme"]),
    (
        "if_low_performance",
        &["low performance", "low-end", "slow device"],
    ),
    ("if_luxury", &["luxury", "premium", "high-end"]),
    ("if_medication", &["medication", "medicine", "prescription"]),
    ("if_meditation", &["meditation", "breathing", "mindfulness"]),
    (
        "if_minimal_portfolio",
        &["minimal portfolio", "simple portfolio"],
    ),
    (
        "if_mobile",
        &["mobile", "phone", "tablet", "ios", "android"],
    ),
    (
        "if_personalized",
        &["personalized", "personalised", "recommendation"],
    ),
    (
        "if_pre_launch",
        &["pre-launch", "prelaunch", "coming soon", "waitlist"],
    ),
    (
        "if_salary_focused",
        &["salary", "compensation", "pay range"],
    ),
    (
        "if_team_collaboration",
        &["team collaboration", "team workspace"],
    ),
    (
        "if_trust_needed",
        &["trust", "secure", "verified", "authority"],
    ),
    (
        "if_ux_focused",
        &["ux", "usability", "accessibility", "accessible"],
    ),
    (
        "if_video_ready",
        &["video ready", "product video", "demo video"],
    ),
];

/// Query phrases that mean an internal tool: a dense application, not a
/// marketing page.
const INTERNAL_TOOL: &[&str] = &[
    "admin",
    "back-office",
    "back office",
    "backoffice",
    "operations",
    "dispatch",
    "erp",
    "internal tool",
    "console",
    "workbench",
    "control panel",
];
/// Query phrases that mean a marketing page even when a tool is named.
const LANDING_QUERY: &[&str] = &[
    "landing",
    "landing page",
    "marketing",
    "homepage",
    "home page",
    "waitlist",
    "coming soon",
];
/// What marks a style as relying on blur, which dense tables do not suit.
const BLUR_HEAVY: &[&str] = &[
    "glassmorphism",
    "liquid glass",
    "spatial ui",
    "frosted glass",
    "backdrop blur",
    "backdrop-blur",
    "optical glass",
];
/// Styles tried, in order, after a product's own for an internal tool.
const DENSE_STYLES: &[&str] = &[
    "Data-Dense Dashboard",
    "Flat Design",
    "Minimalism & Swiss Style",
    "Real-Time Monitoring",
];
/// What marks a page pattern as a marketing structure.
const LANDING_PATTERN: &[&str] = &[
    "landing",
    "hero",
    "cta",
    "conversion",
    "funnel",
    "waitlist",
    "lead magnet",
    "webinar",
    "pricing",
];
/// How a style's light and dark columns say that it is dark first.
const DARK_PRIMARY: &[&str] = &[
    "dark mode primary",
    "dark primary",
    "dark-only",
    "dark only",
    "dark preferred",
    "dark focused",
    "dark-first",
    "dark rich",
    "light mode only as exception",
];
/// Query phrases that ask for a dark theme.
const DARK_QUERY: &[&str] = &[
    "dark mode",
    "dark theme",
    "dark ui",
    "dark-mode",
    "darkmode",
    "night mode",
    "midnight",
    "oled",
    "amoled",
];
/// Clauses of a rule's "avoid" list that a dark result contradicts.
const DARK_ADVICE: &[&str] = &["dark mode", "dark modes", "dark theme"];
/// Clauses of a rule's "avoid" list that a light request contradicts.
const LIGHT_ADVICE: &[&str] = &["light mode", "light mode default", "light mode by default"];
/// A background below this relative luminance is a dark surface.
const DARK_LUMINANCE: f64 = 0.18;
/// The style used when nothing else can be chosen.
const FALLBACK_STYLE: &str = "minimalism-and-swiss-style";

/// Scores at or under which a search is not taken as a match, and for the
/// page patterns the share of the query's words the table must hold. They
/// are the source script's (`_DOMAIN_SCORE_FLOORS` and `min_coverage` in
/// `core.py`); a table not listed has no floor. A weak product match is
/// worse than none: every other choice follows from the product type.
const FLOORS: &[(&str, f64, f64)] = &[
    ("product", 6.0, 0.0),
    ("style", 4.3, 0.0),
    ("landing", 4.0, 0.5),
];

/// The columns of a style row that the source script hands to its
/// selection step, whose last test looks for a word anywhere in the row
/// as that script prints it: column names and values together.
const STYLE_SHOWN: &[&str] = &[
    "Style ID",
    "Style Category",
    "Aliases",
    "Status",
    "Parent Style ID",
    "Preferred Mode",
    "Type",
    "Keywords",
    "Primary Colors",
    "Effects & Animation",
    "Best For",
    "Light Mode ✓",
    "Dark Mode ✓",
    "Performance",
    "Accessibility",
    "Framework Compatibility",
    "Complexity",
    "AI Prompt Keywords",
    "CSS/Technical Keywords",
    "Implementation Checklist",
    "Design System Variables",
    "rtl_level",
];

/// One row of a table, by column name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    fields: Vec<(String, String)>,
}

impl Record {
    fn of(rows: &Rows, position: usize) -> Self {
        Self {
            fields: rows
                .header
                .iter()
                .cloned()
                .zip(rows.rows[position].iter().cloned())
                .collect(),
        }
    }

    /// A field, or nothing when the row has no such column.
    pub fn get(&self, name: &str) -> &str {
        self.fields
            .iter()
            .find(|(column, _)| column == name)
            .map_or("", |(_, value)| value)
    }

    fn set(&mut self, name: &str, value: &str) {
        match self.fields.iter_mut().find(|(column, _)| column == name) {
            Some(field) => value.clone_into(&mut field.1),
            None => self.fields.push((name.to_owned(), value.to_owned())),
        }
    }
}

/// Light or dark, for the whole recommendation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Light surfaces.
    Light,
    /// Dark surfaces.
    Dark,
}

impl Mode {
    /// The word printed for it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Where one part of a recommendation was taken from.
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    /// What it decided: `product`, `rules`, `style` and so on.
    pub part: &'static str,
    /// The table's file under `data/`.
    pub file: &'static str,
    /// The row's own number, its `No` column.
    pub row: String,
    /// The row's name in its table.
    pub name: String,
}

/// The page pattern of a recommendation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pattern {
    /// Its name.
    pub name: String,
    /// Its sections, in order, separated by ` > `.
    pub sections: String,
    /// Where the main call to action goes.
    pub cta_placement: String,
    /// How colour is used across the sections.
    pub color_strategy: String,
    /// What the pattern optimises.
    pub conversion: String,
    /// Whether it is the fixed application layout that replaces a marketing
    /// pattern for an internal tool, and not a row of the landing table.
    pub app_shell: bool,
}

/// A design recommendation for one query.
#[derive(Clone, Debug, PartialEq)]
pub struct Design {
    /// The query, as given.
    pub query: String,
    /// The name in the heading.
    pub project: String,
    /// The product type the query matched.
    pub category: String,
    /// Light or dark.
    pub mode: Mode,
    /// The page pattern.
    pub pattern: Pattern,
    /// The style's row.
    pub style: Record,
    /// The palette's row, with any derived surfaces already in it.
    pub palette: Record,
    /// `dark` or `light` when the palette's surfaces were replaced to agree
    /// with the mode.
    pub palette_derived: Option<&'static str>,
    /// The font pairing's row, when one matched.
    pub typography: Option<Record>,
    /// The mood of the type, from the pairing or else from the rule.
    pub typography_mood: String,
    /// Effects, from the style or else from the rule.
    pub effects: String,
    /// What to avoid, clauses separated by ` + `.
    pub anti_patterns: String,
    /// The rule's severity.
    pub severity: String,
    /// The decision rules the query switched on, with their actions.
    pub activated: Vec<(String, Vec<String>)>,
    /// The constraints those rules added.
    pub constraints: Vec<String>,
    /// The rows used.
    pub origins: Vec<Origin>,
}

/// What `generate` found.
pub enum Outcome {
    /// A recommendation.
    Made(Box<Design>),
    /// No product type matches the query, or none matches it well enough
    /// to build on.
    NoProduct {
        /// How many product rows were searched.
        searched: usize,
        /// The query words the product table does not hold.
        unknown: Vec<String>,
        /// The best row and its score, when it was at or under the floor.
        nearest: Option<(String, f64)>,
    },
}

/// The notes for one page, to be read over the master file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageNotes {
    /// The kind of page, guessed from its name and the query.
    pub page_type: String,
    /// Layout notes, in the order they were found.
    pub layout: Vec<(String, String)>,
    /// Spacing notes.
    pub spacing: Vec<(String, String)>,
    /// Colour notes.
    pub colors: Vec<(String, String)>,
    /// What to avoid in components.
    pub components: Vec<String>,
    /// Recommendations.
    pub recommendations: Vec<String>,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// How far a phrase must reach to count as found.
#[derive(Clone, Copy)]
enum Reach {
    /// It only has to start a word.
    Start,
    /// It must be whole words.
    Whole,
    /// Whole words, or those words with an `s` after them.
    WholeOrPlural,
}

/// Whether `phrase` is in `text`, starting at the start of a word. Both are
/// expected in lower case.
fn occurs(text: &str, phrase: &str, reach: Reach) -> bool {
    text.match_indices(phrase).any(|(start, _)| {
        if text[..start].chars().next_back().is_some_and(is_word) {
            return false;
        }
        let rest = &text[start + phrase.len()..];
        let ends = |rest: &str| !rest.chars().next().is_some_and(is_word);
        match reach {
            Reach::Start => true,
            Reach::Whole => ends(rest),
            Reach::WholeOrPlural => ends(rest) || rest.strip_prefix('s').is_some_and(ends),
        }
    })
}

fn any_whole(text: &str, phrases: &[&str]) -> bool {
    phrases
        .iter()
        .any(|phrase| occurs(text, phrase, Reach::Whole))
}

/// A request about the theme found in a query: "dark mode", "light theme",
/// "without dark mode".
struct Theme {
    start: usize,
    end: usize,
    negated: bool,
    light: bool,
}

/// Find the theme requests in a lower-case query, left to right.
fn themes(text: &str) -> Vec<Theme> {
    let mut tokens: Vec<(usize, usize)> = Vec::new();
    let mut open = None;
    for (at, c) in text.char_indices() {
        match (is_word(c), open) {
            (true, None) => open = Some(at),
            (false, Some(start)) => {
                tokens.push((start, at));
                open = None;
            }
            _ => {}
        }
    }
    if let Some(start) = open {
        tokens.push((start, text.len()));
    }
    let word = |i: usize| &text[tokens[i].0..tokens[i].1];
    // The text between a token and the next: only spaces, or spaces and
    // hyphens.
    let spaced = |i: usize| {
        let gap = &text[tokens[i].1..tokens[i + 1].0];
        !gap.is_empty() && gap.chars().all(char::is_whitespace)
    };
    let joined = |i: usize| {
        let gap = &text[tokens[i].1..tokens[i + 1].0];
        !gap.is_empty() && gap.chars().all(|c| c.is_whitespace() || c == '-')
    };
    const KINDS: &[&str] = &["mode", "modes", "theme", "themes", "ui"];
    const DARK_WORDS: &[&str] = &["darkmode", "darkmodes", "darktheme", "darkthemes", "darkui"];
    // A theme phrase that starts at token `i`: its last token, and whether
    // it asks for light.
    let theme_at = |i: usize| -> Option<(usize, bool)> {
        if i >= tokens.len() {
            return None;
        }
        if DARK_WORDS.contains(&word(i)) {
            return Some((i, false));
        }
        if i + 1 >= tokens.len() {
            return None;
        }
        let next = word(i + 1);
        match word(i) {
            "light" if joined(i) && KINDS.contains(&next) => Some((i + 1, true)),
            "dark" if joined(i) && KINDS.contains(&next) => Some((i + 1, false)),
            "night" if spaced(i) && next == "mode" => Some((i + 1, false)),
            _ => None,
        }
    };
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let mut matched = None;
        if ["no", "not", "without", "avoid"].contains(&word(i)) && i + 1 < tokens.len() && spaced(i)
        {
            if ["use", "using", "a"].contains(&word(i + 1)) && i + 2 < tokens.len() && spaced(i + 1)
            {
                matched = theme_at(i + 2).map(|(last, light)| (last, true, light));
            }
            if matched.is_none() {
                matched = theme_at(i + 1).map(|(last, light)| (last, true, light));
            }
        }
        if matched.is_none() {
            matched = theme_at(i).map(|(last, light)| (last, false, light));
        }
        match matched {
            Some((last, negated, light)) => {
                found.push(Theme {
                    start: tokens[i].0,
                    end: tokens[last].1,
                    negated,
                    light,
                });
                i = last + 1;
            }
            None => i += 1,
        }
    }
    found
}

/// Whether the best row of a search is a match by the table's floor.
fn clears_floor(name: &str, terms: &[String], found: &crate::Found) -> bool {
    let Some(&(_, floor, coverage)) = FLOORS.iter().find(|(table, ..)| *table == name) else {
        return true;
    };
    let top = found
        .hits
        .first()
        .and_then(|&(_, score)| score)
        .unwrap_or(0.0);
    let distinct: std::collections::BTreeSet<&String> = terms.iter().collect();
    let held = distinct.len().saturating_sub(found.unknown.len());
    top > floor && held as f64 / distinct.len().max(1) as f64 >= coverage
}

/// The text with the chosen theme requests taken out.
fn without(text: &str, themes: &[Theme], drop: impl Fn(&Theme) -> bool) -> String {
    let mut kept = String::new();
    let mut from = 0;
    for theme in themes.iter().filter(|theme| drop(theme)) {
        kept.push_str(&text[from..theme.start]);
        kept.push(' ');
        from = theme.end;
    }
    kept.push_str(&text[from..]);
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a lower-case query asks for a dark theme. "Without dark mode"
/// does not.
fn wants_dark(lowered: &str) -> bool {
    let stripped = without(lowered, &themes(lowered), |theme| {
        theme.negated && !theme.light
    });
    DARK_QUERY
        .iter()
        .any(|marker| occurs(&stripped, marker, Reach::Start))
}

/// Whether a lower-case query describes an internal tool.
fn wants_app_shell(lowered: &str) -> bool {
    !any_whole(lowered, LANDING_QUERY) && any_whole(lowered, INTERNAL_TOOL)
}

fn is_blur_heavy(style: &Record) -> bool {
    let text = [
        "Style Category",
        "Style ID",
        "Keywords",
        "Effects & Animation",
    ]
    .map(|column| style.get(column))
    .join(" ")
    .to_lowercase();
    BLUR_HEAVY.iter().any(|marker| text.contains(marker))
}

fn is_dark_primary(style: &Record) -> bool {
    let preferred = style.get("Preferred Mode").trim().to_lowercase();
    if preferred == "dark" || preferred == "light" {
        return preferred == "dark";
    }
    let (light, dark) = (style.get("Light Mode ✓"), style.get("Dark Mode ✓"));
    if light == "not-recommended" && dark == "supported" {
        return true;
    }
    let declared = format!("{light} {dark}").to_lowercase();
    DARK_PRIMARY.iter().any(|marker| declared.contains(marker))
}

fn suits_light(style: &Record) -> bool {
    !is_dark_primary(style) && style.get("Light Mode ✓") != "not-recommended"
}

/// WCAG relative luminance of `#RGB` or `#RRGGBB`.
fn luminance(colour: &str) -> Option<f64> {
    let digits = colour.trim().trim_start_matches('#');
    let wide: String = match digits.len() {
        3 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 => digits.to_owned(),
        _ => return None,
    };
    if !wide.is_ascii() {
        return None;
    }
    let mut linear = [0.0; 3];
    for (channel, value) in linear.iter_mut().enumerate() {
        let level = u8::from_str_radix(&wide[channel * 2..channel * 2 + 2], 16).ok()?;
        let level = f64::from(level) / 255.0;
        *value = if level <= 0.04045 {
            level / 12.92
        } else {
            ((level + 0.055) / 1.055).powf(2.4)
        };
    }
    Some(0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2])
}

/// WCAG contrast ratio of two colours.
pub fn contrast(first: &str, second: &str) -> Option<f64> {
    let (first, second) = (luminance(first)?, luminance(second)?);
    Some((first.max(second) + 0.05) / (first.min(second) + 0.05))
}

fn is_dark_palette(palette: &Record) -> bool {
    luminance(palette.get("Background")).is_some_and(|value| value < DARK_LUMINANCE)
}

/// Keep the product's colours and replace the surfaces with dark ones.
fn dark_palette(palette: &Record) -> Record {
    let background = "#0F172A";
    let ring = ["Ring", "Accent", "Primary"]
        .map(|role| palette.get(role))
        .into_iter()
        .find(|colour| contrast(colour, background).is_some_and(|ratio| ratio >= 3.0))
        .unwrap_or("#60A5FA")
        .to_owned();
    let mut derived = palette.clone();
    for (role, colour) in [
        ("Background", background),
        ("Foreground", "#F8FAFC"),
        ("Card", "#111827"),
        ("Card Foreground", "#F8FAFC"),
        ("Muted", "#1E293B"),
        ("Muted Foreground", "#CBD5E1"),
        ("Border", "#334155"),
        ("Ring", &ring),
    ] {
        derived.set(role, colour);
    }
    derived
}

/// Keep the product's colours and replace the surfaces with light ones.
fn light_palette(palette: &Record) -> Record {
    let mut derived = palette.clone();
    for (role, colour) in [
        ("Background", "#F8FAFC"),
        ("Foreground", "#0F172A"),
        ("Card", "#FFFFFF"),
        ("Card Foreground", "#0F172A"),
        ("Muted", "#E2E8F0"),
        ("Muted Foreground", "#334155"),
        ("Border", "#CBD5E1"),
        ("Ring", "#2563EB"),
        (
            "Notes",
            "Light surfaces with the product palette's accent colors",
        ),
    ] {
        derived.set(role, colour);
    }
    derived
}

/// Choose among ranked palettes the one that agrees with the mode. The
/// product type's own palette wins; its surfaces are replaced when they
/// disagree with the mode.
fn choose_palette(
    palettes: &[Record],
    mode: Mode,
    category: &str,
    explicit_light: bool,
) -> (Record, Option<&'static str>) {
    let own = palettes
        .iter()
        .find(|palette| palette.get("Product Type") == category);
    if explicit_light {
        let palette = own
            .or_else(|| palettes.iter().find(|palette| !is_dark_palette(palette)))
            .unwrap_or(&palettes[0]);
        return if is_dark_palette(palette) {
            (light_palette(palette), Some("light"))
        } else {
            (palette.clone(), None)
        };
    }
    if let Some(palette) = own {
        return if mode == Mode::Dark && !is_dark_palette(palette) {
            (dark_palette(palette), Some("dark"))
        } else {
            (palette.clone(), None)
        };
    }
    let dark = (mode == Mode::Dark)
        .then(|| palettes.iter().find(|palette| is_dark_palette(palette)))
        .flatten();
    (dark.unwrap_or(&palettes[0]).clone(), None)
}

/// Drop the advice that contradicts the mode chosen.
fn fitting_advice(advice: &str, mode: Mode, explicit_light: bool) -> String {
    let clauses = advice
        .split('+')
        .map(str::trim)
        .filter(|clause| !clause.is_empty());
    let kept: Vec<&str> = if explicit_light {
        clauses
            .filter(|clause| !LIGHT_ADVICE.contains(&clause.to_lowercase().as_str()))
            .collect()
    } else if mode == Mode::Dark {
        clauses
            .filter(|clause| {
                let clause = clause.to_lowercase();
                !DARK_ADVICE.iter().any(|marker| clause.contains(marker))
            })
            .collect()
    } else {
        return advice.to_owned();
    };
    kept.join(" + ")
}

/// The decision rules of one row: each condition with its actions, in the
/// order the row gives them.
pub type Rules = Vec<(String, Vec<String>)>;

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// Read a row's decision rules. The grammar is closed: a known condition,
/// and actions that add a constraint, name a style, name a pattern or set
/// the mode. Nothing in a rule is run.
pub fn decision_rules(raw: &str) -> Result<Rules> {
    let raw = if raw.trim().is_empty() { "{}" } else { raw };
    let Value::Object(object) = serde_json::from_str(raw).context("decision rules are not JSON")?
    else {
        bail!("decision rules are not a JSON object");
    };
    let mut rules = Vec::new();
    for (condition, actions) in object {
        ensure!(
            condition == "must_have" || SIGNALS.iter().any(|(name, _)| *name == condition),
            "unknown decision-rule condition {condition}"
        );
        let Value::Array(actions) = actions else {
            bail!("{condition} does not map to a list of actions");
        };
        ensure!(!actions.is_empty(), "{condition} has no action");
        let mut listed = Vec::new();
        for action in actions {
            let Value::String(action) = action else {
                bail!("an action of {condition} is not text");
            };
            let valid = match action.split_once(':') {
                Some(("constraint" | "style", value)) => is_token(value),
                Some(("pattern", value)) => !value.trim().is_empty(),
                Some(("mode", value)) => value == "dark" || value == "light",
                _ => false,
            };
            ensure!(valid, "unknown decision-rule action {action}");
            ensure!(!listed.contains(&action), "{condition} repeats {action}");
            listed.push(action);
        }
        rules.push((condition, listed));
    }
    Ok(rules)
}

/// What a row's decision rules change for one query.
#[derive(Debug, Default, PartialEq)]
struct Applied {
    activated: Rules,
    style_ids: Vec<String>,
    constraints: Vec<String>,
    pattern: Option<String>,
    mode: Option<Mode>,
}

fn apply(rules: &Rules, lowered: &str) -> Applied {
    let mut applied = Applied::default();
    for (condition, actions) in rules {
        let active = condition == "must_have"
            || SIGNALS
                .iter()
                .find(|(name, _)| name == condition)
                .is_some_and(|(_, signals)| any_whole(lowered, signals));
        if !active {
            continue;
        }
        applied.activated.push((condition.clone(), actions.clone()));
        for action in actions {
            match action.split_once(':') {
                Some(("style", value)) if !applied.style_ids.iter().any(|id| id == value) => {
                    applied.style_ids.push(value.to_owned());
                }
                Some(("constraint", value))
                    if !applied.constraints.iter().any(|kept| kept == value) =>
                {
                    applied.constraints.push(value.to_owned());
                }
                Some(("pattern", value)) => applied.pattern = Some(value.to_owned()),
                Some(("mode", "dark")) => applied.mode = Some(Mode::Dark),
                Some(("mode", "light")) => applied.mode = Some(Mode::Light),
                _ => {}
            }
        }
    }
    applied
}

/// The kinds of page, each with the words that give it away, in the order
/// they are tried.
const PAGE_TYPES: &[(&[&str], &str)] = &[
    (
        &[
            "dashboard",
            "admin",
            "analytics",
            "data",
            "metrics",
            "stats",
            "monitor",
            "overview",
        ],
        "Dashboard / Data View",
    ),
    (
        &[
            "checkout", "payment", "cart", "purchase", "order", "billing",
        ],
        "Checkout / Payment",
    ),
    (
        &["settings", "profile", "account", "preferences", "config"],
        "Settings / Profile",
    ),
    (
        &["landing", "marketing", "homepage", "hero", "home", "promo"],
        "Landing / Marketing",
    ),
    (
        &["login", "signin", "signup", "register", "auth", "password"],
        "Authentication",
    ),
    (
        &["pricing", "plans", "subscription", "tiers", "packages"],
        "Pricing / Plans",
    ),
    (
        &["blog", "article", "post", "news", "content", "story"],
        "Blog / Article",
    ),
    (
        &["product", "item", "detail", "pdp", "shop", "store"],
        "Product Detail",
    ),
    (
        &["search", "results", "browse", "filter", "catalog", "list"],
        "Search Results",
    ),
    (
        &["empty", "404", "error", "not found", "zero"],
        "Empty State",
    ),
];

/// The kind of page a lower-case context describes.
fn page_type(context: &str, style: Option<&Record>) -> &'static str {
    for (words, kind) in PAGE_TYPES {
        if words
            .iter()
            .any(|word| occurs(context, word, Reach::WholeOrPlural))
        {
            return kind;
        }
    }
    if let Some(style) = style {
        let best_for = style.get("Best For").to_lowercase();
        if best_for.contains("dashboard") || best_for.contains("data") {
            return "Dashboard / Data View";
        }
        if best_for.contains("landing") || best_for.contains("marketing") {
            return "Landing / Marketing";
        }
    }
    "General"
}

fn table(name: &str) -> Result<&'static tables::Table> {
    tables::DOMAINS
        .iter()
        .find(|table| table.name == name)
        .with_context(|| format!("no table {name}"))
}

/// The tables a recommendation is made from, parsed once.
pub struct Data {
    product: Rows,
    style: Rows,
    colour: Rows,
    typography: Rows,
    landing: Rows,
    ux: Rows,
    rules: Rows,
    /// Every name a style answers to, lower case, with its row.
    style_names: BTreeMap<String, usize>,
    /// Every name a page pattern answers to, lower case, with its rows.
    landing_names: BTreeMap<String, Vec<usize>>,
}

impl Data {
    /// Parse the embedded tables.
    pub fn load() -> Result<Self> {
        let style = Rows::read(table("style")?)?;
        let landing = Rows::read(table("landing")?)?;
        let mut style_names = BTreeMap::new();
        for (position, row) in style.rows.iter().enumerate() {
            let names = [
                style.value(row, "Style ID"),
                style.value(row, "Style Category"),
            ]
            .into_iter()
            .chain(style.value(row, "Aliases").split('|'));
            for name in names.map(str::trim).filter(|name| !name.is_empty()) {
                style_names.insert(name.to_lowercase(), position);
            }
        }
        let mut landing_names: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (position, row) in landing.rows.iter().enumerate() {
            let names = [
                landing.value(row, "Pattern ID"),
                landing.value(row, "Pattern Name"),
            ]
            .into_iter()
            .chain(landing.value(row, "Aliases").split('|'));
            for name in names.map(str::trim).filter(|name| !name.is_empty()) {
                let rows = landing_names.entry(name.to_lowercase()).or_default();
                if !rows.contains(&position) {
                    rows.push(position);
                }
            }
        }
        Ok(Self {
            product: Rows::read(table("product")?)?,
            colour: Rows::read(table("colour")?)?,
            typography: Rows::read(table("typography")?)?,
            ux: Rows::read(table("ux")?)?,
            rules: Rows::read(&tables::RULES)?,
            style,
            landing,
            style_names,
            landing_names,
        })
    }

    /// The name of every product type, in table order.
    #[cfg(test)]
    pub fn product_types(&self) -> Vec<&str> {
        self.product
            .rows
            .iter()
            .map(|row| self.product.value(row, "Product Type"))
            .collect()
    }

    /// The best active rows of a table for a query, as positions. A query
    /// with no searchable word finds nothing, and so does one whose best
    /// row does not clear the table's floor.
    fn best(&self, name: &str, rows: &Rows, query: &str, most: usize) -> Result<Vec<usize>> {
        let terms = rank::terms(query);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        // A leading space keeps a query from being read as a hex colour.
        let found = search(table(name)?, rows, &format!(" {query}"), false)?;
        if !clears_floor(name, &terms, &found) {
            return Ok(Vec::new());
        }
        Ok(found
            .hits
            .iter()
            .take(most)
            .map(|&(position, _)| position)
            .collect())
    }

    /// The style a name, identifier or alias stands for. A deprecated style
    /// stands for its parent.
    fn style_named(&self, reference: &str) -> Option<usize> {
        let mut position = *self.style_names.get(&reference.trim().to_lowercase())?;
        let mut seen = Vec::new();
        loop {
            let row = &self.style.rows[position];
            if self.style.status(row) != "deprecated" {
                return Some(position);
            }
            let parent = self.style.value(row, "Parent Style ID");
            if parent.is_empty() || seen.contains(&position) {
                return None;
            }
            seen.push(position);
            position = *self.style_names.get(&parent.to_lowercase())?;
        }
    }

    fn style_record(&self, position: usize) -> Record {
        Record::of(&self.style, position)
    }

    /// The style for a recommendation: the first of the priorities that
    /// names a style, or else the candidate that shares most with them.
    fn choose_style(
        &self,
        candidates: &[usize],
        priorities: &[String],
        without_blur: bool,
    ) -> Option<usize> {
        for priority in priorities {
            if let Some(position) = self.style_named(priority) {
                if !(without_blur && is_blur_heavy(&self.style_record(position))) {
                    return Some(position);
                }
            }
        }
        let clear: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&position| !(without_blur && is_blur_heavy(&self.style_record(position))))
            .collect();
        let pool = if clear.is_empty() { candidates } else { &clear };
        let first = *pool.first()?;
        let words = |text: &str| -> Vec<String> {
            text.to_lowercase()
                .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
                .filter(|word| !word.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let mut best = (0, first);
        for &position in pool {
            let record = self.style_record(position);
            let name = words(record.get("Style Category"));
            let keywords = words(record.get("Keywords"));
            let whole = STYLE_SHOWN
                .iter()
                .map(|column| format!("{column} {}", record.get(column)))
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            let mut score = 0;
            for priority in priorities {
                let wanted = words(priority);
                if !wanted.is_empty() && wanted.iter().all(|word| name.contains(word)) {
                    score += 10;
                } else if wanted.iter().any(|word| keywords.contains(word)) {
                    score += 3;
                } else if wanted.iter().any(|word| whole.contains(word.as_str())) {
                    score += 1;
                }
            }
            if score > best.0 {
                best = (score, position);
            }
        }
        Some(best.1)
    }

    /// Build the recommendation for a query that has already been checked.
    pub fn generate(&self, query: &str, project: Option<&str>) -> Result<Outcome> {
        let lowered = query.to_lowercase();
        let requests = themes(&lowered);
        let explicit_light = requests.iter().any(|theme| !theme.negated)
            && requests
                .iter()
                .filter(|theme| !theme.negated)
                .all(|theme| theme.light);
        let search_query = if explicit_light {
            without(&lowered, &requests, |_| true)
        } else {
            without(&lowered, &requests, |theme| theme.negated && !theme.light)
        };
        ensure!(
            !rank::terms(&lowered).is_empty(),
            "the query has no searchable word: use words of two or more letters or digits"
        );
        ensure!(
            !rank::terms(&without(&lowered, &requests, |_| true)).is_empty(),
            "the query has no searchable word besides its theme: name the product"
        );

        // The product type decides which rule applies.
        let found = search(table("product")?, &self.product, &search_query, false)?;
        let cleared = clears_floor("product", &rank::terms(&search_query), &found);
        // A product type's own name is that type, whatever its score and
        // whatever theme is asked for beside it: the floor is for guesses,
        // and a short name can fall under it.
        let bare = without(&lowered, &requests, |_| true);
        let named = self.product.rows.iter().position(|row| {
            self.product
                .value(row, "Product Type")
                .trim()
                .to_lowercase()
                == bare
        });
        let product = match (named, found.hits.first()) {
            (Some(product), _) => product,
            (None, Some(&(product, _))) if cleared => product,
            (None, nearest) => {
                return Ok(Outcome::NoProduct {
                    searched: found.searched,
                    nearest: nearest.map(|&(position, score)| {
                        (
                            self.product
                                .value(&self.product.rows[position], "Product Type")
                                .to_owned(),
                            score.unwrap_or(0.0),
                        )
                    }),
                    unknown: found.unknown,
                })
            }
        };
        let product = Record::of(&self.product, product);
        let category = product.get("Product Type").to_owned();
        let wanted = category.trim().to_lowercase();
        let rule = self
            .rules
            .rows
            .iter()
            .position(|row| self.rules.value(row, "UI_Category").trim().to_lowercase() == wanted)
            .map(|position| Record::of(&self.rules, position))
            .with_context(|| format!("the rules table has no row for {category}"))?;
        let applied = apply(
            &decision_rules(rule.get("Decision_Rules"))
                .with_context(|| format!("rules row {}", rule.get("No")))?,
            &lowered,
        );

        // Styles in the order they are preferred: those the decision rules
        // name, then the rule's own.
        let mut priorities: Vec<String> = applied
            .style_ids
            .iter()
            .map(|id| match self.style_named(id) {
                Some(position) => self
                    .style
                    .value(&self.style.rows[position], "Style Category"),
                None => id,
            })
            .chain(rule.get("Style_Priority").split('+').map(str::trim))
            .map(str::to_owned)
            .collect();
        let dense = wants_app_shell(&lowered);
        if dense {
            priorities.retain(|priority| {
                let style = match self.style_named(priority) {
                    Some(position) => self.style_record(position),
                    None => {
                        let mut named = Record::default();
                        named.set("Style Category", priority);
                        named
                    }
                };
                !is_blur_heavy(&style)
            });
            priorities.extend(DENSE_STYLES.iter().map(|name| (*name).to_owned()));
        }
        if explicit_light {
            priorities.retain(|priority| {
                self.style_named(priority)
                    .is_none_or(|position| suits_light(&self.style_record(position)))
            });
        }

        let pattern_name = applied
            .pattern
            .clone()
            .unwrap_or_else(|| rule.get("Recommended_Pattern").to_owned());
        let constraints = applied
            .constraints
            .iter()
            .map(|constraint| constraint.replace('-', " "))
            .collect::<Vec<_>>()
            .join(" ");
        let resolved_query = [
            search_query.as_str(),
            category.as_str(),
            constraints.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

        // Style.
        let hint = priorities
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        let mut candidates =
            self.best("style", &self.style, &format!("{resolved_query} {hint}"), 3)?;
        if explicit_light {
            candidates.retain(|&position| suits_light(&self.style_record(position)));
        }
        let style = self
            .choose_style(&candidates, &priorities, dense)
            .or_else(|| self.style_named(FALLBACK_STYLE))
            .map(|position| self.style_record(position))
            .context("the style table has no fallback style")?;

        // Light or dark, then a palette that agrees.
        let mode = if explicit_light {
            Mode::Light
        } else if let Some(mode) = applied.mode {
            mode
        } else if wants_dark(&lowered) || is_dark_primary(&style) {
            Mode::Dark
        } else {
            Mode::Light
        };
        let mut palettes: Vec<Record> = self
            .best(
                "colour",
                &self.colour,
                &format!("{} {resolved_query}", rule.get("Color_Mood")),
                5,
            )?
            .into_iter()
            .map(|position| Record::of(&self.colour, position))
            .collect();
        if palettes.is_empty() {
            palettes = self
                .colour
                .rows
                .iter()
                .position(|row| self.colour.value(row, "Product Type") == category)
                .map(|position| Record::of(&self.colour, position))
                .into_iter()
                .collect();
        }
        ensure!(
            !palettes.is_empty(),
            "the colour table has no palette for {category}"
        );
        let (palette, palette_derived) = choose_palette(&palettes, mode, &category, explicit_light);

        // Type.
        let typography = self
            .best(
                "typography",
                &self.typography,
                &format!("{} {resolved_query}", rule.get("Typography_Mood")),
                1,
            )?
            .first()
            .map(|&position| Record::of(&self.typography, position));

        // Page pattern: the row the rule names, or else the best match.
        let named = self.landing_names.get(&pattern_name.to_lowercase());
        let landings: Vec<usize> = match named {
            Some(rows) if rows.len() == 1 => rows.clone(),
            Some(_) => self.best("landing", &self.landing, &pattern_name, 2)?,
            None => self.best(
                "landing",
                &self.landing,
                &format!("{pattern_name} {resolved_query}"),
                2,
            )?,
        };
        let landing = landings
            .iter()
            .find(|&&position| {
                self.landing
                    .value(&self.landing.rows[position], "Pattern Name")
                    == pattern_name
            })
            .or(landings.first())
            .map(|&position| Record::of(&self.landing, position));
        let looks_like_landing = {
            let text = match &landing {
                Some(row) => format!("{} {}", row.get("Pattern Name"), row.get("Section Order")),
                None => pattern_name.clone(),
            }
            .to_lowercase();
            LANDING_PATTERN.iter().any(|marker| text.contains(marker))
        };
        let pattern = if dense && looks_like_landing {
            Pattern {
                name: "App Shell (Sidebar + Filterable Data Table + Detail Panel)".into(),
                sections: "Sidebar / Top Navigation > Filter & Search Bar > KPI / Status Strip > \
                           Primary Data Table > Detail Panel"
                    .into(),
                cta_placement: "Toolbar action buttons (no marketing hero or trial CTA)".into(),
                color_strategy:
                    "High-contrast neutral surfaces, crisp 1px borders, semantic status badges"
                        .into(),
                conversion: "Internal application workflow — optimize for scan speed, keyboard \
                             navigation, and data density rather than marketing conversion."
                    .into(),
                app_shell: true,
            }
        } else {
            match &landing {
                Some(row) => Pattern {
                    name: row.get("Pattern Name").to_owned(),
                    sections: row.get("Section Order").to_owned(),
                    cta_placement: row.get("Primary CTA Placement").to_owned(),
                    color_strategy: row.get("Color Strategy").to_owned(),
                    conversion: row.get("Conversion Optimization").to_owned(),
                    app_shell: false,
                },
                None => Pattern {
                    name: pattern_name.clone(),
                    ..Pattern::default()
                },
            }
        };

        let origin = |part, file, row: &Record, name: &str| Origin {
            part,
            file,
            row: row.get("No").to_owned(),
            name: row.get(name).to_owned(),
        };
        let mut origins = vec![
            origin("product", "products.csv", &product, "Product Type"),
            origin("rules", tables::RULES.file, &rule, "UI_Category"),
            origin("style", "styles.csv", &style, "Style ID"),
            origin("palette", "colors.csv", &palette, "Product Type"),
        ];
        if let Some(row) = &typography {
            origins.push(origin(
                "typography",
                "typography.csv",
                row,
                "Font Pairing Name",
            ));
        }
        if let (false, Some(row)) = (pattern.app_shell, &landing) {
            origins.push(origin("pattern", "landing.csv", row, "Pattern ID"));
        }

        let effects = match style.get("Effects & Animation") {
            "" => rule.get("Key_Effects"),
            effects => effects,
        }
        .to_owned();
        let typography_mood = match &typography {
            Some(row) => row.get("Mood/Style Keywords"),
            None => rule.get("Typography_Mood"),
        }
        .to_owned();
        Ok(Outcome::Made(Box::new(Design {
            query: query.to_owned(),
            project: project.map_or_else(|| query.to_uppercase(), str::to_owned),
            category,
            mode,
            pattern,
            style,
            palette,
            palette_derived,
            typography,
            typography_mood,
            effects,
            anti_patterns: fitting_advice(rule.get("Anti_Patterns"), mode, explicit_light),
            severity: rule.get("Severity").to_owned(),
            activated: applied.activated,
            constraints: applied.constraints,
            origins,
        })))
    }

    /// Notes for one page, from the style, the UX guidelines and the page
    /// pattern that the page's name and the query bring up.
    pub fn page_notes(&self, page: &str, query: &str) -> Result<PageNotes> {
        let context = format!("{} {}", page.to_lowercase(), query.to_lowercase());
        let style = self
            .best("style", &self.style, &context, 1)?
            .first()
            .map(|&position| self.style_record(position));
        let mut notes = PageNotes {
            page_type: page_type(&context, style.as_ref()).to_owned(),
            ..PageNotes::default()
        };
        let pair = |key: &str, value: &str| (key.to_owned(), value.to_owned());
        if let Some(style) = &style {
            let keywords = style.get("Keywords").to_lowercase();
            let holds = |words: &[&str]| words.iter().any(|word| keywords.contains(word));
            if holds(&["data", "dense", "dashboard", "grid"]) {
                notes.layout.push(pair("Max Width", "1400px or full-width"));
                notes
                    .layout
                    .push(pair("Grid", "12-column grid for data flexibility"));
                notes.spacing.push(pair(
                    "Content Density",
                    "High — optimize for information display",
                ));
            } else if holds(&["minimal", "simple", "clean", "single"]) {
                notes
                    .layout
                    .push(pair("Max Width", "800px (narrow, focused)"));
                notes.layout.push(pair("Layout", "Single column, centered"));
                notes
                    .spacing
                    .push(pair("Content Density", "Low — focus on clarity"));
            } else {
                notes.layout.push(pair("Max Width", "1200px (standard)"));
                notes
                    .layout
                    .push(pair("Layout", "Full-width sections, centered content"));
            }
            let effects = style.get("Effects & Animation");
            if !effects.is_empty() {
                notes.recommendations.push(format!("Effects: {effects}"));
            }
        }
        for position in self.best("ux", &self.ux, &context, 3)? {
            let row = &self.ux.rows[position];
            let (category, good, bad) = (
                self.ux.value(row, "Category"),
                self.ux.value(row, "Do"),
                self.ux.value(row, "Don't"),
            );
            if !good.is_empty() {
                notes.recommendations.push(format!("{category}: {good}"));
            }
            if !bad.is_empty() {
                notes.components.push(format!("Avoid: {bad}"));
            }
        }
        if let Some(&position) = self.best("landing", &self.landing, &context, 1)?.first() {
            let row = &self.landing.rows[position];
            let (sections, cta, strategy) = (
                self.landing.value(row, "Section Order"),
                self.landing.value(row, "Primary CTA Placement"),
                self.landing.value(row, "Color Strategy"),
            );
            if !sections.is_empty() {
                notes.layout.push(pair("Sections", sections));
            }
            if !cta.is_empty() {
                notes.recommendations.push(format!("CTA Placement: {cta}"));
            }
            if !strategy.is_empty() {
                notes.colors.push(pair("Strategy", strategy));
            }
        }
        if notes.layout.is_empty() {
            notes.layout.push(pair("Max Width", "1200px"));
            notes.layout.push(pair("Layout", "Responsive grid"));
        }
        if notes.recommendations.is_empty() {
            notes.recommendations = vec![
                "Refer to MASTER.md for all design rules".to_owned(),
                "Add specific overrides as needed for this page".to_owned(),
            ];
        }
        Ok(notes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(data: &Data, query: &str) -> Design {
        match data.generate(query, None).expect(query) {
            Outcome::Made(design) => *design,
            Outcome::NoProduct { .. } => panic!("{query}: no product type"),
        }
    }

    #[test]
    fn phrases_are_matched_at_word_edges() {
        assert!(occurs("a dark mode app", "dark mode", Reach::Whole));
        assert!(!occurs("homeschooled", "oled", Reach::Start));
        assert!(occurs("an oled-first app", "oled", Reach::Start));
        assert!(occurs("amoled screens", "amoled", Reach::Start));
        assert!(!occurs("kidswear", "kids", Reach::Whole));
        assert!(occurs(
            "user settings page",
            "setting",
            Reach::WholeOrPlural
        ));
        assert!(!occurs("resetting", "setting", Reach::WholeOrPlural));
        assert!(any_whole("back-office tool", INTERNAL_TOOL));
        assert!(!any_whole("administration", INTERNAL_TOOL));
    }

    #[test]
    fn theme_requests_are_found_and_negation_is_kept_apart() {
        let read = |text: &str| -> Vec<(String, bool, bool)> {
            themes(text)
                .iter()
                .map(|theme| {
                    (
                        text[theme.start..theme.end].to_owned(),
                        theme.negated,
                        theme.light,
                    )
                })
                .collect()
        };
        assert_eq!(
            read("crm with dark mode"),
            [("dark mode".to_owned(), false, false)]
        );
        assert_eq!(
            read("crm without dark mode"),
            [("without dark mode".to_owned(), true, false)]
        );
        assert_eq!(
            read("avoid using dark-theme please"),
            [("avoid using dark-theme".to_owned(), true, false)]
        );
        assert_eq!(
            read("light theme bank, darkmode later"),
            [
                ("light theme".to_owned(), false, true),
                ("darkmode".to_owned(), false, false)
            ]
        );
        assert_eq!(
            read("night mode reader"),
            [("night mode".to_owned(), false, false)]
        );
        assert!(read("highlight mode and a dark room").is_empty());
        assert!(wants_dark("crm with dark mode"));
        assert!(wants_dark("midnight trading desk"));
        assert!(!wants_dark("crm without dark mode"));
        assert!(!wants_dark("water-cooled pc shop"));
        let all = themes("bank app light mode");
        assert_eq!(without("bank app light mode", &all, |_| true), "bank app");
    }

    #[test]
    fn decision_rules_are_a_closed_grammar() {
        let rules = decision_rules(
            r#"{"must_have":["constraint:case-studies"],"if_luxury":["style:liquid-glass","mode:dark"],"if_pre_launch":["pattern:Waitlist/Coming Soon"]}"#,
        )
        .expect("rules");
        let plain = apply(&rules, "law firm site");
        assert_eq!(plain.constraints, ["case-studies"]);
        assert!(plain.style_ids.is_empty() && plain.mode.is_none() && plain.pattern.is_none());
        let rich = apply(&rules, "premium watch shop, coming soon");
        assert_eq!(rich.style_ids, ["liquid-glass"]);
        assert_eq!(rich.mode, Some(Mode::Dark));
        assert_eq!(rich.pattern.as_deref(), Some("Waitlist/Coming Soon"));
        assert_eq!(rich.activated.len(), 3);
        assert!(decision_rules("").expect("empty").is_empty());
        for bad in [
            "[]",
            "not json",
            r#"{"if_rich":["style:a"]}"#,
            r#"{"must_have":[]}"#,
            r#"{"must_have":"style:a"}"#,
            r#"{"must_have":["run:rm"]}"#,
            r#"{"must_have":["style:Has Space"]}"#,
            r#"{"must_have":["mode:sepia"]}"#,
            r#"{"must_have":["pattern: "]}"#,
            r#"{"must_have":["style:a","style:a"]}"#,
        ] {
            assert!(decision_rules(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn contrast_and_luminance_follow_wcag() {
        assert!((contrast("#000000", "#FFFFFF").expect("ratio") - 21.0).abs() < 1e-9);
        assert!((contrast("#fff", "#FFFFFF").expect("ratio") - 1.0).abs() < 1e-9);
        assert!(contrast("rgba(0,0,0,1)", "#FFFFFF").is_none());
        assert!(contrast("#ééé", "#FFFFFF").is_none());
        let mut palette = Record::default();
        palette.set("Background", "#1F2937");
        assert!(is_dark_palette(&palette));
        palette.set("Background", "#E8ECF1");
        assert!(!is_dark_palette(&palette));
    }

    #[test]
    fn advice_that_contradicts_the_mode_is_dropped() {
        let advice = "Excessive animation + Dark mode by default";
        assert_eq!(fitting_advice(advice, Mode::Light, false), advice);
        assert_eq!(
            fitting_advice(advice, Mode::Dark, false),
            "Excessive animation"
        );
        assert_eq!(
            fitting_advice("Light mode default + Slow rendering", Mode::Light, true),
            "Slow rendering"
        );
    }

    #[test]
    fn page_types_are_tried_in_order() {
        assert_eq!(
            page_type("preferences and metrics", None),
            "Dashboard / Data View"
        );
        assert_eq!(page_type("basket and cart", None), "Checkout / Payment");
        assert_eq!(page_type("user accounts", None), "Settings / Profile");
        assert_eq!(page_type("metadata", None), "General");
        assert_eq!(page_type("zzzz", None), "General");
    }

    /// Every row of the rules table can be used: it parses, it belongs to a
    /// product type, its first style and its pattern are rows, and the
    /// product type has a palette. `generate` relies on each of these.
    #[test]
    fn the_rules_table_fits_the_other_tables() {
        let data = Data::load().expect("tables");
        assert_eq!(data.rules.rows.len(), 194);
        assert_eq!(data.product.rows.len(), 194);
        for row in &data.rules.rows {
            let rule = data.rules.value(row, "UI_Category");
            decision_rules(data.rules.value(row, "Decision_Rules")).expect(rule);
            assert!(
                data.product
                    .rows
                    .iter()
                    .any(|product| data.product.value(product, "Product Type") == rule),
                "{rule}: no product type"
            );
            assert!(
                data.colour
                    .rows
                    .iter()
                    .any(|palette| data.colour.value(palette, "Product Type") == rule),
                "{rule}: no palette"
            );
            let first = data
                .rules
                .value(row, "Style_Priority")
                .split('+')
                .next()
                .expect("a style");
            assert!(data.style_named(first).is_some(), "{rule}: {first}");
            let pattern = data.rules.value(row, "Recommended_Pattern").to_lowercase();
            assert_eq!(
                data.landing_names.get(&pattern).map(Vec::len),
                Some(1),
                "{rule}: {pattern}"
            );
        }
        for name in DENSE_STYLES.iter().chain(&[FALLBACK_STYLE]) {
            assert!(data.style_named(name).is_some(), "{name}");
        }
    }

    /// A product type's own name always yields a whole recommendation whose
    /// parts are rows, and the palette and the mode agree.
    #[test]
    fn every_product_type_yields_a_whole_recommendation() {
        let data = Data::load().expect("tables");
        for row in &data.product.rows {
            let name = data.product.value(row, "Product Type");
            let design = made(&data, name);
            assert!(!design.style.get("Style ID").is_empty(), "{name}");
            assert!(design.typography.is_some(), "{name}: no font pairing");
            assert!(!design.pattern.sections.is_empty(), "{name}");
            assert!(design.origins.len() >= 5, "{name}");
            for (_, role, _) in ROLES {
                assert!(!design.palette.get(role).is_empty(), "{name}: {role}");
            }
            if design.mode == Mode::Dark {
                assert!(is_dark_palette(&design.palette), "{name}: light palette");
                assert!(!design.anti_patterns.to_lowercase().contains("dark mode"));
            }
        }
    }

    #[test]
    fn the_query_changes_the_result_as_the_rules_say() {
        let data = Data::load().expect("tables");
        let plain = made(&data, "SaaS dashboard");
        assert_eq!(plain.category, "SaaS (General)");
        assert_eq!(plain.style.get("Style Category"), "Glassmorphism");
        assert_eq!(plain.mode, Mode::Light);
        assert_eq!(plain.project, "SAAS DASHBOARD");
        assert!(plain.anti_patterns.contains("Dark mode by default"));
        assert_eq!(plain.palette_derived, None);

        // A dark request keeps the product's colours on dark surfaces.
        let agency = made(&data, "creative agency portfolio");
        assert_eq!(agency.category, "Creative Agency");
        assert_eq!(agency.mode, Mode::Light);
        let dark = made(&data, "creative agency portfolio dark theme");
        assert_eq!(dark.category, agency.category);
        assert_eq!(dark.mode, Mode::Dark);
        assert_eq!(dark.palette_derived, Some("dark"));
        assert_eq!(dark.palette.get("Background"), "#0F172A");
        assert_eq!(dark.palette.get("Primary"), agency.palette.get("Primary"));
        assert_ne!(
            dark.palette.get("Background"),
            agency.palette.get("Background")
        );
        let negated = made(&data, "SaaS dashboard without dark mode");
        assert_eq!(negated.mode, Mode::Light);
        assert_eq!(negated.palette, plain.palette);

        // A decision rule names a style ahead of the rule's own.
        let usable = made(&data, "SaaS dashboard accessibility");
        assert_eq!(usable.style.get("Style ID"), "minimalism-and-swiss-style");
        assert_eq!(usable.activated[0].0, "if_ux_focused");

        // An internal tool gets an application layout and no blur.
        let tool = made(&data, "SaaS admin console");
        assert!(tool.pattern.app_shell);
        assert!(!is_blur_heavy(&tool.style));
        assert!(!tool.origins.iter().any(|origin| origin.part == "pattern"));
        let page = made(&data, "SaaS admin landing page");
        assert!(!page.pattern.app_shell);

        // A dark-first product asked for in light gets light surfaces.
        let finance = made(&data, "financial dashboard");
        assert_eq!(finance.mode, Mode::Dark);
        let light = made(&data, "financial dashboard light mode");
        assert_eq!(light.category, finance.category);
        assert_eq!(light.mode, Mode::Light);
        assert!(!is_dark_palette(&light.palette));
        assert!(suits_light(&light.style));
        assert!(!light
            .anti_patterns
            .to_lowercase()
            .contains("light mode default"));
    }

    #[test]
    fn a_query_with_no_product_word_is_not_guessed_at() {
        let data = Data::load().expect("tables");
        match data.generate("zzzz qqqq", None).expect("ran") {
            Outcome::NoProduct {
                searched, unknown, ..
            } => {
                assert_eq!(searched, 194);
                assert_eq!(unknown, ["zzzz", "qqqq"]);
            }
            Outcome::Made(_) => panic!("made a recommendation from nothing"),
        }
        // A theme alone names no product, light or dark.
        for theme in ["light mode", "dark mode", "without dark mode", "the of and"] {
            assert!(data.generate(theme, None).is_err(), "{theme}");
        }
    }

    /// A best row that shares too little with the query is not built on:
    /// each of these has a nearest product type, and it is the wrong one.
    #[test]
    fn a_weak_product_match_is_not_built_on() {
        let data = Data::load().expect("tables");
        for (query, wrong) in [
            ("sneaker shop", "Florist/Plant Shop"),
            ("back office erp", "Ticketing / Box Office"),
            ("café society app", "Healthcare App"),
        ] {
            match data.generate(query, None).expect("ran") {
                Outcome::NoProduct {
                    nearest: Some((name, score)),
                    ..
                } => {
                    assert_eq!(name, wrong, "{query}");
                    assert!(score > 0.0 && score <= 6.0, "{query}: {score}");
                }
                _ => panic!("{query}: built on a weak match"),
            }
        }
        // A product type's own name is that type even when its words score
        // under the floor, with or without a theme beside it.
        for query in ["Q&A Community Platform", "q&a community platform dark mode"] {
            assert_eq!(made(&data, query).category, "Q&A Community Platform");
        }
        // The same floor, by table, in the searches that follow.
        let found = |name, rows, query| data.best(name, rows, query, 3).expect("search");
        assert!(found("style", &data.style, "glassmorphism frosted blur").len() == 3);
        assert!(found("style", &data.style, "clean").is_empty());
        assert!(found("landing", &data.landing, "zzzz qqqq xxxx pricing").is_empty());
        assert!(!found("typography", &data.typography, "clean").is_empty());
    }

    #[test]
    fn page_notes_come_from_the_tables_or_say_so() {
        let data = Data::load().expect("tables");
        let notes = data
            .page_notes("Dashboard", "SaaS dashboard")
            .expect("notes");
        assert_eq!(notes.page_type, "Dashboard / Data View");
        assert!(notes.layout.iter().any(|(key, _)| key == "Max Width"));
        assert!(!notes.recommendations.is_empty());
        let none = data.page_notes("zzzz", "qqqq").expect("notes");
        assert_eq!(none.page_type, "General");
        assert_eq!(
            none.layout[0],
            ("Max Width".to_owned(), "1200px".to_owned())
        );
        assert_eq!(none.recommendations.len(), 2);
        assert!(none.components.is_empty());
    }
}
