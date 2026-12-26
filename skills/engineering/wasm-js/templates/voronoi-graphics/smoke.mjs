import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import init, * as graphics from './pkg/voronoi_graphics.js'

await init({ module_or_path: await readFile(new URL('./pkg/voronoi_graphics_bg.wasm', import.meta.url)) })
const points = graphics.generate_golden_seeds(640, 480, 32)
assert.ok(points instanceof Float64Array)
assert.equal(points.length, 64)
const triangles = graphics.compute_delaunay(points, 640, 480)
assert.equal(new Set(triangles).size, 32)
const edges = graphics.compute_edges(points, triangles)
assert.ok(edges.length > 0 && edges.every(Number.isFinite))
const motes = new Float64Array([0, 0, 0.5])
const frame = graphics.update_motes(motes, edges, 0.5, 0)
assert.equal(motes[1], 0.25)
assert.equal(frame.length, 3)
assert.ok(frame.every(Number.isFinite))
console.log('WebAssembly geometry and animation state passed')
