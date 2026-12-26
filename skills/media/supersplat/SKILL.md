---
name: supersplat
description: "Edit Gaussian splats in PLY, SOG or SPZ format. Crop stray points, compress scenes with splat-transform and preview in SuperSplat."
---

# Work with Gaussian splats

Start with a copy of the source. Record its format, splat count and bounding box. Run splat-transform --help to check the installed filters and supported formats. Use a new destination for each conversion and compare the resulting count and bounds before discarding any intermediate. Check the output in the intended viewer. Lossy formats may change appearance.

## splat-transform

It reads `.ply`, `.compressed.ply`, `.sog`, `.spz`, `.ksplat`, `.splat` and `.lcc`, and writes `.ply`, `.compressed.ply`, `.sog`, `.spz`, `.glb`, `.csv` and `.html`. Some formats can be read but not written (`.ksplat`, `.splat`, `.lcc`), and the lists change between versions: `splat-transform --help` is the authority.

```bash
splat-transform in.ply out.compressed.ply           # ~4x smaller, CPU, seconds
splat-transform in.ply out.spz                       # Niantic SPZ
splat-transform -g cpu in.ply out.sog                # PlayCanvas SOG, smallest; -g cpu works
splat-transform -g cpu in.ply --filter-box=-1,-1,-1,1.5,1,1 crop.ply
splat-transform --help                               # transforms, filters, merging
```

Use the CPU path where supported. Report unavailable GPU operations. For a headless crop, use the installed --filter-box syntax with a reviewed bounding box. Keep the original coordinate system and record any transforms in order.

## Review in the editor

Open a copy of the scene in a SuperSplat 3.6.0 editor that you run or are allowed to use, over HTTPS, in a browser you control. Loading a scene shares it with that origin, so use a reviewed test copy and never a dataset directory. Wait for the editor to finish loading before drawing conclusions. This check, run in the page's console, reports whether the scene is loaded and which GPU adapter is in use:

```js
(() => {
  const scene = window.scene
  const adapter = scene?.app?.graphicsDevice?.gpuAdapter
  const splats = scene?.events?.invoke('scene.splats') ?? []
  return {secure: isSecureContext, ready: splats.length > 0,
    fallback: adapter?.info?.isFallbackAdapter ?? adapter?.isFallbackAdapter ?? null,
    renderer: scene?.events?.invoke('scene.gpu'), vendor: adapter?.info?.vendor, counts: splats.map(s => s.numSplats)}
})()
```

A missing adapter or unknown fallback state leaves hardware acceleration unverified. Review the [version-specific event bus](references/event-bus.md) before scripted selection. Confirm the intended selection and edit scope before deleting or saving. Compare counts and captures before and after. A file saved from the editor is a browser download; use the local CLI for reproducible file output.
