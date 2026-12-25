---
name: cad-pcb
description: "Creates, edits, lays out and reviews native KiCad circuit boards (`.kicad_pcb`) and schematics (`.kicad_sch`): parts and nets, ERC, placement and routing, DRC, and a review before ordering (fab limits, decoupling, track width for current, assembly and BOM sourcing); exports fabrication files, netlist, BOM, or a STEP of the board for enclosure design. Use for any electronics board, schematic or PCB review. The electronics skill. Not for the enclosure or mechanical parts (cad), nor firmware."
license: MIT
---

# PCB design

## Member workspace

Check `cad stratum-info` first. Stop if it does not print a line starting `Offline CAD`. Work in the isolated member checkout. The toolchain uses a local wheel archive, even when upstream messages describe downloads. Keep project files in /workspace and temporary state in the private /cache/cad volume. Review scripts before running them. Deliver exported files and snapshots. Never share engine URLs or tokens or start a network viewer. Viewer descriptions below only explain input received from other tools.

KiCad runs headlessly with private settings. Check the target KiCad version before saving a board. A clean default-rule check is insufficient for manufacturing approval.

Where a board meets other work:

| Need | Skill |
| --- | --- |
| The enclosure, standoffs or a fit check around the board | `cad`, from the board's STEP (`cad kicad_pcb export board.kicad_pcb --to step -o tmp/step`) |
| A drawing of the board outline and mounting holes | `cad-drawing`, on that STEP |
| A product picture of board and enclosure together | `cad-render` |
| A block diagram or wiring diagram for a document | `mermaid-diagrams` |
| Component datasheets, prices and stock | an approved research service; never guess a part's pinout |

## Setup

Use `cad doctor --check` for local diagnostics. Report missing integrations to the image builder. Do not install packages in the workspace.

text-to-cad reads a board or schematic itself, so inspecting either, and taking a schematic's
snapshot, need no KiCad. DRC (`cad kicad_pcb drc`), ERC (`cad
kicad_sch erc`), every export (`cad kicad_pcb export`, `cad kicad_sch export`) and an edit
(`kicad_pcb.edit`, `kicad_sch.edit`) run KiCad's command line, `kicad-cli`,
and its IPC API from the pinned kicode wheel. kicode's library variables name KiCad's own libraries, never your
variables or KiCad settings: a project's `sym-lib-table` or `fp-lib-table` row that names a stock
library as KiCad's own tables do (`${KICAD10_SYMBOL_DIR}/Device.kicad_sym`,
`${KICAD10_FOOTPRINT_DIR}/Resistor_SMD.pretty`, any major's spelling) is looked up in
kicode's own KiCad. The pinned kicode wheels carry no stock symbol or footprint libraries (their
file lists were read on 25 December 2026: a settings schema and a project template, no
`.kicad_sym` and no `.pretty`), so expect ERC to warn `lib_symbol_issues` that such a library was
not found and DRC `lib_footprint_issues` that it is not enabled. Carry every library a design uses
in the project (`${KIPRJMOD}`); ask the person for a library file you do not have.

This skill does not simulate. To check a circuit's behaviour before layout, use the skill
`circuit-sim` in the module `electronics`, where a store has it.

kicode's KiCad is a nightly (10.99), so a board or schematic it saves is in the nightly's format, which a
stable KiCad app refuses; snapshots still work. Tell the person the file needs KiCad 10.99 or newer.

## Native files are the source

Edit the `.kicad_pcb` itself, preserving its companion `.kicad_pro`, `.kicad_dru`, libraries and
schematic when present. Reading or displaying a board never writes it. There is no text-to-cad PCB
model, build step, or generated-board ownership marker. A helper script may make a requested edit,
but reread the current file before editing and preserve unknown records and UUIDs. Do not regenerate
an existing project from an incomplete description.

Change a board through KiCad's IPC API in an edit, a `with` block: `kicad_pcb.edit` hands the block the
open board (KiPy's `Board`, as kicode names it: `kicode.board.Board`) and saves it at the block's end
when the block changed it; a block that changes nothing leaves the file byte for byte, one that raises
saves nothing (its exception goes on), and a save KiCad cannot finish leaves every file as it was,
saying why. A board not there yet is made by KiCad, with its project,
and saved. `kicad_sch.edit` does the same for a schematic ([schematic](references/schematic.md#edit-it));
the two of one project, one inside the other, share one KiCad. Run the script with `cad run board.py`,
which supplies the pinned KiCad integration. Edits require local sockets. If the workspace disallows them, report that restriction and retain existing source files.
KiCad's first start from a new environment can take a minute, which the edit says while it waits. Import
KiPy's names from `kicode` (`from kicode.proto.common.types import KIID`, `from kicode.util.units import
from_mm`), never from `kipy`: the two cannot share a process. Saving writes the file in the nightly's
format: one from an older KiCad is upgraded, which the run says, and that older KiCad can no longer open
it. Checks and exports of the saved board are calls after the block (`kicad_pcb.drc`, `kicad_pcb.export`);
a STEP or GLB export holds each part's 3D model where the export finds it ([board
views](#board-views)), and leaves out, naming them, the parts whose model is missing (or, in a STEP, only in
VRML); `--to dxf` writes the outline and drilled holes, for an enclosure:

```python
from cad import kicad_pcb
from kicode.util.units import from_mm

BOARD = "board.kicad_pcb"

with kicad_pcb.edit(BOARD) as b:       # the board file is the source; the block edits it in place
    power = [t for t in b.get_tracks() if t.net.name in {"+5V", "+3V3"}]
    for track in power:
        track.width = from_mm(0.8)
    b.update_items(power)
    b.refill_zones()
drc = kicad_pcb.drc(BOARD)
if not drc.ok:
    raise SystemExit("\n".join(drc.human_lines()))  # each finding, then FAILED and the count
for kind in ("gerbers", "drill", "pos", "bom", "step"):
    kicad_pcb.export(BOARD, to=kind, out=f"fab/{kind}")
```

An edit states the result it wants, so running it again is harmless: "U1 is at (10, 20)", "the power
tracks are 0.8 mm", never "move U1 5 mm" or "widen the tracks by 0.2 mm". Set absolute positions,
rotations, widths and nets; create an item only when the board does not hold it yet (find it first by its
reference, net or place). A script stopped halfway and run again then ends where one run would.

A board's design starts at its schematic, which says what connects to what: read it, check it with
ERC and look at each sheet ([schematic](references/schematic.md)) before laying out, and hold the board
to it after. For creation or structured edits read [native files](references/board-api.md). For parts and
footprints read [parts](references/parts.md). To place and route a board, read
[layout](references/layout.md): start from the schematic's netlist, place one part or functional
group at a time ([placement](references/placement.md) says in what order and where), route the nets
whose path matters by hand and direct the router (`cad.kicad.route` in the edit, with the plan you
give it; never a third-party autorouter) through the rest, octolinear, with widths for each net's
current, and check each step with `cad kicad_pcb drc`, the copper stills and a script of the layout's own properties. KiCad's file coordinates are millimetres, **y down**;
footprint-local positions and rotations must be transformed into the board frame. Use a net's
actual pad positions when routing. Check the datasheet's pin numbers, footprint orientation and
connector mating side; a plausible-looking layout does not establish electrical correctness.

## KiCad's own command line

Use the typed commands first (`cad kicad_pcb drc|export`, `cad kicad_sch erc|export`): their results are
the ones the checks and the snapshots read. For anything they do not cover, run KiCad's own command line
with `cad run kicad-cli …`: the pinned kicode `kicad-cli` with its own subcommands and flags (`cad run
kicad-cli pcb --help`), no `--with` needed, headless with private settings, its output and exit code
KiCad's.

```bash
cad run kicad-cli pcb render --side top --rotate -45,0,45 -o tmp/board.png board.kicad_pcb
cad run kicad-cli project downgrade --dry-run --target 10.0 board.kicad_pro   # then -o DIR without --dry-run
```

Most commands write only their `-o`, though kicad-cli may leave a `.kicad_prl` beside a board it reads.
These rewrite the source: `pcb upgrade` and `sch upgrade`, `fp upgrade` and `sym upgrade` without `-o`,
and `pcb drc --refill-zones --save-board`. `project downgrade` exits 2 without writing when the target
cannot represent the board.

## Edit

1. Inspect the saved board with `from cad import kicad_pcb` in a script run with
   `cad run`; record the parts, nets, outline, relevant dimensions and constraints before
   changing it. [Checks](references/checks.md) documents this read-only API and the references it resolves.
2. Edit the board in a `kicad_pcb.edit` block (or, as a fallback, the native file). Keep net assignments,
   layer stack, track widths, clearances and custom rules consistent with the chosen fab and electrical
   requirements. Refill changed copper zones with KiCad (`b.refill_zones()` in the block) before relying
   on their saved fill, and read the refill's warnings.

## Check each change

Check the saved board after every step, from the same revision you will hand over:

| The change | Check it with |
| --- | --- |
| The schematic | `cad kicad_sch erc board.kicad_sch` (KiCad's ERC: errors fail it) and `cad kicad_sch snapshot board.kicad_sch tmp/sheet.png --sheet /Power/` for each sheet changed ([schematic](references/schematic.md)) |
| Board against schematic | the pin-by-pin comparison in [schematic](references/schematic.md#into-the-board-and-back): every pad on its schematic pin's net |
| Anything: parts, copper, zones, rules | `cad kicad_pcb drc board.kicad_pcb` (or `--json`): KiCad's DRC against the board's own rules (its `.kicad_pro`'s; without one, KiCad's defaults, which it warns about as `no_project`). It exits 1 on error-severity violations or unconnected items. Unconnected items are the routing still to do |
| Placement | `cad kicad_pcb snapshot board.kicad_pcb tmp/placement.png --display placement`: short, uncrossed ratsnest lines mean a group is placed well; measure decoupling distance and connector access with `kicad_pcb.read` |
| Routing | The layout's property script ([layout](references/layout.md#a-property-check)): segments off 45 degrees, detours, width for current |
| How copper and silkscreen look | `cad kicad_pcb snapshot board.kicad_pcb tmp/copper.png --display copper` (and `--display '{"mode":"copper","side":"bottom"}'`) |
| Ready to order | The review below |

- Review warnings too: KiCad's silkscreen, mask and courtyard rules are warnings, and they are what a
  fab's CAM engineer flags.
- Resolve the cause instead of weakening rules to obtain a clean report.
- A clean DRC establishes the board's own rules, nothing more: not the circuit's correctness and not
  the fab's limits. A number is never read off a snapshot.

## Before ordering

A review of one board, for the fab and assembler it will be ordered from, is a guided review, not a
fab's own engineering check: report what was not checked. Gather evidence in this order: KiCad's DRC
(every error blocks ordering); then measurements DRC cannot make, from the board read back with
`kicad_pcb.read` and the project BOM; then the checklist of what no command measures, with a snapshot.

| Area | Reference | Measured by |
| --- | --- | --- |
| Fabrication | [review-fabrication](references/review-fabrication.md) | KiCad's DRC against the board's rules; the rest by inspection |
| Electrical | [review-electrical](references/review-electrical.md) | the board read back: decoupling distances, narrowest track per net |
| Assembly and sourcing | [review-assembly](references/review-assembly.md) | the part list and placement file, by inspection |

Each finding names its parts by board reference (`U2`, `C8`, `#net:VBUS`); `kicad_pcb.read(path).resolve(ref)`
says where one is.

### Choosing the rules

1. Use the selected fab's own capability page for the board's layer count, copper weight and finish.
   The project's Board Setup and custom rules may differ from the fab's limits: compare them.
2. Where the person names no fab, review against JLCPCB's standard service and say so.
3. Record the source, its date and the conditions (layers, copper, finish) with every limit you
   adopt. If it cannot be checked, report the missing rule rather than invent one.

A fab's standard tier is a price, not a physical limit: finer work is often possible at a surcharge.
Say which it is.

### The review

Scope first: board file and revision, fab and service, layers, copper, finish, assembled or bare.
Then the findings, errors first, each with where (board references), the evidence (the command or
measurement), the rule and its source, the result and the fix; then the coverage: checks run, and
checks not run with what they need. No findings is not a manufacturability approval.

| Item | Evidence | Rule | Result | Fix |
| --- | --- | --- | --- | --- |
| `U2` pad 3 to `C8` | measured 3.67 mm centre to centre from the board read back | decoupling within 3 mm (this review's guide) | review | move `C8` beside pin 3 |

**pass** for a measured item within a cited limit; **fail** for a measured violation or a KiCad
error; **review** for a risk a person decides; **unverified** where evidence or the fab's rule is
missing. Keep cost suggestions (basic vs extended parts, a cheaper finish) apart from manufacturing
constraints. A review alone does not ask for edits or an order: fix only when asked, then check the
neighbours of every fix (a moved capacitor can open a clearance elsewhere). Never order on the
person's behalf.

Export only the requested deliverables from the saved revision you checked; see
[manufacturing and STEP](references/manufacturing.md). A DRC or ERC error blocks writing fabrication
files (Gerbers, drill, placement, BOM, ODB++, IPC-2581) unless the person explicitly says to go ahead;
the report then names every error they went ahead with.

## Show the model

Show the person each model you create or change, and any model or file they ask to see. In this workspace the viewer page (the `view:` line, `.url`; the launcher refuses `cad viewer`) is served on this
container's loopback only, so the person cannot open it and its link is never handed over. Show a
model as a picture and a file: `cad <type> snapshot` for the picture (read it yourself first), and
the exported file's path. Review your own work with `cad <type> snapshot` as well.

## Board views

No board view is started in this workspace. A note from the person, or a Quick Edit packet made in
a viewer elsewhere, may still carry references picked in one: a part, pad, track, via, zone, rule
area, text, dimension or graphic, every part of a schematic block, a whole net, or an area on a
layer (`#F.Cu@x10y5..x20y15`). [Checks](references/checks.md#references) says what each names and
how to resolve it. A packet draws with the display it was saved with: the side, the active layer,
how the other layers are shown, the pours and the opacities.

For a part's 3D model, use a project-relative STEP file under `${KIPRJMOD}`; the workspace
ignores external CAD library overrides. A part's model is left out when
it is VRML only (no STEP beside the VRML), not found, outside the board's folder, too large, not a
STEP, embedded in the board, or one of too many models.
`cad kicad_pcb inspect board.kicad_pcb --json` reports each model (`models`: found,
missing with the reason, and the parts that name none), and a STEP or GLB export (`cad kicad_pcb export
--to step|glb`, `kicad_pcb.export`) holds exactly the models found. `cad run kicad-cli` reads KiCad's library as KiCad does: every
`${KICADn_3DMODEL_DIR}` is KiCad's own 3D library folder, and a `.wrl` name needs its `.wrl` file
there (KiCad 10's library ships STEP alone), so prefer the typed export.

Snapshots use `cad kicad_pcb snapshot`, including `--job` packets saved by Quick Edit. Display modes
are `board`, `copper`, `assembly`, and `placement`. A still is always light (the light canvas and its
colours), whatever the viewer's theme, as every snapshot is:

```bash
cad kicad_pcb snapshot board.kicad_pcb tmp/copper.png --display copper
cad kicad_pcb snapshot board.kicad_pcb tmp/bottom.png --display '{"mode":"copper","side":"bottom","poured":false}'
cad kicad_pcb snapshot board.kicad_pcb tmp/front.png --display '{"layers":["F.Cu","Edge.Cuts"]}'
cad kicad_pcb snapshot board.kicad_pcb tmp/inner.png --display '{"active":"In1.Cu","others":"dimmed","zones":0.3}'
cad kicad_pcb snapshot board.kicad_pcb tmp/front-only.png --display '{"active":"F.Cu","others":"hidden"}'
cad kicad_pcb snapshot board.kicad_pcb tmp/u1.png --window 108,42,132,66 --width 1600
```

`--window X0,Y0,X1,Y1` draws only that box of the board, filling the picture: two opposite corners in
KiCad's millimetres (y down, the box `board.area(x0, y0, x1, y1)` names), as close as a fan-out or a
finding needs (`--window=-10,5,20,30` when the first is negative). With `--width` alone the height
follows the box's shape. It goes with any display (`--display copper`), and takes no `--camera`.

Bottom views mirror the board and its annotations. Native 2D snapshots support the board's plan
camera, layer visibility and saved ink; they do not support 3D Preview, pose or transparency.
Snapshots draw the board as KiCad's PCB editor shows it (front copper active, pours
at 60%, pad numbers and net names on pads, vias and tracks, dimensions; no drawing sheet, the board alone); they approximate mask/paste openings
and use stroke lettering, KiCad's text markup (`~{RESET}`, `IO_{3}`, `x^{2}`) drawn as KiCad draws it on
silkscreen, fab and copper text, fields and net names; text boxes, tables and embedded images are not drawn. KiCad's DRC and manufacturing
exports remain authoritative for fabrication. For an enclosure use KiCad's STEP export, not a
solid inferred from the 2D plot.

## Schematic views

Use a schematic snapshot for each sheet. ERC findings are not drawn: run `cad kicad_sch erc`. Snapshots use `cad kicad_sch snapshot`, and
a Quick Edit packet carries the sheet the view showed, on the whole drawing sheet as the viewer showed it (`border`). A still is always on KiCad's light paper,
whatever the viewer's theme, with KiCad's default title block (`"title": false` leaves it out; `border`
adds the page's edge and frame) and text markup (`~{RESET}`, `IO_{3}`) drawn as KiCad draws it:

```bash
cad kicad_sch snapshot board.kicad_sch tmp/power.png --display '{"sheet":"/Power/","border":true}'
cad kicad_sch snapshot board.kicad_sch tmp/power-plain.png --sheet /Power/ --display '{"title":false}'
```
