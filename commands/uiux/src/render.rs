//! Print a design recommendation: a box for a terminal, Markdown, JSON, and
//! the two files that `--output-dir` saves.
//!
//! The layouts follow the templates of the source project's generator
//! (`design_system.py` at the commit in `data/SOURCE`, MIT). `NOTICE` lists
//! the text carried from them and what was changed. Nothing here depends on
//! the clock, the environment or the terminal, so one query always prints
//! the same bytes.

use crate::design::{contrast, Design, Origin, PageNotes, ROLES};
use crate::persist::Saved;
use serde_json::{json, Map, Value};
use unicode_width::UnicodeWidthStr;

/// The width of the box, without its right-hand edge.
const WIDTH: usize = 90;

/// Checked before delivery, in the box and in Markdown.
const CHECKLIST: &[&str] = &[
    "No emojis as icons (use SVG icons)",
    "cursor-pointer on all clickable elements",
    "Hover states with smooth transitions (150-300ms)",
    "Light mode: text contrast 4.5:1 minimum",
    "Focus states visible for keyboard nav",
    "prefers-reduced-motion respected",
    "Responsive: 375px, 768px, 1024px, 1440px",
];

/// What the URL and import line of a font pairing do when they are used.
const FONT_NOTE: &str =
    "A page that uses this URL or import line makes each visitor's browser fetch the fonts from that host.";

/// The columns a terminal gives the text: two for a wide character such as
/// a CJK ideograph or most emoji, none for a combining mark.
fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Break text into lines that start with `prefix` and fit the box. A word
/// too long for a line is cut.
fn wrap(text: &str, prefix: &str) -> Vec<String> {
    let room = WIDTH - 2 - width(prefix);
    let mut words: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let mut part = String::new();
        for letter in word.chars() {
            part.push(letter);
            // Measured as a whole, because a mark or a selector can change
            // the width of the character before it.
            if width(&part) > room && part.chars().count() > 1 {
                part.pop();
                words.push(std::mem::replace(&mut part, letter.to_string()));
            }
        }
        if !part.is_empty() {
            words.push(part);
        }
    }
    let mut lines = Vec::new();
    let mut line = prefix.to_owned();
    for word in words {
        let gap = usize::from(line != prefix);
        if width(&line) + gap + width(&word) <= WIDTH - 2 {
            if gap == 1 {
                line.push(' ');
            }
            line.push_str(&word);
        } else {
            lines.push(std::mem::replace(&mut line, format!("{prefix}{word}")));
        }
    }
    if line != prefix {
        lines.push(line);
    }
    lines
}

/// The lines of a box, each closed at the same column.
struct Frame {
    lines: Vec<String>,
}

impl Frame {
    fn edge(&mut self, left: char, fill: char, right: char) {
        self.lines.push(format!(
            "{left}{}{right}",
            fill.to_string().repeat(WIDTH - 1)
        ));
    }

    fn line(&mut self, text: &str, close: char) {
        let pad = WIDTH.saturating_sub(width(text));
        self.lines.push(format!("{text}{}{close}", " ".repeat(pad)));
    }

    fn section(&mut self, name: &str) {
        let label = format!("─── {name} ");
        let fill = "─".repeat(WIDTH.saturating_sub(width(&label) + 1));
        self.lines.push(format!("├{label}{fill}┤"));
    }

    /// Wrapped text at the indent of a section's first line.
    fn head(&mut self, text: &str) {
        for line in wrap(text, "│  ") {
            self.line(&line, '│');
        }
    }

    /// Wrapped text at the indent of a section's details.
    fn body(&mut self, text: &str) {
        for line in wrap(text, "│     ") {
            self.line(&line, '│');
        }
    }
}

/// How the mode was arrived at, in a few words.
fn mode_line(design: &Design) -> String {
    match design.palette_derived {
        Some(mode) => format!(
            "{} ({mode} surfaces derived; the product palette's other colors kept)",
            design.mode.name()
        ),
        None => design.mode.name().to_owned(),
    }
}

/// The style's light and dark support, worded to agree with the advice.
fn mode_support(design: &Design) -> Option<String> {
    let light = design.style.get("Light Mode ✓");
    let mut dark = design.style.get("Dark Mode ✓").to_owned();
    let advice = design.anti_patterns.to_lowercase();
    let avoids_dark = ["dark mode", "dark modes", "dark theme"]
        .iter()
        .any(|marker| advice.contains(marker));
    if !dark.is_empty() && dark != "not-recommended" && avoids_dark {
        dark.push_str(", but avoid for this product");
    }
    (!light.is_empty() || !dark.is_empty()).then(|| format!("Light {light} | Dark {dark}"))
}

fn origin_line(origin: &Origin) -> String {
    format!(
        "{}: {} row {} ({})",
        origin.part, origin.file, origin.row, origin.name
    )
}

fn sections(design: &Design) -> Vec<&str> {
    design
        .pattern
        .sections
        .split(" > ")
        .map(str::trim)
        .filter(|section| !section.is_empty())
        .collect()
}

/// The recommendation as a fixed-width box.
pub fn boxed(design: &Design) -> String {
    let mut frame = Frame { lines: Vec::new() };
    frame.edge('╔', '═', '╗');
    for line in wrap(
        &format!("TARGET: {} - RECOMMENDED DESIGN SYSTEM", design.project),
        "║  ",
    ) {
        frame.line(&line, '║');
    }
    frame.edge('╚', '═', '╝');
    frame.edge('┌', '─', '┐');

    frame.section("PRODUCT");
    frame.head(&format!("Type: {}", design.category));
    frame.body(&format!("Mode: {}", mode_line(design)));
    if !design.constraints.is_empty() {
        frame.body(&format!("Constraints: {}", design.constraints.join(", ")));
    }

    frame.section("PATTERN");
    frame.head(&format!("Name: {}", design.pattern.name));
    if !design.pattern.conversion.is_empty() {
        frame.body(&format!("Conversion: {}", design.pattern.conversion));
    }
    if !design.pattern.cta_placement.is_empty() {
        frame.body(&format!("CTA: {}", design.pattern.cta_placement));
    }
    let listed = sections(design);
    if !listed.is_empty() {
        frame.line("│     Sections:", '│');
        for (place, section) in listed.iter().enumerate() {
            for line in wrap(&format!("{}. {section}", place + 1), "│       ") {
                frame.line(&line, '│');
            }
        }
    }

    frame.section("STYLE");
    frame.head(&format!("Name: {}", design.style.get("Style Category")));
    if let Some(support) = mode_support(design) {
        frame.body(&format!("Mode Support: {support}"));
    }
    for (label, column) in [("Keywords", "Keywords"), ("Best For", "Best For")] {
        if !design.style.get(column).is_empty() {
            frame.body(&format!("{label}: {}", design.style.get(column)));
        }
    }
    let (performance, accessibility) = (
        design.style.get("Performance"),
        design.style.get("Accessibility"),
    );
    if !performance.is_empty() || !accessibility.is_empty() {
        frame.body(&format!(
            "Performance: {performance} | Accessibility: {accessibility}"
        ));
    }

    frame.section("COLORS");
    for (label, role, variable) in ROLES {
        let value = design.palette.get(role);
        if !value.is_empty() {
            frame.line(
                &format!("│     {:<18} {value:<10} ({variable})", format!("{label}:")),
                '│',
            );
        }
    }
    if !design.palette.get("Notes").is_empty() {
        frame.body(&format!("Notes: {}", design.palette.get("Notes")));
    }

    frame.section("TYPOGRAPHY");
    match &design.typography {
        Some(pairing) => {
            frame.head(&format!(
                "{} / {}",
                pairing.get("Heading Font"),
                pairing.get("Body Font")
            ));
            if !design.typography_mood.is_empty() {
                frame.body(&format!("Mood: {}", design.typography_mood));
            }
            if !pairing.get("Best For").is_empty() {
                frame.body(&format!("Best For: {}", pairing.get("Best For")));
            }
            if !pairing.get("Google Fonts URL").is_empty() {
                frame.body(&format!("Font URL: {}", pairing.get("Google Fonts URL")));
                frame.body(FONT_NOTE);
            }
        }
        None => {
            frame.head("No font pairing matched");
            if !design.typography_mood.is_empty() {
                frame.body(&format!("Mood: {}", design.typography_mood));
            }
        }
    }

    if !design.effects.is_empty() {
        frame.section("KEY EFFECTS");
        frame.body(&design.effects);
    }
    if !design.anti_patterns.is_empty() {
        frame.section("AVOID");
        frame.body(&design.anti_patterns);
    }

    frame.section("PRE-DELIVERY CHECKLIST");
    for item in CHECKLIST {
        frame.line(&format!("│     [ ] {item}"), '│');
    }

    frame.section("SOURCES");
    for origin in &design.origins {
        frame.body(&origin_line(origin));
    }
    frame.edge('└', '─', '┘');
    let mut text = frame.lines.join("\n");
    text.push('\n');
    text
}

/// The colour roles as a Markdown table.
fn palette_table(design: &Design, lines: &mut Vec<String>) {
    lines.push("| Role | Hex | CSS Variable |".into());
    lines.push("|------|-----|--------------|".into());
    for (label, role, variable) in ROLES {
        let value = design.palette.get(role);
        if !value.is_empty() {
            lines.push(format!("| {label} | `{value}` | `{variable}` |"));
        }
    }
}

fn finish(lines: Vec<String>) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// The recommendation as Markdown.
pub fn markdown(design: &Design) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut put = |line: String| lines.push(line);
    put(format!("## Design System: {}", design.project));
    put(String::new());

    put("### Product".into());
    put(format!("- **Type:** {}", design.category));
    put(format!("- **Mode:** {}", mode_line(design)));
    if !design.constraints.is_empty() {
        put(format!(
            "- **Constraints:** {}",
            design.constraints.join(", ")
        ));
    }
    put(String::new());

    put("### Pattern".into());
    put(format!("- **Name:** {}", design.pattern.name));
    for (label, value) in [
        ("Conversion Focus", &design.pattern.conversion),
        ("CTA Placement", &design.pattern.cta_placement),
        ("Color Strategy", &design.pattern.color_strategy),
        ("Sections", &design.pattern.sections),
    ] {
        if !value.is_empty() {
            put(format!("- **{label}:** {value}"));
        }
    }
    put(String::new());

    put("### Style".into());
    put(format!(
        "- **Name:** {}",
        design.style.get("Style Category")
    ));
    if let Some(support) = mode_support(design) {
        put(format!("- **Mode Support:** {support}"));
    }
    for (label, column) in [("Keywords", "Keywords"), ("Best For", "Best For")] {
        if !design.style.get(column).is_empty() {
            put(format!("- **{label}:** {}", design.style.get(column)));
        }
    }
    let (performance, accessibility) = (
        design.style.get("Performance"),
        design.style.get("Accessibility"),
    );
    if !performance.is_empty() || !accessibility.is_empty() {
        put(format!(
            "- **Performance:** {performance} | **Accessibility:** {accessibility}"
        ));
    }
    put(String::new());

    lines.push("### Colors".into());
    palette_table(design, &mut lines);
    let mut put = |line: String| lines.push(line);
    if !design.palette.get("Notes").is_empty() {
        put(format!("\n*Notes: {}*", design.palette.get("Notes")));
    }
    put(String::new());

    put("### Typography".into());
    match &design.typography {
        Some(pairing) => {
            put(format!("- **Heading:** {}", pairing.get("Heading Font")));
            put(format!("- **Body:** {}", pairing.get("Body Font")));
            if !design.typography_mood.is_empty() {
                put(format!("- **Mood:** {}", design.typography_mood));
            }
            if !pairing.get("Best For").is_empty() {
                put(format!("- **Best For:** {}", pairing.get("Best For")));
            }
            if !pairing.get("Google Fonts URL").is_empty() {
                put(format!(
                    "- **Font URL:** {}",
                    pairing.get("Google Fonts URL")
                ));
            }
            if !pairing.get("CSS Import").is_empty() {
                put("- **CSS Import:**".into());
                put("```css".into());
                put(pairing.get("CSS Import").to_owned());
                put("```".into());
            }
            if !pairing.get("Google Fonts URL").is_empty() || !pairing.get("CSS Import").is_empty()
            {
                put(format!("- {FONT_NOTE}"));
            }
        }
        None => {
            put("- No font pairing matched.".into());
            if !design.typography_mood.is_empty() {
                put(format!("- **Mood:** {}", design.typography_mood));
            }
        }
    }
    put(String::new());

    if !design.effects.is_empty() {
        put("### Key Effects".into());
        put(design.effects.clone());
        put(String::new());
    }
    if !design.anti_patterns.is_empty() {
        put("### Avoid (Anti-patterns)".into());
        put(format!("- {}", design.anti_patterns.replace(" + ", "\n- ")));
        put(String::new());
    }

    put("### Pre-Delivery Checklist".into());
    for item in CHECKLIST {
        put(format!("- [ ] {item}"));
    }
    put(String::new());

    put("### Sources".into());
    for origin in &design.origins {
        put(format!("- {}", origin_line(origin)));
    }
    finish(lines)
}

/// The colour of an outline button's text: the primary where it can be
/// read on the background, or else the foreground.
fn outline_text(design: &Design) -> &str {
    let primary = design.palette.get("Primary");
    if contrast(primary, design.palette.get("Background")).is_some_and(|ratio| ratio >= 4.5) {
        return primary;
    }
    match design.palette.get("Foreground") {
        "" => primary,
        foreground => foreground,
    }
}

/// `MASTER.md`: the recommendation as the rules of a project, with the
/// fixed spacing, shadow and component sections of the template.
pub fn master(design: &Design) -> String {
    let palette = &design.palette;
    let mut lines: Vec<String> = Vec::new();
    let mut put = |line: &str| lines.push(line.to_owned());
    put("# Design System Master File");
    put("");
    put("> **LOGIC:** When building a specific page, first check `pages/[page-name].md`.");
    put("> If that file exists, its rules **override** this Master file.");
    put("> If not, strictly follow the rules below.");
    put("");
    put("---");
    put("");
    put(&format!("**Project:** {}", design.project));
    put(&format!("**Category:** {}", design.category));
    put(&format!("**Mode:** {}", mode_line(design)));
    if !design.constraints.is_empty() {
        put(&format!(
            "**Constraints:** {}",
            design.constraints.join(", ")
        ));
    }
    put("");
    put("---");
    put("");
    put("## Global Rules");
    put("");
    put("### Color Palette");
    put("");
    palette_table(design, &mut lines);
    let mut put = |line: &str| lines.push(line.to_owned());
    put("");
    if !palette.get("Notes").is_empty() {
        put(&format!("**Color Notes:** {}", palette.get("Notes")));
        put("");
    }

    put("### Typography");
    put("");
    match &design.typography {
        Some(pairing) => {
            put(&format!(
                "- **Heading Font:** {}",
                pairing.get("Heading Font")
            ));
            put(&format!("- **Body Font:** {}", pairing.get("Body Font")));
            if !design.typography_mood.is_empty() {
                put(&format!("- **Mood:** {}", design.typography_mood));
            }
            if !pairing.get("Google Fonts URL").is_empty() {
                put(&format!(
                    "- **Font URL:** [{} + {}]({})",
                    pairing.get("Heading Font"),
                    pairing.get("Body Font"),
                    pairing.get("Google Fonts URL")
                ));
            }
            put("");
            if !pairing.get("CSS Import").is_empty() {
                put("**CSS Import:**");
                put("```css");
                put(pairing.get("CSS Import"));
                put("```");
                put("");
            }
            if !pairing.get("Google Fonts URL").is_empty() || !pairing.get("CSS Import").is_empty()
            {
                put(&format!(
                    "{FONT_NOTE} Where the project keeps its assets local, install the families \
                     from their own source instead, and check their licence."
                ));
                put("");
            }
        }
        None => {
            put("- No font pairing matched.");
            if !design.typography_mood.is_empty() {
                put(&format!("- **Mood:** {}", design.typography_mood));
            }
            put("");
        }
    }

    for line in [
        "### Spacing Variables",
        "",
        "| Token | Value | Usage |",
        "|-------|-------|-------|",
        "| `--space-xs` | `4px` / `0.25rem` | Tight gaps |",
        "| `--space-sm` | `8px` / `0.5rem` | Icon gaps, inline spacing |",
        "| `--space-md` | `16px` / `1rem` | Standard padding |",
        "| `--space-lg` | `24px` / `1.5rem` | Section padding |",
        "| `--space-xl` | `32px` / `2rem` | Large gaps |",
        "| `--space-2xl` | `48px` / `3rem` | Section margins |",
        "| `--space-3xl` | `64px` / `4rem` | Hero padding |",
        "",
        "### Shadow Depths",
        "",
        "| Level | Value | Usage |",
        "|-------|-------|-------|",
        "| `--shadow-sm` | `0 1px 2px rgba(0,0,0,0.05)` | Subtle lift |",
        "| `--shadow-md` | `0 4px 6px rgba(0,0,0,0.1)` | Cards, buttons |",
        "| `--shadow-lg` | `0 10px 15px rgba(0,0,0,0.1)` | Modals, dropdowns |",
        "| `--shadow-xl` | `0 20px 25px rgba(0,0,0,0.15)` | Hero images, featured cards |",
        "",
        "---",
        "",
        "## Component Specs",
        "",
        "### Buttons",
        "",
        "```css",
        "/* Primary Button */",
        ".btn-primary {",
    ] {
        put(line);
    }
    put(&format!("  background: {};", palette.get("Accent")));
    put(&format!(
        "  color: {};",
        match palette.get("On Accent") {
            "" => "white",
            colour => colour,
        }
    ));
    for line in [
        "  padding: 12px 24px;",
        "  border-radius: 8px;",
        "  font-weight: 600;",
        "  transition: all 200ms ease;",
        "  cursor: pointer;",
        "}",
        "",
        ".btn-primary:hover {",
        "  opacity: 0.9;",
        "  transform: translateY(-1px);",
        "}",
        "",
        "/* Secondary Button */",
        ".btn-secondary {",
        "  background: transparent;",
    ] {
        put(line);
    }
    put(&format!("  color: {};", outline_text(design)));
    put(&format!("  border: 2px solid {};", palette.get("Primary")));
    for line in [
        "  padding: 12px 24px;",
        "  border-radius: 8px;",
        "  font-weight: 600;",
        "  transition: all 200ms ease;",
        "  cursor: pointer;",
        "}",
        "```",
        "",
        "### Cards",
        "",
        "```css",
        ".card {",
    ] {
        put(line);
    }
    put(&format!("  background: {};", palette.get("Background")));
    for line in [
        "  border-radius: 12px;",
        "  padding: 24px;",
        "  box-shadow: var(--shadow-md);",
        "  transition: all 200ms ease;",
        "  cursor: pointer;",
        "}",
        "",
        ".card:hover {",
        "  box-shadow: var(--shadow-lg);",
        "  transform: translateY(-2px);",
        "}",
        "```",
        "",
        "### Inputs",
        "",
        "```css",
        ".input {",
        "  padding: 12px 16px;",
        "  border: 1px solid #E2E8F0;",
        "  border-radius: 8px;",
        "  font-size: 16px;",
        "  transition: border-color 200ms ease;",
        "}",
        "",
        ".input:focus {",
    ] {
        put(line);
    }
    put(&format!("  border-color: {};", palette.get("Primary")));
    put("  outline: none;");
    put(&format!(
        "  box-shadow: 0 0 0 3px {}20;",
        palette.get("Primary")
    ));
    for line in [
        "}",
        "```",
        "",
        "### Modals",
        "",
        "```css",
        ".modal-overlay {",
        "  background: rgba(0, 0, 0, 0.5);",
        "  backdrop-filter: blur(4px);",
        "}",
        "",
        ".modal {",
        "  background: white;",
        "  border-radius: 16px;",
        "  padding: 32px;",
        "  box-shadow: var(--shadow-xl);",
        "  max-width: 500px;",
        "  width: 90%;",
        "}",
        "```",
        "",
        "---",
        "",
        "## Style Guidelines",
        "",
    ] {
        put(line);
    }
    put(&format!(
        "**Style:** {}",
        design.style.get("Style Category")
    ));
    put("");
    for (label, value) in [
        ("Keywords", design.style.get("Keywords")),
        ("Best For", design.style.get("Best For")),
        ("Key Effects", design.effects.as_str()),
    ] {
        if !value.is_empty() {
            put(&format!("**{label}:** {value}"));
            put("");
        }
    }
    put("### Page Pattern");
    put("");
    put(&format!("**Pattern Name:** {}", design.pattern.name));
    put("");
    for (label, value) in [
        ("Conversion Strategy", &design.pattern.conversion),
        ("CTA Placement", &design.pattern.cta_placement),
        ("Section Order", &design.pattern.sections),
    ] {
        if !value.is_empty() {
            put(&format!("- **{label}:** {value}"));
        }
    }
    put("");
    put("---");
    put("");
    put("## Anti-Patterns (Do NOT Use)");
    put("");
    for clause in design.anti_patterns.split('+').map(str::trim) {
        if !clause.is_empty() {
            put(&format!("- {clause}"));
        }
    }
    for line in [
        "",
        "### Additional Forbidden Patterns",
        "",
        "- **Emojis as icons** — Use SVG icons",
        "- **Missing cursor:pointer** — All clickable elements must have cursor:pointer",
        "- **Layout-shifting hovers** — Avoid scale transforms that shift layout",
        "- **Low contrast text** — Maintain 4.5:1 minimum contrast ratio",
        "- **Instant state changes** — Always use transitions (150-300ms)",
        "- **Invisible focus states** — Focus states must be visible for a11y",
        "",
        "---",
        "",
        "## Pre-Delivery Checklist",
        "",
        "Before delivering any UI code, verify:",
        "",
        "- [ ] No emojis used as icons (use SVG instead)",
        "- [ ] All icons from one consistent icon set",
        "- [ ] `cursor-pointer` on all clickable elements",
        "- [ ] Hover states with smooth transitions (150-300ms)",
        "- [ ] Light mode: text contrast 4.5:1 minimum",
        "- [ ] Focus states visible for keyboard navigation",
        "- [ ] `prefers-reduced-motion` respected",
        "- [ ] Responsive: 375px, 768px, 1024px, 1440px",
        "- [ ] No content hidden behind fixed navbars",
        "- [ ] No horizontal scroll on mobile",
        "",
        "---",
        "",
        "## Sources",
        "",
    ] {
        put(line);
    }
    put(&format!(
        "Generated by `stratum-uiux design-system` for the query \"{}\". Each part is a row of \
         a general reference catalogue, a suggestion and not a finding; `stratum-uiux source` \
         prints where the catalogue comes from and its licence. Contrast was not measured.",
        design.query
    ));
    put("");
    for origin in &design.origins {
        put(&format!("- {}", origin_line(origin)));
    }
    finish(lines)
}

/// A page name as a title: each run of letters starts with a capital.
fn title(name: &str) -> String {
    let mut title = String::new();
    let mut inside = false;
    for c in name.replace(['-', '_'], " ").chars() {
        if c.is_alphabetic() {
            if inside {
                title.extend(c.to_lowercase());
            } else {
                title.extend(c.to_uppercase());
            }
            inside = true;
        } else {
            title.push(c);
            inside = false;
        }
    }
    title
}

/// `pages/<page>.md`: what one page does differently from the master file.
pub fn page(design: &Design, name: &str, notes: &PageNotes) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut put = |line: &str| lines.push(line.to_owned());
    put(&format!("# {} Page Overrides", title(name)));
    put("");
    put(&format!("> **PROJECT:** {}", design.project));
    put(&format!("> **Page Type:** {}", notes.page_type));
    put("");
    put("> **IMPORTANT:** Rules in this file **override** the Master file (`../MASTER.md`).");
    put("> Only deviations from the Master are documented here. For all other rules, refer to the Master.");
    put("");
    put("---");
    put("");
    put("## Page-Specific Rules");
    put("");
    let none: &[(String, String)] = &[];
    for (heading, pairs, fallback) in [
        ("Layout Overrides", notes.layout.as_slice(), "Master layout"),
        (
            "Spacing Overrides",
            notes.spacing.as_slice(),
            "Master spacing",
        ),
        ("Typography Overrides", none, "Master typography"),
        ("Color Overrides", notes.colors.as_slice(), "Master colors"),
    ] {
        put(&format!("### {heading}"));
        put("");
        if pairs.is_empty() {
            put(&format!("- No overrides — use {fallback}"));
        }
        for (key, value) in pairs {
            put(&format!("- **{key}:** {value}"));
        }
        put("");
    }
    put("### Component Overrides");
    put("");
    if notes.components.is_empty() {
        put("- No overrides — use Master component specs");
    }
    for component in &notes.components {
        put(&format!("- {component}"));
    }
    put("");
    put("---");
    put("");
    put("## Page-Specific Components");
    put("");
    put("- No unique components for this page");
    put("");
    put("---");
    put("");
    put("## Recommendations");
    put("");
    for recommendation in &notes.recommendations {
        put(&format!("- {recommendation}"));
    }
    finish(lines)
}

fn text_or_null(text: &str) -> Value {
    if text.is_empty() {
        Value::Null
    } else {
        Value::from(text)
    }
}

/// The recommendation as JSON, with what was saved when something was.
pub fn json(design: &Design, saved: Option<&Saved>) -> Value {
    let style = &design.style;
    let mut colours = Map::new();
    for (_, role, variable) in ROLES {
        let value = design.palette.get(role);
        if !value.is_empty() {
            colours.insert(
                (*role).to_owned(),
                json!({"value": value, "variable": variable}),
            );
        }
    }
    let typography = design.typography.as_ref().map(|pairing| {
        json!({
            "pairing": pairing.get("Font Pairing Name"),
            "heading": pairing.get("Heading Font"),
            "body": pairing.get("Body Font"),
            "category": text_or_null(pairing.get("Category")),
            "best_for": text_or_null(pairing.get("Best For")),
            "font_url": text_or_null(pairing.get("Google Fonts URL")),
            "css_import": text_or_null(pairing.get("CSS Import")),
            "tailwind_config": text_or_null(pairing.get("Tailwind Config")),
        })
    });
    let clauses: Vec<&str> = design
        .anti_patterns
        .split('+')
        .map(str::trim)
        .filter(|clause| !clause.is_empty())
        .collect();
    let mut report = json!({
        "query": design.query,
        "project": design.project,
        "category": design.category,
        "mode": design.mode.name(),
        "pattern": {
            "name": design.pattern.name,
            "sections": sections(design),
            "cta_placement": text_or_null(&design.pattern.cta_placement),
            "color_strategy": text_or_null(&design.pattern.color_strategy),
            "conversion": text_or_null(&design.pattern.conversion),
            "app_shell": design.pattern.app_shell,
        },
        "style": {
            "id": style.get("Style ID"),
            "name": style.get("Style Category"),
            "type": text_or_null(style.get("Type")),
            "keywords": text_or_null(style.get("Keywords")),
            "best_for": text_or_null(style.get("Best For")),
            "effects": text_or_null(style.get("Effects & Animation")),
            "performance": text_or_null(style.get("Performance")),
            "accessibility": text_or_null(style.get("Accessibility")),
            "light_mode": text_or_null(style.get("Light Mode ✓")),
            "dark_mode": text_or_null(style.get("Dark Mode ✓")),
        },
        "colours": {
            "roles": colours,
            "notes": text_or_null(design.palette.get("Notes")),
            "derived": design.palette_derived,
        },
        "typography": typography,
        "typography_mood": text_or_null(&design.typography_mood),
        "key_effects": text_or_null(&design.effects),
        "avoid": clauses,
        "severity": text_or_null(&design.severity),
        "activated_rules": design
            .activated
            .iter()
            .map(|(condition, actions)| json!({"condition": condition, "actions": actions}))
            .collect::<Vec<_>>(),
        "constraints": design.constraints,
        "sources": design
            .origins
            .iter()
            .map(|origin| json!({
                "part": origin.part,
                "file": origin.file,
                "row": origin.row,
                "name": origin.name,
            }))
            .collect::<Vec<_>>(),
    });
    if let (Some(saved), Value::Object(report)) = (saved, &mut report) {
        let paths = |paths: &[std::path::PathBuf]| -> Vec<String> {
            paths
                .iter()
                .map(|path| path.display().to_string())
                .collect()
        };
        report.insert(
            "saved".to_owned(),
            json!({
                "directory": saved.directory.display().to_string(),
                "written": paths(&saved.written),
                "kept": paths(&saved.kept),
            }),
        );
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_lines_fit_and_long_words_are_cut() {
        assert!(wrap("", "│     ").is_empty());
        assert_eq!(wrap("short text", "│     "), ["│     short text"]);
        let long = format!("{} {}", "word ".repeat(40), "x".repeat(200));
        let lines = wrap(&long, "│     ");
        assert!(lines.len() > 3);
        for line in &lines {
            assert!(width(line) <= WIDTH - 2, "{line}");
        }
        let joined: String = lines.concat();
        assert_eq!(joined.matches('x').count(), 200);
    }

    /// What can be printed or saved is bounded: the templates are fixed,
    /// a table cell is finite and a name is at most 80 characters. The
    /// largest document for any product type at this pin stays well under
    /// the limit held here.
    #[test]
    fn every_document_is_bounded_and_every_box_is_closed() {
        use crate::design::{Data, Outcome};
        let data = Data::load().expect("tables");
        let name = "N".repeat(80);
        let mut longest = (0, String::new());
        for product in data.product_types() {
            let Outcome::Made(design) = data.generate(product, Some(&name)).expect(product) else {
                panic!("{product}: no recommendation");
            };
            let notes = data.page_notes(&name, product).expect(product);
            let framed = boxed(&design);
            for line in framed.lines() {
                assert_eq!(width(line), WIDTH + 1, "{product}: {line}");
            }
            let report = serde_json::to_string_pretty(&json(&design, None)).expect("JSON");
            for (kind, text) in [
                ("box", framed),
                ("markdown", markdown(&design)),
                ("master", master(&design)),
                ("page", page(&design, &name, &notes)),
                ("json", report),
            ] {
                assert!(text.ends_with('\n') || kind == "json", "{product}: {kind}");
                assert!(!text.contains("\n\n\n"), "{product}: {kind} has a gap");
                if text.len() > longest.0 {
                    longest = (text.len(), format!("{kind} for {product}"));
                }
            }
        }
        assert!(longest.0 < 24 * 1024, "{longest:?}");
        println!("longest document: {longest:?}");
    }

    #[test]
    fn a_page_name_becomes_a_title() {
        assert_eq!(title("opening-hours"), "Opening Hours");
        assert_eq!(title("team_ROTA 4wk"), "Team Rota 4Wk");
    }
}
