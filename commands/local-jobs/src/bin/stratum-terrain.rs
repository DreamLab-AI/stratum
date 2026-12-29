//! Build a fresh geographic world from member-selected map data.
use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand};
use rustix::fs::{renameat_with, RenameFlags, CWD};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use stratum_local_jobs::{capture, command, offline, run};
use stratum_safe_io::outln;
use walkdir::WalkDir;
use zip::{write::SimpleFileOptions, ZipWriter};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Resolve a name from a local JSON object of named bounds.
    Geocode { places: PathBuf, name: String },
    /// Download one bounded public Overpass extract. Requires --online.
    OsmFetch {
        #[arg(allow_hyphen_values = true)]
        bbox: String,
        output: PathBuf,
        #[arg(long)]
        online: bool,
    },
    /// Render local JSON in a new output directory with no network by default.
    Generate {
        #[arg(allow_hyphen_values = true)]
        bbox: String,
        map: PathBuf,
        output: PathBuf,
        #[arg(long, default_value_t = 1)]
        scale: u32,
        #[arg(long, default_value_t = 20, allow_hyphen_values = true)]
        ground: i32,
        #[arg(long, allow_hyphen_values = true)]
        spawn: Option<String>,
        /// Allow Arnis to request AWS elevation and ESA land cover.
        #[arg(long)]
        online_terrain: bool,
    },
}
fn numbers<const N: usize>(value: &str) -> Result<[f64; N]> {
    let parts = value
        .split(',')
        .map(|s| s.trim().parse())
        .collect::<Result<Vec<f64>, _>>()?;
    parts
        .try_into()
        .map_err(|_| anyhow::anyhow!("expected {N} coordinates"))
}
fn bounds(input: &str, scale: u32) -> Result<String> {
    let [s, w, n, e] = numbers(input)?;
    ensure!(
        (1..=10).contains(&scale)
            && s >= -85.
            && n <= 85.
            && w >= -180.
            && e <= 180.
            && s < n
            && w < e,
        "invalid bounds or scale"
    );
    ensure!(
        (n - s).max(e - w) * 112000. * f64::from(scale) <= 4096.,
        "reduce the bounds or scale to stay within 4096 blocks per side"
    );
    Ok(format!("{s},{w},{n},{e}"))
}
fn validate_map(data: &[u8]) -> Result<usize> {
    let doc: Value = serde_json::from_slice(data)?;
    ensure!(doc.get("remark").is_none(), "incomplete Overpass response");
    let items = doc["elements"]
        .as_array()
        .context("expected Overpass JSON")?;
    ensure!(!items.is_empty(), "empty map");
    Ok(items.len())
}
fn parent(output: &Path) -> &Path {
    output
        .parent()
        .filter(|x| !x.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
fn package(world: &Path, output: &Path) -> Result<()> {
    let mut archive = ZipWriter::new(File::create_new(output)?);
    let mut regions = 0;
    for entry in WalkDir::new(world).sort_by_file_name() {
        let entry = entry?;
        if entry.file_type().is_dir() {
            continue;
        }
        ensure!(entry.file_type().is_file(), "unexpected world entry");
        let path = entry.path().strip_prefix(world)?;
        let name = path.to_str().context("invalid filename")?;
        ensure!(!name.contains(['\\', ':']), "invalid archive name");
        if name.starts_with("region/") && name.ends_with(".mca") && entry.metadata()?.len() > 8192 {
            regions += 1;
        }
        archive.start_file(format!("World/{name}"), SimpleFileOptions::default())?;
        io::copy(&mut stratum_safe_io::open(entry.path())?, &mut archive)?;
    }
    ensure!(
        regions > 0 && world.join("level.dat").metadata()?.len() > 0,
        "missing level or region data"
    );
    archive.finish()?;
    Ok(())
}
fn main() -> Result<()> {
    match Cli::parse().action {
        Action::Geocode { places, name } => {
            let gazetteer: Value = serde_json::from_slice(&stratum_safe_io::read(places)?)?;
            outln!(
                "{}",
                bounds(gazetteer[&name].as_str().context("unknown place")?, 1)?
            )?;
        }
        Action::OsmFetch {
            bbox,
            output,
            online,
        } => {
            ensure!(online, "remote map requests require --online");
            ensure!(!output.try_exists()?, "choose a new map file");
            let bbox = bounds(&bbox, 1)?;
            let query=format!("[out:json][timeout:90][bbox:{bbox}];(way[~\"^(building|highway|natural|landuse|leisure|waterway|railway|barrier|amenity)$\"~\".\"];relation[~\"^(building|natural|landuse)$\"~\".\"];node[natural=tree];);out body;>;out skel qt;");
            let tmp = tempfile::tempdir()?;
            let mut cmd = command("curl", tmp.path())?;
            cmd.args([
                "--disable",
                "--silent",
                "--get",
                "--retry",
                "2",
                "--retry-delay",
                "3",
                "--retry-max-time",
                "20",
                "--fail",
                "--max-time",
                "110",
                "--max-filesize",
                "33554432",
                "--user-agent",
                "Stratum-TerraCraft/1.0",
                "--data-urlencode",
            ])
            .arg(format!("data={query}"))
            .arg("https://overpass-api.de/api/interpreter");
            let (status, data) = run(&mut cmd, 115, 32 * 1024 * 1024)?;
            ensure!(status == 0, "Overpass retrieval failed");
            validate_map(&data)?;
            let mut pending = tempfile::NamedTempFile::new_in(parent(&output))?;
            pending.write_all(&data)?;
            pending.persist_noclobber(output)?;
        }
        Action::Generate {
            bbox,
            map,
            output,
            scale,
            ground,
            spawn,
            online_terrain,
        } => {
            let bbox = bounds(&bbox, scale)?;
            ensure!((-62..=250).contains(&ground), "invalid ground level");
            ensure!(!output.try_exists()?, "choose a new output directory");
            ensure!(
                map.is_file() && map.metadata()?.len() <= 32 * 1024 * 1024,
                "expected local map up to 32 MiB"
            );
            let data = stratum_safe_io::read(map)?;
            let count = validate_map(&data)?;
            if !online_terrain {
                offline()?;
            }
            let job = tempfile::tempdir()?;
            let stage = tempfile::tempdir_in(parent(&output))?;
            let worlds = job.path().join("worlds");
            fs::create_dir(&worlds)?;
            fs::write(job.path().join("source.json"), &data)?;
            let mut cmd = command("arnis", job.path())?;
            cmd.args(["--file", "source.json", "--output-dir"])
                .arg(&worlds)
                .arg(format!("--bbox={bbox}"))
                .arg(format!("--scale={scale}"))
                .arg(format!("--ground-level={ground}"))
                .args([
                    "--overture=false",
                    "--canopy-height=false",
                    "--no-3d",
                    "--no-tile-archive",
                    "--fillground",
                ]);
            if let Some(pair) = &spawn {
                let [lat, lon] = numbers(pair)?;
                let [s, w, n, e] = numbers(&bbox)?;
                ensure!(
                    (s..=n).contains(&lat) && (w..=e).contains(&lon),
                    "spawn outside map"
                );
                cmd.arg(format!("--spawn-lat={lat}"))
                    .arg(format!("--spawn-lng={lon}"));
            }
            if online_terrain {
                cmd.args(["--mode", "geo-terrain", "--aws-only-elevation"]);
            } else {
                cmd.args(["--mode", "geo-only"]);
            }
            let (status, log) = capture(&mut cmd, 900, 8 * 1024 * 1024, true)?;
            ensure!(status == 0, "Arnis failed, check map data and CLI version");
            let report = String::from_utf8_lossy(&log).to_lowercase();
            if online_terrain
                && [
                    "failed to download tile",
                    "tile download failed",
                    "flat ground",
                    "elevation unavailable",
                    "elevation failed",
                ]
                .iter()
                .any(|s| report.contains(s))
            {
                bail!("incomplete elevation data, no output published");
            }
            let entries = fs::read_dir(&worlds)?.collect::<io::Result<Vec<_>>>()?;
            ensure!(
                entries.len() == 1 && entries[0].file_type()?.is_dir(),
                "expected one new world"
            );
            let zip = stage.path().join("world.zip");
            package(&entries[0].path(), &zip)?;
            let mut digest = Sha256::new();
            io::copy(&mut File::open(zip)?, &mut digest)?;
            let receipt = json!({"bbox":bbox,"map_sha256":format!("{:x}",Sha256::digest(&data)),
                "zip_sha256":format!("{:x}",digest.finalize()),"elements":count,"scale":scale,"ground":ground,"spawn":spawn,
                "online_terrain":online_terrain,"warnings":report.lines().filter(|l|l.contains("warning")).count(),
                "osm_attribution":"For OpenStreetMap inputs: © OpenStreetMap contributors https://www.openstreetmap.org/copyright"});
            fs::write(
                stage.path().join("receipt.json"),
                serde_json::to_vec_pretty(&receipt)?,
            )?;
            renameat_with(CWD, stage.path(), CWD, output, RenameFlags::NOREPLACE)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn a_world_is_packed_whole_and_a_wrong_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("New World");
        fs::create_dir_all(world.join("region")).unwrap();
        let output = |name: &str| dir.path().join(name);
        let refused = |name: &str, why: &str| {
            let error = format!("{:#}", package(&world, &output(name)).unwrap_err());
            assert!(error.contains(why), "{error}");
        };
        fs::write(world.join("level.dat"), b"level").unwrap();
        // A region file is a table of 8192 bytes and then its chunks.
        fs::write(world.join("region/r.0.0.mca"), [0; 8192]).unwrap();
        refused("empty.zip", "missing level or region data");
        let region: Vec<u8> = (0..100_000u32).map(|i| (i ^ (i >> 7)) as u8).collect();
        fs::write(world.join("region/r.0.0.mca"), &region).unwrap();
        fs::write(world.join("região.txt"), b"").unwrap();
        package(&world, &output("world.zip")).unwrap();

        let mut archive = zip::ZipArchive::new(File::open(output("world.zip")).unwrap()).unwrap();
        let mut found = vec![];
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            assert_eq!(file.compression(), zip::CompressionMethod::Deflated);
            let name = file.name().unwrap().to_string();
            let mut bytes = vec![];
            file.read_to_end(&mut bytes).unwrap();
            found.push((name, bytes));
        }
        let expected = [
            ("World/level.dat", b"level".to_vec()),
            ("World/region/r.0.0.mca", region),
            ("World/região.txt", vec![]),
        ];
        assert_eq!(found, expected.map(|(name, bytes)| (name.into(), bytes)));

        // An existing file is kept, and neither a link nor an odd name goes in.
        assert!(package(&world, &output("world.zip")).is_err());
        fs::write(world.join("a:b"), b"").unwrap();
        refused("name.zip", "invalid archive name");
        fs::remove_file(world.join("a:b")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", world.join("link")).unwrap();
        refused("link.zip", "unexpected world entry");
        fs::remove_file(world.join("link")).unwrap();
        fs::write(world.join("level.dat"), b"").unwrap();
        refused("level.zip", "missing level or region data");
    }
}
