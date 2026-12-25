use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_solar-optimize"))
        .args(["--lat", "52.2", "--lon", "-1.5", "--area-ha", "20"])
        .args(args)
        .output()
        .unwrap()
}
#[test]
fn whole_stacks_and_explicit_net_yield() {
    let out = run(&["--tilt", "30", "--specific-yield", "1000"]);
    assert!(out.status.success());
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["capacity"]["module_count"], 25298);
    assert_eq!(data["yield"]["annual_generation_mwh"], 14925.8);
    assert_eq!(data["yield"]["source"], "user-supplied net scenario");
    assert_eq!(data["spacing"]["winter_noon_sun_altitude_deg"], 14.36);
}
#[test]
fn no_implicit_egress_or_invalid_geometry() {
    let out = run(&[]);
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["yield"]["source"], "offline assumption");
    for bad in [
        ["--tilt", "pvgis"],
        ["--tilt", "NaN"],
        ["--modules-high", "0"],
        ["--module-area", "0"],
        ["--exclusion-pct", "100"],
        ["--gcr-cap", "1.1"],
        ["--losses", "NaN"],
    ] {
        assert!(!run(&bad).status.success(), "{bad:?}");
    }
}
