//! `glb inspect` and `glb convert`, on files this test makes itself: the
//! JSON is written here and wrapped in a GLB container by the `gltf` crate.
//! No model of anyone else's is in the repository.
//!
//! The first groups need nothing but the library and the executable. The
//! ignored group runs the written module under Node with the staged
//! Three.js, and builds a lesson that holds it: set `VISUALIZE_HOME` as for
//! `launcher.rs` and run with `--include-ignored`.

use base64::Engine as _;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use stratum_visualize::glb::{
    command, read, FileUnit, FileUp, Limits, Part, Reading, PICTURE_RECORD_BYTES, READER_FAULT,
};

/// A GLB container round the given JSON and binary chunk.
fn glb(json: &Value, bin: &[u8]) -> Vec<u8> {
    gltf::binary::Glb {
        header: gltf::binary::Header {
            magic: *b"glTF",
            version: 2,
            length: 0, // The writer works the length out itself.
        },
        json: serde_json::to_vec(json).unwrap().into(),
        bin: (!bin.is_empty()).then(|| bin.to_vec().into()),
    }
    .to_vec()
    .unwrap()
}

fn floats(values: &[[f32; 3]]) -> Vec<u8> {
    values
        .iter()
        .flatten()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

/// A plate 60 by 5 by 40 mm in metres, Y up: 24 vertices with a normal each,
/// 12 triangles wound counter-clockwise from outside, 16-bit indices.
fn plate_data() -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u16>) {
    let (hx, hy, hz) = (0.03_f32, 0.0025_f32, 0.02_f32);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    // Each face: its normal, and two axes u and v with u x v = normal.
    let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
    ];
    for (n, u, v) in faces {
        let first = u16::try_from(positions.len()).unwrap();
        for (su, sv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let corner: [f32; 3] = std::array::from_fn(|i| n[i] + su * u[i] + sv * v[i]);
            // The plate sits on the ground: y from 0 to 5 mm.
            positions.push([corner[0] * hx, corner[1] * hy + hy, corner[2] * hz]);
            normals.push(n);
        }
        indices.extend([first, first + 1, first + 2, first, first + 2, first + 3]);
    }
    (positions, normals, indices)
}

/// The plate as one mesh on one named node with one material. `change` may
/// alter the JSON before it is wrapped.
fn plate_with(change: impl FnOnce(&mut Value, &mut Vec<u8>)) -> Vec<u8> {
    let (positions, normals, indices) = plate_data();
    let mut bin = floats(&positions);
    bin.extend(floats(&normals));
    bin.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
    let mut json = json!({
        "asset": { "version": "2.0", "generator": "stratum-visualize test" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "plate", "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "indices": 2, "material": 0 }] }],
        "materials": [{
            "name": "anodised",
            "pbrMetallicRoughness": { "baseColorFactor": [0.1, 0.2, 0.8, 1.0], "metallicFactor": 0.25, "roughnessFactor": 0.5 },
        }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 24, "type": "VEC3", "min": [-0.03, 0.0, -0.02], "max": [0.03, 0.005, 0.02] },
            { "bufferView": 1, "componentType": 5126, "count": 24, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5123, "count": 36, "type": "SCALAR" },
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 288 },
            { "buffer": 0, "byteOffset": 288, "byteLength": 288 },
            { "buffer": 0, "byteOffset": 576, "byteLength": 72 },
        ],
        "buffers": [{ "byteLength": 648 }],
    });
    change(&mut json, &mut bin);
    glb(&json, &bin)
}

fn plate() -> Vec<u8> {
    plate_with(|_, _| {})
}

fn part(bytes: &[u8]) -> Part {
    read(bytes, "plate.glb", Reading::default(), &Limits::DEFAULT).unwrap()
}

fn refusal(bytes: &[u8]) -> String {
    read(bytes, "plate.glb", Reading::default(), &Limits::DEFAULT).unwrap_err()
}

/// Six times the volume the triangles enclose, positive when they are wound
/// counter-clockwise seen from outside; and whether every stored normal
/// points the way its triangle's winding does.
fn volume_and_normals(part: &Part) -> (f64, bool) {
    let mut six = 0.0;
    let mut agree = true;
    for mesh in &part.meshes {
        let at = |i: u32| -> [f64; 3] {
            std::array::from_fn(|k| f64::from(mesh.positions[i as usize * 3 + k]))
        };
        let cross = |a: [f64; 3], b: [f64; 3]| {
            [
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ]
        };
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        for t in mesh.indices.as_chunks::<3>().0 {
            let (a, b, c) = (at(t[0]), at(t[1]), at(t[2]));
            six += dot(a, cross(b, c));
            if let Some(normals) = &mesh.normals {
                let face = cross(
                    std::array::from_fn(|k| b[k] - a[k]),
                    std::array::from_fn(|k| c[k] - a[k]),
                );
                let stored: [f64; 3] =
                    std::array::from_fn(|k| f64::from(normals[t[0] as usize * 3 + k]));
                let length = dot(stored, stored).sqrt();
                agree &= dot(face, stored) > 0.0 && (length - 1.0).abs() < 1e-5;
            }
        }
    }
    (six / 6.0, agree)
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-6 * b.abs().max(1.0)
}

#[test]
fn a_plate_is_read_with_its_name_size_and_colour() {
    let part = part(&plate());
    assert_eq!(part.triangles(), 12);
    assert_eq!(part.vertices(), 24);
    assert_eq!(part.meshes.len(), 1);
    let mesh = &part.meshes[0];
    assert_eq!(
        (mesh.id.as_str(), mesh.node, mesh.material),
        ("plate", 0, Some(0))
    );
    assert_eq!(mesh.name.as_deref(), Some("plate"));
    assert_eq!(part.bounds(), [[-0.03, 0.0, -0.02], [0.03, 0.005, 0.02]]);
    let (volume, normals) = volume_and_normals(&part);
    assert!((volume - 0.06 * 0.005 * 0.04).abs() < 1e-9, "{volume}");
    assert!(normals);
    let material = &part.materials[0];
    assert_eq!(material.name.as_deref(), Some("anodised"));
    assert_eq!(material.color, [0.1, 0.2, 0.8]);
    assert_eq!(
        (
            material.opacity,
            material.metalness,
            material.roughness,
            material.double_sided
        ),
        (1.0, 0.25, 0.5, false)
    );
    assert_eq!(part.generator.as_deref(), Some("stratum-visualize test"));
    assert_eq!(part.file_sha256.len(), 64);
    assert!(part.dropped.is_empty(), "{:?}", part.dropped);

    let report = part.report();
    assert_eq!(report["size_mm"], json!([60.0, 5.0, 40.0]));
    assert_eq!(
        report["bounds_m"],
        json!({ "min": [-0.03, 0.0, -0.02], "max": [0.03, 0.005, 0.02] })
    );
    assert_eq!(report["read_as"]["unit"], "m");
    assert_eq!(report["read_as"]["up"], "y");
    assert_eq!(report["triangles"], 12);
    assert_eq!(report["hints"], json!([]));
    assert_eq!(report["within_picture_record"], true);
    assert_eq!(report["file"]["name"], "plate.glb");
}

#[test]
fn placements_are_applied_down_the_tree_and_a_mirror_keeps_the_outside_out() {
    let bytes = plate_with(|json, _| {
        json["scenes"][0]["nodes"] = json!([0, 1]);
        json["nodes"] = json!([
            { "name": "plate", "mesh": 0 },
            { "name": "arm", "translation": [0.1, 0.0, 0.0], "children": [2, 3] },
            { "name": "half", "mesh": 0, "scale": [0.5, 2.0, 1.0], "translation": [0.0, 0.01, 0.0] },
            // Mirrored in x, and turned a quarter about y by its matrix.
            { "mesh": 0, "matrix": [0.0, 0.0, 1.0, 0.0,  0.0, 1.0, 0.0, 0.0,  1.0, 0.0, 0.0, 0.0,  0.0, 0.0, 0.5, 1.0] },
        ]);
    });
    let part = part(&bytes);
    let ids: Vec<&str> = part.meshes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["plate", "half", "node-3"]);
    assert_eq!(
        part.meshes[0].bounds,
        [[-0.03, 0.0, -0.02], [0.03, 0.005, 0.02]]
    );
    let half = part.meshes[1].bounds;
    for (got, want) in half[0].iter().zip([0.085, 0.01, -0.02]) {
        assert!(close(*got, want), "{half:?}");
    }
    for (got, want) in half[1].iter().zip([0.115, 0.02, 0.02]) {
        assert!(close(*got, want), "{half:?}");
    }
    // x and z change places, then the arm and the node move it.
    let turned = part.meshes[2].bounds;
    for (got, want) in turned[0].iter().zip([0.08, 0.0, 0.47]) {
        assert!(close(*got, want), "{turned:?}");
    }
    for (got, want) in turned[1].iter().zip([0.12, 0.005, 0.53]) {
        assert!(close(*got, want), "{turned:?}");
    }
    // Three plates of the same volume, every triangle still facing out.
    let (volume, normals) = volume_and_normals(&part);
    assert!(
        (volume - 3.0 * 0.06 * 0.005 * 0.04).abs() < 1e-9,
        "{volume}"
    );
    assert!(normals);
    assert_eq!(part.triangles(), 36);
}

#[test]
fn a_file_in_millimetres_or_with_z_up_is_converted_only_when_told() {
    // The same numbers read as millimetres with Z up: a plate 60 by 40 mm that is 5 mm deep in y.
    let bytes = plate();
    let told = read(
        &bytes,
        "plate.glb",
        Reading {
            unit: FileUnit::Millimetres,
            up: FileUp::Z,
        },
        &Limits::DEFAULT,
    )
    .unwrap();
    let bounds = told.bounds();
    // (x, y, z) becomes (x, z, -y), a thousand times smaller.
    for (got, want) in bounds[0].iter().zip([-0.000_03, -0.000_02, -0.000_005]) {
        assert!(close(*got, want), "{bounds:?}");
    }
    for (got, want) in bounds[1].iter().zip([0.000_03, 0.000_02, 0.0]) {
        assert!(close(*got, want), "{bounds:?}");
    }
    let (volume, normals) = volume_and_normals(&told);
    assert!(volume > 0.0 && normals, "a rotation, not a mirror");
    let report = told.report();
    assert_eq!(report["read_as"]["unit"], "mm");
    assert_eq!(report["read_as"]["up"], "z");
    assert!(report["hints"][0].as_str().unwrap().contains("very small"));

    // A writer that left millimetres in: 60 "metres" long, and the report says what to pass.
    let big = plate_with(|json, _| json["nodes"][0]["scale"] = json!([1000.0, 1000.0, 1000.0]));
    let report = part(&big).report();
    let hint = report["hints"][0].as_str().unwrap();
    assert!(
        hint.contains("60 m") && hint.contains("--file-unit mm"),
        "{hint}"
    );
    let fixed = read(
        &big,
        "plate.glb",
        Reading {
            unit: FileUnit::Millimetres,
            up: FileUp::Y,
        },
        &Limits::DEFAULT,
    )
    .unwrap();
    assert_eq!(fixed.report()["size_mm"], json!([60.0, 5.0, 40.0]));
}

#[test]
fn what_is_not_self_contained_plain_triangles_is_refused_with_its_reason() {
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "a .gltf",
            br#"{"asset":{"version":"2.0"}}"#.to_vec(),
            "not a binary glTF file",
        ),
        (
            "a cut-off file",
            plate()[..40].to_vec(),
            "not a readable GLB",
        ),
        (
            "JSON that is not JSON",
            {
                let mut bytes = plate();
                bytes[20] = b'!';
                bytes
            },
            "JSON cannot be read",
        ),
        (
            "a buffer beside the file",
            plate_with(|json, _| json["buffers"][0]["uri"] = json!("plate.bin")),
            "buffer 0 is outside the file",
        ),
        (
            "a buffer at an address",
            plate_with(|json, _| {
                json["buffers"][0]["uri"] = json!("https://example.org/plate.bin")
            }),
            "buffer 0 is outside the file",
        ),
        (
            "a buffer as a data URI",
            plate_with(|json, _| {
                json["buffers"][0]["uri"] = json!("data:application/octet-stream;base64,AAAA")
            }),
            "buffer 0 is outside the file",
        ),
        (
            "a second buffer with no data",
            plate_with(|json, _| {
                json["buffers"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({ "byteLength": 4 }))
            }),
            "buffer 1 has no data",
        ),
        (
            "a buffer longer than the data",
            plate_with(|json, _| json["buffers"][0]["byteLength"] = json!(4096)),
            "buffer 0 has no data",
        ),
        (
            "an image at an address",
            plate_with(|json, _| {
                json["images"] = json!([{ "uri": "https://example.org/skin.png" }])
            }),
            "image 0 is outside the file",
        ),
        (
            "Draco",
            plate_with(|json, _| json["extensionsUsed"] = json!(["KHR_draco_mesh_compression"])),
            "Draco compression",
        ),
        (
            "meshopt",
            plate_with(|json, _| {
                json["extensionsUsed"] = json!(["EXT_meshopt_compression"]);
                json["extensionsRequired"] = json!(["EXT_meshopt_compression"]);
            }),
            "meshopt compression",
        ),
        (
            "quantisation by extension",
            plate_with(|json, _| json["extensionsRequired"] = json!(["KHR_mesh_quantization"])),
            "quantised vertex data",
        ),
        (
            "a required extension nobody here knows",
            plate_with(|json, _| json["extensionsRequired"] = json!(["VENDOR_secret_sauce"])),
            "requires the extension VENDOR_secret_sauce",
        ),
        (
            "positions as 16-bit integers",
            plate_with(|json, _| json["accessors"][0]["componentType"] = json!(5123)),
            "not three 32-bit floats",
        ),
        (
            "normals as two numbers",
            plate_with(|json, _| json["accessors"][1]["type"] = json!("VEC2")),
            "NORMAL is F32 Vec2",
        ),
        (
            "a sparse accessor",
            plate_with(|json, _| {
                json["accessors"][0]["sparse"] = json!({
                    "count": 1,
                    "indices": { "bufferView": 2, "componentType": 5123 },
                    "values": { "bufferView": 0 },
                });
            }),
            "sparse accessor",
        ),
        (
            "an accessor with no data",
            plate_with(|json, _| {
                json["accessors"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("bufferView");
            }),
            // The crate's own validation finds this one.
            "accessors[0].bufferView: Missing data",
        ),
        (
            "a skinned mesh",
            plate_with(|json, _| {
                json["skins"] = json!([{ "joints": [0] }]);
                json["nodes"][0]["skin"] = json!(0);
            }),
            "skinned mesh",
        ),
        (
            "an index past the vertices",
            plate_with(|_, bin| bin[576..578].copy_from_slice(&24_u16.to_le_bytes())),
            "names vertex 24, and has 24 vertices",
        ),
        (
            "indices that are not whole triangles",
            plate_with(|json, _| json["accessors"][2]["count"] = json!(35)),
            "not a whole number of triangles",
        ),
        (
            "indices as floats",
            plate_with(|json, _| json["accessors"][2]["componentType"] = json!(5126)),
            "not unsigned integers",
        ),
        (
            "an accessor past its view",
            plate_with(|json, _| json["accessors"][0]["count"] = json!(25)),
            "POSITION points outside the file's data",
        ),
        (
            "an accessor offset near the top of the range",
            plate_with(|json, _| json["accessors"][0]["byteOffset"] = json!(u64::MAX - 3)),
            "points outside the file's data",
        ),
        (
            "a view past its buffer",
            plate_with(|json, _| json["bufferViews"][2]["byteLength"] = json!(80)),
            "indices points outside the file's data",
        ),
        (
            "a view offset near the top of the range",
            plate_with(|json, _| json["bufferViews"][0]["byteOffset"] = json!(u64::MAX - 3)),
            "points outside the file's data",
        ),
        (
            "a stride smaller than a vertex",
            plate_with(|json, _| json["bufferViews"][0]["byteStride"] = json!(4)),
            "stride smaller than its elements",
        ),
        (
            "a coordinate that is not a number",
            plate_with(|_, bin| bin[0..4].copy_from_slice(&f32::NAN.to_le_bytes())),
            "not a finite number",
        ),
        (
            "a node that is its own child",
            plate_with(|json, _| json["nodes"][0]["children"] = json!([0])),
            "reached twice",
        ),
        (
            "a POSITION accessor that is not there",
            plate_with(|json, _| {
                json["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = json!(9)
            }),
            "names a POSITION accessor that is not there",
        ),
        (
            "a mesh index that is not there",
            plate_with(|json, _| json["nodes"][0]["mesh"] = json!(7)),
            "not valid glTF",
        ),
        (
            "no scene",
            plate_with(|json, _| {
                let root = json.as_object_mut().unwrap();
                root.remove("scene");
                root.remove("scenes");
            }),
            "has no scene",
        ),
        (
            "lines only",
            plate_with(|json, _| json["meshes"][0]["primitives"][0]["mode"] = json!(1)),
            "holds no triangle mesh",
        ),
    ];
    for (what, bytes, reason) in cases {
        let error = refusal(&bytes);
        assert!(error.contains(reason), "{what}: {error}");
    }
}

#[test]
fn the_limits_hold_before_anything_is_written() {
    let bytes = plate();
    let limited = |limits: Limits| read(&bytes, "p.glb", Reading::default(), &limits).unwrap_err();
    assert!(limited(Limits {
        triangles: 11,
        ..Limits::DEFAULT
    })
    .contains("more than 11 triangles"));
    assert!(limited(Limits {
        file_bytes: 100,
        ..Limits::DEFAULT
    })
    .contains("at most 100 are read"));
    // The same mesh placed three times is three draw calls.
    let thrice = plate_with(|json, _| {
        json["scenes"][0]["nodes"] = json!([0, 1, 2]);
        json["nodes"] = json!([{ "mesh": 0 }, { "mesh": 0 }, { "mesh": 0 }]);
    });
    let error = read(
        &thrice,
        "p.glb",
        Reading::default(),
        &Limits {
            meshes: 2,
            ..Limits::DEFAULT
        },
    )
    .unwrap_err();
    assert!(error.contains("more than 2 placed meshes"), "{error}");
    // Placing one mesh many times cannot get past the triangle ceiling.
    let error = read(
        &thrice,
        "p.glb",
        Reading::default(),
        &Limits {
            triangles: 30,
            ..Limits::DEFAULT
        },
    )
    .unwrap_err();
    assert!(error.contains("more than 30 triangles"), "{error}");
    // Nor can vertices no triangle uses: one triangle beside 24 vertices, where 7 triangles
    // could use 21.
    let wasteful = plate_with(|json, _| json["accessors"][2]["count"] = json!(3));
    assert_eq!(part(&wasteful).triangles(), 1);
    let error = read(
        &wasteful,
        "p.glb",
        Reading::default(),
        &Limits {
            triangles: 7,
            ..Limits::DEFAULT
        },
    )
    .unwrap_err();
    assert!(error.contains("more than 21 vertices"), "{error}");
    assert_eq!(Limits::DEFAULT.module_bytes, PICTURE_RECORD_BYTES);
    const { assert!(Limits::LARGE.module_bytes > Limits::DEFAULT.module_bytes) };
}

#[test]
fn what_is_dropped_is_said() {
    let bytes = plate_with(|json, bin| {
        // A material extension that is required changes a look only, so the geometry is still read.
        json["extensionsUsed"] = json!(["KHR_materials_clearcoat", "KHR_lights_punctual"]);
        json["extensionsRequired"] = json!(["KHR_materials_clearcoat"]);
        json["materials"][0]["alphaMode"] = json!("BLEND");
        json["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"] =
            json!([1.0, 0.5, 0.25, 0.4]);
        json["materials"][0]["doubleSided"] = json!(true);
        json["images"] = json!([{ "uri": "data:image/png;base64,AAAA" }]);
        json["textures"] = json!([{ "source": 0 }]);
        json["cameras"] =
            json!([{ "type": "perspective", "perspective": { "yfov": 0.8, "znear": 0.1 } }]);
        // Texture coordinates and a morph target, reusing data that is there.
        let start = bin.len();
        bin.extend(std::iter::repeat_n(0_u8, 24 * 8));
        json["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "buffer": 0, "byteOffset": start, "byteLength": 192 }));
        json["buffers"][0]["byteLength"] = json!(bin.len());
        json["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "bufferView": 3, "componentType": 5126, "count": 24, "type": "VEC2" }));
        let primitive = &mut json["meshes"][0]["primitives"][0];
        primitive["attributes"]["TEXCOORD_0"] = json!(3);
        primitive["targets"] = json!([{ "POSITION": 0 }]);
        // A second primitive of lines, a node at zero scale, and a clip that moves the plate.
        json["meshes"][0]["primitives"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "attributes": { "POSITION": 0 }, "mode": 1 }));
        json["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "name": "hidden", "mesh": 0, "scale": [0.0, 0.0, 0.0] }));
        json["scenes"][0]["nodes"] = json!([0, 1]);
        let time = bin.len();
        bin.extend(0.0_f32.to_le_bytes());
        bin.extend(1.0_f32.to_le_bytes());
        bin.extend(floats(&[[0.0, 0.0, 0.0], [0.0, 0.1, 0.0]]));
        json["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "buffer": 0, "byteOffset": time, "byteLength": 8 }));
        json["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "buffer": 0, "byteOffset": time + 8, "byteLength": 24 }));
        json["accessors"].as_array_mut().unwrap().push(json!({ "bufferView": 4, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0] }));
        json["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "bufferView": 5, "componentType": 5126, "count": 2, "type": "VEC3" }));
        json["animations"] = json!([{
            "name": "lift",
            "samplers": [{ "input": 4, "output": 5 }],
            "channels": [{ "sampler": 0, "target": { "node": 0, "path": "translation" } }],
        }]);
        json["buffers"][0]["byteLength"] = json!(bin.len());
    });
    let part = part(&bytes);
    // The clip is not played: the plate is where its node puts it.
    assert_eq!(part.bounds(), [[-0.03, 0.0, -0.02], [0.03, 0.005, 0.02]]);
    assert_eq!(part.meshes.len(), 1);
    assert_eq!(part.meshes[0].id, "plate.0", "one of two primitives");
    let material = &part.materials[0];
    assert_eq!(
        (material.color, material.opacity, material.double_sided),
        ([1.0, 0.5, 0.25], 0.4, true)
    );
    let said = part.dropped.join(" | ");
    for expected in [
        "1 animation: the pose as the nodes are written is carried",
        "1 texture: a material keeps its colour factor only",
        "1 image",
        "1 camera",
        "1 primitive of lines",
        "1 mesh node placed at zero scale",
        "1 primitive's morph targets: the base shape is carried",
        "texture coordinates",
        "the extensions KHR_materials_clearcoat, KHR_lights_punctual",
    ] {
        assert!(said.contains(expected), "{expected}: {said}");
    }
    assert_eq!(
        part.report()["dropped"].as_array().unwrap().len(),
        part.dropped.len()
    );
}

#[test]
fn a_mesh_without_normals_or_indices_and_one_with_a_stride_are_read() {
    // Positions and normals interleaved in one view with a stride of 24, and no indices.
    let (positions, normals, indices) = plate_data();
    let mut soup_positions = Vec::new();
    let mut soup_normals = Vec::new();
    for index in &indices {
        soup_positions.push(positions[usize::from(*index)]);
        soup_normals.push(normals[usize::from(*index)]);
    }
    let mut bin = Vec::new();
    for (p, n) in soup_positions.iter().zip(&soup_normals) {
        bin.extend(floats(&[*p, *n]));
    }
    let json = json!({
        "asset": { "version": "2.0" },
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [{ "mesh": 0 }, { "name": "bare", "mesh": 1, "translation": [0.0, 0.0, 0.1] }],
        "meshes": [
            { "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 } }] },
            { "primitives": [{ "attributes": { "POSITION": 0 } }] },
        ],
        "accessors": [
            { "bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": 36, "type": "VEC3", "min": [-0.03, 0.0, -0.02], "max": [0.03, 0.005, 0.02] },
            { "bufferView": 0, "byteOffset": 12, "componentType": 5126, "count": 36, "type": "VEC3" },
        ],
        "bufferViews": [{ "buffer": 0, "byteLength": 864, "byteStride": 24 }],
        "buffers": [{ "byteLength": 864 }],
    });
    let part = part(&glb(&json, &bin));
    assert_eq!(part.triangles(), 24);
    assert_eq!(part.meshes[0].id, "node-0");
    assert!(part.meshes[0].normals.is_some());
    assert_eq!(part.meshes[1].id, "bare");
    assert!(part.meshes[1].normals.is_none());
    assert_eq!(part.meshes[0].indices, (0..36).collect::<Vec<u32>>());
    assert!(part.materials.is_empty());
    assert_eq!(part.meshes[0].material, None);
    let (volume, normals) = volume_and_normals(&part);
    assert!(
        (volume - 2.0 * 0.06 * 0.005 * 0.04).abs() < 1e-9,
        "{volume}"
    );
    assert!(normals);
    assert!(part.module().contains("normals: null,"));
}

/// A damaged file ends in a message or in a part, never in a panic: every
/// shortening of the plate, and every byte of its JSON changed three ways.
#[test]
fn a_damaged_file_is_answered_and_never_panics() {
    let good = plate();
    let json_end = 20 + u32::from_le_bytes([good[12], good[13], good[14], good[15]]) as usize;
    let mut refused = 0;
    for length in 0..good.len() {
        refused += usize::from(
            read(
                &good[..length],
                "p.glb",
                Reading::default(),
                &Limits::DEFAULT,
            )
            .is_err(),
        );
    }
    assert_eq!(refused, good.len(), "every shortened file is refused");
    for at in 0..json_end {
        for change in [0x01_u8, 0x10, 0xff] {
            let mut bytes = good.clone();
            bytes[at] ^= change;
            let _ = read(&bytes, "p.glb", Reading::default(), &Limits::DEFAULT);
        }
    }
    // Every number in the JSON replaced by one that is far too large, one at a time.
    let text = String::from_utf8(good[20..json_end].to_vec()).unwrap();
    let digits: Vec<usize> = text
        .char_indices()
        .filter(|(i, c)| {
            c.is_ascii_digit() && !text[..*i].ends_with(|p: char| p.is_ascii_digit() || p == '.')
        })
        .map(|(i, _)| i)
        .collect();
    assert!(digits.len() > 40);
    for at in digits {
        let end = at
            + text[at..]
                .find(|c: char| !c.is_ascii_digit() && c != '.')
                .unwrap();
        for huge in ["4294967295", "18446744073709551615", "9007199254740993"] {
            let changed: Value =
                match serde_json::from_str(&format!("{}{huge}{}", &text[..at], &text[end..])) {
                    Ok(value) => value,
                    Err(_) => continue,
                };
            let _ = read(
                &glb(&changed, &good[json_end + 8..]),
                "p.glb",
                Reading::default(),
                &Limits::DEFAULT,
            );
        }
    }
}

/// The text between the quotes of the `nth` typed array of `kind` in a module.
fn typed_text<'a>(module: &'a str, kind: &str, nth: usize) -> &'a str {
    let open = format!("typed({kind}, \"");
    let start = module.match_indices(&open).nth(nth).unwrap().0 + open.len();
    &module[start..start + module[start..].find('"').unwrap()]
}

#[test]
fn the_module_is_plain_data_that_decodes_to_the_same_numbers() {
    let part = part(&plate());
    let module = part.module();
    assert_eq!(module, part.module(), "the same file gives the same text");
    assert_eq!(module.len(), part.module_bytes());
    assert!(module.contains("format: \"stratum-visualize.part/1\","));
    assert!(module.contains(&part.file_sha256));
    assert!(module.contains("export default part;"));
    assert!(module.contains("export function build("));
    // One import, of names from the Three.js the scene itself uses; nothing fetched, nothing evaluated.
    assert_eq!(module.matches("import ").count(), 1);
    assert!(module.contains("} from \"three\";"));
    for absent in [
        "fetch(",
        "eval(",
        "Function(",
        "http://",
        "https://",
        "require(",
    ] {
        assert!(!module.contains(absent), "{absent}");
    }
    let decode = |text: &str| {
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .unwrap()
    };
    let positions: Vec<f32> = decode(typed_text(&module, "Float32Array", 0))
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    assert_eq!(positions, part.meshes[0].positions);
    let normals: Vec<f32> = decode(typed_text(&module, "Float32Array", 1))
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    assert_eq!(Some(normals), part.meshes[0].normals);
    let indices: Vec<u32> = decode(typed_text(&module, "Uint16Array", 0))
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])))
        .collect();
    assert_eq!(indices, part.meshes[0].indices);
}

/// Every name from the file is reduced to a safe alphabet before it enters
/// the module. The names are the reviewer's: one of them left the lesson
/// tool's page with its script unterminated when only `<` was escaped.
#[test]
fn names_from_the_file_enter_the_module_in_a_safe_alphabet_only() {
    let hostile = [
        "</script><script>window.__pwned=1;document.title=\"PWNED\"</script>",
        "<!--<script>\u{2028}*/`${alert(1)}",
        "\"]});window.__pwned=2;//</script><img src=x onerror=\"window.__pwned=3\">",
        "</script><svg onload=alert(1)>",
    ];
    let bytes = plate_with(|json, _| {
        json["asset"]["generator"] = json!(hostile[3]);
        json["nodes"] = json!([
            { "name": hostile[0], "mesh": 0 },
            { "name": hostile[1], "mesh": 0, "translation": [1.0, 0.0, 0.0] },
            { "name": "a<b", "mesh": 0, "translation": [2.0, 0.0, 0.0] },
            { "name": "a>b", "mesh": 0, "translation": [3.0, 0.0, 0.0] },
            { "name": "a_b-n3", "mesh": 0, "translation": [4.0, 0.0, 0.0] },
            { "name": " Gehäuse/Deckel 2.1 ", "mesh": 0, "translation": [5.0, 0.0, 0.0] },
            { "name": "x".repeat(500), "mesh": 0, "translation": [6.0, 0.0, 0.0] },
            { "name": "\u{2028}", "mesh": 0, "translation": [7.0, 0.0, 0.0] },
            { "name": "   ", "mesh": 0, "translation": [8.0, 0.0, 0.0] },
        ]);
        json["scenes"][0]["nodes"] = json!([0, 1, 2, 3, 4, 5, 6, 7, 8]);
        json["materials"][0]["name"] = json!(hostile[2]);
    });
    let part = read(
        &bytes,
        "<!--<script>.glb",
        Reading::default(),
        &Limits::DEFAULT,
    )
    .unwrap();
    let allowed = |name: &str| {
        name.chars()
            .all(|c| c.is_alphanumeric() || " -_./".contains(c))
    };
    let ids: Vec<&str> = part.meshes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "_/script__script_window.__pwned_1_document.title__PWNED__/script_",
            "__--_script___/___alert_1__",
            "a_b",
            "a_b-n3",
            "a_b-n3-n4",
            "Gehäuse/Deckel 2.1",
            &"x".repeat(96),
            "node-7",
            "node-8",
        ]
    );
    for mesh in &part.meshes {
        assert!(allowed(&mesh.id), "{}", mesh.id);
        assert!(mesh.id.chars().count() <= 96 + 12, "{}", mesh.id);
        assert!(mesh.name.as_deref().is_none_or(allowed), "{:?}", mesh.name);
    }
    assert_eq!(part.meshes[5].name.as_deref(), Some("Gehäuse/Deckel 2.1"));
    assert_eq!(
        part.meshes[7].name, None,
        "a name of one line separator is no name"
    );
    assert_eq!(part.meshes[8].name, None, "a name of spaces is no name");
    assert_eq!(part.file_name, "__--_script_.glb");
    assert_eq!(
        part.generator.as_deref(),
        Some("_/script__svg onload_alert_1__")
    );
    assert!(allowed(part.materials[0].name.as_deref().unwrap()));

    // Every change is listed, with the name the file had; a name that was only trimmed is not.
    let renamed: Vec<(&str, usize)> = part.renamed.iter().map(|r| (r.what, r.index)).collect();
    assert_eq!(
        renamed,
        [
            ("mesh", 0),
            ("mesh", 1),
            ("mesh", 2),
            ("mesh", 3),
            ("mesh", 4),
            ("mesh", 6),
            ("material", 0),
            ("file", 0),
            ("generator", 0),
        ]
    );
    assert_eq!(part.renamed[0].from, hostile[0]);
    assert_eq!(part.renamed[0].to, part.meshes[0].id);
    assert_eq!(
        part.renamed[5].from.chars().count(),
        120,
        "cut for the report"
    );
    let report = part.report();
    assert_eq!(report["renamed"].as_array().unwrap().len(), 9);
    assert_eq!(report["renamed"][3]["to"], "a_b-n3");
    assert_eq!(report["file"]["name"], "__--_script_.glb");

    // Nothing of what the names tried is in the module, in any spelling.
    let module = part.module();
    let data = &module[module.find("export const part").unwrap()..];
    for absent in [
        "<", ">", "`", "$", "\\", "\u{2028}", "__pwned=", "onerror=", "alert(",
    ] {
        assert!(!data.contains(absent), "{absent:?}");
    }
    assert!(!module.to_lowercase().contains("</script"));
    assert!(!module.contains("<!--"));
    // The same file gives the same names.
    assert_eq!(
        module,
        read(
            &bytes,
            "<!--<script>.glb",
            Reading::default(),
            &Limits::DEFAULT
        )
        .unwrap()
        .module()
    );
}

#[test]
fn what_a_material_loses_or_has_changed_is_said_and_a_bad_factor_is_refused() {
    let bytes = plate_with(|json, _| {
        json["extensionsUsed"] = json!(["KHR_materials_emissive_strength"]);
        json["materials"] = json!([
            {
                "name": "cut-out",
                "alphaMode": "MASK",
                "alphaCutoff": 0.3,
                "emissiveFactor": [0.0, 0.5, 0.0],
                "pbrMetallicRoughness": { "baseColorFactor": [1.5, -0.25, 0.5, 0.2], "metallicFactor": 7.0, "roughnessFactor": -1.0 },
            },
            { "name": "plain" },
        ]);
    });
    let part = part(&bytes);
    let material = &part.materials[0];
    assert_eq!(material.color, [1.0, 0.0, 0.5]);
    assert_eq!((material.metalness, material.roughness), (1.0, 0.0));
    assert_eq!(material.opacity, 1.0, "a cut-out material is drawn opaque");
    let said = part.dropped.join(" | ");
    for expected in [
        "1 material's alpha cut-off (MASK): drawn opaque",
        "1 material's emission: the surface does not glow",
        "1 material's factors outside glTF's range of 0 to 1: each such factor was brought to the nearer end of the range",
        "the extension KHR_materials_emissive_strength",
    ] {
        assert!(said.contains(expected), "{expected}: {said}");
    }
    assert!(!said.contains("the extensions"), "{said}");
    // The module holds numbers only, never a null where a factor was.
    assert!(!part.module().contains("null,\"metalness\""));
    assert!(part.report()["materials"][0]["metalness"].is_number());

    for (at, value) in [
        ("metallicFactor", json!(1e39)),
        ("roughnessFactor", json!(-1e39)),
        ("baseColorFactor", json!([0.5, 1e300, 0.5, 1.0])),
    ] {
        let bytes = plate_with(|json, _| {
            json["materials"][0]["pbrMetallicRoughness"][at] = value.clone();
        });
        assert_eq!(
            refusal(&bytes),
            "material 0 has a factor that is not a finite number",
            "{at}"
        );
    }
}

/// A file whose only primitives are strips or fans is refused with what it
/// does hold, and beside triangles each kind left out is named by itself.
#[test]
fn strips_fans_lines_and_points_are_named_for_what_they_are() {
    for (mode, kind) in [
        (5, "1 primitive of triangle strips or fans"),
        (6, "1 primitive of triangle strips or fans"),
        (1, "1 primitive of lines"),
        (0, "1 primitive of points"),
    ] {
        let only = plate_with(|json, _| {
            json["meshes"][0]["primitives"][0]["mode"] = json!(mode);
        });
        let error = refusal(&only);
        assert!(
            error.contains("holds no triangle mesh") && error.contains(kind),
            "{mode}: {error}"
        );
        assert!(error.contains("export plain triangles"), "{error}");

        let beside = plate_with(|json, _| {
            json["meshes"][0]["primitives"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "attributes": { "POSITION": 0 }, "mode": mode }));
        });
        let said = part(&beside).dropped.join(" | ");
        assert!(said.contains(kind), "{mode}: {said}");
    }
    let strips = plate_with(|json, _| {
        json["meshes"][0]["primitives"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "attributes": { "POSITION": 0 }, "mode": 5 }));
    });
    assert!(part(&strips).dropped.join(" | ").contains(
        "1 primitive of triangle strips or fans, which are not carried: export plain triangles to have them"
    ));
}

/// The container's own lengths are checked here before the crate sees the
/// file. The first case is the reviewer's: twelve bytes whose length field is
/// zero, on which version 1.4.1 of the crate's container reader panics.
#[test]
fn a_container_that_lies_about_its_lengths_is_refused() {
    let good = plate();
    let json_bytes = u32::from_le_bytes([good[12], good[13], good[14], good[15]]);
    let word = |bytes: &mut Vec<u8>, at: usize, value: u32| {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    };
    assert_eq!(
        refusal(b"glTF\x02\x00\x00\x00\x00\x00\x00\x00"),
        "not a readable GLB: its header gives its length as 0 bytes, and the file has 12"
    );
    assert!(refusal(b"glTF\x02\x00\x00").contains("ends inside its 12-byte header"));
    for length in [0, 1, 11, good.len() as u32 + 1, u32::MAX] {
        let mut bytes = good.clone();
        word(&mut bytes, 8, length);
        assert!(
            refusal(&bytes).contains("its header gives its length as"),
            "{length}"
        );
    }
    // Twelve is a container with no chunk in it.
    let mut bytes = good.clone();
    word(&mut bytes, 8, 12);
    assert_eq!(refusal(&bytes), "not a readable GLB: it has no JSON chunk");
    for version in [0, 1, 3, u32::MAX] {
        let mut bytes = good.clone();
        word(&mut bytes, 4, version);
        assert!(
            refusal(&bytes).contains("only version 2 is read"),
            "{version}"
        );
    }
    for size in [good.len() as u32, u32::MAX, u32::MAX - 7, u32::MAX - 19] {
        let mut bytes = good.clone();
        word(&mut bytes, 12, size);
        assert!(
            refusal(&bytes).contains("chunk 0 says it is"),
            "{size}: {}",
            refusal(&bytes)
        );
    }
    let mut bytes = good.clone();
    word(&mut bytes, 16, 0x004E_4942);
    assert_eq!(
        refusal(&bytes),
        "not a readable GLB: its first chunk is not JSON"
    );
    let bin_at = 20 + json_bytes as usize;
    let mut bytes = good.clone();
    word(&mut bytes, bin_at, u32::MAX);
    assert!(refusal(&bytes).contains("chunk 1 says it is"));
    // A header that stops short of its eight bytes.
    let mut bytes = good[..bin_at + 5].to_vec();
    word(&mut bytes, 8, bin_at as u32 + 5);
    assert!(refusal(&bytes).contains("the header of chunk 1 runs past the end"));
    // A second chunk of a kind nobody knows is skipped, as the format says, and then the buffer
    // has no data.
    let mut bytes = good.clone();
    word(&mut bytes, bin_at + 4, 0x1234_5678);
    assert_eq!(refusal(&bytes), "buffer 0 has no data in the file");
    // Bytes after the length the header gives are not part of the container.
    let mut bytes = good.clone();
    bytes.extend_from_slice(b"trailing");
    assert_eq!(part(&bytes).triangles(), 12);
}

/// A small generator of numbers that gives the same run every time.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

/// Every place in a JSON value, as a pointer.
fn pointers(value: &Value, at: &str, out: &mut Vec<String>) {
    out.push(at.to_owned());
    match value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                pointers(item, &format!("{at}/{i}"), out);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                pointers(item, &format!("{at}/{key}"), out);
            }
        }
        _ => {}
    }
}

/// A file with more in it than the plate: a tree of nodes, a mirror, a second
/// primitive, a strip, a clip, a camera and a texture.
fn busy() -> Vec<u8> {
    plate_with(|json, bin| {
        json["extensionsUsed"] = json!(["KHR_materials_clearcoat"]);
        json["nodes"] = json!([
            { "name": "root", "children": [1, 2], "translation": [0.0, 0.1, 0.0] },
            { "name": "left", "mesh": 0, "scale": [-1.0, 1.0, 1.0] },
            { "name": "right", "mesh": 1, "rotation": [0.0, 0.0, 0.3826834, 0.9238795], "camera": 0 },
            { "name": "matrix", "mesh": 0, "matrix": [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.5, 0.0, 0.0, 1.0] },
        ]);
        json["scenes"] = json!([{ "nodes": [0, 3] }]);
        json["meshes"] = json!([
            { "primitives": [{ "attributes": { "POSITION": 0, "NORMAL": 1 }, "indices": 2, "material": 0, "targets": [{ "POSITION": 0 }] }] },
            { "primitives": [
                { "attributes": { "POSITION": 0 }, "indices": 2 },
                { "attributes": { "POSITION": 0 }, "mode": 5 },
                { "attributes": { "POSITION": 0, "NORMAL": 1 }, "material": 0, "mode": 4 },
            ] },
        ]);
        json["cameras"] =
            json!([{ "type": "perspective", "perspective": { "yfov": 0.8, "znear": 0.1 } }]);
        json["images"] = json!([{ "bufferView": 0, "mimeType": "image/png" }]);
        json["samplers"] = json!([{}]);
        json["textures"] = json!([{ "source": 0, "sampler": 0 }]);
        json["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": 0 });
        let time = bin.len();
        bin.extend(0.0_f32.to_le_bytes());
        bin.extend(1.0_f32.to_le_bytes());
        bin.extend(floats(&[[0.0, 0.0, 0.0], [0.0, 0.1, 0.0]]));
        json["bufferViews"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "buffer": 0, "byteOffset": time, "byteLength": 8 }));
        json["bufferViews"].as_array_mut().unwrap().push(
            json!({ "buffer": 0, "byteOffset": time + 8, "byteLength": 24, "byteStride": 12 }),
        );
        json["accessors"].as_array_mut().unwrap().push(json!({ "bufferView": 3, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0] }));
        json["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "bufferView": 4, "componentType": 5126, "count": 2, "type": "VEC3" }));
        json["animations"] = json!([{
            "samplers": [{ "input": 3, "output": 4 }],
            "channels": [{ "sampler": 0, "target": { "node": 1, "path": "translation" } }],
        }]);
        json["skins"] = json!([{ "joints": [0, 1] }]);
        json["buffers"][0]["byteLength"] = json!(bin.len());
    })
}

/// Six thousand files, each a good one with one thing wrong, the same six
/// thousand every run. Whatever the reader makes of one, it is not a panic:
/// `read` would catch it and say `READER_FAULT`, and none of them may. The
/// crate that parses the JSON has panicked on two kinds of bad file, both now
/// refused before it sees them, and this is how a third would be found here
/// and not by a member.
#[test]
fn six_thousand_damaged_files_and_no_fault_of_the_reader() {
    let numbers = [
        json!(0),
        json!(1),
        json!(2),
        json!(3),
        json!(4),
        json!(5),
        json!(6),
        json!(7),
        json!(23),
        json!(24),
        json!(25),
        json!(36),
        json!(-1),
        json!(255),
        json!(256),
        json!(65535),
        json!(65536),
        json!(2_147_483_647_u32),
        json!(4_294_967_295_u32),
        json!(4_294_967_296_u64),
        json!(u64::MAX),
        json!(i64::MIN),
        json!(0.5),
        json!(-0.0),
        json!(1e39),
        json!(-1e39),
        json!(1e300),
        json!(5120),
        json!(5121),
        json!(5123),
        json!(5125),
        json!(5126),
        json!(34962),
        json!(34963),
    ];
    let others = [
        Value::Null,
        json!(true),
        json!(""),
        json!("SCALAR"),
        json!("VEC3"),
        json!("MAT4"),
        json!("POSITION"),
        json!("BLEND"),
        json!([]),
        json!({}),
        json!([0]),
        json!([0, 0, 0]),
        json!({ "POSITION": 0 }),
        json!({ "POSITION": 99 }),
        json!({ "NORMAL": 0, "TEXCOORD_0": 1, "JOINTS_0": 2, "WEIGHTS_0": 2, "COLOR_0": 0, "TANGENT": 1 }),
        json!({ "count": 1, "indices": { "bufferView": 0, "componentType": 5123 }, "values": { "bufferView": 0 } }),
    ];
    let words = [
        0_u32,
        1,
        2,
        3,
        4,
        7,
        8,
        11,
        12,
        13,
        19,
        20,
        21,
        0x4E4F_534A,
        0x004E_4942,
        0x7FFF_FFFF,
        0x8000_0000,
        u32::MAX - 20,
        u32::MAX - 12,
        u32::MAX - 8,
        u32::MAX - 7,
        u32::MAX - 3,
        u32::MAX,
    ];
    let mut rng = Rng(0x5EED_61B5_2026_1228);
    let mut refused = 0_usize;
    let mut kinds = std::collections::BTreeSet::new();
    for (which, good) in [plate(), busy()].into_iter().enumerate() {
        assert!(
            read(&good, "p.glb", Reading::default(), &Limits::DEFAULT).is_ok(),
            "file {which} is good before it is damaged"
        );
        let json_bytes = u32::from_le_bytes([good[12], good[13], good[14], good[15]]) as usize;
        let json_end = 20 + json_bytes;
        let tree: Value = serde_json::from_slice(&good[20..json_end]).unwrap();
        let bin = &good[json_end + 8..];
        let mut places = Vec::new();
        pointers(&tree, "", &mut places);
        for round in 0..3_000 {
            let bytes = match round % 10 {
                // A word of the header or of a chunk's header.
                0 => {
                    let mut bytes = good.clone();
                    let at = *rng.pick(&[4, 8, 12, 16, json_end, json_end + 4]);
                    let value = match rng.below(4) {
                        0 => *rng.pick(&words),
                        1 => (good.len() as u32)
                            .wrapping_add(rng.below(41) as u32)
                            .wrapping_sub(20),
                        2 => (json_bytes as u32)
                            .wrapping_add(rng.below(41) as u32)
                            .wrapping_sub(20),
                        _ => rng.next() as u32,
                    };
                    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
                    bytes
                }
                // A file cut short, or with bytes of its JSON changed.
                1 => {
                    let mut bytes = good[..rng.below(good.len())].to_vec();
                    if rng.below(2) == 0 && bytes.len() >= 12 {
                        let length = bytes.len() as u32;
                        bytes[8..12].copy_from_slice(&length.to_le_bytes());
                    }
                    bytes
                }
                2 => {
                    let mut bytes = good.clone();
                    for _ in 0..=rng.below(3) {
                        let at = 20 + rng.below(json_bytes);
                        bytes[at] = rng.next() as u8;
                    }
                    bytes
                }
                // One or two places in the JSON given another value, removed, or doubled.
                _ => {
                    let mut tree = tree.clone();
                    for _ in 0..=rng.below(2) {
                        let place = rng.pick(&places[1..]).clone();
                        let (parent, key) = place.rsplit_once('/').unwrap();
                        match rng.below(8) {
                            0 => match tree.pointer_mut(parent) {
                                Some(Value::Object(map)) => {
                                    map.remove(key);
                                }
                                Some(Value::Array(items)) => {
                                    if let Some(i) =
                                        key.parse::<usize>().ok().filter(|i| *i < items.len())
                                    {
                                        items.remove(i);
                                    }
                                }
                                _ => {}
                            },
                            1 => {
                                if let Some(Value::Array(items)) = tree.pointer_mut(parent) {
                                    if let Some(item) = key
                                        .parse::<usize>()
                                        .ok()
                                        .and_then(|i| items.get(i))
                                        .cloned()
                                    {
                                        items.push(item);
                                    }
                                }
                            }
                            2 => {
                                let other = rng.pick(&places[1..]).clone();
                                if let Some(value) = tree.pointer(&other).cloned() {
                                    if let Some(target) = tree.pointer_mut(&place) {
                                        *target = value;
                                    }
                                }
                            }
                            3 => {
                                if let Some(target) = tree.pointer_mut(&place) {
                                    *target = rng.pick(&others).clone();
                                }
                            }
                            _ => {
                                if let Some(target) = tree.pointer_mut(&place) {
                                    *target = rng.pick(&numbers).clone();
                                }
                            }
                        }
                    }
                    glb(&tree, bin)
                }
            };
            match read(&bytes, "p.glb", Reading::default(), &Limits::DEFAULT) {
                Ok(part) => {
                    // What was read can be written and described.
                    assert!(part.module().len() > 1_000);
                    assert!(part.report()["triangles"].as_u64().unwrap() > 0);
                }
                Err(why) => {
                    assert!(
                        !why.contains("fault of its own"),
                        "file {which} round {round}: {why}"
                    );
                    assert_ne!(why, READER_FAULT);
                    refused += 1;
                    kinds.insert(why.chars().take(24).collect::<String>());
                }
            }
        }
    }
    // The damage is real: most files are refused, and for many different reasons.
    assert!(refused > 2_000, "{refused}");
    assert!(kinds.len() > 25, "{kinds:?}");
}

/// A file of `nodes` nodes that all place one mesh of `primitives`
/// primitives, each made by `primitive`, beside the plate.
fn crowd(
    nodes: usize,
    primitives: usize,
    primitive: &Value,
    more: impl FnOnce(&mut Value),
) -> Vec<u8> {
    plate_with(|json, _| {
        json["meshes"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "primitives": vec![primitive.clone(); primitives] }));
        let list = json["nodes"].as_array_mut().unwrap();
        list.extend(std::iter::repeat_n(json!({ "mesh": 1 }), nodes));
        json["scenes"][0]["nodes"] = json!((0..=nodes).collect::<Vec<_>>());
        more(json);
    })
}

/// The reviewer's second fault: every node walked every primitive of its
/// mesh, and primitives that are not carried counted against nothing, so
/// 30,000 nodes sharing 30,000 point primitives took a minute. Each mesh
/// definition is now sorted once, and the file is held to 20,000 nodes and
/// 20,000 primitives; at those ceilings the answer comes at once.
#[test]
fn many_nodes_sharing_many_primitives_that_are_not_carried_are_answered_at_once() {
    let started = std::time::Instant::now();
    let points = json!({ "attributes": { "POSITION": 0 }, "mode": 0 });
    let part_of = |bytes: &[u8]| read(bytes, "p.glb", Reading::default(), &Limits::DEFAULT);

    let part = part_of(&crowd(19_999, 19_999, &points, |_| {})).unwrap();
    assert_eq!(part.meshes.len(), 1, "the plate");
    assert!(
        part.dropped
            .contains(&"19999 primitives of points".to_owned()),
        "{:?}",
        part.dropped
    );

    // The same with primitives that are triangles with no index in them.
    let empty = json!({ "attributes": { "POSITION": 0 }, "indices": 3 });
    let bytes = crowd(19_999, 19_999, &empty, |json| {
        json["accessors"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "bufferView": 2, "componentType": 5123, "count": 0, "type": "SCALAR" }));
    });
    let part = part_of(&bytes).unwrap();
    assert_eq!(part.meshes.len(), 1);
    assert!(
        part.dropped
            .contains(&"19999 primitives with no triangle".to_owned()),
        "{:?}",
        part.dropped
    );

    // And with triangles that are carried: the ceiling on placed meshes ends it.
    let carried = json!({ "attributes": { "POSITION": 0 }, "indices": 2 });
    let error = part_of(&crowd(19_999, 19_999, &carried, |_| {})).unwrap_err();
    assert!(error.contains("more than 2000 placed meshes"), "{error}");

    // One more node or primitive than the ceilings is refused before anything is built.
    let error = part_of(&crowd(20_000, 1, &points, |_| {})).unwrap_err();
    assert_eq!(error, "the file has more than 20000 nodes, the most read");
    let error = part_of(&crowd(1, 20_000, &points, |_| {})).unwrap_err();
    assert_eq!(
        error,
        "the file has more than 20000 primitives, the most read"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{:?}: this took minutes before each mesh was sorted once",
        started.elapsed()
    );
}

/// The ceilings on the JSON hold while it is walked, before the crate builds
/// a structure for every entry: a file of twenty-one million empty nodes
/// took 4.5 GB that way.
#[test]
fn the_json_is_counted_before_anything_is_built_from_it() {
    let raw = |json: &[u8]| {
        gltf::binary::Glb {
            header: gltf::binary::Header {
                magic: *b"glTF",
                version: 2,
                length: 0,
            },
            json: json.into(),
            bin: None,
        }
        .to_vec()
        .unwrap()
    };
    let many = |key: &str, entry: &str, count: usize| {
        let mut text = format!("{{\"asset\":{{\"version\":\"2.0\"}},\"{key}\":[");
        for i in 0..count {
            if i > 0 {
                text.push(',');
            }
            text.push_str(entry);
        }
        text.push_str("]}");
        raw(text.as_bytes())
    };
    for (key, entry, limit, name) in [
        ("nodes", "{}", 20_000, "nodes"),
        ("meshes", "{\"primitives\":[]}", 20_000, "mesh definitions"),
        ("materials", "{}", 2_000, "materials"),
        ("accessors", "{}", 50_000, "accessors"),
        ("bufferViews", "{}", 50_000, "buffer views"),
    ] {
        assert_eq!(
            refusal(&many(key, entry, limit + 1)),
            format!("the file has more than {limit} {name}, the most read")
        );
        // At the ceiling the count passes, and the file is judged for what it is.
        let at = refusal(&many(key, entry, limit));
        assert!(!at.contains("the most read"), "{key}: {at}");
    }
    // Primitives are counted over all mesh definitions together.
    let spread = many("meshes", "{\"primitives\":[{},{},{}]}", 6_667);
    assert_eq!(
        refusal(&spread),
        "the file has more than 20000 primitives, the most read"
    );
    // Anything else is held by the count of values, whatever it is called and however deep.
    for text in [
        format!(
            "{{\"asset\":{{\"version\":\"2.0\"}},\"skins\":[{}0]}}",
            "0,".repeat(1_000_000)
        ),
        format!(
            "{{\"asset\":{{\"version\":\"2.0\"}},\"extras\":{}{}0{}}}",
            "[".repeat(100),
            "0,".repeat(1_000_000),
            "]".repeat(100)
        ),
    ] {
        assert_eq!(
            refusal(&raw(text.as_bytes())),
            "the file has more than 1000000 values in its JSON, the most read"
        );
    }
    // Nesting past what the JSON reader allows is a refusal and not a deep recursion.
    let deep = format!(
        "{{\"asset\":{{\"version\":\"2.0\"}},\"extras\":{}{}}}",
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    assert!(refusal(&raw(deep.as_bytes())).contains("recursion limit"));
    // A JSON chunk over its own ceiling is refused by its length alone.
    let long = format!(
        "{{\"asset\":{{\"version\":\"2.0\",\"copyright\":\"{}\"}}}}",
        "x".repeat(16 * 1024 * 1024)
    );
    let error = refusal(&raw(long.as_bytes()));
    assert!(
        error.starts_with("the GLB's JSON is ") && error.ends_with("; at most 16777216 are read"),
        "{error}"
    );
    // The ceilings are the caller's to set.
    let tight = Limits {
        nodes: 0,
        ..Limits::DEFAULT
    };
    assert_eq!(
        read(&plate(), "p.glb", Reading::default(), &tight).unwrap_err(),
        "the file has more than 0 nodes, the most read"
    );
    let tight = Limits {
        json_values: 50,
        ..Limits::DEFAULT
    };
    assert_eq!(
        read(&plate(), "p.glb", Reading::default(), &tight).unwrap_err(),
        "the file has more than 50 values in its JSON, the most read"
    );
}

/// `extras` may be any JSON by the format's rule, and a file that uses a
/// string or a list there is read like any other. A message that quotes the
/// file is cut short.
#[test]
fn extras_of_any_kind_are_read_past_and_a_message_is_short() {
    let bytes = plate_with(|json, _| {
        json["extras"] = json!("a note");
        json["asset"]["extras"] = json!([1, 2, 3]);
        json["nodes"][0]["extras"] = json!({ "part_number": "A-17", "mass_g": 31.5 });
        json["meshes"][0]["extras"] = json!(7);
        json["meshes"][0]["primitives"][0]["extras"] = json!(null);
        json["materials"][0]["extras"] = json!(true);
    });
    assert_eq!(part(&bytes).triangles(), 12);
    let bytes = plate_with(|json, _| {
        json["scene"] = json!("x".repeat(100_000));
    });
    let error = refusal(&bytes);
    assert!(
        error.starts_with("the GLB's JSON cannot be read: "),
        "{error}"
    );
    assert!(error.chars().count() < 160, "{}", error.len());
}

/// A report stays short however much the file names: twelve extensions and
/// the count of the rest, each in the safe alphabet.
#[test]
fn a_report_is_bounded_by_the_ceilings() {
    let bytes = plate_with(|json, _| {
        json["extensionsUsed"] = json!((0..500)
            .map(|i| format!("VENDOR_<{i}>_{}", "x".repeat(400)))
            .collect::<Vec<_>>());
        json["materials"] = json!(vec![json!({ "name": "m".repeat(5_000) }); 2_000]);
    });
    let part = part(&bytes);
    let extensions = part.dropped.last().unwrap();
    assert!(
        extensions.starts_with("the extensions VENDOR__0__xxx"),
        "{extensions}"
    );
    assert!(extensions.ends_with(" and 488 more"), "{extensions}");
    assert!(extensions.len() < 12 * 100 + 60, "{}", extensions.len());
    assert_eq!(part.materials.len(), 2_000);
    assert_eq!(
        part.renamed.len(),
        2_000,
        "each long name was cut, and is listed"
    );
    let report = serde_json::to_string_pretty(&part.report()).unwrap();
    assert!(report.len() < 1_500_000, "{}", report.len());
}

/// A flat sheet of `side` by `side` vertices with 32-bit indices and no normals.
fn sheet(side: u32) -> Vec<u8> {
    let mut positions = Vec::new();
    for row in 0..side {
        for column in 0..side {
            #[allow(clippy::cast_precision_loss)]
            positions.push([column as f32 * 0.001, 0.0, row as f32 * 0.001]);
        }
    }
    let mut indices: Vec<u32> = Vec::new();
    for row in 0..side - 1 {
        for column in 0..side - 1 {
            let a = row * side + column;
            indices.extend([a, a + side, a + 1, a + 1, a + side, a + side + 1]);
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let extent = (side - 1) as f32 * 0.001;
    let mut bin = floats(&positions);
    let split = bin.len();
    bin.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
    let json = json!({
        "asset": { "version": "2.0" },
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "sheet", "mesh": 0 }],
        "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1 }] }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": positions.len(), "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [extent, 0.0, extent] },
            { "bufferView": 1, "componentType": 5125, "count": indices.len(), "type": "SCALAR" },
        ],
        "bufferViews": [
            { "buffer": 0, "byteLength": split },
            { "buffer": 0, "byteOffset": split, "byteLength": bin.len() - split },
        ],
        "buffers": [{ "byteLength": bin.len() }],
    });
    glb(&json, &bin)
}

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

#[test]
fn convert_writes_one_new_file_and_only_where_it_may() {
    let dir = tempfile::tempdir().unwrap();
    let top = fs::canonicalize(dir.path()).unwrap();
    let work = top.join("lesson");
    let home = top.join("lib/visualize");
    fs::create_dir(&work).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::write(work.join("plate.glb"), plate()).unwrap();
    let run = |list: &[&str]| command(&args(list), Some(&home), &work);

    let shown: Value = serde_json::from_str(&run(&["inspect", "plate.glb"]).unwrap()).unwrap();
    assert_eq!(shown["triangles"], 12);
    assert!(shown.get("module").is_none());
    assert_eq!(
        fs::read_dir(&work).unwrap().count(),
        1,
        "inspect writes nothing"
    );

    let shown: Value =
        serde_json::from_str(&run(&["convert", "plate.glb", "--out", "plate.part.mjs"]).unwrap())
            .unwrap();
    let written = fs::read_to_string(work.join("plate.part.mjs")).unwrap();
    assert_eq!(shown["module"]["bytes"], written.len());
    assert_eq!(shown["module"]["path"], "plate.part.mjs");
    assert_eq!(shown["size_mm"], json!([60.0, 5.0, 40.0]));
    assert!(written.starts_with("// Geometry for a Visualize lesson's scene."));
    // The file's name is recorded and its folder is not.
    assert!(written.contains("\"name\":\"plate.glb\""));
    assert!(!written.contains(top.to_str().unwrap()));

    let inside = home.join("planted.part.mjs");
    let linked = work.join("way-in");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&home, &linked).unwrap();
    let mut refused = vec![
        (
            vec!["convert", "plate.glb", "--out", "plate.part.mjs"],
            "exists. Remove it first",
        ),
        (vec!["convert", "plate.glb"], "needs --out"),
        (
            vec!["convert", "plate.glb", "--out", "a.mjs", "--out", "b.mjs"],
            "--out is given twice",
        ),
        (
            vec!["convert", "plate.glb", "--out=a.mjs", "--out", "a.mjs"],
            "--out is given twice",
        ),
        (
            vec!["inspect", "plate.glb", "--file-unit", "m", "--file-unit=mm"],
            "--file-unit is given twice",
        ),
        (
            vec!["convert", "plate.glb", "--out", "plate.json"],
            "must end in .mjs",
        ),
        (
            vec!["convert", "plate.glb", "--out", inside.to_str().unwrap()],
            "inside the staged tree",
        ),
        (
            vec!["convert", "plate.glb", "--out", "../lib/visualize/x.mjs"],
            "contains `..`",
        ),
        (
            vec!["convert", "plate.glb", "--out", "other.mjs", "--"],
            "`--` is not accepted",
        ),
        (
            vec!["convert", "plate.glb", "--out", "other.mjs", "--decimate"],
            "not an option",
        ),
        (
            vec!["convert", "plate.glb", "extra.glb", "--out", "other.mjs"],
            "takes one GLB file",
        ),
        (
            vec![
                "convert",
                "plate.glb",
                "--out",
                "other.mjs",
                "--file-unit",
                "inch",
            ],
            "--file-unit is m or mm",
        ),
        (
            vec![
                "convert",
                "plate.glb",
                "--out",
                "other.mjs",
                "--file-up",
                "x",
            ],
            "--file-up is y or z",
        ),
        (
            vec!["convert", "missing.glb", "--out", "other.mjs"],
            "missing.glb",
        ),
        (
            vec!["inspect", "plate.glb", "--out", "other.mjs"],
            "not an option",
        ),
        (vec!["inspect", "plate.glb", "--large"], "not an option"),
        (
            vec!["decimate", "plate.glb"],
            "usage: stratum-visualize glb inspect",
        ),
        (vec![], "usage: stratum-visualize glb inspect"),
    ];
    if cfg!(unix) {
        refused.push((
            vec!["convert", "plate.glb", "--out", "way-in/x.mjs"],
            "inside the staged tree",
        ));
    }
    for (list, reason) in refused {
        let error = run(&list).unwrap_err();
        assert!(error.contains(reason), "{list:?}: {error}");
    }
    assert!(!inside.exists() && !work.join("other.mjs").exists());
    assert_eq!(
        fs::read_dir(&home).unwrap().count(),
        0,
        "nothing in the tree"
    );

    // A file that is not a GLB leaves nothing behind.
    fs::write(work.join("bad.glb"), b"glTF and then nothing of the kind").unwrap();
    let error = run(&["convert", "bad.glb", "--out", "bad.part.mjs"]).unwrap_err();
    assert!(error.contains("bad.glb: not a readable GLB"), "{error}");
    assert!(!work.join("bad.part.mjs").exists());

    // With no staged tree at all, the command still converts.
    let shown = command(
        &args(&[
            "convert",
            "plate.glb",
            "--out",
            "again.part.mjs",
            "--file-unit=mm",
            "--file-up=z",
        ]),
        None,
        &work,
    )
    .unwrap();
    assert!(shown.contains("\"unit\": \"mm\""));
    assert!(work.join("again.part.mjs").is_file());
}

#[test]
fn a_module_over_the_picture_record_s_reach_needs_large_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let work = fs::canonicalize(dir.path()).unwrap();
    // 300 by 300 vertices: 178,802 triangles and more than 65,536 vertices.
    fs::write(work.join("sheet.glb"), sheet(300)).unwrap();
    let run = |list: &[&str]| command(&args(list), None, &work);

    let shown: Value = serde_json::from_str(&run(&["inspect", "sheet.glb"]).unwrap()).unwrap();
    assert_eq!(shown["triangles"], 178_802);
    assert_eq!(shown["vertices"], 90_000);
    assert_eq!(shown["within_picture_record"], false);
    assert!(shown["hints"][0]
        .as_str()
        .unwrap()
        .contains("Over 100,000 triangles"));
    assert_eq!(shown["meshes"][0]["normals"], false);

    let error = run(&["convert", "sheet.glb", "--out", "sheet.part.mjs"]).unwrap_err();
    assert!(error.contains("over the 2097152"), "{error}");
    assert!(error.contains("178802 triangles"), "{error}");
    assert!(error.contains("--large"), "{error}");
    assert!(!work.join("sheet.part.mjs").exists());

    let shown: Value = serde_json::from_str(
        &run(&["convert", "sheet.glb", "--out", "sheet.part.mjs", "--large"]).unwrap(),
    )
    .unwrap();
    let written = fs::read_to_string(work.join("sheet.part.mjs")).unwrap();
    assert!(written.len() > PICTURE_RECORD_BYTES);
    assert_eq!(shown["module"]["bytes"], written.len());
    assert!(written.contains("typed(Uint32Array, \""));
    assert!(!written.contains("typed(Uint16Array, \""));
}

fn executable() -> Command {
    Command::new(env!("CARGO_BIN_EXE_stratum-visualize"))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_command_reads_a_glb_with_no_tree_and_no_node() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("plate.glb"), plate()).unwrap();
    let run = |list: &[&str]| -> Output {
        executable()
            .args(list)
            .current_dir(dir.path())
            .env("VISUALIZE_HOME", "/nonexistent")
            .env("VISUALIZE_NODE", "/nonexistent/node")
            .output()
            .unwrap()
    };
    let out = run(&["glb", "inspect", "plate.glb"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(shown["triangles"], 12);
    assert_eq!(shown["meshes"][0]["id"], "plate");

    let out = run(&["glb", "convert", "plate.glb", "--out", "plate.part.mjs"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(dir.path().join("plate.part.mjs").is_file());

    let out = run(&["glb", "convert", "plate.glb", "--out", "plate.part.mjs"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("stratum-visualize: plate.part.mjs exists"));
    assert!(out.stdout.is_empty());

    let out = run(&["glb"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("usage: stratum-visualize glb inspect"));

    // The folder listing names the GLB by its registered media type.
    let out = run(&["files", "."]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let listed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(listed["files"][0]["path"], "plate.glb");
    assert_eq!(listed["files"][0]["media_type"], "model/gltf-binary");
    assert_eq!(listed["files"][1]["media_type"], "text/javascript");

    let out = run(&["--help"]);
    assert!(text(&out.stdout).contains("stratum-visualize glb convert FILE.glb --out"));
}

fn staged() -> String {
    std::env::var("VISUALIZE_HOME").expect("set VISUALIZE_HOME to a staged tree")
}

fn node() -> Command {
    Command::new(std::env::var_os("VISUALIZE_NODE").unwrap_or_else(|| "node".into()))
}

/// Imports the written module the way a scene does, with the staged
/// Three.js, and measures the objects `build` makes.
const MEASURE: &str = r#"
import * as THREE from "three";
import part, { build } from "./plate.part.mjs";
const raw = build();
const box = new THREE.Box3().setFromObject(raw);
const fitted = new THREE.Box3().setFromObject(build({ size: 4 }));
const one = build({ material: new THREE.MeshBasicMaterial() });
let six = 0, agree = 0, triangles = 0;
const a = new THREE.Vector3(), b = new THREE.Vector3(), c = new THREE.Vector3(), n = new THREE.Vector3(), s = new THREE.Vector3();
const meshes = [];
raw.traverse((o) => {
  if (!o.isMesh) return;
  meshes.push({ name: o.name, material: o.material.type, color: o.material.color.toArray(), metalness: o.material.metalness, roughness: o.material.roughness, sphere: o.geometry.boundingSphere.radius });
  const p = o.geometry.getAttribute("position"), stored = o.geometry.getAttribute("normal"), index = o.geometry.index;
  for (let i = 0; i < index.count; i += 3) {
    a.fromBufferAttribute(p, index.getX(i)); b.fromBufferAttribute(p, index.getX(i + 1)); c.fromBufferAttribute(p, index.getX(i + 2));
    six += a.dot(n.crossVectors(b, c));
    n.subVectors(b, a).cross(s.subVectors(c, a));
    s.fromBufferAttribute(stored, index.getX(i));
    triangles++; if (n.dot(s) > 0) agree++;
  }
});
console.log(JSON.stringify({
  revision: THREE.REVISION, format: part.format, positions: part.meshes[0].positions.constructor.name, indices: part.meshes[0].indices.constructor.name,
  min: box.min.toArray(), max: box.max.toArray(), fitted: fitted.getSize(new THREE.Vector3()).toArray(), centre: fitted.getCenter(new THREE.Vector3()).toArray(),
  scale: build({ size: 4 }).userData.scale, volume: six / 6, triangles, agree, meshes, shared: one.children[0].children[0].material.type,
}));
"#;

#[cfg(unix)]
#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn the_written_module_makes_the_same_part_in_the_staged_three_js() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("plate.glb"), plate()).unwrap();
    let out = executable()
        .args(["glb", "convert", "plate.glb", "--out", "plate.part.mjs"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    // Node finds `three` as the tool's bundler does: in the staged packages. The link is in the
    // temporary folder; nothing is written through it.
    std::os::unix::fs::symlink(
        Path::new(&staged()).join("node_modules"),
        dir.path().join("node_modules"),
    )
    .unwrap();
    fs::write(dir.path().join("measure.mjs"), MEASURE).unwrap();
    let out = node()
        .arg("measure.mjs")
        .current_dir(dir.path())
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let seen: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(seen["revision"], "187", "the Three.js the pin stages");
    assert_eq!(seen["format"], "stratum-visualize.part/1");
    assert_eq!(seen["positions"], "Float32Array");
    assert_eq!(seen["indices"], "Uint16Array");
    let number = |value: &Value| value.as_f64().unwrap();
    for (got, want) in seen["min"]
        .as_array()
        .unwrap()
        .iter()
        .zip([-0.03, 0.0, -0.02])
    {
        assert!((number(got) - want).abs() < 1e-7, "{seen}");
    }
    for (got, want) in seen["max"]
        .as_array()
        .unwrap()
        .iter()
        .zip([0.03, 0.005, 0.02])
    {
        assert!((number(got) - want).abs() < 1e-7, "{seen}");
    }
    // Fitted: the longest side is 4 units, the others in proportion, centred on the origin.
    for (got, want) in seen["fitted"]
        .as_array()
        .unwrap()
        .iter()
        .zip([4.0, 1.0 / 3.0, 8.0 / 3.0])
    {
        assert!((number(got) - want).abs() < 1e-5, "{seen}");
    }
    for got in seen["centre"].as_array().unwrap() {
        assert!(number(got).abs() < 1e-6, "{seen}");
    }
    assert!((number(&seen["scale"]) - 4.0 / 0.06).abs() < 1e-3, "{seen}");
    assert!(
        (number(&seen["volume"]) - 0.06 * 0.005 * 0.04).abs() < 1e-9,
        "{seen}"
    );
    assert_eq!(seen["triangles"], 12);
    assert_eq!(
        seen["agree"], 12,
        "every normal faces the way its triangle is wound"
    );
    let mesh = &seen["meshes"][0];
    assert_eq!(mesh["name"], "plate");
    assert_eq!(mesh["material"], "MeshStandardMaterial");
    for (got, want) in mesh["color"]
        .as_array()
        .unwrap()
        .iter()
        .zip([0.1, 0.2, 0.8])
    {
        assert!((number(got) - want).abs() < 1e-6, "{seen}");
    }
    assert!((number(&mesh["metalness"]) - 0.25).abs() < 1e-6);
    assert!((number(&mesh["roughness"]) - 0.5).abs() < 1e-6);
    assert!(number(&mesh["sphere"]) > 0.03);
    assert_eq!(seen["shared"], "MeshBasicMaterial");
}

/// The scene of the lesson below: the part from the module, registered under
/// each name the scaffolded specification declares, with its cameras.
fn scene_for(spec: &Value, engine: &str) -> String {
    let ids: Vec<&str> = spec["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    let cameras = &spec["visual"]["scene"]["cameras"];
    format!(
        r#"import * as THREE from "three";
import {{ createStudioStage }} from {engine};
import part, {{ build }} from "./plate.part.mjs";

const IDS = {ids};
const CAMERAS = {cameras};

export function mount(canvas, ctx = {{}}) {{
  const stage = createStudioStage(canvas, {{
    theme: ctx.theme === "dark" ? "dark" : "light", frustumSize: 8, initialCamera: CAMERAS[0], pixelRatioCap: 2,
    cameraPresets: Object.fromEntries(CAMERAS.map((name, i) => [name, {{ position: [5 - i, 6, 8], target: [0, 0, 0], zoom: 1 + i * 0.2 }}])),
  }});
  const model = build({{ size: 4 }});
  model.userData.sha256 = part.source.sha256;
  IDS.forEach((id, i) => {{
    const holder = new THREE.Group();
    if (i === 0) holder.add(model);
    stage.registerPart(id, holder, {{ anchor: [0, 0.3, 0], accent: "cobalt" }});
  }});
  return {{
    engineKind: "A",
    getRegisteredIds: () => stage.getRegisteredIds(),
    getCameraPresets: () => stage.getCameraPresets(),
    setFocus: (ids, accents) => stage.setFocus(ids ?? null, accents || undefined),
    setReveal: (ids) => stage.setReveal(ids ?? null),
    setCamera: (preset, zoom) => stage.goToCamera(preset || CAMERAS[0], zoom),
    resetCamera: () => stage.resetCamera(),
    setTheme: (theme) => stage.setTheme(theme === "dark" ? "dark" : "light"),
    resize: () => stage.resize(),
    getCalloutPos: (id) => stage.projectAnchor(id),
    update(dt) {{ stage.render(Number.isFinite(dt) ? Math.max(0, Math.min(dt, 0.1)) : 0.016); }},
  }};
}}
"#,
        ids = serde_json::to_string(&ids).unwrap(),
    )
}

/// Scaffolds a lesson in `work/plate` with the tool, saves `bytes` there
/// under `glb_name`, converts it, replaces the scaffold's scene by one that
/// shows the part, and builds a draft. Returns the page and the module.
fn draft_lesson(work: &Path, glb_name: &str, bytes: &[u8]) -> (String, String) {
    let folder = work.join("plate");
    let run =
        |list: &[&str]| -> Output { executable().args(list).current_dir(work).output().unwrap() };
    let out = run(&[
        "new-lesson",
        "plate",
        "--topic",
        "Why does a thin plate bend more than a thick one?",
        "--from",
        "zipper",
        "--dir",
        "plate",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    fs::write(folder.join(glb_name), bytes).unwrap();
    let out = run(&[
        "glb",
        "convert",
        &format!("plate/{glb_name}"),
        "--out",
        "plate/plate.part.mjs",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let module = fs::read_to_string(folder.join("plate.part.mjs")).unwrap();

    // The scaffold's own import of the engine, kept as the tool wrote it.
    let scaffold = fs::read_to_string(folder.join("plate.scene.mjs")).unwrap();
    let engine = scaffold
        .split('"')
        .find(|piece| piece.ends_with("src/studio/engine-a.ts"))
        .expect("the scaffold imports the engine");
    let spec: Value =
        serde_json::from_slice(&fs::read(folder.join("plate.spec.json")).unwrap()).unwrap();
    fs::write(
        folder.join("plate.scene.mjs"),
        scene_for(&spec, &serde_json::to_string(engine).unwrap()),
    )
    .unwrap();

    let out = run(&[
        "spec",
        "build",
        "plate/plate.spec.json",
        "--preview",
        "--out",
        "plate/draft-1.html",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    (
        fs::read_to_string(folder.join("draft-1.html")).unwrap(),
        module,
    )
}

/// A lesson scaffolded by the tool, its scene replaced by one that shows the
/// converted part, built as a draft. The page is one file that holds the
/// geometry, and the tool's own static check finds one thing to say about
/// it: that it is a draft. A finished build of a hand-written scene needs a
/// record that somebody looked at its picture, which needs a browser, and
/// this test does not make one up.
#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn a_lesson_that_shows_the_part_builds_to_one_offline_page() {
    let home = staged();
    let dir = tempfile::tempdir().unwrap();
    let work = fs::canonicalize(dir.path()).unwrap();
    let folder = work.join("plate");
    let run =
        |list: &[&str]| -> Output { executable().args(list).current_dir(&work).output().unwrap() };
    let bytes = plate();
    let (page, module) = draft_lesson(&work, "plate.glb", &bytes);
    // The page holds the geometry itself, and says which file it came from.
    assert!(page.contains(typed_text(&module, "Float32Array", 0)));
    assert!(page.contains(typed_text(&module, "Float32Array", 1)));
    assert!(page.contains(typed_text(&module, "Uint16Array", 0)));
    assert!(page.contains(&part(&bytes).file_sha256));
    assert!(page.contains("default-src 'none'") && page.contains("connect-src 'none'"));
    for loads in [
        "src=\"http",
        "src='http",
        "href=\"http",
        "url(http",
        "@import",
    ] {
        assert!(!page.contains(loads), "the page holds {loads}");
    }
    assert!(
        !page.contains(work.to_str().unwrap()),
        "a local path is in the page"
    );

    let out = run(&["export-check", "plate/draft-1.html"]);
    let receipt: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(receipt["kind"], "spec-studio");
    assert_eq!(receipt["offlineSafe"], true, "{receipt}");
    assert_eq!(receipt["privacyClean"], true, "{receipt}");
    assert_eq!(receipt["digestVerified"], true, "{receipt}");
    let errors: Vec<&str> = receipt["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        errors,
        ["SPEC_PREVIEW"],
        "the one fault is that it is a draft"
    );
    let warnings: Vec<&str> = receipt["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        warnings,
        ["MISSING_EVIDENCE"],
        "and the one warning is the draft scaffold's: it embeds no evidence"
    );
    assert_eq!(out.status.code(), Some(1));

    // The finished build is refused, as it is for any scene nobody has looked at.
    let out = run(&[
        "spec",
        "build",
        "plate/plate.spec.json",
        "--strict-visual",
        "--out",
        "plate/lesson.html",
    ]);
    assert!(!out.status.success());
    assert!(!folder.join("lesson.html").exists());

    // A module is not written into the staged tree, which still verifies.
    let planted = format!("{home}/examples/specs/plate.part.mjs");
    let out = run(&["glb", "convert", "plate/plate.glb", "--out", &planted]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("glb convert --out"));
    assert!(text(&out.stderr).contains("inside the staged tree"));
    assert!(!Path::new(&planted).exists());
    let out = run(&["info"]);
    assert!(out.status.success(), "{}", text(&out.stdout));

    let out = run(&["files", "plate"]);
    let listed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let kinds: Vec<(&str, &str)> = listed["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["path"].as_str().unwrap(),
                f["media_type"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("draft-1.html", "text/html"),
            ("plate.glb", "model/gltf-binary"),
            ("plate.part.mjs", "text/javascript"),
            ("plate.scene.mjs", "text/javascript"),
            ("plate.spec.json", "application/json"),
        ]
    );
}

/// The script elements of a page, as the HTML standard's tokenizer finds
/// them: for each, where its text starts and where the end tag that closes
/// it starts, or `None` when the page ends inside it. Inside a script a
/// `<!--` opens an escape in which `<script` hides the next `</script`, which
/// is how one name left the reviewer's page with its script never closed.
/// Outside scripts this reads comments and nothing else specially, which is
/// enough for the page the tool writes.
fn scripts(page: &str) -> Vec<(usize, Option<usize>)> {
    // Bytes, not characters: every mark looked for is ASCII, and the page is not.
    let low = page.to_ascii_lowercase().into_bytes();
    let starts = |at: usize, mark: &str| low[at..].starts_with(mark.as_bytes());
    let tag = |at: usize, name: &str| {
        starts(at, name)
            && low
                .get(at + name.len())
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
    };
    let find = |from: usize, mark: &str| {
        low[from..]
            .windows(mark.len())
            .position(|window| window == mark.as_bytes())
            .map(|found| from + found)
    };
    let mut found = Vec::new();
    let mut at = 0;
    while at < low.len() {
        if starts(at, "<!--") {
            at = find(at + 2, "-->").map_or(low.len(), |end| end + 3);
            continue;
        }
        if !tag(at, "<script") {
            at += 1;
            continue;
        }
        let Some(open) = find(at, ">") else {
            found.push((low.len(), None));
            break;
        };
        let start = open + 1;
        // 0: script data; 1: escaped; 2: double escaped.
        let (mut state, mut end) = (0, None);
        at = start;
        while at < low.len() {
            if state == 0 && starts(at, "<!--") {
                state = 1;
                at += 2;
            } else if state > 0 && starts(at, "-->") {
                state = 0;
                at += 3;
            } else if state == 1 && tag(at, "<script") {
                state = 2;
                at += 7;
            } else if tag(at, "</script") {
                if state == 2 {
                    state = 1;
                    at += 8;
                } else {
                    end = Some(at);
                    at += 8;
                    break;
                }
            } else {
                at += 1;
            }
        }
        found.push((start, end));
    }
    found
}

#[test]
fn the_reading_of_script_elements_follows_the_escapes() {
    assert_eq!(scripts("<p><script>a<b</script>c"), [(11, Some(14))]);
    assert_eq!(
        scripts("<SCRIPT type=x>1</SCRIPT><script>2</script >"),
        [(15, Some(16)), (33, Some(34))]
    );
    // An escape alone does not hide the end tag; an escape with `<script` in it does.
    assert_eq!(scripts("<script>x<!--y</script>z"), [(8, Some(14))]);
    assert_eq!(scripts("<script>x<!--<script>y</script>z"), [(8, None)]);
    assert_eq!(
        scripts("<script>x<!--<script>y</script>z--></script>"),
        [(8, Some(35))]
    );
    assert_eq!(
        scripts("<script>x<!--<script>y</script>z</script>"),
        [(8, Some(32))]
    );
    assert_eq!(scripts("<script>a<!-->b</script>"), [(8, Some(15))]);
    assert_eq!(scripts("<!-- <script> --><b>"), []);
    assert_eq!(scripts("<scripted>"), []);
    assert_eq!(scripts("é<script>\u{2028}é</script>"), [(10, Some(15))]);
}

/// The reviewer's names, in a lesson built by the staged tool. Its bundler
/// prints every string of the module again in its own way and escapes only
/// `</script`; with the names as the file had them the page's script was
/// never closed. With the names reduced before they enter the module, the
/// page has the same script elements as one built from the plain plate, each
/// of them closed, and the same end.
#[test]
#[ignore = "needs a staged Visualize tree and Node"]
fn names_that_would_break_the_page_do_not_reach_it() {
    let _ = staged();
    let hostile = plate_with(|json, _| {
        json["asset"]["generator"] = json!("</script><svg onload=alert(1)>");
        json["nodes"] = json!([
            { "name": "</script><script>window.__pwned=1;document.title=\"PWNED\"</script>", "mesh": 0 },
            { "name": "<!--<script>\u{2028}*/`${alert(1)}", "mesh": 0, "translation": [0.1, 0.0, 0.0] },
            { "name": "rib", "mesh": 0, "translation": [0.2, 0.0, 0.0], "scale": [-1.0, 1.0, 1.0] },
        ]);
        json["scenes"][0]["nodes"] = json!([0, 1, 2]);
        json["materials"][0]["name"] =
            json!("\"]});window.__pwned=2;//</script><img src=x onerror=\"window.__pwned=3\">");
    });
    let build = |glb_name: &str, bytes: &[u8]| {
        let dir = tempfile::tempdir().unwrap();
        let work = fs::canonicalize(dir.path()).unwrap();
        let (page, module) = draft_lesson(&work, glb_name, bytes);
        let out = executable()
            .args(["export-check", "plate/draft-1.html"])
            .current_dir(&work)
            .output()
            .unwrap();
        let receipt: Value = serde_json::from_slice(&out.stdout).unwrap();
        (page, module, receipt)
    };
    let (plain, _, plain_receipt) = build("plate.glb", &plate());
    let (page, module, receipt) = build("<!--<script>.glb", &hostile);

    assert!(module.contains("\"id\":\"__--_script___/___alert_1__\""));
    let (found, expected) = (scripts(&page), scripts(&plain));
    assert!(!expected.is_empty());
    assert_eq!(found.len(), expected.len(), "the same script elements");
    for (start, end) in &found {
        assert!(
            end.is_some(),
            "the script that starts at byte {start} is never closed"
        );
    }
    // After its last script the page ends as the plain one does.
    let tail = |page: &str, list: &[(usize, Option<usize>)]| {
        page.as_bytes()[list.last().unwrap().1.unwrap()..].to_vec()
    };
    assert_eq!(tail(&page, &found), tail(&plain, &expected));
    // Nothing the names tried is in the page: each mark is there as often as in the plain
    // page, which has some of them in its own code, and no oftener.
    for mark in [
        "__pwned=",
        "\"PWNED\"",
        "onerror=\"window",
        "onload=alert",
        "<svg onload",
        "<img src=x",
        "<!--<script",
        "alert(1)",
        "\u{2028}",
    ] {
        assert_eq!(
            page.matches(mark).count(),
            plain.matches(mark).count(),
            "the page holds {mark:?}"
        );
    }
    // The geometry of all three placements is in the page.
    assert!(page.contains(typed_text(&module, "Float32Array", 4)));
    let codes = |receipt: &Value, list: &str| -> Vec<String> {
        receipt[list]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["code"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(codes(&receipt, "errors"), ["SPEC_PREVIEW"]);
    assert_eq!(
        codes(&receipt, "warnings"),
        codes(&plain_receipt, "warnings")
    );
    assert_eq!(receipt["offlineSafe"], true, "{receipt}");
    assert_eq!(receipt["privacyClean"], true, "{receipt}");
}
