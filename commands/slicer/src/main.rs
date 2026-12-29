//! Resolve reviewed OrcaSlicer profiles and prepare an offline, inspectable slice.
use anyhow::{bail, ensure, Context, Result};
use clap::Parser;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use stratum_safe_io::outln;

#[derive(Parser)]
#[command(
    version,
    about = "Resolve OrcaSlicer profiles and optionally slice one local model"
)]
struct Args {
    /// Explicit directories containing unpacked JSON profiles.
    #[arg(
        long,
        env = "ORCA_PROFILES",
        default_value = "/opt/stratum/bin/orca-profiles"
    )]
    profiles: Vec<PathBuf>,
    #[arg(long,value_parser=["machine","process","filament"])]
    list: Option<String>,
    #[arg(long = "match", requires = "list", default_value = "")]
    filter: String,
    #[arg(long, required_unless_present = "list", conflicts_with = "list")]
    printer: Option<String>,
    #[arg(long, required_unless_present = "list", conflicts_with = "list")]
    process: Option<String>,
    #[arg(long, required_unless_present = "list", conflicts_with = "list")]
    filament: Vec<String>,
    /// A new output directory. Existing results are never overwritten.
    #[arg(long, required_unless_present = "list", conflicts_with = "list")]
    out: Option<PathBuf>,
    /// Slice this trusted model after profile validation. Omit for presets alone.
    #[arg(long, conflicts_with = "list")]
    model: Option<PathBuf>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let index = profiles::Index::read(&args.profiles)?;
    if let Some(kind) = args.list {
        for name in index.list(&kind, &args.filter) {
            outln!("{name}")?;
        }
        return Ok(());
    }
    let machine = index.resolve("machine", args.printer.as_deref().unwrap(), None)?;
    let process = index.resolve("process", args.process.as_deref().unwrap(), Some(&machine))?;
    let mut materials = vec![];
    for material in &args.filament {
        let filament = index.resolve("filament", material, Some(&machine))?;
        profiles::check_process(&filament.fields, &process.system)?;
        materials.push(filament);
    }
    let home = tempfile::Builder::new().prefix("stratum-orca-").tempdir()?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700))?;
    fs::create_dir_all(home.path().join("data/system"))?;
    let stage = |preset: &profiles::Preset| index.stage(preset, home.path(), &args.profiles[0]);
    let filaments = materials
        .iter()
        .map(stage)
        .collect::<Result<Vec<_>>>()?
        .join(";");
    let mut presets = BTreeMap::from([
        ("printer.json".to_string(), &machine.fields),
        ("process.json".into(), &process.fields),
    ]);
    for (i, m) in materials.iter().enumerate() {
        presets.insert(format!("filament-{}.json", i + 1), &m.fields);
    }
    let out = args.out.unwrap();
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure!(!out.try_exists()?, "output already exists");
    let tmp = tempfile::Builder::new()
        .prefix(".slice-")
        .tempdir_in(parent)?;
    for (file, preset) in &presets {
        fs::write(tmp.path().join(file), serde_json::to_vec_pretty(preset)?)?;
    }
    slice(
        tmp.path(),
        args.model.as_deref(),
        &format!("{};{}", stage(&process)?, stage(&machine)?),
        &filaments,
        &presets,
        home.path(),
    )?;
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        tmp.path(),
        rustix::fs::CWD,
        &out,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    outln!(
        "{}",
        json!({"printer":machine.fields["name"],"process":process.fields["name"],"output":out,"presets":presets.keys().collect::<Vec<_>>()})
    )?;
    Ok(())
}

fn slice(
    folder: &Path,
    model: Option<&Path>,
    settings_files: &str,
    filaments: &str,
    presets: &BTreeMap<String, &Value>,
    home: &Path,
) -> Result<()> {
    let folder = folder.canonicalize()?;
    let model = model.map(Path::canonicalize).transpose()?;
    if let Some(path) = &model {
        let suffix = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            path.is_file() && matches!(suffix.as_str(), "stl" | "obj" | "amf" | "3mf"),
            "expected an STL, OBJ, AMF or 3MF file"
        );
    }
    let run = |extra: &[&str]| -> Result<()> {
        // Pass the original files so Orca applies its own default and variant rules.
        let status = Command::new("orca-slicer")
            .current_dir(&folder)
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", home)
            .env("LC_ALL", "C")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CACHE_HOME")
            .args(&model)
            .arg("--datadir")
            .arg(home.join("data"))
            .args([
                "--load-settings",
                settings_files,
                "--load-filaments",
                filaments,
                "--outputdir",
            ])
            .arg(&folder)
            .args(extra)
            .status()
            .context("cannot run the workspace orca-slicer")?;
        if !status.success() {
            let report = fs::read(folder.join("result.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
            let reason = report
                .as_ref()
                .and_then(|r| r["error_string"].as_str())
                .unwrap_or("no result");
            bail!("OrcaSlicer rejected the job ({status}): {reason}");
        }
        Ok(())
    };
    run(&["--export-settings", "settings.json"])?;
    let settings: Value = serde_json::from_slice(&fs::read(folder.join("settings.json"))?)?;
    profiles::reject_hooks(&settings)?;
    ensure!(
        settings["printer_settings_id"] == presets["printer.json"]["name"]
            && settings["print_settings_id"] == presets["process.json"]["name"],
        "OrcaSlicer selected different machine or process settings"
    );
    let ids = settings["filament_settings_id"]
        .as_array()
        .context("missing material settings")?;
    ensure!(
        ids.len() + 2 == presets.len()
            && ids
                .iter()
                .enumerate()
                .all(|(i, id)| id == &presets[&format!("filament-{}.json", i + 1)]["name"]),
        "OrcaSlicer selected different materials"
    );
    if model.is_none() {
        return Ok(());
    }
    run(&[
        "--arrange",
        "1",
        "--slice",
        "0",
        "--export-3mf",
        "model.gcode.3mf",
    ])?;
    let mut archive = zip::ZipArchive::new(fs::File::open(folder.join("model.gcode.3mf"))?)?;
    let mut plates = 0;
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        let Some(leaf) = file
            .name()
            .strip_prefix("Metadata/plate_")
            .and_then(|n| n.strip_suffix(".gcode"))
        else {
            continue;
        };
        let number = leaf.parse::<u32>()?;
        let raw = folder.join(format!("plate_{number}.gcode"));
        ensure!(
            file.size() > 0 && raw.metadata()?.len() == file.size(),
            "empty or inconsistent plate {number}"
        );
        use std::io::{BufReader, Read};
        let mut stream = BufReader::new(fs::File::open(raw)?);
        let mut compressed = file;
        let mut a = [0; 65536];
        let mut b = [0; 65536];
        loop {
            let n = compressed.read(&mut a)?;
            if n == 0 {
                break;
            }
            stream.read_exact(&mut b[..n])?;
            ensure!(a[..n] == b[..n], "mismatched G-code for plate {number}");
        }
        plates += 1;
    }
    if plates == 0 {
        bail!("no sliced plates in archive")
    }
    Ok(())
}
mod profiles;
