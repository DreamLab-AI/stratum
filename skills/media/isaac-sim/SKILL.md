---
name: isaac-sim
description: Inspect Isaac Sim motion exports, compare repeated physics runs and bake validated rigid or articulated motion into Blender. Includes offline reference trajectories.
---

# Review physics motion

Set K to the absolute directory containing this skill. Work on a trusted, read-only copy of a single export in a private workspace. Keep the output path separate. No GPU or network is needed to review motion.

```sh
python3 -I "$K/scripts/motion_export.py" check run-a
python3 -I "$K/scripts/compare_runs.py" run-a run-b
```

Read the [motion contract](references/motion-contract.md). Check the recorded seed, model and solver settings before comparing, and the job receipt where the simulator's operator supplied one. The comparison measures world positions and rotations. Inspect contacts and joint efforts separately. A valid file alone cannot prove a physical result. Where the export came with the simulator's own verification.json, check that it passed and read the measured errors; this skill does not produce that file. Preserve estimated mass labels.

Generate a local test input with `python3 -I "$K/scripts/motion_export.py" pendulum reference` or use `fall`. Both references are analytic and carry simulated=false. A measured run needs a simulator, which this skill does not include or start: ask the node operator whether one is offered. Never send a local script, token or workspace directory to a shared renderer.

With a separate Blender 5 installation in the workspace, use a fresh output directory and the delivery frame rate. Keep the original solver timeline.

```sh
blender --background --factory-startup --disable-autoexec --python-exit-code 1 \
  --python "$K/scripts/blender_import_motion.py" -- run-a baked --fps 25
```

Require a successful exit and a passing motion_bridge_report.json before opening motion_bridge.blend. The bridge checks subframe poses and two camera views.

The motion library, comparison and Blender scripts are published under the included licence, AGPL-3.0-only.
