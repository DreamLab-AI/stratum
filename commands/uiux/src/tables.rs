//! The reference tables, embedded at build time from `data/`.
//!
//! The files are those of the commit named in `data/SOURCE`, unchanged. The
//! columns searched for each table are the ones the source project's own
//! search script indexes at that commit.

/// One embedded CSV file and how it is searched.
pub struct Table {
    /// The name given to `--domain` or `--stack`.
    pub name: &'static str,
    /// The path under `data/`.
    pub file: &'static str,
    /// The file's text.
    pub text: &'static str,
    /// One line for `list`.
    pub about: &'static str,
    /// The columns whose text is ranked against the query.
    pub search: &'static [&'static str],
}

macro_rules! domain {
    ($name:literal, $file:literal, $about:literal, [$($column:literal),+ $(,)?]) => {
        Table {
            name: $name,
            file: $file,
            text: include_str!(concat!("../data/", $file)),
            about: $about,
            search: &[$($column),+],
        }
    };
}

macro_rules! stack {
    ($name:literal) => {
        Table {
            name: $name,
            file: concat!("stacks/", $name, ".csv"),
            text: include_str!(concat!("../data/stacks/", $name, ".csv")),
            about: "Implementation notes for this stack",
            search: STACK_COLUMNS,
        }
    };
}

const STACK_COLUMNS: &[&str] = &[
    "Category",
    "Guideline",
    "Description",
    "Do",
    "Don't",
    "Code Good",
    "Code Bad",
];

/// The design tables, in the order `list` prints them.
pub const DOMAINS: &[Table] = &[
    domain!(
        "product",
        "products.csv",
        "Product types, each with a recommended style, landing pattern and palette focus",
        [
            "Product Type",
            "Keywords",
            "Primary Style Recommendation",
            "Key Considerations"
        ]
    ),
    domain!(
        "style",
        "styles.csv",
        "Interface styles: colours, effects, suitability, checklist and CSS variables",
        [
            "Style ID",
            "Style Category",
            "Aliases",
            "Keywords",
            "Best For",
            "Type",
            "AI Prompt Keywords"
        ]
    ),
    domain!(
        "colour",
        "colors.csv",
        "Colour palettes by product type, as role and hex pairs",
        ["Product Type", "Notes"]
    ),
    domain!(
        "typography",
        "typography.csv",
        "Font pairings: heading and body family, mood, import and configuration lines",
        [
            "Font Pairing Name",
            "Category",
            "Mood/Style Keywords",
            "Best For",
            "Heading Font",
            "Body Font"
        ]
    ),
    domain!(
        "ux",
        "ux-guidelines.csv",
        "UX guidelines: what to do, what to avoid, a short example and a severity",
        ["Category", "Issue", "Description", "Platform"]
    ),
    domain!(
        "chart",
        "charts.csv",
        "Chart types by kind of data, with accessibility notes and a fallback",
        [
            "Data Type",
            "Keywords",
            "Best Chart Type",
            "When to Use",
            "When NOT to Use",
            "Accessibility Notes"
        ]
    ),
    domain!(
        "landing",
        "landing.csv",
        "Landing page patterns: section order, call-to-action placement, colour strategy",
        [
            "Pattern ID",
            "Pattern Name",
            "Aliases",
            "Keywords",
            "Conversion Optimization",
            "Section Order"
        ]
    ),
    domain!(
        "icons",
        "icons.csv",
        "A curated list of icons by purpose, with import line and allowed contexts",
        ["Category", "Icon Name", "Keywords", "Best For", "Library"]
    ),
    domain!(
        "motion",
        "motion.csv",
        "Motion presets: trigger, duration, easing, a GSAP snippet and limits",
        ["Category", "Intensity Tier", "Keywords", "Trigger"]
    ),
    domain!(
        "react",
        "react-performance.csv",
        "React and Next.js performance rules: what to do, what to avoid, two code fragments and a severity",
        ["Category", "Issue", "Keywords", "Description"]
    ),
    domain!(
        "app",
        "app-interface.csv",
        "Interface guidelines for iOS, Android and React Native applications",
        ["Category", "Issue", "Keywords", "Description"]
    ),
];

/// The per-stack tables, in name order.
pub const STACKS: &[Table] = &[
    stack!("angular"),
    stack!("astro"),
    stack!("avalonia"),
    stack!("flutter"),
    stack!("html-tailwind"),
    stack!("javafx"),
    stack!("jetpack-compose"),
    stack!("laravel"),
    stack!("nextjs"),
    stack!("nuxt-ui"),
    stack!("nuxtjs"),
    stack!("pyside6-qss"),
    stack!("react"),
    stack!("react-native"),
    stack!("shadcn"),
    stack!("svelte"),
    stack!("swiftui"),
    stack!("threejs"),
    stack!("uno"),
    stack!("uwp"),
    stack!("vue"),
    stack!("winui"),
    stack!("wpf"),
];

/// The rules `design-system` applies to a product type: one row for each
/// row of the product table. It is read by that subcommand only and is not
/// a table that `search` or `list` offers.
pub const RULES: Table = Table {
    name: "rules",
    file: "ui-reasoning.csv",
    text: include_str!("../data/ui-reasoning.csv"),
    about: "Design rules by product type: page pattern, style priorities, moods, effects and what to avoid",
    search: &["UI_Category"],
};

/// Where the tables come from, as recorded beside them.
pub const SOURCE: &str = include_str!("../data/SOURCE");
/// The licence the tables are carried under.
pub const LICENCE: &str = include_str!("../data/LICENSE");
/// Whose guidelines the rows of the `react` table follow, and under what
/// licence: the notice those publishers' terms ask to travel with the rows.
pub const REACT_ORIGIN: &str = include_str!("../data/react-performance.NOTICE");
