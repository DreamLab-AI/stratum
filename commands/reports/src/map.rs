//! Render one validated dependency graph without evaluating input as markup.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    name: String,
    visibility: f64,
    evolution: f64,
    #[serde(default)]
    anchor: bool,
}

impl Node {
    fn xy(&self) -> (f64, f64) {
        (65. + self.evolution * 660., 622. - self.visibility * 525.)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Map {
    name: String,
    components: Vec<Node>,
    dependencies: Vec<[String; 2]>,
}

#[derive(Deserialize)]
struct Collection {
    templates: BTreeMap<String, Map>,
}

fn parse_owm(input: &str) -> Result<Map> {
    let mut map = Map {
        name: String::new(),
        components: vec![],
        dependencies: vec![],
    };
    for (index, line) in input.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if let Some(title) = line.strip_prefix("title ") {
            ensure!(map.name.is_empty(), "duplicate title");
            map.name = title.trim().into();
        } else if let Some(item) = line
            .strip_prefix("component ")
            .or_else(|| line.strip_prefix("anchor "))
        {
            let (label, coords) = item.split_once('[').context("missing coordinates")?;
            let (v, e) = coords
                .strip_suffix(']')
                .and_then(|s| s.split_once(','))
                .context("expected [visibility,evolution]")?;
            map.components.push(Node {
                name: label.trim().into(),
                visibility: v.trim().parse()?,
                evolution: e.trim().parse()?,
                anchor: line.starts_with("anchor "),
            });
        } else if let Some((a, b)) = line.split_once("->") {
            map.dependencies.push([a.trim().into(), b.trim().into()]);
        } else {
            bail!("unsupported map syntax at line {}", index + 1);
        }
    }
    Ok(map)
}

fn label(name: &str, max: usize) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name == name.trim()
            && name.chars().count() <= max
            && !name.contains(['"', '[', ']', '<', '>', ';', '\\'])
            && !name.contains("%%")
            && !name.chars().any(char::is_control),
        "invalid map label {name:?} (limit {max} characters)"
    );
    Ok(())
}

fn validate(map: &Map) -> Result<Vec<(usize, usize)>> {
    label(&map.name, 56)?;
    ensure!(
        (1..=14).contains(&map.components.len()),
        "use 1 to 14 nodes per map"
    );
    let mut ids = BTreeMap::new();
    for (i, node) in map.components.iter().enumerate() {
        label(&node.name, 26)?;
        ensure!(
            !["title ", "component ", "anchor ", "//"]
                .iter()
                .any(|s| node.name.starts_with(s)),
            "reserved OWM node prefix"
        );
        ensure!(
            ids.insert(node.name.as_str(), i).is_none(),
            "duplicate node {}",
            node.name
        );
        ensure!(
            (0.0..=1.).contains(&node.visibility) && (0.0..=1.).contains(&node.evolution),
            "coordinates outside 0..1"
        );
        let (x, y) = node.xy();
        for prev in &map.components[..i] {
            let (px, py) = prev.xy();
            ensure!(
                (x - px).hypot(y - py) > 24.,
                "overlap between {} and {}",
                prev.name,
                node.name
            );
        }
    }
    let mut edges = BTreeSet::new();
    for [a, b] in &map.dependencies {
        let id = |n: &str| {
            ids.get(n)
                .copied()
                .with_context(|| format!("unknown component {n}"))
        };
        ensure!(
            a != b && edges.insert((id(a)?, id(b)?)),
            "duplicate or self dependency {a} -> {b}"
        );
    }
    Ok(edges.into_iter().collect())
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn tex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' | '%' | '$' | '#' | '_' | '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            '~' => out.push_str(r"\textasciitilde{}"),
            '^' => out.push_str(r"\textasciicircum{}"),
            _ => out.push(c),
        }
    }
    out
}

fn draw(map: &Map, edges: &[(usize, usize)]) -> Result<(String, String)> {
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1100 700" role="img" aria-labelledby="title desc">
<title id="title">{}</title><desc id="desc">Visibility increases upwards and evolution to the right. Arrows point to dependencies. Orange nodes are user anchors.</desc>
<rect width="1100" height="700" fill="white"/>
<defs><marker id="arrow" viewBox="0 0 10 10" refX="10" refY="5" markerWidth="5" markerHeight="5" orient="auto"><path fill="#546b82" d="M0 0L10 5L0 10Z"/></marker></defs>
<style>text{{font:20px sans-serif;fill:#17324c}}.number{{fill:white;font:bold 14px sans-serif;text-anchor:middle}}g.node:is(:hover,:focus) circle{{fill:#00796b}}g.node:is(:hover,:focus) text.label{{text-decoration:underline}}</style>
<text x="36" y="43" style="font:bold 27px sans-serif">{}</text>
<text transform="translate(22 405) rotate(-90)">Visibility</text>
<text x="765" y="86" style="font-weight:bold">Components</text>"##,
        xml(&map.name),
        xml(&map.name)
    );
    let mut tikz = format!(
        r"\resizebox{{\linewidth}}{{!}}{{%
\begin{{tikzpicture}}[x=1pt,y=-1pt,inner sep=0pt,font=\sffamily\fontsize{{20}}{{23}}\selectfont]
\definecolor{{ink}}{{HTML}}{{17324C}}
\definecolor{{anchorfill}}{{HTML}}{{A23D18}}
\path[use as bounding box] (0,0) rectangle (1100,700);
\node[anchor=west,text=ink] at (36,35) {{\bfseries\fontsize{{26}}{{30}}\selectfont {}}};
\node[rotate=90,text=ink] at (20,360) {{Visibility}};
\node[anchor=west,text=ink] at (765,80) {{\bfseries Components}};",
        tex(&map.name)
    );
    for (i, stage) in ["Genesis", "Custom", "Product", "Commodity"]
        .iter()
        .enumerate()
    {
        // Scale the .2, .5 and .8 boundaries with the same transform as Node::xy.
        let edges = [45, 197, 395, 593, 745];
        let left = edges[i];
        let width = edges[i + 1] - left;
        let mid = left + width / 2;
        let shade = if i % 2 == 0 { "EDF3F8" } else { "F6F8FB" };
        writeln!(
            svg,
            r##"<rect x="{left}" y="77" width="{width}" height="565" fill="#{shade}"/><text x="{mid}" y="674" text-anchor="middle">{stage}</text>"##
        )?;
        writeln!(
            tikz,
            r"\definecolor{{band}}{{HTML}}{{{shade}}}\fill[band] ({left},77) rectangle ++({width},565);\node[text=ink] at ({mid},668) {{{stage}}};"
        )?;
    }
    for &(a, b) in edges {
        let (x, y) = map.components[a].xy();
        let (u, v) = map.components[b].xy();
        let ratio = 13. / (x - u).hypot(y - v);
        let tx = u + (x - u) * ratio;
        let ty = v + (y - v) * ratio;
        writeln!(
            svg,
            r##"<path stroke="#546b82" stroke-width="2" marker-end="url(#arrow)" d="M{x} {y}L{tx} {ty}"><title>{} depends on {}</title></path>"##,
            xml(&map.components[a].name),
            xml(&map.components[b].name)
        )?;
        writeln!(
            tikz,
            r"\draw[ink!75,line width=1.6pt,->,shorten >=13pt] ({x},{y}) -- ({u},{v});"
        )?;
    }
    for (i, node) in map.components.iter().enumerate() {
        let (x, y) = node.xy();
        let n = i + 1;
        let row = 112 + 37 * i;
        let (colour, fill) = if node.anchor {
            ("A23D18", "anchorfill")
        } else {
            ("17324C", "ink")
        };
        writeln!(
            svg,
            r##"<g class="node" tabindex="0"><title>{name} · visibility {vis} · evolution {ev}</title><circle cx="{x}" cy="{y}" r="12" fill="#{colour}"/><text class="number" x="{x}" y="{baseline}">{n}</text><text class="label" x="765" y="{row}">{n}. {name}</text></g>"##,
            name = xml(&node.name),
            vis = node.visibility,
            ev = node.evolution,
            baseline = y + 5.
        )?;
        writeln!(
            tikz,
            r"\fill[{fill}] ({x},{y}) circle[radius=12pt];\node[white] at ({x},{y}) {{\bfseries\fontsize{{14}}{{16}}\selectfont {n}}};\node[anchor=west,text=ink] at (765,{row}) {{{n}. {}}};",
            tex(&node.name)
        )?;
    }
    svg.push_str("</svg>\n");
    tikz.push_str("\\end{tikzpicture}%\n}\n");
    Ok((svg, tikz))
}

pub fn render(source: &Path, out: &Path, template: Option<&str>) -> Result<()> {
    let input = stratum_safe_io::read_to_string(source)?;
    let map: Map = if let Some(key) = template {
        serde_json::from_str::<Collection>(&input)?
            .templates
            .remove(key)
            .context("unknown template")?
    } else if source.extension().is_some_and(|e| e == "owm") {
        parse_owm(&input)?
    } else {
        serde_json::from_str(&input)?
    };
    let edges = validate(&map)?;
    let (svg, tikz) = draw(&map, &edges)?;
    let mut owm = format!("title {}\n", map.name);
    let mut mmd = format!("wardley-beta\ntitle {}\n", map.name);
    for n in &map.components {
        let kind = if n.anchor { "anchor" } else { "component" };
        writeln!(owm, "{kind} {} [{}, {}]", n.name, n.visibility, n.evolution)?;
        writeln!(
            mmd,
            "{kind} \"{}\" [{}, {}]",
            n.name, n.visibility, n.evolution
        )?;
    }
    for [a, b] in &map.dependencies {
        writeln!(owm, "{a}->{b}")?;
        writeln!(mmd, "\"{a}\" -> \"{b}\"")?;
    }
    fs::create_dir(out).context("use a fresh map directory with an existing parent")?;
    for (name, content) in [
        ("map.svg", svg),
        ("map.tex", tikz),
        ("map.mmd", mmd),
        ("map.owm", owm),
        ("map.json", serde_json::to_string_pretty(&map)?),
    ] {
        fs::write(out.join(name), content)?;
    }
    Ok(())
}
