# Module: energy

| Skill | Use it to | Needs |
|---|---|---|
| `uk-solar-planner` | Screen a UK ground-mounted solar site: row spacing, complete stacks of modules, capacity and annual output, with optional PVGIS yield, weather forecast and feeder check | `solar-optimize` and `pvgis-fetch` ([commands/solar](../../commands/solar/README.md)); per option: `re.jrc.ec.europa.eu`, `api.open-meteo.com`, a Python environment |

The sizing runs offline and sends nothing. It is a first screen: it does not replace a survey, a layout, a yield study or a connection offer, and the skill says so in what it delivers.

**Hosts.** The catalogue names two hosts. `re.jrc.ec.europa.eu` receives the site coordinates and system parameters when the member asks for a PVGIS yield. `api.open-meteo.com` receives the coordinates when the member runs the forecast tool. Leave either out of workspace policy and that option is unavailable; the offline sizing is unaffected. `stratum-skills build` writes both into the store's `egress-allowlist.txt` whether or not the options will be used; give the egress proxy a copy without the line for any option that is not approved.

**Optional tools.** Three Python scripts sit in the skill: a feeder snapshot with OpenDSS (offline), a 48-hour forecast with Quartz, and a sample array for a Blender application's session (not published here; see below). Each needs an environment the administrator provides; [commands/solar](../../commands/solar/README.md) gives the pinned versions.

**Not published here.** The skill's mapping step uses a QGIS application and its geometry review uses a Blender application. Both are member applications that ship with their own skills, and neither is in this repository. Without them the skill skips those steps and records the gap.

**Not here yet.** Rooftop and tracker layouts, sites outside the United Kingdom, terrain-aware layout, financial modelling, and anything that establishes hosting capacity or a connection.

**Not run in this form.** The command's tests pass here and the offline sizing was run by hand. PVGIS was temporarily unavailable on the day of publication, so the online yield was not seen to succeed. Of the Python tools, the feeder check was run in a scratch environment with OpenDSSDirect.py 0.9.4 and matched a hand calculation; the forecast and Blender tools were read and not run.

**Licence.** The skill is under this repository's licence; the command is MIT OR Apache-2.0.
