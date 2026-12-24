---
name: terracraft
description: "Generate Minecraft worlds from real places with Arnis. Convert OpenStreetMap streets and buildings into a bounded world archive with optional elevation."
---
# Build a geographic world

Use the member's stratum-terrain and arnis commands. The examples use invented data. From a private output directory run

```sh
examples="$SKILL/examples"   # SKILL is this skill's installed directory
stratum-terrain geocode "$examples/places.json" 'example park'
stratum-terrain generate 0,0,0.0005,0.0005 "$examples/park.json" park
```

Use south,west,north,east in degrees. Confirm the box with the requester, particularly for ambiguous place names. Use a matching local map extract. Choose `--scale` from 1 to 10, `--ground` from -62 to 250 or `--spawn LAT,LON` inside the box. Keep each side within 4096 blocks. Default generation uses flat ground and blocks IP sockets. Optional imagery warnings can occur offline.

Only with permission to disclose the area and a matching network grant, use `stratum-terrain osm-fetch BBOX new-map.json --online`. This uses curl to query overpass-api.de. Reuse the saved file. For elevation add `--online-terrain` to generate with access to s3.amazonaws.com and esa-worldcover.s3.eu-central-1.amazonaws.com. Arnis 3.4.0 also tries api.github.com on start, to look for a newer release. Default generation blocks that request with every other IP socket; with `--online-terrain` nothing blocks it, so leave that host out of the workspace's allowlist. It carries no map data. If tiles fail, report the failure. Ask before switching to flat ground. This version of Arnis has no local GeoTIFF input.

For enrichment edit tags on a copy. Review changes against the source before generation. Keep coordinates private unless a separate model application has permission to process them.

Check receipt.json for bounds, warnings and hashes, then inspect world.zip and retain the input file. Use a fresh destination for each run. Preserve © OpenStreetMap contributors and the [licence information](https://www.openstreetmap.org/copyright) for real OSM inputs.
