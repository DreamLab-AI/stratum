//! Offline workplace estimates and furniture schedule validation for members.
use anyhow::{ensure, Context, Result};
use clap::Parser;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, io::Read, path::PathBuf};
use stratum_safe_io::{out, outln};

const HEADER: &str = include_str!("../../../skills/aec/architecture-studio/products.csv");
const PROFILES: &str = include_str!("../../../skills/aec/architecture-studio/plugins/03-programming/skills/workplace-programmer/data/archetypes.json");

#[derive(Parser)]
#[command(version, about = "Offline estimates and furniture schedule checks")]
enum Command {
    /// List available workplace profiles and their baseline square feet per seat.
    List,
    /// Estimate rentable square feet for a seat count, including circulation.
    Plan { profile: String, seats: u32 },
    /// Print the blank UTF-8 FF&E schedule header.
    Template,
    /// Validate a local product CSV without modifying it.
    Check { path: PathBuf },
}

#[derive(Deserialize)]
struct Profile {
    id: String,
    sf_per_seat: u32,
    area_splits: BTreeMap<String, u32>,
}

impl Profile {
    fn plan(&self, seats: u32) -> Result<Value> {
        ensure!(seats > 0, "seats must be positive");
        ensure!(
            self.area_splits.values().sum::<u32>() == 100,
            "invalid area split"
        );
        let total = u64::from(seats) * u64::from(self.sf_per_seat);
        // Retain fractional square feet so small programmes reconcile too.
        let zones: BTreeMap<_, _> = self
            .area_splits
            .iter()
            .map(|(name, pct)| {
                (
                    name,
                    json!({"percent":pct, "sq_ft":total as f64*f64::from(*pct)/100.0}),
                )
            })
            .collect();
        Ok(
            json!({"profile":self.id,"seats":seats,"sq_ft_per_seat":self.sf_per_seat,
          "estimated_rentable_sq_ft":total,"zones":zones,"basis":"planning estimate, subject to project review"}),
        )
    }
}

fn check(input: impl Read) -> Result<usize> {
    let mut reader = csv::ReaderBuilder::new().from_reader(input);
    ensure!(
        reader.headers()?.iter().eq(HEADER.trim_end().split(',')),
        "expected the 33 fields from stratum-aec template in order"
    );
    let mut count = 0;
    for result in reader.records() {
        let row = result?;
        count += 1;
        let number = count + 1;
        ensure!(
            !row[2].trim().is_empty(),
            "record {number} lacks a product name"
        );
        for (i, field) in row.iter().enumerate() {
            ensure!(
                !field.trim_start().starts_with(['=', '+', '-', '@']),
                "record {number}, column {} has a formula-like prefix",
                i + 1
            );
        }
        for i in 10..=13 {
            if row[i].trim().is_empty() {
                continue;
            }
            let dim = row[i]
                .trim()
                .parse::<f64>()
                .with_context(|| format!("record {number}, column {} requires a number", i + 1))?;
            ensure!(
                dim.is_finite() && dim > 0.0,
                "record {number} has an invalid dimension"
            );
            ensure!(
                !row[14].trim().is_empty(),
                "record {number} requires a dimension unit"
            );
        }
        ensure!(
            matches!(row[14].trim(), "" | "in" | "cm" | "mm"),
            "record {number} has an invalid unit"
        );
        ensure!(
            matches!(
                row[31].trim(),
                "" | "saved" | "specified" | "quoted" | "archived"
            ),
            "record {number} has an invalid status"
        );
    }
    ensure!(count > 0, "no products found");
    Ok(count)
}

fn main() -> Result<()> {
    let profiles: Vec<Profile> = serde_json::from_str(PROFILES)?;
    match Command::parse() {
        Command::List => {
            for profile in profiles {
                outln!("{}\t{}", profile.id, profile.sf_per_seat)?
            }
        }
        Command::Plan { profile, seats } => {
            let p = profiles
                .iter()
                .find(|p| p.id == profile)
                .context("unknown profile, run stratum-aec list")?;
            outln!("{}", serde_json::to_string_pretty(&p.plan(seats)?)?)?;
        }
        Command::Template => out!("{HEADER}")?,
        Command::Check { path } => outln!(
            "{} product records checked",
            check(stratum_safe_io::open(path)?)?
        )?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_profile_reconciles() {
        let profiles: Vec<Profile> = serde_json::from_str(PROFILES).unwrap();
        assert_eq!(profiles.len(), 10);
        for p in profiles {
            assert!(p.plan(0).is_err());
            let v = p.plan(13).unwrap();
            let zones = v["zones"].as_object().unwrap();
            assert_eq!(zones.len(), 5);
            let sum: f64 = zones.values().map(|z| z["sq_ft"].as_f64().unwrap()).sum();
            assert!((sum - v["estimated_rentable_sq_ft"].as_f64().unwrap()).abs() < 1e-6);
            if p.id == "traditional-office" {
                assert_eq!(v["estimated_rentable_sq_ft"], 1950);
            }
        }
    }
    #[test]
    fn schedules() {
        let mut values = [""; 33];
        values[2] = "\"Oak, natural\nwide\"";
        values[10] = "48";
        values[14] = "in";
        values[31] = "specified";
        let csv = |fields: &[&str]| format!("{HEADER}{}\n", fields.join(","));
        assert_eq!(check(csv(&values).as_bytes()).unwrap(), 1);
        for (index, bad) in [
            (2, ""),
            (10, "NaN"),
            (10, "0"),
            (14, "ft"),
            (14, ""),
            (31, "gone"),
            (32, "  =1+2"),
        ] {
            let mut broken = values;
            broken[index] = bad;
            assert!(check(csv(&broken).as_bytes()).is_err());
        }
        assert!(check(csv(&values[..32]).as_bytes()).is_err());
        assert!(check(HEADER.as_bytes()).is_err());
        assert!(check(
            csv(&values)
                .replace("Link,Thumbnail", "Thumbnail,Link")
                .as_bytes()
        )
        .is_err());
    }
}
