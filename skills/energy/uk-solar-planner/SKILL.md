---
name: uk-solar-planner
description: Screen UK ground-mounted solar layouts, row shading, capacity and yield locally, with optional Quartz weather forecasts and OpenDSS feeder checks, and with site mapping and Blender review where those separately supplied applications are bound.
---

# UK ground-mounted solar

Use for preliminary scenarios. Record the site, usable boundary, assumptions, data dates and uncertainty. The coordinate check is a bounding box only. Verify jurisdiction independently.

## Size the array offline

```sh
solar-optimize --lat 52.2 --lon -1.5 --area-ha 20 --tilt 30 --specific-yield 950
```

Use gross hectares with explicit --exclusion-pct for tracks, buffers and infrastructure. The default is 8%. For an already clipped usable area set exclusions to zero. Set --module-area in square metres, --module-slant in metres, --module-wp in watts and --modules-high for the rack. The output counts complete stacks. This area estimate ignores partial rows, terrain, setbacks beyond the exclusions and cable routes.

Pitch is the greater of the slant length divided by the GCR cap and the horizontal projection plus the winter-noon shadow from the rack rise. It assumes level ground and south-facing panels. Report DC MWp separately from inverter AC limits and approved export. Site yield is the net kWh per installed kWp multiplied by DC capacity. Offline, --losses is ignored, so a --specific-yield must already be net of losses; a PVGIS yield includes no loss for shading between rows or inverter clipping. A default offline assumption or land tilt heuristic needs explicit labelling. Land use is gross hectares per DC MW. A warning that it is denser than the band usually means exclusions are understated; the band's DESNZ label is unverified, so report it as a rule of thumb.

## Verify the site and yield

Where a QGIS application and its skill are bound to the workspace (they are not published with this module), use them; otherwise ask the member for the measurements and record the gap. Check the boundary in a suitable metric CRS, clip exclusions, inspect slope and aspect, then compare independent flood, land classification, habitat, access and connection layers. Record missing datasets. Check current local planning and network guidance for the jurisdiction with a qualified reviewer before relying on any screen.

Only with approval to share site data with JRC, run

```sh
pvgis-fetch --lat 52.2 --lon -1.5 --kwp 1 --optimal --json
solar-optimize --lat 52.2 --lon -1.5 --area-ha 20 --tilt land --online
```

Compare fixed-tilt scenarios and --tilt pvgis. PVGIS uses zero for south. Check monthly distribution and document losses. An error from PVGIS, including a redirect while the service is withdrawn, stops the command: it never falls back to an offline figure by itself. If offline, denied or refused, retain the local estimate and identify gaps.

## Inspect the geometry

This step needs a Blender application bound to the workspace and its skill, which are not published with this module; without them skip it and say so. With them and explicit trusted Python permission, review [array.py](tools/array.py), substitute the report’s dimensions, pitch, tilt and solar altitude, then send the source as shared_scene_python. Use a small sample in an isolated scene. The new collection includes a camera and sun and can affect lighting. Inspect it with shared_scene_view. A negative noon margin indicates shading. Check earlier and later hours separately. Remove only the sample collection after review with permission. No project is saved automatically.

## Optional forecast and feeder scenarios

Run from this skill directory with independently provisioned interpreters: `OpenDSSDirect.py==0.9.4` behind `GRID_PYTHON`, and `quartz-solar-forecast==1.2.11` on Python 3.11 behind `FORECAST_PYTHON`. Only with approval to share the site coordinates with Open-Meteo, and only where workspace egress allows `api.open-meteo.com`, run [forecast.py](tools/forecast.py). Arguments are latitude, longitude, DC kWp, tilt and compass bearing (180 south). Quartz scales from 4 kWp above that capacity. Flag extrapolation and check held-out measurements before any operational use.

```sh
"$FORECAST_PYTHON" -I tools/forecast.py --online 52.2 -1.5 14926 30 180
"$GRID_PYTHON" -I tools/grid.py --kv 11 --km 2 --r 0.15 --x 0.1 --amps 200 --export-kw 1000 --fault-mva 250 --source-pu 1
```

[grid.py](tools/grid.py) compares no export with unity-power-factor AC export on a balanced radial feeder. Replace the illustrative line voltage, length, positive-sequence resistance and reactance in ohms/km, thermal rating, three-phase source fault level and source voltage with verified inputs. Sweep export levels and report voltage rise and loading. This snapshot omits other customers, controls, contingencies and protection. It cannot establish hosting capacity or connection approval. Refer the network model to the DNO.

Deliver the assumptions, capacity and yield ranges, evidence for each optional stage actually run and unresolved constraints. State in the deliverable that it is a first screen and does not replace a survey, a physical layout, a yield study or a connection offer. Keep coordinates, logs and network data within the approved workspace.
