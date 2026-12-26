# UK ground-mounted solar screening

Two commands for a first look at a ground-mounted solar site in the United Kingdom. `solar-optimize` works out row pitch, complete stacks of modules, capacity and annual output on the member's own machine. `pvgis-fetch` asks the European Commission's PVGIS service for a yield estimate. They serve the [planner skill](../../skills/energy/uk-solar-planner/SKILL.md) in the module [`energy`](../../skills/energy/README.md), which has examples and three optional tools.

The results are a screen and nothing more. They do not replace a survey, a physical layout, a yield study or a connection offer.

## Install

Build from this repository at a pinned revision:

```sh
cargo install --locked --path commands/solar --root <empty install root>
```

Then stage `solar-optimize` and `pvgis-fetch` into the workspace image. Run `cargo test --locked` in this directory for the checks; they use no network.

## Offline sizing

`solar-optimize` sends nothing unless `--online` is given. Give it a net specific yield for the scenario with `--specific-yield`. Without one it uses 975 kWh/kWp/year, labels the result `offline assumption` and adds a warning. `--losses` goes to PVGIS only; offline it is checked and ignored, so a `--specific-yield` must already be net of losses.

- **Pitch.** The greater of the winter-noon no-shade distance on level ground and the slant length divided by the cap on ground coverage (`--gcr-cap`, 0.5 by default).
- **Tilt.** `--tilt` takes a number, `land` or `pvgis`. `land` is a heuristic: eight degrees below the per-module optimum, held within 25 to 35 degrees. Offline it starts from 35 degrees, so it gives 27. `pvgis` needs `--online`.
- **Capacity.** Usable area after `--exclusion-pct` (8 by default) times ground coverage, divided by module area and rounded down to complete stacks of `--modules-high`. It is an area ratio: no rack, row or boundary is laid out.
- **Land use.** `ha_per_mw` is gross hectares, before exclusions, divided by DC megawatts. The band of 1.88 to 2.7 comes from the workflow this was adapted from and only raises a warning. The output calls it `desnz_2024_band_ha_per_mw`; no source for that attribution was checked for this publication, so do not cite it as a DESNZ figure. With the default 8% exclusions the result is denser than the band at most UK latitudes (the skill's example gives 1.34): read that as exclusions too small for a real site.
- **Bounds.** Latitude 49 to 61 and longitude -9 to 2. That is a box, not a check of jurisdiction.

## Online yield

With approval to share the site with the Joint Research Centre, `solar-optimize --online` and `pvgis-fetch` send the coordinates and system parameters to the [PVGIS 5.3 API](https://joint-research-centre.ec.europa.eu/photovoltaic-geographical-information-system-pvgis/using-pvgis-5/api-non-interactive-service_en) at `re.jrc.ec.europa.eu`. Nothing else is sent.

- The planner models due south even when PVGIS reports a different best azimuth, and reports both.
- `pvgis-fetch --json` reports PVGIS's `l_total` as `system_loss_pct`: the total loss from all effects, as a negative percentage, not the `--loss` input.
- The PVGIS yield carries no loss for shading between rows or for inverter clipping.
- Monthly values come from PVGIS. A reply without twelve valid months is refused.
- Any error stops the calculation; there is no silent fall back to the offline figure. Redirects are not followed, so when the service is withdrawn for maintenance the command reports the HTTP status and stops.
- Whether the workspace may reach that host at all is for workspace policy, not this command.

## Optional tools

The skill carries three Python scripts that these commands do not need. Each wraps a Python-only package, so it stays in Python:

- **Feeder check, offline.** Install `OpenDSSDirect.py==0.9.4` in its own Python environment and point `GRID_PYTHON` at its interpreter.
- **Weather forecast.** A separate Python 3.11 environment with `quartz-solar-forecast==1.2.11`; point `FORECAST_PYTHON` at its interpreter. That wheel carries its model as a pickle file (`quartz_solar_forecast/models/model-0.4.0.pkl`) and loads it when the script runs, so install it from a verified source with hashes. Importing the package also switches off certificate checking for Python's default HTTPS context in that process; the Open-Meteo calls go through `requests` and are not affected, by reading. Nothing is fetched from the Hugging Face Hub: this path does not use it, and the script sets `HF_HUB_OFFLINE`. It needs approved access to `api.open-meteo.com` and sends the site coordinates there, unrounded. Open-Meteo offers its free endpoint for non-commercial use; check its terms before any other use. Treat its logs and results as private.
- **Geometry review.** A script for a Blender session. It needs a Blender application bound to the workspace and that application's skill. Neither is published in this repository.

Keep those environments outside the skill store. Mapping in QGIS likewise needs a QGIS application, which is not published here. None of this needs a container socket, a display or a shared job queue.

## Check

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Fifteen tests: the spacing and tilt arithmetic, the PVGIS request and reply handling against fixed payloads, and the command's refusals. None contacts PVGIS.

## Licence

MIT OR Apache-2.0 ([LICENSE-MIT](LICENSE-MIT), [LICENSE-APACHE](LICENSE-APACHE)). See [NOTICE](NOTICE).
