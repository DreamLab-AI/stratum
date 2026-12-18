use super::{Args, Host};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

pub(super) fn alias(s: &str) -> Result<String, String> {
    if !s.is_empty()
        && s.len() <= 63
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        Ok(s.to_owned())
    } else {
        Err("expected a plain host alias".into())
    }
}

fn sample(path: &Path) -> Option<Host> {
    if path.extension()? != "json" || !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let name = alias(path.file_stem()?.to_str()?).ok()?;
    let file = File::open(path).ok()?;
    let age = file
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 65536 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let snap = &value["snapshot"];
    let cpu = snap["cpu_pct"].as_f64()?;
    let ram = snap["mem_pct"].as_f64()?;
    if value["v"] != 1 || !(0.0..=100.).contains(&cpu) || !(0.0..=100.).contains(&ram) {
        return None;
    }
    Some(Host {
        name,
        sample: Some((age, cpu, ram)),
    })
}

pub(super) fn read(args: &Args) -> Vec<Host> {
    let mut hosts: Vec<_> = fs::read_dir(&args.telemetry)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| sample(&entry.path()))
        .collect();
    hosts.sort_by(|a, b| a.name.cmp(&b.name));
    for name in &args.expect {
        if !hosts.iter().any(|host| &host.name == name) {
            hosts.push(Host {
                name: name.clone(),
                sample: None,
            });
        }
    }
    hosts
}

#[cfg(test)]
mod tests {
    use super::{read, Args};
    use clap::Parser;
    use std::fs;

    #[test]
    fn fixtures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fixture = r#"{"v":1,"snapshot":{"cpu_pct":6,"mem_pct":42}}"#;
        fs::write(root.join("alpha.json"), fixture).unwrap();
        fs::write(root.join("bad.json"), "{").unwrap();
        fs::write(root.join("invalid.json"), fixture.replace("42", "142")).unwrap();
        fs::write(root.join("unsafe\x1b.json"), fixture).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("alpha.json"), root.join("alias.json")).unwrap();
        let mut args = Args::parse_from([
            "test", "--expect", "alpha", "--expect", "beta", "--expect", "beta",
        ]);
        args.telemetry = root.into();
        let hosts = read(&args);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].name, "alpha");
        assert_eq!(hosts[1].name, "beta");
        assert_eq!(hosts[1].sample, None);
    }
}
