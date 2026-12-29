//! `pvgis-fetch` — PVGIS client for UK ground-solar yield and optimal tilt.
use clap::Parser;
use std::time::Duration;
use stratum_safe_io::{errln, outln, Unwritten};
use stratum_solar::{fetch, PvgisQuery, PvgisSummary};

#[derive(Parser)]
#[command(
    name = "pvgis-fetch",
    about = "PVGIS yield and optimal tilt for a UK site"
)]
struct Args {
    #[arg(long)]
    lat: f64,
    #[arg(long, allow_negative_numbers = true)]
    lon: f64,
    /// System DC capacity, kWp.
    #[arg(long)]
    kwp: f64,
    #[arg(long, default_value_t = 35.0)]
    tilt: f64,
    /// 0 = south, -90 = east, +90 = west.
    #[arg(long, allow_negative_numbers = true, default_value_t = 0.0)]
    azimuth: f64,
    /// System losses, percent.
    #[arg(long, default_value_t = 14.0)]
    loss: f64,
    /// Let PVGIS compute the optimal tilt and azimuth.
    #[arg(long)]
    optimal: bool,
    #[arg(long)]
    json: bool,
}

fn main() {
    let a = Args::parse();
    let query = PvgisQuery {
        lat: a.lat,
        lon: a.lon,
        kwp: a.kwp,
        tilt: a.tilt,
        azimuth: a.azimuth,
        loss: a.loss,
        optimal: a.optimal,
    };

    let s = match fetch(&query, Duration::from_secs(30)) {
        Ok(v) => v,
        Err(e) => {
            errln!("PVGIS error: {e}");
            std::process::exit(2);
        }
    };

    let printed = if a.json {
        outln!(
            "{}",
            serde_json::to_string_pretty(&s).expect("serialisable summary")
        )
    } else {
        summary(&a, &s)
    };
    if let Err(e) = printed {
        errln!("{e}");
        std::process::exit(2);
    }
}

fn summary(a: &Args, s: &PvgisSummary) -> Result<(), Unwritten> {
    outln!(
        "PVGIS @ {:.3},{:.3} | tilt {}° az {}° | {:.0} kWh/yr | {} kWh/kWp/yr | POA {} kWh/m²",
        s.location.lat.unwrap_or(a.lat),
        s.location.lon.unwrap_or(a.lon),
        s.tilt_deg
            .map(|v| v.to_string())
            .unwrap_or_else(|| "None".into()),
        s.azimuth_deg
            .map(|v| v.to_string())
            .unwrap_or_else(|| "None".into()),
        s.annual_kwh.unwrap_or(0.0),
        s.specific_yield_kwh_per_kwp
            .map(|v| v.to_string())
            .unwrap_or_else(|| "None".into()),
        s.annual_poa_kwh_m2
            .map_or("unknown".into(), |p| format!("{p:.0}")),
    )
}
