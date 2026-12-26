"""Review a south-facing sample on level ground in a private Blender session."""

import math

import bpy

# Replace these sample dimensions with the sizing report and module data sheet.
rows, columns, high = 6, 20, 2
width, length, clearance = 1.134, 2.278, 0.8
tilt, pitch, altitude = 30.0, 12.85, 14.36


def build():
    if (
        not all(type(n) is int and n > 0 for n in (rows, columns, high))
        or rows * columns * high > 2000
    ):
        raise ValueError("Use a sample of at most 2000 panels")
    if not (
        0 < altitude < 90
        and 0 <= tilt <= 90
        and min(width, length, clearance, pitch) > 0
    ):
        raise ValueError("Invalid geometry")
    angle = math.radians(tilt)
    depth = high * length * math.cos(angle)
    rise = high * length * math.sin(angle)
    if pitch < depth:
        raise ValueError("Rows overlap")
    span = width * columns
    total = (rows - 1) * pitch + depth
    group = bpy.data.collections.new("Solar sample")
    bpy.context.scene.collection.children.link(group)

    def place(name, data, xyz):
        obj = bpy.data.objects.new(name, data)
        group.objects.link(obj)
        obj.location = xyz
        return obj

    def plane(name, w, h, colour):
        mesh = bpy.data.meshes.new(name)
        mesh.from_pydata(
            [(-w / 2, 0, 0), (w / 2, 0, 0), (w / 2, h, 0), (-w / 2, h, 0)],
            [],
            [(0, 1, 2, 3)],
        )
        mat = bpy.data.materials.new(name)
        mat.diffuse_color = (*colour, 1)
        mesh.materials.append(mat)
        return mesh

    place("Ground", plane("Grass", span + 6, total + 6, (0.16, 0.29, 0.12)), (0, -3, 0))
    panel = plane("PV", width * 0.99, length * 0.99, (0.015, 0.05, 0.14))
    for row in range(rows):
        for col in range(columns):
            for level in range(high):
                xyz = (
                    (col + 0.5) * width - span / 2,
                    row * pitch + level * depth / high,
                    clearance + level * rise / high,
                )
                place("Panel", panel, xyz).rotation_euler.x = angle
    sun = bpy.data.lights.new("Winter noon", "SUN")
    sun.energy = 4
    place("South", sun, (0, -5, 10)).rotation_euler.x = math.radians(90 - altitude)
    camera = place(
        "Review",
        bpy.data.cameras.new("Array"),
        (span, -total * 0.45, max(8, total * 0.65)),
    )
    from mathutils import Vector

    camera.rotation_euler = (
        (Vector((0, total / 2, 1)) - camera.location)
        .to_track_quat("-Z", "Y")
        .to_euler()
    )
    camera.data.type = "ORTHO"
    camera.data.ortho_scale = 2.2 * math.hypot(total, span)
    camera.data.clip_end = 10 * camera.data.ortho_scale
    print(
        {
            "collection": group.name,
            "camera": camera.name,
            "panels": rows * columns * high,
            "footprint_m2": span * total,
            "gcr": high * length / pitch,
            "noon_margin_m": pitch - depth - rise / math.tan(math.radians(altitude)),
        }
    )


build()
