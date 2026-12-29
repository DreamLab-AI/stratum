//! Turn a self-contained binary glTF file into geometry a lesson's scene
//! imports.
//!
//! Visualize loads no mesh: a scene is code that builds Three.js objects, and
//! the tool's bundler takes the scene's own JavaScript files and nothing else.
//! This module therefore does the reading here, in the command, and writes
//! one JavaScript module of plain data (positions, normals and triangle
//! indices as base64 text, with names, bounds and base colours) beside the
//! scene. The scene imports it like any other file of its own, so no loader
//! runs in the page, nothing is fetched, and the staged tree is not touched.
//!
//! The container's twelve-byte header and its chunks are split here, with
//! checked arithmetic. The JSON is first walked without being kept, to count
//! what it holds against the ceilings of [`Limits`], and only then parsed and
//! validated by the `gltf` crate. The vertex data is read here, again with
//! checked arithmetic. A file from anywhere must end in a message: version
//! 1.4.1 of the crate panics on two kinds of bad file, both of which are
//! refused here before the crate sees them, and [`read`] also catches any
//! panic that is left and answers with [`READER_FAULT`].
//!
//! What is carried: triangles, their normals where the file has them, each
//! node's placement (applied to the vertices), node and material names, and
//! each material's base colour, metalness, roughness, opacity and
//! double-sidedness. What is not: textures and texture coordinates, vertex
//! colours, tangents, material extensions, emission, alpha cut-off, cameras,
//! lights, animations (the pose as written is carried), morph targets, and
//! lines, points, strips and fans. A skinned mesh, a compressed or quantised
//! mesh, a sparse accessor and any buffer or image outside the file are
//! refused. Nothing is decimated.
//!
//! Every name taken from the file (a node's, a material's, the generator's,
//! and the file's own) is reduced to letters, digits, spaces and `-_./`
//! before it enters the module, because the lesson tool's bundler prints
//! strings again in its own way and this command cannot answer for that.
//!
//! ```
//! use stratum_visualize::glb::{read, Limits, Reading};
//!
//! // A file that is not binary glTF is refused with a reason.
//! let refused = read(b"{}", "part.gltf", Reading::default(), &Limits::DEFAULT);
//! assert!(refused.unwrap_err().contains("not a binary glTF file"));
//! ```

use base64::Engine as _;
use gltf::json::validation::{Error as Invalid, Validate};
use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;

/// The name of the generated module's layout, written into it as `format`.
pub const FORMAT: &str = "stratum-visualize.part/1";

/// The size above which Visualize 5.0.0 leaves a lesson file out of the
/// record that says somebody looked at the picture
/// (`src/evidence/picture.mjs`, `lessonFiles`): a larger geometry file can
/// change without that record going stale.
pub const PICTURE_RECORD_BYTES: usize = 2 * 1024 * 1024;

/// What [`read`] answers when the reader itself panicked on a file: a defect
/// of this command or of the crate it parses with, not a property of the
/// file. The tests look for it.
pub const READER_FAULT: &str = "the reader stopped on a fault of its own while reading this file. That is a defect to report with the file; nothing was written";

/// The most characters of a name from the file that are kept.
pub const NAME_CHARS: usize = 96;

/// The ceilings a file is held to. Those on the JSON are checked while it is
/// walked without being kept, before anything is built from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The largest file read, in bytes.
    pub file_bytes: u64,
    /// The largest JSON chunk read, in bytes.
    pub json_bytes: usize,
    /// The most values (objects, arrays, strings, numbers and the rest) in
    /// the JSON.
    pub json_values: usize,
    /// The most nodes in the file, placed or not.
    pub nodes: usize,
    /// The most mesh definitions in the file, placed or not.
    pub mesh_definitions: usize,
    /// The most primitives in the file, over all mesh definitions.
    pub primitives: usize,
    /// The most materials in the file.
    pub materials: usize,
    /// The most accessors in the file.
    pub accessors: usize,
    /// The most buffer views in the file.
    pub buffer_views: usize,
    /// The most triangles carried, over all meshes.
    pub triangles: usize,
    /// The most meshes carried; each becomes one draw call in the page.
    pub meshes: usize,
    /// The largest module written, in bytes.
    pub module_bytes: usize,
}

impl Limits {
    /// What `glb convert` allows without `--large`: a module no larger than
    /// [`PICTURE_RECORD_BYTES`].
    pub const DEFAULT: Self = Self {
        file_bytes: 64 * 1024 * 1024,
        json_bytes: 16 * 1024 * 1024,
        json_values: 1_000_000,
        nodes: 20_000,
        mesh_definitions: 20_000,
        primitives: 20_000,
        materials: 2_000,
        accessors: 50_000,
        buffer_views: 50_000,
        triangles: 1_000_000,
        meshes: 2_000,
        module_bytes: PICTURE_RECORD_BYTES,
    };
    /// What `glb convert --large` allows.
    pub const LARGE: Self = Self {
        module_bytes: 32 * 1024 * 1024,
        ..Self::DEFAULT
    };
}

/// The unit the file's numbers are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileUnit {
    /// Metres, as glTF requires.
    #[default]
    Metres,
    /// Millimetres, left in the file by a writer that did not convert.
    Millimetres,
}

/// The axis that points up in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileUp {
    /// Y, as glTF requires.
    #[default]
    Y,
    /// Z, left in the file by a writer that did not convert.
    Z,
}

/// How the file's numbers are read. The default takes the file at glTF's
/// word: metres, Y up, right-handed. The module written is always in metres
/// with Y up, which is also Three.js's convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reading {
    /// The file's unit.
    pub unit: FileUnit,
    /// The file's up axis.
    pub up: FileUp,
}

/// One material's carried values. Colours are linear, as glTF stores them,
/// and every factor is within glTF's range of 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Material {
    /// The material's name in the file, if it has one, in the safe alphabet.
    pub name: Option<String>,
    /// Linear red, green and blue of the base colour factor.
    pub color: [f32; 3],
    /// 1 unless the material blends, then the base colour's alpha.
    pub opacity: f32,
    /// The metallic factor.
    pub metalness: f32,
    /// The roughness factor.
    pub roughness: f32,
    /// Whether both sides of a triangle are drawn.
    pub double_sided: bool,
}

/// One primitive of one placed node: a triangle mesh in the whole part's
/// frame, in metres.
#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    /// A name unique in the part: the node's name in the safe alphabet, or
    /// `node-N`; with `.P` after it when the node's mesh has several
    /// primitives, and `-nN` or a further number when two would be alike.
    pub id: String,
    /// The node's index in the file.
    pub node: usize,
    /// The node's name in the file, if it has one, in the safe alphabet.
    pub name: Option<String>,
    /// The index into [`Part::materials`], or `None` for glTF's default.
    pub material: Option<usize>,
    /// Three numbers a vertex.
    pub positions: Vec<f32>,
    /// Three numbers a vertex, unit length, or `None` when the file has none.
    pub normals: Option<Vec<f32>>,
    /// Three vertex numbers a triangle, counter-clockwise seen from outside.
    pub indices: Vec<u32>,
    /// The smallest and largest corner of the mesh.
    pub bounds: [[f32; 3]; 2],
}

impl Mesh {
    /// The number of vertices.
    #[must_use]
    pub fn vertices(&self) -> usize {
        self.positions.len() / 3
    }

    /// The number of triangles.
    #[must_use]
    pub fn triangles(&self) -> usize {
        self.indices.len() / 3
    }
}

/// A name that is not in the module as the file has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renamed {
    /// `mesh`, `material`, `generator` or `file`.
    pub what: &'static str,
    /// The node's or the material's index in the file; 0 for the other two.
    pub index: usize,
    /// The name in the file, cut to 120 characters.
    pub from: String,
    /// The name in the module: a mesh's id, or the name as reduced.
    pub to: String,
}

/// What was read from a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The file's name without its folder, in the safe alphabet.
    pub file_name: String,
    /// The file's length in bytes.
    pub file_bytes: usize,
    /// The file's SHA-256, in lowercase hexadecimal.
    pub file_sha256: String,
    /// `asset.generator`, if the file states one, in the safe alphabet.
    pub generator: Option<String>,
    /// How the file's numbers were read.
    pub reading: Reading,
    /// The meshes carried, in the order the file's scene reaches them.
    pub meshes: Vec<Mesh>,
    /// The file's materials, by the file's own index.
    pub materials: Vec<Material>,
    /// What the file holds that is not carried, one sentence each.
    pub dropped: Vec<String>,
    /// Every name that was changed on the way into the module.
    pub renamed: Vec<Renamed>,
}

type Matrix = [[f64; 4]; 4];

const IDENTITY: Matrix = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// `a` after `b`, both column-major as glTF writes them.
fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [[0.0; 4]; 4];
    for (column, out_column) in out.iter_mut().enumerate() {
        for (row, cell) in out_column.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[k][row] * b[column][k]).sum();
        }
    }
    out
}

fn determinant(m: &Matrix) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[2][1] * m[1][2])
        - m[1][0] * (m[0][1] * m[2][2] - m[2][1] * m[0][2])
        + m[2][0] * (m[0][1] * m[1][2] - m[1][1] * m[0][2])
}

/// The cofactors of the upper three by three, which carry a normal the way
/// the inverse transpose does, up to the determinant's sign and a length.
fn cofactors(m: &Matrix) -> [[f64; 3]; 3] {
    let c = |a: usize, b: usize| {
        let (a1, a2) = ((a + 1) % 3, (a + 2) % 3);
        let (b1, b2) = ((b + 1) % 3, (b + 2) % 3);
        m[a1][b1] * m[a2][b2] - m[a1][b2] * m[a2][b1]
    };
    [
        [c(0, 0), c(0, 1), c(0, 2)],
        [c(1, 0), c(1, 1), c(1, 2)],
        [c(2, 0), c(2, 1), c(2, 2)],
    ]
}

fn root_matrix(reading: Reading) -> Matrix {
    let scale = match reading.unit {
        FileUnit::Metres => 1.0,
        FileUnit::Millimetres => 0.001,
    };
    let mut m = IDENTITY;
    match reading.up {
        FileUp::Y => {}
        // (x, y, z) with Z up is (x, z, -y) with Y up: a rotation, not a mirror.
        FileUp::Z => {
            m[1] = [0.0, 0.0, -1.0, 0.0];
            m[2] = [0.0, 1.0, 0.0, 0.0];
        }
    }
    for column in m.iter_mut().take(3) {
        for cell in column.iter_mut().take(3) {
            *cell *= scale;
        }
    }
    m
}

/// The bytes one accessor describes, and the distance from one element to
/// the next. Every sum is checked: a file that points outside its own data
/// gets a message.
fn accessor_bytes<'b>(
    accessor: &gltf::Accessor<'_>,
    blob: &'b [u8],
    what: &str,
) -> Result<(&'b [u8], usize), String> {
    if accessor.sparse().is_some() {
        return Err(format!("{what} is a sparse accessor, which is not carried"));
    }
    let view = accessor.view().ok_or_else(|| {
        format!("{what} has no data in the file (a compressed mesh keeps it in an extension)")
    })?;
    let outside = || format!("{what} points outside the file's data");
    let buffer = view.buffer();
    if buffer.index() != 0 || buffer.length() > blob.len() {
        return Err(outside());
    }
    let end = view
        .offset()
        .checked_add(view.length())
        .ok_or_else(outside)?;
    if end > buffer.length() {
        return Err(outside());
    }
    let item = accessor.size();
    let stride = view.stride().unwrap_or(item);
    if item == 0 || stride < item {
        return Err(format!("{what} has a stride smaller than its elements"));
    }
    let count = accessor.count();
    let need = if count == 0 {
        0
    } else {
        (count - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(item))
            .ok_or_else(outside)?
    };
    let last = accessor.offset().checked_add(need).ok_or_else(outside)?;
    if last > view.length() {
        return Err(outside());
    }
    let start = view.offset() + accessor.offset();
    Ok((&blob[start..start + need], stride))
}

fn read_vec3(
    accessor: &gltf::Accessor<'_>,
    blob: &[u8],
    what: &str,
) -> Result<Vec<[f32; 3]>, String> {
    use gltf::accessor::{DataType, Dimensions};
    if accessor.data_type() != DataType::F32 || accessor.dimensions() != Dimensions::Vec3 {
        return Err(format!(
            "{what} is {:?} {:?}, not three 32-bit floats: a quantised mesh is not carried",
            accessor.data_type(),
            accessor.dimensions()
        ));
    }
    let (bytes, stride) = accessor_bytes(accessor, blob, what)?;
    let float = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    Ok((0..accessor.count())
        .map(|i| {
            let at = &bytes[i * stride..i * stride + 12];
            [float(&at[0..4]), float(&at[4..8]), float(&at[8..12])]
        })
        .collect())
}

fn read_indices(
    accessor: &gltf::Accessor<'_>,
    blob: &[u8],
    what: &str,
) -> Result<Vec<u32>, String> {
    use gltf::accessor::{DataType, Dimensions};
    let width = match (accessor.data_type(), accessor.dimensions()) {
        (DataType::U8, Dimensions::Scalar) => 1,
        (DataType::U16, Dimensions::Scalar) => 2,
        (DataType::U32, Dimensions::Scalar) => 4,
        (kind, shape) => {
            return Err(format!(
                "{what} is {kind:?} {shape:?}, not unsigned integers"
            ))
        }
    };
    let (bytes, stride) = accessor_bytes(accessor, blob, what)?;
    Ok((0..accessor.count())
        .map(|i| {
            let at = &bytes[i * stride..i * stride + width];
            match width {
                1 => u32::from(at[0]),
                2 => u32::from(u16::from_le_bytes([at[0], at[1]])),
                _ => u32::from_le_bytes([at[0], at[1], at[2], at[3]]),
            }
        })
        .collect())
}

/// The extensions that change how a mesh's data is stored. Used or required,
/// each is refused: this reader decodes none of them.
const STORAGE_EXTENSIONS: &[(&str, &str)] = &[
    ("KHR_draco_mesh_compression", "Draco compression"),
    ("EXT_meshopt_compression", "meshopt compression"),
    ("KHR_meshopt_compression", "meshopt compression"),
    ("KHR_mesh_quantization", "quantised vertex data"),
];

/// Whether a required extension only changes how a surface or a light looks.
/// Those looks are dropped whether the extension is required or not, so the
/// geometry of such a file is still read.
fn look_only(extension: &str) -> bool {
    extension.starts_with("KHR_materials_")
        || matches!(
            extension,
            "KHR_lights_punctual"
                | "KHR_texture_transform"
                | "KHR_texture_basisu"
                | "EXT_texture_webp"
        )
}

fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    super::sha256_hex(Sha256::new_with_prefix(bytes))
}

fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

/// A name from the file as it may enter the module: at most [`NAME_CHARS`]
/// characters, each a letter, a digit, a space or one of `-_./`, and anything
/// else an underscore. Nothing in that alphabet can end a string, a comment
/// or a script, whatever later prints the name and however it escapes.
fn safe_name(raw: &str) -> String {
    let kept: String = raw
        .trim()
        .chars()
        .take(NAME_CHARS)
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '/') {
                c
            } else {
                '_'
            }
        })
        .collect();
    kept.trim().to_owned()
}

/// A name from the file as a report shows it, or a message that may quote
/// the file: its first 120 characters.
fn shown(raw: &str) -> String {
    raw.chars().take(120).collect()
}

const JSON_CHUNK: u32 = 0x4E4F_534A;
const BIN_CHUNK: u32 = 0x004E_4942;

/// The JSON chunk and the binary chunk of a GLB container (the second empty
/// when the file has none).
///
/// The container is split here and not by the `gltf` crate: version 1.4.1
/// subtracts 12 from the header's length field without checking it, and
/// panics on a smaller one in a build with overflow checks.
fn container(bytes: &[u8]) -> Result<(&[u8], &[u8]), String> {
    if !bytes.starts_with(b"glTF") {
        return Err(
            "not a binary glTF file (.glb): a .gltf with files beside it is not self-contained, so export a GLB".into(),
        );
    }
    let word = |from: &[u8], at: usize| -> Option<u32> {
        let end = at.checked_add(4)?;
        from.get(at..end)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let (Some(version), Some(length)) = (word(bytes, 4), word(bytes, 8)) else {
        return Err("not a readable GLB: the file ends inside its 12-byte header".into());
    };
    if version != 2 {
        return Err(format!(
            "not a readable GLB: it says it is version {version} of the container, and only version 2 is read"
        ));
    }
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    if length < 12 || length > bytes.len() {
        return Err(format!(
            "not a readable GLB: its header gives its length as {length} bytes, and the file has {}",
            bytes.len()
        ));
    }
    let body = &bytes[..length];
    let (mut at, mut index) = (12_usize, 0_usize);
    let (mut json, mut bin) = (None, None);
    while at < length {
        let (Some(size), Some(kind)) = (
            word(body, at),
            at.checked_add(4).and_then(|next| word(body, next)),
        ) else {
            return Err(format!(
                "not a readable GLB: the header of chunk {index} runs past the end of the file"
            ));
        };
        // The second word was read, so these eight bytes are inside the body.
        let start = at + 8;
        let end = usize::try_from(size)
            .ok()
            .and_then(|size| start.checked_add(size))
            .filter(|end| *end <= length)
            .ok_or_else(|| {
                format!(
                    "not a readable GLB: chunk {index} says it is {size} bytes, more than the file holds"
                )
            })?;
        match (index, kind) {
            (0, JSON_CHUNK) => json = Some(&body[start..end]),
            (0, _) => return Err("not a readable GLB: its first chunk is not JSON".into()),
            (1, BIN_CHUNK) => bin = Some(&body[start..end]),
            // A chunk of any other kind is to be skipped, by the format's own rule.
            _ => {}
        }
        at = end;
        index += 1;
    }
    let json = json.ok_or("not a readable GLB: it has no JSON chunk")?;
    Ok((json, bin.unwrap_or(&[])))
}

/// What the walk over the JSON counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counted {
    Values,
    Nodes,
    Meshes,
    Primitives,
    Materials,
    Accessors,
    BufferViews,
}

struct Census {
    counts: [Cell<usize>; 7],
    limits: [usize; 7],
    over: Cell<Option<Counted>>,
}

impl Census {
    fn count<E: serde::de::Error>(&self, what: Counted) -> Result<(), E> {
        let cell = &self.counts[what as usize];
        cell.set(cell.get().saturating_add(1));
        if cell.get() > self.limits[what as usize] {
            self.over.set(Some(what));
            return Err(E::custom("over a ceiling"));
        }
        Ok(())
    }
}

/// Where in the document a value stands, as far as counting needs to know.
#[derive(Debug, Clone, Copy)]
enum Place {
    Root,
    List(Counted),
    Mesh,
    Deep,
}

/// Reads one JSON value and keeps nothing of it.
#[derive(Clone, Copy)]
struct Walk<'c> {
    place: Place,
    census: &'c Census,
}

impl<'de> DeserializeSeed<'de> for Walk<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        self.census.count(Counted::Values)?;
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Walk<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let (counted, inside) = match self.place {
            Place::List(Counted::Meshes) => (Some(Counted::Meshes), Place::Mesh),
            Place::List(what) => (Some(what), Place::Deep),
            _ => (None, Place::Deep),
        };
        let element = Walk {
            place: inside,
            census: self.census,
        };
        while seq.next_element_seed(element)?.is_some() {
            if let Some(what) = counted {
                self.census.count(what)?;
            }
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(place) = map.next_key_seed(Key(self.place))? {
            map.next_value_seed(Walk {
                place,
                census: self.census,
            })?;
        }
        Ok(())
    }
}

/// Reads one key and says where its value stands.
struct Key(Place);

impl<'de> DeserializeSeed<'de> for Key {
    type Value = Place;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Place, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for Key {
    type Value = Place;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a key")
    }

    fn visit_str<E>(self, key: &str) -> Result<Place, E> {
        Ok(match (self.0, key) {
            (Place::Root, "nodes") => Place::List(Counted::Nodes),
            (Place::Root, "meshes") => Place::List(Counted::Meshes),
            (Place::Root, "materials") => Place::List(Counted::Materials),
            (Place::Root, "accessors") => Place::List(Counted::Accessors),
            (Place::Root, "bufferViews") => Place::List(Counted::BufferViews),
            (Place::Mesh, "primitives") => Place::List(Counted::Primitives),
            _ => Place::Deep,
        })
    }
}

/// Walks the JSON once, keeping none of it, and refuses it when it holds
/// more than `limits` allow. The typed parse that follows builds a structure
/// for every node, material and primitive, many times the size of the text
/// that asked for it, so the counting has to come first.
fn census(json: &[u8], limits: &Limits) -> Result<(), String> {
    if json.len() > limits.json_bytes {
        return Err(format!(
            "the GLB's JSON is {} bytes; at most {} are read",
            json.len(),
            limits.json_bytes
        ));
    }
    let census = Census {
        counts: std::array::from_fn(|_| Cell::new(0)),
        limits: [
            limits.json_values,
            limits.nodes,
            limits.mesh_definitions,
            limits.primitives,
            limits.materials,
            limits.accessors,
            limits.buffer_views,
        ],
        over: Cell::new(None),
    };
    let mut text = serde_json::Deserializer::from_slice(json);
    let walked = Walk {
        place: Place::Root,
        census: &census,
    }
    .deserialize(&mut text)
    .and_then(|()| text.end());
    match (walked, census.over.get()) {
        (_, Some(what)) => {
            let name = match what {
                Counted::Values => "values in its JSON",
                Counted::Nodes => "nodes",
                Counted::Meshes => "mesh definitions",
                Counted::Primitives => "primitives",
                Counted::Materials => "materials",
                Counted::Accessors => "accessors",
                Counted::BufferViews => "buffer views",
            };
            Err(format!(
                "the file has more than {} {name}, the most read",
                census.limits[what as usize]
            ))
        }
        (Err(error), None) => Err(format!(
            "the GLB's JSON cannot be read: {}",
            shown(&error.to_string())
        )),
        (Ok(()), None) => Ok(()),
    }
}

/// What the file's mesh definitions hold, found in one pass over them, so
/// that a node costs nothing for the primitives of its mesh that are not
/// carried.
#[derive(Default)]
struct Sorted {
    /// For each mesh definition, the primitives that are triangles with
    /// positions and at least one index.
    carried: Vec<Vec<usize>>,
    points: usize,
    lines: usize,
    strips: usize,
    no_positions: usize,
    empty: usize,
    morphs: usize,
}

fn sort(document: &gltf::Document) -> Sorted {
    use gltf::mesh::Mode;
    let mut sorted = Sorted::default();
    for mesh in document.meshes() {
        let mut carried = Vec::new();
        for primitive in mesh.primitives() {
            match primitive.mode() {
                Mode::Triangles => {}
                Mode::Points => {
                    sorted.points += 1;
                    continue;
                }
                Mode::Lines | Mode::LineLoop | Mode::LineStrip => {
                    sorted.lines += 1;
                    continue;
                }
                Mode::TriangleStrip | Mode::TriangleFan => {
                    sorted.strips += 1;
                    continue;
                }
            }
            let Some(positions) = primitive.get(&gltf::Semantic::Positions) else {
                sorted.no_positions += 1;
                continue;
            };
            if primitive.indices().as_ref().unwrap_or(&positions).count() == 0 {
                sorted.empty += 1;
                continue;
            }
            if primitive.morph_targets().next().is_some() {
                sorted.morphs += 1;
            }
            carried.push(primitive.index());
        }
        sorted.carried.push(carried);
    }
    sorted
}

/// Reads a binary glTF file held in memory.
///
/// `name` is recorded as the file's name, in the safe alphabet, and is used
/// in no path.
///
/// # Errors
///
/// Returns the reason a file is refused: it is not a GLB container, its JSON
/// is invalid, it needs a buffer or an image outside itself, it stores its
/// meshes compressed, quantised, sparse or skinned, it points outside its own
/// data, a coordinate or a material factor is not a finite number, it holds
/// no triangle, or it is over one of `limits`. A panic in the reader is
/// caught and returned as [`READER_FAULT`], unless the program was built to
/// abort on a panic. The panic's own line (`thread ... panicked at ...`) is
/// still written to standard error by the default hook, ahead of anything
/// the caller prints for [`READER_FAULT`]: this function does not replace
/// the hook, which belongs to the whole program.
pub fn read(bytes: &[u8], name: &str, reading: Reading, limits: &Limits) -> Result<Part, String> {
    // Nothing the closure borrows can be left half-changed: it reads `bytes`
    // and returns an owned part or a message.
    std::panic::catch_unwind(|| read_checked(bytes, name, reading, limits))
        .unwrap_or_else(|_| Err(READER_FAULT.into()))
}

#[allow(clippy::too_many_lines)]
fn read_checked(
    bytes: &[u8],
    name: &str,
    reading: Reading,
    limits: &Limits,
) -> Result<Part, String> {
    if bytes.len() as u64 > limits.file_bytes {
        return Err(format!(
            "the file is {} bytes; at most {} are read",
            bytes.len(),
            limits.file_bytes
        ));
    }
    let (json, blob) = container(bytes)?;
    census(json, limits)?;
    let root = gltf::json::Root::from_slice(json)
        .map_err(|e| format!("the GLB's JSON cannot be read: {}", shown(&e.to_string())))?;

    for extension in root.extensions_used.iter().chain(&root.extensions_required) {
        if let Some((known, what)) = STORAGE_EXTENSIONS
            .iter()
            .find(|(known, _)| known == extension)
        {
            return Err(format!(
                "the file uses {known} ({what}), which is not decoded here. Export it again without compression"
            ));
        }
    }
    if let Some(extension) = root.extensions_required.iter().find(|e| !look_only(e)) {
        return Err(format!(
            "the file requires the extension {}, which this reader does not know",
            safe_name(extension)
        ));
    }
    // gltf-json 1.4.1 indexes the accessors with a primitive's POSITION before it has checked
    // that index, and panics on one that is out of range; so that one is checked first.
    for (m, mesh) in root.meshes.iter().enumerate() {
        for (p, primitive) in mesh.primitives.iter().enumerate() {
            let position = gltf::json::validation::Checked::Valid(gltf::Semantic::Positions);
            if primitive
                .attributes
                .get(&position)
                .is_some_and(|index| index.value() >= root.accessors.len())
            {
                return Err(format!(
                    "the GLB's JSON is not valid glTF (mesh {m} primitive {p} names a POSITION accessor that is not there)"
                ));
            }
        }
    }
    // The crate reports every required extension it was not built with. Those
    // were judged above; any other finding stands.
    let mut faults = 0_usize;
    let mut first = None;
    root.validate(&root, gltf::json::Path::new, &mut |path, error| {
        if error != Invalid::Unsupported {
            faults += 1;
            if first.is_none() {
                first = Some(format!("{}: {error}", path()));
            }
        }
    });
    if let Some(first) = first {
        return Err(format!(
            "the GLB's JSON is not valid glTF ({}; first: {})",
            plural(faults, "fault", "faults"),
            shown(&first)
        ));
    }
    let document = gltf::Document::from_json_without_validation(root);

    for buffer in document.buffers() {
        match buffer.source() {
            gltf::buffer::Source::Uri(_) => {
                return Err(format!(
                "buffer {} is outside the file (it has a URI). Only a self-contained GLB is read",
                buffer.index()
            ))
            }
            gltf::buffer::Source::Bin if buffer.index() != 0 || buffer.length() > blob.len() => {
                return Err(format!("buffer {} has no data in the file", buffer.index()))
            }
            gltf::buffer::Source::Bin => {}
        }
    }
    for (index, image) in document.as_json().images.iter().enumerate() {
        if image
            .uri
            .as_deref()
            .is_some_and(|uri| !uri.starts_with("data:"))
        {
            return Err(format!(
                "image {index} is outside the file (it has a URI). Only a self-contained GLB is read"
            ));
        }
    }

    let scene = document
        .default_scene()
        .or_else(|| document.scenes().next())
        .ok_or("the file has no scene")?;

    let sorted = sort(&document);
    let mut zero_scale = 0_usize;
    let mut bad_normals = 0_usize;
    let mut attributes: BTreeSet<&'static str> = BTreeSet::new();
    let mut meshes: Vec<Mesh> = Vec::new();
    let mut renamed: Vec<Renamed> = Vec::new();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut triangles = 0_usize;
    let mut vertices = 0_usize;
    let mut visited = vec![false; document.as_json().nodes.len()];
    let mut pending: Vec<(gltf::Node<'_>, Matrix)> = scene
        .nodes()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|node| (node, root_matrix(reading)))
        .collect();

    while let Some((node, parent)) = pending.pop() {
        if std::mem::replace(&mut visited[node.index()], true) {
            return Err(format!(
                "node {} is reached twice: the file's nodes are not a tree",
                node.index()
            ));
        }
        let local = node
            .transform()
            .matrix()
            .map(|column| column.map(f64::from));
        let world = multiply(&parent, &local);
        for child in node.children().collect::<Vec<_>>().into_iter().rev() {
            pending.push((child, world));
        }
        let Some(mesh) = node.mesh() else { continue };
        if node.skin().is_some() {
            return Err(format!(
                "node {} is a skinned mesh, which is not carried: bake the pose into the mesh and export again",
                node.index()
            ));
        }
        let det = determinant(&world);
        if !det.is_finite() {
            return Err(format!(
                "node {} has a placement that is not finite",
                node.index()
            ));
        }
        if det == 0.0 {
            zero_scale += 1;
            continue;
        }
        // Every primitive taken from here on ends in a mesh or in a refusal, so the work is
        // bounded by the ceiling on meshes however many nodes share a mesh definition.
        let carried = &sorted.carried[mesh.index()];
        if carried.is_empty() {
            continue;
        }
        let normal_matrix = cofactors(&world);
        let several = document.as_json().meshes[mesh.index()].primitives.len() > 1;
        let mut wanted = carried.iter().copied().peekable();
        for primitive in mesh.primitives() {
            if wanted.peek() != Some(&primitive.index()) {
                continue;
            }
            wanted.next();
            let what = || format!("mesh {} primitive {}", mesh.index(), primitive.index());
            let Some(positions) = primitive.get(&gltf::Semantic::Positions) else {
                continue;
            };
            let count = (primitive.indices().as_ref().unwrap_or(&positions).count()) / 3;
            if triangles.saturating_add(count) > limits.triangles {
                return Err(format!(
                    "the file has more than {} triangles, the most carried. Export a coarser mesh; nothing here decimates one",
                    limits.triangles
                ));
            }
            if meshes.len() >= limits.meshes {
                return Err(format!(
                    "the file has more than {} placed meshes, the most carried: each is a draw call in the page",
                    limits.meshes
                ));
            }
            // A triangle names three vertices at most, so more than that is unused data, and one
            // large unused block placed many times would otherwise be copied each time.
            vertices = vertices.saturating_add(positions.count());
            if vertices > limits.triangles.saturating_mul(3) {
                return Err(format!(
                    "the file's meshes hold more than {} vertices, three for each triangle carried at most",
                    limits.triangles.saturating_mul(3)
                ));
            }
            let source = read_vec3(&positions, blob, &format!("{} POSITION", what()))?;
            let indices = match primitive.indices() {
                Some(accessor) => read_indices(&accessor, blob, &format!("{} indices", what()))?,
                None => (0..u32::try_from(source.len())
                    .map_err(|_| format!("{} has too many vertices", what()))?)
                    .collect(),
            };
            if indices.len() % 3 != 0 || indices.is_empty() {
                return Err(format!(
                    "{} has {} indices, which is not a whole number of triangles",
                    what(),
                    indices.len()
                ));
            }
            if let Some(bad) = indices.iter().find(|i| **i as usize >= source.len()) {
                return Err(format!(
                    "{} names vertex {bad}, and has {} vertices",
                    what(),
                    source.len()
                ));
            }
            for (semantic, _) in primitive.attributes() {
                let extra = match semantic {
                    gltf::Semantic::Positions | gltf::Semantic::Normals => continue,
                    gltf::Semantic::Tangents => "tangents",
                    gltf::Semantic::Colors(_) => "vertex colours",
                    gltf::Semantic::TexCoords(_) => "texture coordinates",
                    gltf::Semantic::Joints(_) | gltf::Semantic::Weights(_) => "skin weights",
                    #[allow(unreachable_patterns)]
                    _ => "other vertex attributes",
                };
                attributes.insert(extra);
            }

            let mut out = Vec::with_capacity(source.len() * 3);
            let mut bounds = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
            for [x, y, z] in &source {
                let (x, y, z) = (f64::from(*x), f64::from(*y), f64::from(*z));
                for row in 0..3 {
                    #[allow(clippy::cast_possible_truncation)]
                    let value =
                        (world[0][row] * x + world[1][row] * y + world[2][row] * z + world[3][row])
                            as f32;
                    if !value.is_finite() {
                        return Err(format!(
                            "{} has a coordinate that is not a finite number",
                            what()
                        ));
                    }
                    bounds[0][row] = bounds[0][row].min(value);
                    bounds[1][row] = bounds[1][row].max(value);
                    out.push(value);
                }
            }
            let normals = match primitive.get(&gltf::Semantic::Normals) {
                None => None,
                Some(accessor) => {
                    let given = read_vec3(&accessor, blob, &format!("{} NORMAL", what()))?;
                    if given.len() != source.len() {
                        return Err(format!(
                            "{} has {} normals for {} vertices",
                            what(),
                            given.len(),
                            source.len()
                        ));
                    }
                    let sign = det.signum();
                    let mut turned = Vec::with_capacity(given.len() * 3);
                    let mut whole = true;
                    for [x, y, z] in &given {
                        let (x, y, z) = (f64::from(*x), f64::from(*y), f64::from(*z));
                        let n: [f64; 3] = std::array::from_fn(|row| {
                            sign * (normal_matrix[0][row] * x
                                + normal_matrix[1][row] * y
                                + normal_matrix[2][row] * z)
                        });
                        let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                        if !length.is_finite() || length == 0.0 {
                            whole = false;
                            break;
                        }
                        #[allow(clippy::cast_possible_truncation)]
                        turned.extend(n.map(|v| (v / length) as f32));
                    }
                    if !whole {
                        bad_normals += 1;
                    }
                    whole.then_some(turned)
                }
            };
            let mut indices = indices;
            if det < 0.0 {
                // A mirrored placement turns every triangle inside out.
                for triangle in indices.as_chunks_mut::<3>().0 {
                    triangle.swap(1, 2);
                }
            }

            let raw = node.name();
            let safe = raw.map(safe_name).filter(|n| !n.is_empty());
            let base = safe
                .clone()
                .unwrap_or_else(|| format!("node-{}", node.index()));
            let stem = if several {
                format!("{base}.{}", primitive.index())
            } else {
                base
            };
            let mut id = stem.clone();
            if ids.contains(&id) {
                id = format!("{stem}-n{}", node.index());
            }
            let mut again = 1;
            while ids.contains(&id) {
                again += 1;
                id = format!("{stem}-n{}-{again}", node.index());
            }
            if id != stem || raw.is_some_and(|raw| safe.as_deref().unwrap_or("") != raw.trim()) {
                renamed.push(Renamed {
                    what: "mesh",
                    index: node.index(),
                    from: shown(raw.unwrap_or_default()),
                    to: id.clone(),
                });
            }
            ids.insert(id.clone());
            triangles += indices.len() / 3;
            meshes.push(Mesh {
                id,
                node: node.index(),
                name: safe,
                material: primitive.material().index(),
                positions: out,
                normals,
                indices,
                bounds,
            });
        }
    }
    if meshes.is_empty() {
        let mut found = Vec::new();
        for (count, kind) in [
            (sorted.strips, "triangle strips or fans"),
            (sorted.lines, "lines"),
            (sorted.points, "points"),
        ] {
            if count > 0 {
                found.push(format!(
                    "{} of {kind}",
                    plural(count, "primitive", "primitives")
                ));
            }
        }
        return Err(if found.is_empty() {
            "the file's scene holds no triangle mesh".into()
        } else {
            format!(
                "the file's scene holds no triangle mesh. The file has {}, which are not carried: export plain triangles",
                found.join(", ")
            )
        });
    }

    let mut materials = Vec::new();
    let (mut clamped, mut masked, mut glowing) = (0_usize, 0_usize, 0_usize);
    for (index, material) in document.materials().enumerate() {
        let pbr = material.pbr_metallic_roughness();
        let [r, g, b, a] = pbr.base_color_factor();
        let factors = [r, g, b, a, pbr.metallic_factor(), pbr.roughness_factor()];
        if factors.iter().any(|factor| !factor.is_finite()) {
            return Err(format!(
                "material {index} has a factor that is not a finite number"
            ));
        }
        clamped += usize::from(factors.iter().any(|factor| !(0.0..=1.0).contains(factor)));
        let [r, g, b, a, metalness, roughness] = factors.map(|factor| factor.clamp(0.0, 1.0));
        masked += usize::from(material.alpha_mode() == gltf::material::AlphaMode::Mask);
        glowing += usize::from(material.emissive_factor().iter().any(|e| *e != 0.0));
        let name = material.name().map(safe_name).filter(|n| !n.is_empty());
        if let Some(raw) = material.name() {
            if name.as_deref().unwrap_or("") != raw.trim() {
                renamed.push(Renamed {
                    what: "material",
                    index,
                    from: shown(raw),
                    to: name.clone().unwrap_or_default(),
                });
            }
        }
        materials.push(Material {
            name,
            color: [r, g, b],
            opacity: if material.alpha_mode() == gltf::material::AlphaMode::Blend {
                a
            } else {
                1.0
            },
            metalness,
            roughness,
            double_sided: material.double_sided(),
        });
    }

    let json = document.as_json();
    let mut notes = Vec::new();
    let mut note = |count: usize, one: &str, many: &str, why: &str| {
        if count > 0 {
            notes.push(format!("{}{why}", plural(count, one, many)));
        }
    };
    note(
        json.animations.len(),
        "animation",
        "animations",
        ": the pose as the nodes are written is carried, and nothing moves",
    );
    note(
        json.textures.len(),
        "texture",
        "textures",
        ": a material keeps its colour factor only",
    );
    note(json.images.len(), "image", "images", "");
    note(json.cameras.len(), "camera", "cameras", "");
    note(
        json.skins.len(),
        "skin",
        "skins",
        " that no carried mesh uses",
    );
    note(
        sorted.strips,
        "primitive",
        "primitives",
        " of triangle strips or fans, which are not carried: export plain triangles to have them",
    );
    note(sorted.lines, "primitive", "primitives", " of lines");
    note(sorted.points, "primitive", "primitives", " of points");
    note(
        sorted.no_positions,
        "primitive",
        "primitives",
        " without positions",
    );
    note(sorted.empty, "primitive", "primitives", " with no triangle");
    note(
        zero_scale,
        "mesh node",
        "mesh nodes",
        " placed at zero scale, so with no size",
    );
    note(
        sorted.morphs,
        "primitive's morph targets",
        "primitives' morph targets",
        ": the base shape is carried",
    );
    note(
        bad_normals,
        "primitive's normals",
        "primitives' normals",
        ", which hold a zero or a non-number: the page works them out",
    );
    note(
        masked,
        "material's alpha cut-off (MASK)",
        "materials' alpha cut-off (MASK)",
        ": drawn opaque",
    );
    note(
        glowing,
        "material's emission",
        "materials' emission",
        ": the surface does not glow",
    );
    note(
        clamped,
        "material's factors outside glTF's range of 0 to 1",
        "materials' factors outside glTF's range of 0 to 1",
        ": each such factor was brought to the nearer end of the range",
    );
    for extra in attributes {
        notes.push(extra.to_owned());
    }
    let extensions: Vec<String> = document.extensions_used().take(12).map(safe_name).collect();
    let more = document.extensions_used().count() - extensions.len();
    if !extensions.is_empty() {
        notes.push(format!(
            "the {} {}{}",
            if extensions.len() + more == 1 {
                "extension"
            } else {
                "extensions"
            },
            extensions.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        ));
    }

    let file_name = Some(safe_name(name))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "part.glb".into());
    if file_name != name {
        renamed.push(Renamed {
            what: "file",
            index: 0,
            from: shown(name),
            to: file_name.clone(),
        });
    }
    let generator = json.asset.generator.as_deref().map(safe_name);
    if let Some(raw) = json.asset.generator.as_deref() {
        if generator.as_deref() != Some(raw.trim()) {
            renamed.push(Renamed {
                what: "generator",
                index: 0,
                from: shown(raw),
                to: generator.clone().unwrap_or_default(),
            });
        }
    }

    Ok(Part {
        file_name,
        file_bytes: bytes.len(),
        file_sha256: digest(bytes),
        generator,
        reading,
        meshes,
        materials,
        dropped: notes,
        renamed,
    })
}

/// A 32-bit float as the shortest decimal that names it, so that 0.06 is
/// written 0.06 and not 0.05999999865889549.
fn tidy(value: f32) -> Value {
    value
        .to_string()
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

fn tidy3(values: [f32; 3]) -> Value {
    Value::Array(values.into_iter().map(tidy).collect())
}

fn bounds_json(bounds: [[f32; 3]; 2]) -> Value {
    json!({ "min": tidy3(bounds[0]), "max": tidy3(bounds[1]) })
}

/// JSON with every `<` written as an escape, so that the module's own text
/// holds no tag. This is a second precaution and promises nothing about the
/// page: the lesson tool's bundler prints strings again in its own way, with
/// `<` restored. What keeps a name from the file harmless there is
/// [`safe_name`], which lets no `<` through in the first place.
fn script_safe(value: &Value) -> String {
    value.to_string().replace('<', "\\u003c")
}

fn base64_of(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The code at the head of every generated module. It is this command's own
/// and holds nothing of Visualize or Three.js. It imports seven names from
/// `three`, which the tool's bundler resolves to the staged copy the scene
/// itself uses, so the page still holds one Three.js and only what is used.
const MODULE_HEAD: &str = r#"// Geometry for a Visualize lesson's scene. Written by `stratum-visualize glb convert`
// from the file named under `source`; convert again instead of editing this.
// Metres, Y up, right-handed, as glTF and Three.js have it. Colours are linear.
import { BufferAttribute, BufferGeometry, DoubleSide, FrontSide, Group, Mesh, MeshStandardMaterial } from "three";

const typed = (Kind, text) => {
  if (new Uint8Array(new Uint16Array([1]).buffer)[0] !== 1) throw new Error("this geometry is little-endian and this machine is not");
  const binary = atob(text), raw = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) raw[i] = binary.charCodeAt(i);
  return new Kind(raw.buffer, 0, raw.byteLength / Kind.BYTES_PER_ELEMENT);
};

/**
 * The part as a Group with one Mesh for each entry of `part.meshes`, named by its id.
 * With `size`, the group is centred on its bounding box and scaled so that its longest
 * side is `size` scene units; `group.userData.scale` is then the number of scene units
 * to a metre. With `material`, every mesh uses that one material instead of the file's
 * colours.
 */
export function build({ size = null, material = null } = {}) {
  const made = part.materials.map((m) => {
    const out = new MeshStandardMaterial({ metalness: m.metalness, roughness: m.roughness, opacity: m.opacity, transparent: m.opacity < 1, side: m.doubleSided ? DoubleSide : FrontSide });
    out.color.setRGB(m.color[0], m.color[1], m.color[2]);
    out.name = m.name ?? "";
    return out;
  });
  let plain = null;
  const inner = new Group();
  for (const entry of part.meshes) {
    const geometry = new BufferGeometry();
    geometry.setAttribute("position", new BufferAttribute(entry.positions, 3));
    geometry.setIndex(new BufferAttribute(entry.indices, 1));
    if (entry.normals) geometry.setAttribute("normal", new BufferAttribute(entry.normals, 3));
    else geometry.computeVertexNormals();
    geometry.computeBoundingBox();
    geometry.computeBoundingSphere();
    const mesh = new Mesh(geometry, material ?? made[entry.material] ?? (plain ??= new MeshStandardMaterial({ color: 0xb9c0c9, metalness: 0, roughness: 0.6 })));
    mesh.name = entry.id;
    mesh.castShadow = mesh.receiveShadow = true;
    inner.add(mesh);
  }
  const group = new Group();
  group.name = part.source.name;
  group.add(inner);
  group.userData.scale = 1;
  if (size !== null) {
    const { min, max } = part.bounds, longest = Math.max(max[0] - min[0], max[1] - min[1], max[2] - min[2]);
    inner.position.set(-(min[0] + max[0]) / 2, -(min[1] + max[1]) / 2, -(min[2] + max[2]) / 2);
    group.userData.scale = longest > 0 ? size / longest : 1;
    group.scale.setScalar(group.userData.scale);
  }
  return group;
}

"#;

impl Part {
    /// The smallest and largest corner of all meshes together, in metres.
    #[must_use]
    pub fn bounds(&self) -> [[f32; 3]; 2] {
        let mut all = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
        for mesh in &self.meshes {
            for (axis, (low, high)) in mesh.bounds[0].iter().zip(&mesh.bounds[1]).enumerate() {
                all[0][axis] = all[0][axis].min(*low);
                all[1][axis] = all[1][axis].max(*high);
            }
        }
        all
    }

    /// The number of triangles in all meshes.
    #[must_use]
    pub fn triangles(&self) -> usize {
        self.meshes.iter().map(Mesh::triangles).sum()
    }

    /// The number of vertices in all meshes.
    #[must_use]
    pub fn vertices(&self) -> usize {
        self.meshes.iter().map(Mesh::vertices).sum()
    }

    fn source_json(&self) -> Value {
        json!({
            "name": self.file_name,
            "bytes": self.file_bytes,
            "sha256": self.file_sha256,
            "generator": self.generator,
        })
    }

    fn materials_json(&self) -> Value {
        Value::Array(
            self.materials
                .iter()
                .map(|m| {
                    json!({
                        "name": m.name,
                        "color": tidy3(m.color),
                        "opacity": tidy(m.opacity),
                        "metalness": tidy(m.metalness),
                        "roughness": tidy(m.roughness),
                        "doubleSided": m.double_sided,
                    })
                })
                .collect(),
        )
    }

    /// What the file holds, as the command prints it: the file's name, length
    /// and SHA-256, how its numbers were read, its bounds and size, the
    /// triangle and vertex counts, each mesh and material, what was dropped,
    /// every name that was changed, and a hint when the size suggests the
    /// unit was read wrongly. The ceilings of [`Limits`] bound its length.
    #[must_use]
    pub fn report(&self) -> Value {
        self.report_for(self.module_bytes())
    }

    /// [`Part::report`] for a module whose length is already known.
    fn report_for(&self, module_bytes: usize) -> Value {
        let bounds = self.bounds();
        let size: [f32; 3] = std::array::from_fn(|axis| bounds[1][axis] - bounds[0][axis]);
        let longest = size.into_iter().fold(0.0_f32, f32::max);
        let mut hints = Vec::new();
        if self.reading.unit == FileUnit::Metres && longest >= 5.0 {
            hints.push(format!(
                "The longest side is {longest} m. If the part is really {longest} mm, its writer left millimetres in the file: pass --file-unit mm."
            ));
        }
        if longest > 0.0 && longest < 0.0005 {
            hints.push(format!(
                "The longest side is {} mm, which is very small. Check the unit the file was written in.",
                longest * 1000.0
            ));
        }
        if self.triangles() > 100_000 {
            hints.push(
                "Over 100,000 triangles: heavy for a lesson page, and above the frame budget the headset room states (D37)."
                    .into(),
            );
        }
        json!({
            "file": self.source_json(),
            "read_as": {
                "unit": match self.reading.unit { FileUnit::Metres => "m", FileUnit::Millimetres => "mm" },
                "up": match self.reading.up { FileUp::Y => "y", FileUp::Z => "z" },
                "note": "glTF states metres, Y up, right-handed, and the file is taken at its word unless --file-unit or --file-up says otherwise. The module is in metres, Y up.",
            },
            "bounds_m": bounds_json(bounds),
            "size_mm": tidy3(size.map(|side| side * 1000.0)),
            "triangles": self.triangles(),
            "vertices": self.vertices(),
            "meshes": self.meshes.iter().map(|mesh| json!({
                "id": mesh.id,
                "node": mesh.node,
                "material": mesh.material,
                "triangles": mesh.triangles(),
                "vertices": mesh.vertices(),
                "normals": mesh.normals.is_some(),
                "bounds_m": bounds_json(mesh.bounds),
            })).collect::<Vec<_>>(),
            "materials": self.materials_json(),
            "carried": "triangles, normals where the file has them, node placements (applied), node and material names in letters, digits, spaces and -_./ only, and each material's base colour, metalness, roughness, opacity and double-sidedness",
            "dropped": self.dropped,
            "renamed": self.renamed.iter().map(|renamed| json!({
                "what": renamed.what,
                "index": renamed.index,
                "from": renamed.from,
                "to": renamed.to,
            })).collect::<Vec<_>>(),
            "hints": hints,
            "module_bytes": module_bytes,
            "within_picture_record": module_bytes <= PICTURE_RECORD_BYTES,
        })
    }

    fn encoded(mesh: &Mesh) -> (String, Option<String>, &'static str, String) {
        let floats = |values: &[f32]| {
            let mut raw = Vec::with_capacity(values.len() * 4);
            for value in values {
                raw.extend_from_slice(&value.to_le_bytes());
            }
            base64_of(&raw)
        };
        let short = mesh.vertices() <= usize::from(u16::MAX) + 1;
        let mut raw = Vec::with_capacity(mesh.indices.len() * if short { 2 } else { 4 });
        for index in &mesh.indices {
            if short {
                #[allow(clippy::cast_possible_truncation)]
                raw.extend_from_slice(&(*index as u16).to_le_bytes());
            } else {
                raw.extend_from_slice(&index.to_le_bytes());
            }
        }
        (
            floats(&mesh.positions),
            mesh.normals.as_deref().map(floats),
            if short { "Uint16Array" } else { "Uint32Array" },
            base64_of(&raw),
        )
    }

    /// The length in bytes of what [`Part::module`] returns.
    #[must_use]
    pub fn module_bytes(&self) -> usize {
        self.module().len()
    }

    /// The JavaScript module a scene imports: `part`, also the default
    /// export, with typed arrays for each mesh, and `build`, which makes
    /// Three.js objects of them with the `three` the scene's bundler finds. The same file always gives the same text.
    #[must_use]
    pub fn module(&self) -> String {
        let mut text = String::from(MODULE_HEAD);
        let _ = writeln!(text, "export const part = {{");
        let _ = writeln!(text, "  format: {},", script_safe(&json!(FORMAT)));
        let _ = writeln!(text, "  source: {},", script_safe(&self.source_json()));
        let _ = writeln!(text, "  unit: \"m\",\n  up: \"y\",");
        let _ = writeln!(
            text,
            "  bounds: {},",
            script_safe(&bounds_json(self.bounds()))
        );
        let _ = writeln!(
            text,
            "  triangles: {},\n  vertices: {},",
            self.triangles(),
            self.vertices()
        );
        let _ = writeln!(
            text,
            "  materials: {},",
            script_safe(&self.materials_json())
        );
        let _ = writeln!(text, "  meshes: [");
        for mesh in &self.meshes {
            let (positions, normals, kind, indices) = Self::encoded(mesh);
            let head = json!({
                "id": mesh.id,
                "node": mesh.node,
                "name": mesh.name,
                "material": mesh.material,
                "triangles": mesh.triangles(),
                "vertices": mesh.vertices(),
                "bounds": bounds_json(mesh.bounds),
            });
            let head = script_safe(&head);
            let _ = writeln!(text, "    {{ ...{head},");
            let _ = writeln!(
                text,
                "      positions: typed(Float32Array, \"{positions}\"),"
            );
            match normals {
                Some(normals) => {
                    let _ = writeln!(text, "      normals: typed(Float32Array, \"{normals}\"),");
                }
                None => {
                    let _ = writeln!(text, "      normals: null,");
                }
            }
            let _ = writeln!(text, "      indices: typed({kind}, \"{indices}\") }},");
        }
        let _ = writeln!(text, "  ],\n}};\n\nexport default part;");
        text
    }
}

/// Reads a file from disk, refusing one over the limit before it is read.
///
/// # Errors
///
/// Returns the I/O error with the path, or what [`read`] returns.
pub fn read_file(path: &Path, reading: Reading, limits: &Limits) -> Result<Part, String> {
    read_shown(path, &path.display().to_string(), reading, limits)
}

/// [`read_file`], naming the file in a message as the caller wrote it.
fn read_shown(path: &Path, shown: &str, reading: Reading, limits: &Limits) -> Result<Part, String> {
    let file = stratum_safe_io::open(path).map_err(|e| format!("{shown}: {e}"))?;
    let length = file.metadata().map_err(|e| format!("{shown}: {e}"))?.len();
    if length > limits.file_bytes {
        return Err(format!(
            "{shown} is {length} bytes; at most {} are read",
            limits.file_bytes
        ));
    }
    let mut bytes = Vec::new();
    file.take(limits.file_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{shown}: {e}"))?;
    let name = path
        .file_name()
        .map_or_else(|| "part.glb".into(), |n| n.to_string_lossy().into_owned());
    read(&bytes, &name, reading, limits).map_err(|why| format!("{shown}: {why}"))
}

/// The usage of the `glb` subcommand.
pub const USAGE: &str = "usage: stratum-visualize glb inspect FILE.glb [--file-unit m|mm] [--file-up y|z]
       stratum-visualize glb convert FILE.glb --out FOLDER/NAME.part.mjs [--file-unit m|mm] [--file-up y|z] [--large]";

/// Runs `glb inspect` or `glb convert` and returns what to print.
///
/// `home` is the staged tree when there is one: a module is never written
/// into it. `cwd` is where a relative `--out` starts from.
///
/// # Errors
///
/// Returns the usage, a refused argument, a refused place to write, or what
/// [`read_file`] returns. Nothing is written unless the whole file was read
/// and is within the limits.
pub fn command(args: &[OsString], home: Option<&Path>, cwd: &Path) -> Result<String, String> {
    use super::Takes::{Nothing, Value};
    let Some((verb, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    let verb = verb.to_str().unwrap_or("");
    let tool = match verb {
        "inspect" => "glb inspect",
        "convert" => "glb convert",
        _ => return Err(USAGE.into()),
    };
    let convert = verb == "convert";
    let mut options = vec![("file-unit", Value), ("file-up", Value)];
    if convert {
        options.extend([("out", Value), ("large", Nothing)]);
    }
    let scanned = super::scan(tool, rest, &options)?;
    for (at, (name, _)) in scanned.values.iter().enumerate() {
        if scanned.values[..at]
            .iter()
            .any(|(earlier, _)| earlier == name)
        {
            return Err(format!("{tool}: --{name} is given twice"));
        }
    }
    let [file] = scanned.positionals.as_slice() else {
        return Err(format!("{tool} takes one GLB file\n{USAGE}"));
    };
    let reading = Reading {
        unit: match scanned.value("file-unit") {
            None | Some("m") => FileUnit::Metres,
            Some("mm") => FileUnit::Millimetres,
            Some(other) => return Err(format!("{tool}: --file-unit is m or mm, not {other}")),
        },
        up: match scanned.value("file-up") {
            None | Some("y") => FileUp::Y,
            Some("z") => FileUp::Z,
            Some(other) => return Err(format!("{tool}: --file-up is y or z, not {other}")),
        },
    };
    let pretty = |report: &serde_json::Value| {
        serde_json::to_string_pretty(report).map_err(|e| e.to_string())
    };
    if !convert {
        return pretty(&read_shown(&cwd.join(file), file, reading, &Limits::LARGE)?.report());
    }

    let out = scanned
        .value("out")
        .filter(|out| !out.trim().is_empty())
        .ok_or_else(|| {
            format!("{tool} needs --out FOLDER/NAME.part.mjs, beside the lesson's scene")
        })?;
    if !out.ends_with(".mjs") {
        return Err(format!(
            "{tool}: --out must end in .mjs, so that the lesson's bundler and its picture record follow it"
        ));
    }
    if let Some(home) = home {
        super::outside(home, cwd, out).map_err(|why| format!("{tool} --out: {why}"))?;
    }
    let target = cwd.join(out);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(format!(
            "{out} exists. Remove it first: a module is never written over another file"
        ));
    }
    let limits = if scanned.flag("large") {
        Limits::LARGE
    } else {
        Limits::DEFAULT
    };
    let part = read_shown(&cwd.join(file), file, reading, &Limits::LARGE)?;
    let module = part.module();
    if module.len() > limits.module_bytes {
        return Err(if scanned.flag("large") {
            format!(
                "{file}: the module would be {} bytes; at most {} are written. Export a coarser mesh; nothing here decimates one",
                module.len(),
                limits.module_bytes
            )
        } else {
            format!(
                "{file}: the module would be {} bytes, over the {PICTURE_RECORD_BYTES} that Visualize's record of who looked at the picture covers ({} triangles). Export a coarser mesh, or pass --large and say in the report that the record does not cover the geometry",
                module.len(),
                part.triangles()
            )
        });
    }
    let mut written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|e| format!("{out}: {e}"))?;
    if let Err(e) = written
        .write_all(module.as_bytes())
        .and_then(|()| written.sync_all())
    {
        drop(written);
        let _ = fs::remove_file(&target);
        return Err(format!("{out}: {e}"));
    }
    let mut report = part.report_for(module.len());
    report["module"] = json!({
        "path": out,
        "bytes": module.len(),
        "sha256": digest(module.as_bytes()),
        "use": "in the scene: import part, { build } from \"./<this file>\"; then build({ size: 4 }) gives a THREE.Group",
    });
    pretty(&report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(m: &Matrix, p: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|row| {
            m[0][row] * p[0] + m[1][row] * p[1] + m[2][row] * p[2] + m[3][row]
        })
    }

    #[test]
    fn matrices_compose_parent_first_and_column_major() {
        let mut moved = IDENTITY;
        moved[3] = [1.0, 2.0, 3.0, 1.0];
        let mut scaled = IDENTITY;
        scaled[0][0] = 2.0;
        scaled[1][1] = 3.0;
        scaled[2][2] = 4.0;
        // A child scaled inside a moved parent: scale first, then move.
        assert_eq!(
            apply(&multiply(&moved, &scaled), [1.0, 1.0, 1.0]),
            [3.0, 5.0, 7.0]
        );
        assert_eq!(
            apply(&multiply(&scaled, &moved), [1.0, 1.0, 1.0]),
            [4.0, 9.0, 16.0]
        );
        assert!((determinant(&scaled) - 24.0).abs() < 1e-12);
        assert!((determinant(&moved) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_normal_follows_the_inverse_transpose() {
        // Stretched along x, a surface tilted at 45 degrees leans towards y.
        let mut stretched = IDENTITY;
        stretched[0][0] = 2.0;
        let c = cofactors(&stretched);
        let n: [f64; 3] = std::array::from_fn(|row| c[0][row] + c[1][row]);
        // The inverse transpose of diag(2, 1, 1) sends (1, 1, 0) to (0.5, 1, 0).
        assert!(
            (n[0] / n[1] - 0.5).abs() < 1e-12 && n[2].abs() < 1e-12,
            "{n:?}"
        );
        // A mirror keeps a normal on the mirrored axis pointing out once the sign is applied.
        let mut mirrored = IDENTITY;
        mirrored[0][0] = -1.0;
        let c = cofactors(&mirrored);
        assert!((determinant(&mirrored).signum() * c[0][0] + 1.0).abs() < 1e-12);
    }

    #[test]
    fn the_root_turns_z_up_to_y_up_without_mirroring() {
        let plain = root_matrix(Reading::default());
        assert_eq!(plain, IDENTITY);
        let turned = root_matrix(Reading {
            unit: FileUnit::Millimetres,
            up: FileUp::Z,
        });
        let p = apply(&turned, [10.0, 20.0, 30.0]);
        for (got, want) in p.iter().zip([0.01, 0.03, -0.02]) {
            assert!((got - want).abs() < 1e-12, "{p:?}");
        }
        assert!(determinant(&turned) > 0.0);
    }

    #[test]
    fn numbers_and_names_are_written_plainly_and_safely() {
        assert_eq!(tidy(0.06).to_string(), "0.06");
        assert_eq!(
            tidy3([0.03, 0.005, -0.02]).to_string(),
            "[0.03,0.005,-0.02]"
        );
        assert_eq!(tidy(f32::NAN), Value::Null);
        assert_eq!(
            script_safe(&json!({ "name": "</script>" })),
            r#"{"name":"\u003c/script>"}"#
        );
        assert_eq!(plural(1, "texture", "textures"), "1 texture");
        assert_eq!(plural(3, "texture", "textures"), "3 textures");
        assert_eq!(base64_of(b"abc"), "YWJj");
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn only_look_extensions_may_be_required() {
        for name in [
            "KHR_materials_clearcoat",
            "KHR_materials_ior",
            "KHR_lights_punctual",
            "KHR_texture_transform",
        ] {
            assert!(look_only(name), "{name}");
        }
        for name in [
            "KHR_draco_mesh_compression",
            "EXT_meshopt_compression",
            "KHR_mesh_quantization",
            "EXT_mesh_gpu_instancing",
            "VENDOR_x",
        ] {
            assert!(!look_only(name), "{name}");
        }
        for (name, _) in STORAGE_EXTENSIONS {
            assert!(!look_only(name), "{name}");
        }
    }

    #[test]
    fn the_module_head_is_this_command_s_own_and_fetches_nothing() {
        assert!(MODULE_HEAD.contains("from \"three\";"));
        for absent in ["fetch(", "eval(", "http", "require(", "GLTFLoader"] {
            assert!(!MODULE_HEAD.contains(absent), "{absent}");
        }
    }
}
