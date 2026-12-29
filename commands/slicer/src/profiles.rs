//! Resolve inheritance and included templates before evaluating compatibility.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub struct Preset {
    pub path: String,
    pub system: String,
    pub fields: Value,
}

pub struct Index {
    presets: BTreeMap<(String, String), Vec<PathBuf>>,
    selectable: BTreeSet<(String, String)>,
}

fn read(path: &Path) -> Result<Value> {
    let s = stratum_safe_io::read_to_string(path)?;
    serde_json::from_str(s.trim_start_matches('\u{feff}'))
        .with_context(|| path.display().to_string())
}

fn selectable(v: &Value) -> bool {
    !matches!(v["instantiation"].as_str(), Some("false")) && v["instantiation"] != false
}

impl Index {
    pub fn read(roots: &[PathBuf]) -> Result<Self> {
        let mut index = Self {
            presets: BTreeMap::new(),
            selectable: BTreeSet::new(),
        };
        for root in roots {
            index.scan(
                &root
                    .canonicalize()
                    .with_context(|| root.display().to_string())?,
                0,
            )?;
            ensure!(
                !index.presets.is_empty(),
                "no unpacked OrcaSlicer JSON profiles in {}",
                root.display()
            );
        }
        Ok(index)
    }
    fn scan(&mut self, path: &Path, depth: u8) -> Result<()> {
        ensure!(depth <= 16, "profile tree too deep");
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let file = entry.path();
            if kind.is_dir() {
                self.scan(&file, depth + 1)?;
            } else if kind.is_file() && file.extension().is_some_and(|e| e == "json") {
                let v = read(&file)?;
                if let (Some(kind @ ("machine" | "filament" | "process")), Some(name)) =
                    (v["type"].as_str(), v["name"].as_str())
                {
                    let key = (kind.to_owned(), name.to_owned());
                    if selectable(&v) {
                        self.selectable.insert(key.clone());
                    }
                    let files = self.presets.entry(key).or_default();
                    if !files.contains(&file) {
                        files.push(file);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn list(&self, kind: &str, filter: &str) -> Vec<&str> {
        let needle = filter.to_lowercase();
        self.selectable
            .iter()
            .filter(|(k, n)| k == kind && n.to_lowercase().contains(&needle))
            .map(|(_, n)| n.as_str())
            .collect()
    }
    fn locate(&self, kind: &str, name: &str, near: Option<&Path>) -> Result<PathBuf> {
        let paths = self
            .presets
            .get(&(kind.into(), name.into()))
            .with_context(|| format!("missing {kind} preset {name}"))?;
        let score = |p: &PathBuf| {
            near.map_or(0, |base| {
                base.components()
                    .zip(p.components())
                    .take_while(|(a, b)| a == b)
                    .count()
            })
        };
        let best = paths.iter().max_by_key(|p| score(p)).unwrap();
        ensure!(
            paths.iter().filter(|p| score(p) == score(best)).count() == 1,
            "ambiguous {kind} preset {name}, select by JSON path or narrow --profiles"
        );
        Ok(best.clone())
    }
    fn expand(
        &self,
        kind: &str,
        path: &Path,
        chain: &mut Vec<PathBuf>,
        budget: &mut usize,
    ) -> Result<(Value, Option<String>)> {
        ensure!(
            chain.len() < 32 && !chain.iter().any(|p| p == path) && *budget > 0,
            "cyclic or oversized profile graph at {}",
            path.display()
        );
        *budget -= 1;
        chain.push(path.into());
        let v = read(path)?;
        ensure!(v["type"] == kind, "expected {kind} at {}", path.display());
        let name = v["name"].as_str().context("missing preset name")?;
        let mut result = json!({});
        let mut base = None;
        if let Some(parent) = v.get("inherits") {
            let parent = parent.as_str().context("invalid parent")?;
            if !parent.is_empty() {
                (result, base) =
                    self.expand(kind, &self.locate(kind, parent, Some(path))?, chain, budget)?;
            }
        }
        let fields = result.as_object_mut().unwrap();
        if let Some(includes) = v.get("include") {
            for template in includes.as_array().context("invalid include list")? {
                let file = self.locate(
                    kind,
                    template.as_str().context("invalid template")?,
                    Some(path),
                )?;
                let (layer, _) = self.expand(kind, &file, chain, budget)?;
                for (k, value) in layer.as_object().unwrap() {
                    if !matches!(
                        k.as_str(),
                        "name"
                            | "type"
                            | "from"
                            | "instantiation"
                            | "inherits"
                            | "setting_id"
                            | "filament_id"
                    ) {
                        fields.insert(k.clone(), value.clone());
                    }
                }
            }
        }
        fields.extend(v.as_object().unwrap().clone());
        fields.remove("include");
        if v["from"] == "system" && selectable(&v) {
            base = Some(name.to_string());
        }
        chain.pop();
        Ok((result, base))
    }
    // Orca resolves user presets by the source path inside its private data directory.
    // Stage only the selected user chain. The first profile root is the release tree.
    pub fn stage(&self, preset: &Preset, home: &Path, release: &Path) -> Result<String> {
        let mut source = PathBuf::from(&preset.path);
        let mut selected = None;
        let mut vendors = BTreeSet::new();
        for _ in 0..32 {
            let v = read(&source)?;
            if v["from"] == "system" {
                break;
            }
            ensure!(
                v["from"] == "User" || v["from"] == "user",
                "unknown profile source"
            );
            let kind = v["type"].as_str().context("missing profile type")?;
            ensure!(
                matches!(kind, "machine" | "process" | "filament"),
                "invalid type"
            );
            let name = v["name"].as_str().context("missing name")?;
            ensure!(
                !name.is_empty() && !name.contains(['/', ';', '\\']),
                "unsafe preset name"
            );
            ensure!(
                v["version"].is_string(),
                "user profile {name} requires its original version"
            );
            let folder = home.join("data/user/default").join(kind);
            fs::create_dir_all(&folder)?;
            let dst = folder.join(format!("{name}.json"));
            if dst.try_exists()? {
                ensure!(read(&dst)? == v, "conflicting user profiles for {name}");
            } else {
                fs::write(&dst, serde_json::to_vec(&v)?)?;
            }
            selected.get_or_insert(dst);
            source = self.locate(
                kind,
                v["inherits"].as_str().context("missing system parent")?,
                Some(&source),
            )?;
        }
        let Some(path) = selected else {
            return Ok(preset.path.clone());
        };
        let system = home.join("data/system");
        for entry in fs::read_dir(release.canonicalize()?)? {
            let path = entry?.path();
            if path.extension().is_some_and(|s| s == "json") && path.with_extension("").is_dir() {
                vendors.insert(path.with_extension(""));
                vendors.insert(path);
            }
        }
        ensure!(
            !vendors.is_empty(),
            "first profile root must contain the release vendor manifests"
        );
        for vendor in vendors {
            let target = system.join(vendor.file_name().unwrap());
            if !target.try_exists()? {
                std::os::unix::fs::symlink(vendor, target)?;
            }
        }
        let path = path.to_str().context("non-UTF8 temporary path")?;
        ensure!(!path.contains(';'), "ambiguous profile path separator");
        Ok(path.into())
    }

    pub fn resolve(&self, kind: &str, reference: &str, printer: Option<&Preset>) -> Result<Preset> {
        let path = if reference.ends_with(".json") {
            Path::new(reference).canonicalize()?
        } else {
            self.locate(kind, reference, printer.map(|p| Path::new(&p.path)))?
        };
        ensure!(
            selectable(&read(&path)?),
            "cannot select a template directly"
        );
        let (preset, base) = self.expand(kind, &path, &mut vec![], &mut 128)?;
        let base = base.context("preset lacks a selectable system ancestor")?;

        if let Some(printer) = printer {
            let name = &printer.system;
            let condition = &preset["compatible_printers_condition"];
            let names = &preset["compatible_printers"];
            ensure!(
                !empty(names) || !empty(condition),
                "no printer compatibility declared in {reference}"
            );
            if !empty(names) {
                ensure!(
                    contains(names, name),
                    "incompatible printer {name} for {reference}"
                );
            }
            ensure!(
                kind == "process" || empty(condition),
                "unsupported filament condition"
            );
        }
        reject_hooks(&preset)?;
        let path = path.to_str().context("non-UTF8 preset path")?.to_owned();
        ensure!(!path.contains(';'), "ambiguous profile path separator");
        Ok(Preset {
            path,
            system: base,
            fields: preset,
        })
    }
}

pub fn empty(v: &Value) -> bool {
    v.is_null()
        || v == ""
        || v.as_array()
            .is_some_and(|items| items.iter().all(|x| x == ""))
}
fn contains(v: &Value, name: &str) -> bool {
    v.as_array()
        .is_some_and(|items| items.iter().any(|x| x == name))
}
pub fn check_process(v: &Value, process: &str) -> Result<()> {
    let allowed = &v["compatible_prints"];
    ensure!(
        empty(allowed) || contains(allowed, process),
        "incompatible filament for {process}"
    );
    ensure!(
        empty(&v["compatible_prints_condition"]),
        "unsupported process condition"
    );
    Ok(())
}

pub fn reject_hooks(v: &Value) -> Result<()> {
    ensure!(
        empty(&v["post_process"]),
        "post-processing scripts are disabled"
    );
    for key in [
        "print_host",
        "printhost_apikey",
        "printhost_password",
        "printhost_user",
        "print_host_webui",
        "printhost_cafile",
    ] {
        ensure!(empty(&v[key]), "remove printer connection data ({key})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn put(root: &Path, name: &str, value: Value) {
        fs::write(
            root.join(format!("{name}.json")),
            format!("\u{feff}{value}"),
        )
        .unwrap();
    }
    fn index(root: &Path) -> Index {
        Index::read(&[root.to_owned()]).unwrap()
    }

    #[test]
    fn parent_then_includes_then_child() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        put(
            d,
            "base",
            json!({"type":"machine","name":"base","instantiation":"false","a":1,"b":1,"c":1}),
        );
        put(
            d,
            "layer",
            json!({"type":"machine","name":"layer","instantiation":"false","b":2,"c":2}),
        );
        put(
            d,
            "item",
            json!({"type":"machine","name":"Vendor Item","inherits":"base","include":["layer"],"from":"system","c":3}),
        );
        let data = index(d);
        assert_eq!(data.list("machine", "ITEM"), vec!["Vendor Item"]);
        let selected = data.resolve("machine", "Vendor Item", None).unwrap();
        let v = selected.fields;
        assert_eq!(
            (&v["a"], &v["b"], &v["c"]),
            (&json!(1), &json!(2), &json!(3))
        );
        assert!(data.resolve("machine", "base", None).is_err());
        assert!(data
            .resolve("filament", d.join("item.json").to_str().unwrap(), None)
            .is_err());
    }
    #[test]
    fn invalid_chain_and_ambiguous_presets_fail() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for parent in ["missing", "self"] {
            put(
                d,
                "self",
                json!({"type":"machine","name":"self","inherits":parent,"from":"system"}),
            );
            assert!(index(d).resolve("machine", "self", None).is_err());
        }
        for file in ["a", "b"] {
            put(
                d,
                file,
                json!({"type":"machine","name":"same","from":"system"}),
            );
        }
        assert!(index(d).resolve("machine", "same", None).is_err());
        assert!(index(d)
            .resolve("machine", d.join("a.json").to_str().unwrap(), None)
            .is_ok());
    }
    #[test]
    fn reject_printer_connections_scripts_and_mismatched_profiles() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        put(
            d,
            "machine",
            json!({"type":"machine","name":"A","from":"system"}),
        );
        put(
            d,
            "process",
            json!({"type":"process","name":"B","from":"system","compatible_printers":["different"]}),
        );
        let idx = index(d);
        let machine = idx.resolve("machine", "A", None).unwrap();
        assert!(idx.resolve("process", "B", Some(&machine)).is_err());
        assert!(check_process(&json!({"compatible_prints":["P"]}), "Q").is_err());
        assert!(reject_hooks(&json!({"post_process":["some-script"]})).is_err());
        assert!(reject_hooks(&json!({"printhost_apikey":"test"})).is_err());
        assert!(reject_hooks(&json!({"post_process":[""]})).is_ok());
    }
}
