//! Zero-parse little-endian `MOLDPAK1` binary asset & scene container format.
//!
//! Stores GPU-ready deduplicated mesh buffers (LODs, vertex colors, submeshes),
//! convex collision proxies, PBR materials, embedded PNG textures, skinning
//! skeletons/weights/morph targets/clips, and instanced scenes with a 32-byte
//! header protected by a deterministic FNV-1a64 payload checksum.

use crate::error::{Result as RuntimeResult, RuntimeError, invalid};
use crate::navmesh::NavMesh;
use crate::trimesh_bvh::TrimeshBvh;
use crate::types::{
    AlphaMode, BoneCapsule, ClearcoatSpec, Clip, Frame, JointLimit, Material, Pose, PoseKey,
    TextureReference, UvTransform,
};
pub use crate::types::{ClipEvent, ClipEventKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(feature = "fs")]
use std::fs::File;
#[cfg(feature = "fs")]
use std::io::{Read, Seek, SeekFrom};
#[cfg(feature = "fs")]
use std::path::Path;

pub const MOLDPAK_MAGIC: &[u8; 8] = b"MOLDPAK1";
pub const MOLDPAK_VERSION: u32 = 1;
pub const MOLDPAK_HEADER_BYTES: usize = 32;
pub const MOLDPAK_FLAG_INDEXED: u32 = 1;
pub const MOLDPAK_FLAG_EXTENDED_SKIN: u32 = 1 << 1;
pub const MOLDPAK_FLAG_EXTENDED_MATERIALS: u32 = 1 << 2;
pub const MOLDPAK_FLAG_WORLD_PHYSICS_NAV: u32 = 1 << 3;
pub const MOLDPAK_FLAG_COMPRESSED_TEXTURES: u32 = 1 << 4;
pub const MOLDPAK_FLAG_CLIP_EVENTS: u32 = 1 << 5;

const MOLDPAK_KNOWN_FLAGS: u32 = MOLDPAK_FLAG_INDEXED
    | MOLDPAK_FLAG_EXTENDED_SKIN
    | MOLDPAK_FLAG_EXTENDED_MATERIALS
    | MOLDPAK_FLAG_WORLD_PHYSICS_NAV
    | MOLDPAK_FLAG_COMPRESSED_TEXTURES
    | MOLDPAK_FLAG_CLIP_EVENTS;

const FNV1A64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A64_PRIME: u64 = 0x0000_0100_0000_01b3;

const MAX_ASSETS: usize = 4_096;
const MAX_SCENES: usize = 1_024;
const MAX_STRING_BYTES: usize = 65_536;
const MAX_MATERIALS: usize = 4_096;
const MAX_TEXTURES: usize = 4_096;
const MAX_TEXTURE_BYTES: usize = 64 * 1024 * 1024;
const MAX_LODS: usize = 64;
const MAX_COLLIDERS: usize = 1_024;
const MAX_VERTICES: usize = 4_000_000;
const MAX_INDICES: usize = 12_000_000;
const MAX_SUBMESHES: usize = 4_096;
const MAX_BONES: usize = 1_024;
const MAX_MORPH_TARGETS: usize = 256;
const MAX_CLIPS: usize = 256;
const MAX_CLIP_KEYS: usize = 16_384;
const MAX_CLIP_EVENTS: usize = 4_096;
const MAX_RAGDOLL_CAPSULES: usize = MAX_BONES;
const MAX_SOCKETS: usize = 1_024;
const MAX_SCENE_INSTANCES: usize = 1_000_000;

const MIN_ASSET_BYTES: usize = 21;
const MIN_SCENE_BYTES: usize = 32;
const MIN_MATERIAL_BYTES: usize = 49;
const MIN_TEXTURE_BYTES: usize = 8;
const MIN_MESH_BYTES: usize = 68;
const MIN_COLLIDER_BYTES: usize = 44;
const MIN_BONE_BYTES: usize = 121;
const MIN_MORPH_TARGET_BYTES: usize = 12;
const MIN_CLIP_BYTES: usize = 8;
const MIN_CLIP_KEY_BYTES: usize = 12;
const MIN_CLIP_EVENT_BYTES: usize = 14;
const MIN_FRAME_BYTES: usize = 48;
const MIN_MORPH_WEIGHT_BYTES: usize = 8;
const MIN_RAGDOLL_CAPSULE_BYTES: usize = 62;
const MIN_SOCKET_BYTES: usize = 40;
const MIN_SCENE_INSTANCE_BYTES: usize = 116;
const MIN_DIR_ENTRY_BYTES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoldPackHeader {
    pub version: u32,
    pub flags: u32,
    pub asset_count: u32,
    pub scene_count: u32,
    pub content_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackEntryRef {
    pub name: String,
    pub index: u32,
    pub byte_offset: u64,
    pub byte_len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoldPackIndex {
    pub header: MoldPackHeader,
    pub assets: Vec<PackEntryRef>,
    pub scenes: Vec<PackEntryRef>,
}

impl MoldPackIndex {
    /// Returns `true` when the pack header advertises [`MOLDPAK_FLAG_EXTENDED_SKIN`].
    pub fn extended_skin(&self) -> bool {
        (self.header.flags & MOLDPAK_FLAG_EXTENDED_SKIN) != 0
    }

    /// Returns `true` when the pack header advertises [`MOLDPAK_FLAG_EXTENDED_MATERIALS`].
    pub fn extended_materials(&self) -> bool {
        (self.header.flags & MOLDPAK_FLAG_EXTENDED_MATERIALS) != 0
    }

    /// Returns `true` when the pack header advertises [`MOLDPAK_FLAG_WORLD_PHYSICS_NAV`].
    pub fn world_physics_nav(&self) -> bool {
        (self.header.flags & MOLDPAK_FLAG_WORLD_PHYSICS_NAV) != 0
    }

    /// Returns `true` when the pack header advertises [`MOLDPAK_FLAG_COMPRESSED_TEXTURES`].
    pub fn compressed_textures(&self) -> bool {
        (self.header.flags & MOLDPAK_FLAG_COMPRESSED_TEXTURES) != 0
    }

    /// Returns `true` when the pack header advertises [`MOLDPAK_FLAG_CLIP_EVENTS`].
    pub fn clip_events(&self) -> bool {
        (self.header.flags & MOLDPAK_FLAG_CLIP_EVENTS) != 0
    }

    /// Look up an asset directory entry by exact name.
    pub fn find_asset(&self, name: &str) -> Option<&PackEntryRef> {
        self.assets.iter().find(|entry| entry.name == name)
    }

    /// Look up a scene directory entry by exact name.
    pub fn find_scene(&self, name: &str) -> Option<&PackEntryRef> {
        self.scenes.iter().find(|entry| entry.name == name)
    }
}

/// Byte-range reader abstraction for lazy `MOLDPAK1` streaming across in-memory buffers
/// ([`MemoryPackSource`]), seekable disk files ([`FilePackSource`]), or web/network `HTTP Range`
/// backends.
pub trait PackSource {
    /// Total byte length of the `MOLDPAK1` archive.
    fn total_len(&self) -> u64;

    /// Read exactly `len` bytes starting at byte `offset`.
    fn read_range(&mut self, offset: u64, len: usize) -> RuntimeResult<Vec<u8>>;

    /// Optional cumulative byte counter reported by instrumented sources (such as
    /// [`FilePackSource`] and [`MemoryPackSource`]).
    fn bytes_read(&self) -> Option<u64> {
        None
    }
}

impl<S: PackSource + ?Sized> PackSource for &mut S {
    fn total_len(&self) -> u64 {
        (**self).total_len()
    }

    fn read_range(&mut self, offset: u64, len: usize) -> RuntimeResult<Vec<u8>> {
        (**self).read_range(offset, len)
    }

    fn bytes_read(&self) -> Option<u64> {
        (**self).bytes_read()
    }
}

impl<S: PackSource + ?Sized> PackSource for Box<S> {
    fn total_len(&self) -> u64 {
        (**self).total_len()
    }

    fn read_range(&mut self, offset: u64, len: usize) -> RuntimeResult<Vec<u8>> {
        (**self).read_range(offset, len)
    }

    fn bytes_read(&self) -> Option<u64> {
        (**self).bytes_read()
    }
}

impl PackSource for &[u8] {
    fn total_len(&self) -> u64 {
        self.len() as u64
    }

    fn read_range(&mut self, offset: u64, len: usize) -> RuntimeResult<Vec<u8>> {
        let start = usize::try_from(offset)
            .map_err(|_| invalid("MOLDPAK1 read_range offset exceeds usize"))?;
        let end = start
            .checked_add(len)
            .ok_or_else(|| invalid("MOLDPAK1 read_range length overflow"))?;
        let slice = self.get(start..end).ok_or_else(|| {
            invalid(format!(
                "MOLDPAK1 read_range {start}..{end} out of bounds ({})",
                self.len()
            ))
        })?;
        Ok(slice.to_vec())
    }
}

/// In-memory [`PackSource`] backed by an owned `Vec<u8>`, suitable for WASM / browser fetch
/// buffers and deterministic unit testing.
#[derive(Clone, Debug)]
pub struct MemoryPackSource {
    bytes: Vec<u8>,
    bytes_read: u64,
}

impl MemoryPackSource {
    /// Wrap an owned `MOLDPAK1` byte buffer.
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            bytes_read: 0,
        }
    }

    /// Construct a [`MemoryPackSource`] by copying a byte slice.
    pub fn from_slice(bytes: &[u8]) -> Self {
        Self::new(bytes.to_vec())
    }

    /// Borrow the underlying byte buffer.
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    /// Consume this source and return the underlying byte buffer.
    pub fn into_inner(self) -> Vec<u8> {
        self.bytes
    }

    /// Cumulative number of bytes read through [`PackSource::read_range`].
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }
}

impl PackSource for MemoryPackSource {
    fn total_len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_range(&mut self, offset: u64, len: usize) -> RuntimeResult<Vec<u8>> {
        let start = usize::try_from(offset)
            .map_err(|_| invalid("MOLDPAK1 read_range offset exceeds usize"))?;
        let end = start
            .checked_add(len)
            .ok_or_else(|| invalid("MOLDPAK1 read_range length overflow"))?;
        let slice = self.bytes.get(start..end).ok_or_else(|| {
            invalid(format!(
                "MOLDPAK1 read_range {start}..{end} out of bounds ({})",
                self.bytes.len()
            ))
        })?;
        self.bytes_read = self.bytes_read.saturating_add(len as u64);
        Ok(slice.to_vec())
    }

    fn bytes_read(&self) -> Option<u64> {
        Some(self.bytes_read)
    }
}

/// Seekable disk-backed [`PackSource`] using `std::fs::File` (`Seek` + `read_exact`), reading
/// only requested byte ranges without loading the entire `.moldpack` file into RAM.
#[cfg(feature = "fs")]
#[derive(Debug)]
pub struct FilePackSource {
    file: File,
    total_len: u64,
    bytes_read: u64,
}

#[cfg(feature = "fs")]
impl FilePackSource {
    /// Open an indexed `.moldpack` file on disk for lazy byte-range streaming.
    pub fn open(path: impl AsRef<Path>) -> RuntimeResult<Self> {
        let file = File::open(path.as_ref())?;
        Self::from_file(file)
    }

    /// Wrap an already-opened [`std::fs::File`] as a seekable [`PackSource`].
    pub fn from_file(file: File) -> RuntimeResult<Self> {
        let total_len = file.metadata()?.len();
        Ok(Self {
            file,
            total_len,
            bytes_read: 0,
        })
    }

    /// Cumulative number of bytes read from disk through [`PackSource::read_range`].
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }
}

#[cfg(feature = "fs")]
impl PackSource for FilePackSource {
    fn total_len(&self) -> u64 {
        self.total_len
    }

    fn read_range(&mut self, offset: u64, len: usize) -> RuntimeResult<Vec<u8>> {
        let len_u64 = len as u64;
        let end = offset
            .checked_add(len_u64)
            .ok_or_else(|| invalid("MOLDPAK1 file read_range overflow"))?;
        if end > self.total_len {
            return Err(invalid(format!(
                "MOLDPAK1 file read_range {offset}..{end} exceeds file length {}",
                self.total_len
            )));
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        self.file.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; len];
        self.file.read_exact(&mut buf)?;
        self.bytes_read = self.bytes_read.saturating_add(len_u64);
        Ok(buf)
    }

    fn bytes_read(&self) -> Option<u64> {
        Some(self.bytes_read)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackSubMesh {
    pub material_index: u32,
    pub material_slot: u32,
    pub index_offset: u32,
    pub index_count: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackMesh {
    pub name: String,
    pub lod_level: u32,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub tangents: Vec<[f32; 4]>,
    pub colors: Vec<[f32; 4]>, // empty if uncolored, else aligned 1:1 with positions
    pub indices: Vec<u32>,
    pub submeshes: Vec<PackSubMesh>,
    pub bounds: ([f32; 3], [f32; 3]),
    pub max_distance_error: f32,
    pub max_normal_error_deg: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackCollider {
    pub name: String,
    pub kind: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub bounds: ([f32; 3], [f32; 3]),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackTexture {
    pub uri: String,
    pub png_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackBone {
    pub index: u32,
    pub name: String,
    pub parent: Option<u32>,
    pub rest_translation: [f32; 3],
    pub rest_rotation: [[f32; 3]; 3],
    pub inverse_bind_matrix: [f32; 16],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackMorphTarget {
    pub name: String,
    pub position_deltas: Vec<[f32; 3]>,
    pub normal_deltas: Vec<[f32; 3]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackRagdollCapsule {
    pub bone_index: u32,
    pub bone_name: String,
    pub parent_bone: Option<u32>,
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub radius: f32,
    pub mass_kg: f32,
    pub swing_x_rad: f32,
    pub swing_y_rad: f32,
    pub twist_min_rad: f32,
    pub twist_max_rad: f32,
    pub damping: f32,
    pub has_joint_limit: bool,
}

impl PackRagdollCapsule {
    pub fn from_bone_capsule(c: &BoneCapsule) -> Self {
        let (swing_x_rad, swing_y_rad, twist_min_rad, twist_max_rad, damping, has_joint_limit) =
            match &c.joint_limit {
                Some(lim) => (
                    lim.swing_x_rad,
                    lim.swing_y_rad,
                    lim.twist_min_rad,
                    lim.twist_max_rad,
                    lim.damping,
                    true,
                ),
                None => (0.0, 0.0, 0.0, 0.0, 0.0, false),
            };
        Self {
            bone_index: c.bone_index as u32,
            bone_name: c.bone_name.clone(),
            parent_bone: c.parent_bone.map(|p| p as u32),
            start: c.start,
            end: c.end,
            radius: c.radius,
            mass_kg: c.mass_kg,
            swing_x_rad,
            swing_y_rad,
            twist_min_rad,
            twist_max_rad,
            damping,
            has_joint_limit,
        }
    }

    pub fn to_bone_capsule(&self) -> BoneCapsule {
        BoneCapsule {
            bone_index: self.bone_index as usize,
            bone_name: self.bone_name.clone(),
            parent_bone: self.parent_bone.map(|p| p as usize),
            start: self.start,
            end: self.end,
            radius: self.radius,
            mass_kg: self.mass_kg,
            joint_limit: self.has_joint_limit.then_some(JointLimit {
                swing_x_rad: self.swing_x_rad,
                swing_y_rad: self.swing_y_rad,
                twist_min_rad: self.twist_min_rad,
                twist_max_rad: self.twist_max_rad,
                damping: self.damping,
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackSocket {
    pub name: String,
    pub bone_index: u32,
    pub bone_name: String,
    pub local_translation: [f32; 3],
    pub local_rotation_quat: [f32; 4],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackSkin {
    pub bones: Vec<PackBone>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub morph_targets: Vec<PackMorphTarget>,
    pub clips: Vec<Clip>,
    #[serde(default)]
    pub ragdoll_capsules: Vec<PackRagdollCapsule>,
    #[serde(default)]
    pub sockets: Vec<PackSocket>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackAsset {
    pub name: String,
    pub materials: Vec<Material>,
    pub textures: Vec<PackTexture>,
    pub lods: Vec<PackMesh>,
    pub colliders: Vec<PackCollider>,
    pub skin: Option<PackSkin>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackSceneInstance {
    pub name: String,
    pub prototype: String,
    pub layer: String,
    pub translation: [f32; 3],
    pub rotation_quat: [f32; 4],
    pub scale: [f32; 3],
    pub matrix: [f32; 16],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackScene {
    pub name: String,
    pub bounds: ([f32; 3], [f32; 3]),
    pub instances: Vec<PackSceneInstance>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MoldPack {
    pub assets: Vec<PackAsset>,
    pub scenes: Vec<PackScene>,
}

/// Optional trailing world physics (`TrimeshBvh`) and navigation (`NavMesh`) records stored under
/// [`MOLDPAK_FLAG_WORLD_PHYSICS_NAV`] without altering legacy `flags = 0..7` pack layouts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldPhysicsNav {
    pub trimesh_bvhs: BTreeMap<String, TrimeshBvh>,
    pub navmeshes: BTreeMap<String, NavMesh>,
}

impl WorldPhysicsNav {
    pub fn is_empty(&self) -> bool {
        self.trimesh_bvhs.is_empty() && self.navmeshes.is_empty()
    }
}

/// Texture storage format tag for [`PackCompressedTexture`] records stored under
/// [`MOLDPAK_FLAG_COMPRESSED_TEXTURES`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PackTextureFormat {
    Png = 0,
    Ktx2Bc1 = 1,
    Ktx2Bc4 = 2,
    Ktx2Bc5 = 3,
    Ktx2Bc7Unorm = 4,
    Ktx2Bc7Srgb = 5,
    Ktx2Etc2Unorm = 6,
    Ktx2Etc2Srgb = 7,
}

impl PackTextureFormat {
    /// Decode a serialized format byte.
    pub fn from_u8(raw: u8) -> RuntimeResult<Self> {
        match raw {
            0 => Ok(Self::Png),
            1 => Ok(Self::Ktx2Bc1),
            2 => Ok(Self::Ktx2Bc4),
            3 => Ok(Self::Ktx2Bc5),
            4 => Ok(Self::Ktx2Bc7Unorm),
            5 => Ok(Self::Ktx2Bc7Srgb),
            6 => Ok(Self::Ktx2Etc2Unorm),
            7 => Ok(Self::Ktx2Etc2Srgb),
            other => Err(invalid(format!(
                "unknown MOLDPAK1 PackTextureFormat tag {other}"
            ))),
        }
    }

    /// Bytes per 4x4 block for GPU block-compressed formats, or `None` for PNG.
    pub fn bytes_per_block(self) -> Option<usize> {
        match self {
            Self::Png => None,
            Self::Ktx2Bc1 | Self::Ktx2Bc4 | Self::Ktx2Etc2Unorm | Self::Ktx2Etc2Srgb => Some(8),
            Self::Ktx2Bc5 | Self::Ktx2Bc7Unorm | Self::Ktx2Bc7Srgb => Some(16),
        }
    }
}

/// GPU block-compressed KTX2 texture payload stored in the optional
/// [`MOLDPAK_FLAG_COMPRESSED_TEXTURES`] trailing section without altering legacy `flags = 0..15`
/// pack layouts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackCompressedTexture {
    pub asset_name: String,
    pub uri: String,
    pub format: PackTextureFormat,
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub ktx2_bytes: Vec<u8>,
}

impl PackCompressedTexture {
    /// Uncompressed RGBA8 GPU VRAM footprint in bytes across all stored mipmap levels.
    pub fn uncompressed_rgba8_vram_bytes(&self) -> u64 {
        let mut total = 0u64;
        let mut w = u64::from(self.width.max(1));
        let mut h = u64::from(self.height.max(1));
        let levels = self.mip_levels.max(1);
        for _ in 0..levels {
            total = total.saturating_add(w.saturating_mul(h).saturating_mul(4));
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        total
    }

    /// Block-compressed GPU VRAM footprint in bytes across all stored mipmap levels.
    pub fn compressed_vram_bytes(&self) -> u64 {
        let Some(bpb) = self.format.bytes_per_block() else {
            return self.uncompressed_rgba8_vram_bytes();
        };
        let mut total = 0u64;
        let mut w = u64::from(self.width.max(1));
        let mut h = u64::from(self.height.max(1));
        let levels = self.mip_levels.max(1);
        for _ in 0..levels {
            let bw = w.div_ceil(4);
            let bh = h.div_ceil(4);
            total = total.saturating_add(bw.saturating_mul(bh).saturating_mul(bpb as u64));
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
        total
    }
}

#[inline]
/// Deterministic FNV-1a64 checksum used to protect `MOLDPAK1` payload integrity.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A64_OFFSET_BASIS;
    for &b in bytes {
        hash = (hash ^ u64::from(b)).wrapping_mul(FNV1A64_PRIME);
    }
    hash
}

fn check_len(len: usize, max: usize, label: &str) -> std::result::Result<u32, RuntimeError> {
    if len > max {
        return Err(invalid(format!(
            "MOLDPAK1 {label} count {len} exceeds maximum {max}"
        )));
    }
    u32::try_from(len).map_err(|_| invalid(format!("MOLDPAK1 {label} count {len} exceeds u32")))
}

#[inline]
fn write_u8(out: &mut Vec<u8>, value: u8) {
    out.push(value);
}

#[inline]
fn write_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[inline]
fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[inline]
fn write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[inline]
fn write_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_bits().to_le_bytes());
}

#[inline]
fn write_f32_array<const N: usize>(out: &mut Vec<u8>, values: &[f32; N]) {
    for &v in values {
        write_f32(out, v);
    }
}

#[inline]
fn write_mat3(out: &mut Vec<u8>, mat: &[[f32; 3]; 3]) {
    for row in mat {
        write_f32_array(out, row);
    }
}

#[inline]
fn write_bounds(out: &mut Vec<u8>, bounds: &([f32; 3], [f32; 3])) {
    write_f32_array(out, &bounds.0);
    write_f32_array(out, &bounds.1);
}

fn write_len(
    out: &mut Vec<u8>,
    len: usize,
    max: usize,
    label: &str,
) -> std::result::Result<(), RuntimeError> {
    let count = check_len(len, max, label)?;
    write_u32(out, count);
    Ok(())
}

fn write_str(out: &mut Vec<u8>, s: &str, label: &str) -> std::result::Result<(), RuntimeError> {
    let bytes = s.as_bytes();
    write_len(out, bytes.len(), MAX_STRING_BYTES, label)?;
    out.extend_from_slice(bytes);
    Ok(())
}

fn write_opt_str(
    out: &mut Vec<u8>,
    value: Option<&str>,
    label: &str,
) -> std::result::Result<(), RuntimeError> {
    match value {
        None => write_u8(out, 0),
        Some(s) => {
            write_u8(out, 1);
            write_str(out, s, label)?;
        }
    }
    Ok(())
}

fn write_opt_f32(out: &mut Vec<u8>, value: Option<f32>) {
    match value {
        None => write_u8(out, 0),
        Some(v) => {
            write_u8(out, 1);
            write_f32(out, v);
        }
    }
}

fn write_opt_u32(out: &mut Vec<u8>, value: Option<u32>) {
    match value {
        None => write_u8(out, 0),
        Some(v) => {
            write_u8(out, 1);
            write_u32(out, v);
        }
    }
}

fn write_opt_tex_ref(
    out: &mut Vec<u8>,
    tex: Option<&TextureReference>,
    label: &str,
) -> std::result::Result<(), RuntimeError> {
    match tex {
        None => write_u8(out, 0),
        Some(t) => {
            write_u8(out, 1);
            write_str(out, &t.uri, label)?;
            write_u32(out, t.tex_coord);
        }
    }
    Ok(())
}

fn write_material(
    out: &mut Vec<u8>,
    mat: &Material,
    extended_materials: bool,
) -> std::result::Result<(), RuntimeError> {
    write_opt_str(out, mat.name.as_deref(), "material name")?;
    write_f32_array(out, &mat.base_color);
    write_f32(out, mat.metallic);
    write_f32(out, mat.roughness);
    write_u8(out, u8::from(mat.double_sided));
    let alpha_tag = match mat.alpha_mode {
        None => 0u8,
        Some(AlphaMode::Opaque) => 1u8,
        Some(AlphaMode::Mask) => 2u8,
        Some(AlphaMode::Blend) => 3u8,
    };
    write_u8(out, alpha_tag);
    write_f32(out, mat.alpha_cutoff);
    write_f32_array(out, &mat.emissive_factor);
    write_opt_f32(out, mat.normal_scale);
    write_opt_f32(out, mat.occlusion_strength);
    write_opt_tex_ref(
        out,
        mat.base_color_texture.as_ref(),
        "base_color_texture uri",
    )?;
    write_opt_tex_ref(
        out,
        mat.metallic_roughness_texture.as_ref(),
        "metallic_roughness_texture uri",
    )?;
    write_opt_tex_ref(out, mat.normal_texture.as_ref(), "normal_texture uri")?;
    write_opt_tex_ref(out, mat.occlusion_texture.as_ref(), "occlusion_texture uri")?;
    if extended_materials {
        write_opt_tex_ref(out, mat.emissive_texture.as_ref(), "emissive_texture uri")?;
        write_opt_f32(out, mat.emissive_strength);
        match mat.uv_transform {
            None => write_u8(out, 0),
            Some(tf) => {
                write_u8(out, 1);
                write_f32_array(out, &tf.offset);
                write_f32(out, tf.rotation);
                write_f32_array(out, &tf.scale);
            }
        }
        match mat.clearcoat {
            None => write_u8(out, 0),
            Some(cc) => {
                write_u8(out, 1);
                write_f32(out, cc.factor);
                write_f32(out, cc.roughness);
            }
        }
        write_opt_f32(out, mat.transmission_factor);
        write_opt_f32(out, mat.ior);
    }
    Ok(())
}

fn write_mesh(out: &mut Vec<u8>, mesh: &PackMesh) -> std::result::Result<(), RuntimeError> {
    write_str(out, &mesh.name, "mesh name")?;
    write_u32(out, mesh.lod_level);

    write_len(out, mesh.positions.len(), MAX_VERTICES, "mesh positions")?;
    for p in &mesh.positions {
        write_f32_array(out, p);
    }

    write_len(out, mesh.normals.len(), MAX_VERTICES, "mesh normals")?;
    for n in &mesh.normals {
        write_f32_array(out, n);
    }

    write_len(out, mesh.uvs.len(), MAX_VERTICES, "mesh uvs")?;
    for uv in &mesh.uvs {
        write_f32_array(out, uv);
    }

    write_len(out, mesh.tangents.len(), MAX_VERTICES, "mesh tangents")?;
    for t in &mesh.tangents {
        write_f32_array(out, t);
    }

    write_len(out, mesh.colors.len(), MAX_VERTICES, "mesh colors")?;
    for c in &mesh.colors {
        write_f32_array(out, c);
    }

    write_len(out, mesh.indices.len(), MAX_INDICES, "mesh indices")?;
    for &idx in &mesh.indices {
        write_u32(out, idx);
    }

    write_len(out, mesh.submeshes.len(), MAX_SUBMESHES, "mesh submeshes")?;
    for sub in &mesh.submeshes {
        write_u32(out, sub.material_index);
        write_u32(out, sub.material_slot);
        write_u32(out, sub.index_offset);
        write_u32(out, sub.index_count);
    }

    write_bounds(out, &mesh.bounds);
    write_f32(out, mesh.max_distance_error);
    write_f32(out, mesh.max_normal_error_deg);
    Ok(())
}

fn write_collider(
    out: &mut Vec<u8>,
    collider: &PackCollider,
) -> std::result::Result<(), RuntimeError> {
    write_str(out, &collider.name, "collider name")?;
    write_str(out, &collider.kind, "collider kind")?;

    write_len(
        out,
        collider.positions.len(),
        MAX_VERTICES,
        "collider positions",
    )?;
    for p in &collider.positions {
        write_f32_array(out, p);
    }

    write_len(
        out,
        collider.normals.len(),
        MAX_VERTICES,
        "collider normals",
    )?;
    for n in &collider.normals {
        write_f32_array(out, n);
    }

    write_len(out, collider.indices.len(), MAX_INDICES, "collider indices")?;
    for &idx in &collider.indices {
        write_u32(out, idx);
    }

    write_bounds(out, &collider.bounds);
    Ok(())
}

fn write_clip(
    out: &mut Vec<u8>,
    clip: &Clip,
    clip_events: bool,
) -> std::result::Result<(), RuntimeError> {
    write_str(out, &clip.name, "clip name")?;
    write_len(out, clip.keys.len(), MAX_CLIP_KEYS, "clip keys")?;
    for key in &clip.keys {
        write_f32(out, key.time);
        write_len(
            out,
            key.pose.local_transforms.len(),
            MAX_BONES,
            "clip local_transforms",
        )?;
        for frame in &key.pose.local_transforms {
            write_f32_array(out, &frame.translation);
            write_mat3(out, &frame.rotation);
        }
        // `morph_weights` is a `BTreeMap<String, f32>`, iterating in deterministic sorted order.
        write_len(
            out,
            key.pose.morph_weights.len(),
            MAX_MORPH_TARGETS,
            "clip morph_weights",
        )?;
        for (morph_name, &weight) in &key.pose.morph_weights {
            write_str(out, morph_name, "clip morph_weight name")?;
            write_f32(out, weight);
        }
    }
    if clip_events {
        write_len(out, clip.events.len(), MAX_CLIP_EVENTS, "clip events")?;
        for ev in &clip.events {
            write_f32(out, ev.time);
            match &ev.kind {
                ClipEventKind::HitFrame => write_u8(out, 0),
                ClipEventKind::FootstepLeft => write_u8(out, 1),
                ClipEventKind::FootstepRight => write_u8(out, 2),
                ClipEventKind::VfxTrigger => write_u8(out, 3),
                ClipEventKind::SoundCue => write_u8(out, 4),
                ClipEventKind::Custom(tag) => {
                    write_u8(out, 5);
                    write_str(out, tag, "clip event custom kind")?;
                }
            }
            write_str(out, &ev.name, "clip event name")?;
            match &ev.bone {
                Some(b) => {
                    write_u8(out, 1);
                    write_str(out, b, "clip event bone")?;
                }
                None => write_u8(out, 0),
            }
            write_f32(out, ev.weight);
        }
    }
    Ok(())
}

fn write_skin(
    out: &mut Vec<u8>,
    skin: &PackSkin,
    extended_skin: bool,
    clip_events: bool,
) -> std::result::Result<(), RuntimeError> {
    write_len(out, skin.bones.len(), MAX_BONES, "skin bones")?;
    for bone in &skin.bones {
        write_u32(out, bone.index);
        write_str(out, &bone.name, "bone name")?;
        write_opt_u32(out, bone.parent);
        write_f32_array(out, &bone.rest_translation);
        write_mat3(out, &bone.rest_rotation);
        write_f32_array(out, &bone.inverse_bind_matrix);
    }

    write_len(out, skin.joints.len(), MAX_VERTICES, "skin joints")?;
    for joints in &skin.joints {
        for &j in joints {
            write_u16(out, j);
        }
    }

    write_len(out, skin.weights.len(), MAX_VERTICES, "skin weights")?;
    for w in &skin.weights {
        write_f32_array(out, w);
    }

    write_len(
        out,
        skin.morph_targets.len(),
        MAX_MORPH_TARGETS,
        "skin morph_targets",
    )?;
    for target in &skin.morph_targets {
        write_str(out, &target.name, "morph target name")?;
        write_len(
            out,
            target.position_deltas.len(),
            MAX_VERTICES,
            "morph position_deltas",
        )?;
        for d in &target.position_deltas {
            write_f32_array(out, d);
        }
        write_len(
            out,
            target.normal_deltas.len(),
            MAX_VERTICES,
            "morph normal_deltas",
        )?;
        for d in &target.normal_deltas {
            write_f32_array(out, d);
        }
    }

    write_len(out, skin.clips.len(), MAX_CLIPS, "skin clips")?;
    for clip in &skin.clips {
        write_clip(out, clip, clip_events)?;
    }

    if extended_skin {
        write_len(
            out,
            skin.ragdoll_capsules.len(),
            MAX_RAGDOLL_CAPSULES,
            "skin ragdoll_capsules",
        )?;
        for cap in &skin.ragdoll_capsules {
            write_u32(out, cap.bone_index);
            write_str(out, &cap.bone_name, "ragdoll capsule bone_name")?;
            write_opt_u32(out, cap.parent_bone);
            write_f32_array(out, &cap.start);
            write_f32_array(out, &cap.end);
            write_f32(out, cap.radius);
            write_f32(out, cap.mass_kg);
            write_f32(out, cap.swing_x_rad);
            write_f32(out, cap.swing_y_rad);
            write_f32(out, cap.twist_min_rad);
            write_f32(out, cap.twist_max_rad);
            write_f32(out, cap.damping);
            write_u8(out, u8::from(cap.has_joint_limit));
        }

        write_len(out, skin.sockets.len(), MAX_SOCKETS, "skin sockets")?;
        for socket in &skin.sockets {
            write_str(out, &socket.name, "socket name")?;
            write_u32(out, socket.bone_index);
            write_str(out, &socket.bone_name, "socket bone_name")?;
            write_f32_array(out, &socket.local_translation);
            write_f32_array(out, &socket.local_rotation_quat);
        }
    }
    Ok(())
}

fn write_asset(
    out: &mut Vec<u8>,
    asset: &PackAsset,
    extended_skin: bool,
    extended_materials: bool,
    clip_events: bool,
) -> std::result::Result<(), RuntimeError> {
    write_str(out, &asset.name, "asset name")?;

    write_len(out, asset.materials.len(), MAX_MATERIALS, "asset materials")?;
    for mat in &asset.materials {
        write_material(out, mat, extended_materials)?;
    }

    write_len(out, asset.textures.len(), MAX_TEXTURES, "asset textures")?;
    for tex in &asset.textures {
        write_str(out, &tex.uri, "texture uri")?;
        write_len(
            out,
            tex.png_bytes.len(),
            MAX_TEXTURE_BYTES,
            "texture png_bytes",
        )?;
        out.extend_from_slice(&tex.png_bytes);
    }

    write_len(out, asset.lods.len(), MAX_LODS, "asset lods")?;
    for lod in &asset.lods {
        write_mesh(out, lod)?;
    }

    write_len(out, asset.colliders.len(), MAX_COLLIDERS, "asset colliders")?;
    for collider in &asset.colliders {
        write_collider(out, collider)?;
    }

    match &asset.skin {
        None => write_u8(out, 0),
        Some(skin) => {
            write_u8(out, 1);
            write_skin(out, skin, extended_skin, clip_events)?;
        }
    }
    Ok(())
}

fn write_scene(out: &mut Vec<u8>, scene: &PackScene) -> std::result::Result<(), RuntimeError> {
    write_str(out, &scene.name, "scene name")?;
    write_bounds(out, &scene.bounds);
    write_len(
        out,
        scene.instances.len(),
        MAX_SCENE_INSTANCES,
        "scene instances",
    )?;
    for inst in &scene.instances {
        write_str(out, &inst.name, "instance name")?;
        write_str(out, &inst.prototype, "instance prototype")?;
        write_str(out, &inst.layer, "instance layer")?;
        write_f32_array(out, &inst.translation);
        write_f32_array(out, &inst.rotation_quat);
        write_f32_array(out, &inst.scale);
        write_f32_array(out, &inst.matrix);
    }
    Ok(())
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], start: usize) -> Self {
        Self { data, pos: start }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    #[inline]
    fn read_bytes(&mut self, len: usize) -> std::result::Result<&'a [u8], RuntimeError> {
        let end = self
            .pos
            .checked_add(len)
            .filter(|&e| e <= self.data.len())
            .ok_or_else(|| invalid("unexpected end of MOLDPAK1 buffer"))?;
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    fn read_u8(&mut self) -> std::result::Result<u8, RuntimeError> {
        Ok(self.read_bytes(1)?[0])
    }

    #[inline]
    fn read_u16(&mut self) -> std::result::Result<u16, RuntimeError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    #[inline]
    fn read_u32(&mut self) -> std::result::Result<u32, RuntimeError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    fn read_u64(&mut self) -> std::result::Result<u64, RuntimeError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    #[inline]
    fn read_f32(&mut self) -> std::result::Result<f32, RuntimeError> {
        Ok(f32::from_bits(self.read_u32()?))
    }

    #[inline]
    fn read_bool(&mut self, label: &str) -> std::result::Result<bool, RuntimeError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(invalid(format!("invalid MOLDPAK1 {label} flag: {other}"))),
        }
    }

    fn read_f32_array<const N: usize>(&mut self) -> std::result::Result<[f32; N], RuntimeError> {
        let bytes = self.read_bytes(N * 4)?;
        let mut out = [0.0_f32; N];
        for (dst, chunk) in out.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *dst = f32::from_bits(u32::from_le_bytes(*chunk));
        }
        Ok(out)
    }

    fn read_mat3(&mut self) -> std::result::Result<[[f32; 3]; 3], RuntimeError> {
        Ok([
            self.read_f32_array::<3>()?,
            self.read_f32_array::<3>()?,
            self.read_f32_array::<3>()?,
        ])
    }

    fn read_bounds(&mut self) -> std::result::Result<([f32; 3], [f32; 3]), RuntimeError> {
        let lo = self.read_f32_array::<3>()?;
        let hi = self.read_f32_array::<3>()?;
        Ok((lo, hi))
    }

    fn check_count(
        &self,
        count: usize,
        max_count: usize,
        min_item_bytes: usize,
        label: &str,
    ) -> std::result::Result<usize, RuntimeError> {
        if count > max_count {
            return Err(invalid(format!(
                "MOLDPAK1 {label} count {count} exceeds maximum {max_count}"
            )));
        }
        let min_bytes = count
            .checked_mul(min_item_bytes)
            .ok_or_else(|| invalid(format!("MOLDPAK1 {label} byte size overflow")))?;
        if min_bytes > self.remaining() {
            return Err(invalid(format!(
                "MOLDPAK1 {label} count {count} exceeds remaining payload bytes ({})",
                self.remaining()
            )));
        }
        Ok(count)
    }

    fn read_count(
        &mut self,
        max_count: usize,
        min_item_bytes: usize,
        label: &str,
    ) -> std::result::Result<usize, RuntimeError> {
        let raw = self.read_u32()? as usize;
        self.check_count(raw, max_count, min_item_bytes, label)
    }

    fn read_str(&mut self, label: &str) -> std::result::Result<String, RuntimeError> {
        let len = self.read_count(MAX_STRING_BYTES, 1, label)?;
        let bytes = self.read_bytes(len)?;
        let s = std::str::from_utf8(bytes)
            .map_err(|_| invalid(format!("invalid UTF-8 in MOLDPAK1 {label}")))?;
        Ok(s.to_owned())
    }

    fn read_opt_str(&mut self, label: &str) -> std::result::Result<Option<String>, RuntimeError> {
        if self.read_bool(label)? {
            Ok(Some(self.read_str(label)?))
        } else {
            Ok(None)
        }
    }

    fn read_opt_f32(&mut self, label: &str) -> std::result::Result<Option<f32>, RuntimeError> {
        if self.read_bool(label)? {
            Ok(Some(self.read_f32()?))
        } else {
            Ok(None)
        }
    }

    fn read_opt_u32(&mut self, label: &str) -> std::result::Result<Option<u32>, RuntimeError> {
        if self.read_bool(label)? {
            Ok(Some(self.read_u32()?))
        } else {
            Ok(None)
        }
    }

    fn read_opt_tex_ref(
        &mut self,
        label: &str,
    ) -> std::result::Result<Option<TextureReference>, RuntimeError> {
        if self.read_bool(label)? {
            let uri = self.read_str(label)?;
            let tex_coord = self.read_u32()?;
            Ok(Some(TextureReference { uri, tex_coord }))
        } else {
            Ok(None)
        }
    }

    fn read_material(
        &mut self,
        extended_materials: bool,
    ) -> std::result::Result<Material, RuntimeError> {
        let name = self.read_opt_str("material name")?;
        let base_color = self.read_f32_array::<4>()?;
        let metallic = self.read_f32()?;
        let roughness = self.read_f32()?;
        let double_sided = self.read_bool("material double_sided")?;
        let alpha_mode = match self.read_u8()? {
            0 => None,
            1 => Some(AlphaMode::Opaque),
            2 => Some(AlphaMode::Mask),
            3 => Some(AlphaMode::Blend),
            other => {
                return Err(invalid(format!(
                    "invalid MOLDPAK1 material alpha_mode tag: {other}"
                )));
            }
        };
        let alpha_cutoff = self.read_f32()?;
        let emissive_factor = self.read_f32_array::<3>()?;
        let normal_scale = self.read_opt_f32("material normal_scale")?;
        let occlusion_strength = self.read_opt_f32("material occlusion_strength")?;
        let base_color_texture = self.read_opt_tex_ref("base_color_texture")?;
        let metallic_roughness_texture = self.read_opt_tex_ref("metallic_roughness_texture")?;
        let normal_texture = self.read_opt_tex_ref("normal_texture")?;
        let occlusion_texture = self.read_opt_tex_ref("occlusion_texture")?;

        let (
            emissive_texture,
            emissive_strength,
            uv_transform,
            clearcoat,
            transmission_factor,
            ior,
        ) = if extended_materials {
            let emissive_texture = self.read_opt_tex_ref("emissive_texture")?;
            let emissive_strength = self.read_opt_f32("material emissive_strength")?;
            let uv_transform = if self.read_bool("material uv_transform")? {
                let offset = self.read_f32_array::<2>()?;
                let rotation = self.read_f32()?;
                let scale = self.read_f32_array::<2>()?;
                Some(UvTransform {
                    offset,
                    rotation,
                    scale,
                })
            } else {
                None
            };
            let clearcoat = if self.read_bool("material clearcoat")? {
                let factor = self.read_f32()?;
                let roughness = self.read_f32()?;
                Some(ClearcoatSpec { factor, roughness })
            } else {
                None
            };
            let transmission_factor = self.read_opt_f32("material transmission_factor")?;
            let ior = self.read_opt_f32("material ior")?;
            (
                emissive_texture,
                emissive_strength,
                uv_transform,
                clearcoat,
                transmission_factor,
                ior,
            )
        } else {
            (None, None, None, None, None, None)
        };

        Ok(Material {
            base_color,
            metallic,
            roughness,
            double_sided,
            alpha_mode,
            alpha_cutoff,
            base_color_texture,
            metallic_roughness_texture,
            normal_texture,
            name,
            emissive_factor,
            normal_scale,
            occlusion_texture,
            occlusion_strength,
            emissive_texture,
            emissive_strength,
            uv_transform,
            clearcoat,
            transmission_factor,
            ior,
        })
    }

    fn read_f32_vec<const N: usize>(
        &mut self,
        max_count: usize,
        label: &str,
    ) -> std::result::Result<Vec<[f32; N]>, RuntimeError> {
        let count = self.read_count(max_count, N * 4, label)?;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(self.read_f32_array::<N>()?);
        }
        Ok(out)
    }

    fn read_u32_vec(
        &mut self,
        max_count: usize,
        label: &str,
    ) -> std::result::Result<Vec<u32>, RuntimeError> {
        let count = self.read_count(max_count, 4, label)?;
        let bytes = self.read_bytes(count * 4)?;
        let mut out = Vec::with_capacity(count);
        for chunk in bytes.as_chunks::<4>().0 {
            out.push(u32::from_le_bytes(*chunk));
        }
        Ok(out)
    }

    fn read_mesh(&mut self) -> std::result::Result<PackMesh, RuntimeError> {
        let name = self.read_str("mesh name")?;
        let lod_level = self.read_u32()?;
        let positions = self.read_f32_vec::<3>(MAX_VERTICES, "mesh positions")?;
        let normals = self.read_f32_vec::<3>(MAX_VERTICES, "mesh normals")?;
        let uvs = self.read_f32_vec::<2>(MAX_VERTICES, "mesh uvs")?;
        let tangents = self.read_f32_vec::<4>(MAX_VERTICES, "mesh tangents")?;
        let colors = self.read_f32_vec::<4>(MAX_VERTICES, "mesh colors")?;
        let indices = self.read_u32_vec(MAX_INDICES, "mesh indices")?;

        let submesh_count = self.read_count(MAX_SUBMESHES, 16, "mesh submeshes")?;
        let mut submeshes = Vec::with_capacity(submesh_count);
        for _ in 0..submesh_count {
            submeshes.push(PackSubMesh {
                material_index: self.read_u32()?,
                material_slot: self.read_u32()?,
                index_offset: self.read_u32()?,
                index_count: self.read_u32()?,
            });
        }

        let bounds = self.read_bounds()?;
        let max_distance_error = self.read_f32()?;
        let max_normal_error_deg = self.read_f32()?;

        Ok(PackMesh {
            name,
            lod_level,
            positions,
            normals,
            uvs,
            tangents,
            colors,
            indices,
            submeshes,
            bounds,
            max_distance_error,
            max_normal_error_deg,
        })
    }

    fn read_collider(&mut self) -> std::result::Result<PackCollider, RuntimeError> {
        let name = self.read_str("collider name")?;
        let kind = self.read_str("collider kind")?;
        let positions = self.read_f32_vec::<3>(MAX_VERTICES, "collider positions")?;
        let normals = self.read_f32_vec::<3>(MAX_VERTICES, "collider normals")?;
        let indices = self.read_u32_vec(MAX_INDICES, "collider indices")?;
        let bounds = self.read_bounds()?;
        Ok(PackCollider {
            name,
            kind,
            positions,
            normals,
            indices,
            bounds,
        })
    }

    fn read_clip(&mut self, clip_events: bool) -> std::result::Result<Clip, RuntimeError> {
        let name = self.read_str("clip name")?;
        let key_count = self.read_count(MAX_CLIP_KEYS, MIN_CLIP_KEY_BYTES, "clip keys")?;
        let mut keys = Vec::with_capacity(key_count);
        for _ in 0..key_count {
            let time = self.read_f32()?;
            let transform_count =
                self.read_count(MAX_BONES, MIN_FRAME_BYTES, "clip local_transforms")?;
            let mut local_transforms = Vec::with_capacity(transform_count);
            for _ in 0..transform_count {
                let translation = self.read_f32_array::<3>()?;
                let rotation = self.read_mat3()?;
                local_transforms.push(Frame {
                    translation,
                    rotation,
                });
            }
            let morph_count = self.read_count(
                MAX_MORPH_TARGETS,
                MIN_MORPH_WEIGHT_BYTES,
                "clip morph_weights",
            )?;
            let mut morph_weights = BTreeMap::new();
            for _ in 0..morph_count {
                let morph_name = self.read_str("clip morph_weight name")?;
                let weight = self.read_f32()?;
                if morph_weights.insert(morph_name, weight).is_some() {
                    return Err(invalid(
                        "duplicate morph_weight key in MOLDPAK1 animation clip",
                    ));
                }
            }
            keys.push(PoseKey {
                time,
                pose: Pose {
                    local_transforms,
                    morph_weights,
                },
            });
        }
        let events = if clip_events {
            let event_count =
                self.read_count(MAX_CLIP_EVENTS, MIN_CLIP_EVENT_BYTES, "clip events")?;
            let mut events = Vec::with_capacity(event_count);
            for _ in 0..event_count {
                let time = self.read_f32()?;
                let kind_tag = self.read_u8()?;
                let kind = match kind_tag {
                    0 => ClipEventKind::HitFrame,
                    1 => ClipEventKind::FootstepLeft,
                    2 => ClipEventKind::FootstepRight,
                    3 => ClipEventKind::VfxTrigger,
                    4 => ClipEventKind::SoundCue,
                    5 => ClipEventKind::Custom(self.read_str("clip event custom kind")?),
                    other => {
                        return Err(invalid(format!(
                            "unknown MOLDPAK1 clip event kind tag {other}"
                        )));
                    }
                };
                let ev_name = self.read_str("clip event name")?;
                let has_bone = self.read_bool("clip event has_bone")?;
                let bone = if has_bone {
                    Some(self.read_str("clip event bone")?)
                } else {
                    None
                };
                let weight = self.read_f32()?;
                events.push(ClipEvent {
                    time,
                    kind,
                    name: ev_name,
                    bone,
                    weight,
                });
            }
            events
        } else {
            Vec::new()
        };
        Ok(Clip { name, keys, events })
    }

    fn read_skin(
        &mut self,
        extended_skin: bool,
        clip_events: bool,
    ) -> std::result::Result<PackSkin, RuntimeError> {
        let bone_count = self.read_count(MAX_BONES, MIN_BONE_BYTES, "skin bones")?;
        let mut bones = Vec::with_capacity(bone_count);
        for _ in 0..bone_count {
            let index = self.read_u32()?;
            let name = self.read_str("bone name")?;
            let parent = self.read_opt_u32("bone parent")?;
            let rest_translation = self.read_f32_array::<3>()?;
            let rest_rotation = self.read_mat3()?;
            let inverse_bind_matrix = self.read_f32_array::<16>()?;
            bones.push(PackBone {
                index,
                name,
                parent,
                rest_translation,
                rest_rotation,
                inverse_bind_matrix,
            });
        }

        let joint_count = self.read_count(MAX_VERTICES, 8, "skin joints")?;
        let mut joints = Vec::with_capacity(joint_count);
        for _ in 0..joint_count {
            joints.push([
                self.read_u16()?,
                self.read_u16()?,
                self.read_u16()?,
                self.read_u16()?,
            ]);
        }

        let weights = self.read_f32_vec::<4>(MAX_VERTICES, "skin weights")?;

        let morph_count = self.read_count(
            MAX_MORPH_TARGETS,
            MIN_MORPH_TARGET_BYTES,
            "skin morph_targets",
        )?;
        let mut morph_targets = Vec::with_capacity(morph_count);
        for _ in 0..morph_count {
            let name = self.read_str("morph target name")?;
            let position_deltas = self.read_f32_vec::<3>(MAX_VERTICES, "morph position_deltas")?;
            let normal_deltas = self.read_f32_vec::<3>(MAX_VERTICES, "morph normal_deltas")?;
            morph_targets.push(PackMorphTarget {
                name,
                position_deltas,
                normal_deltas,
            });
        }

        let clip_count = self.read_count(MAX_CLIPS, MIN_CLIP_BYTES, "skin clips")?;
        let mut clips = Vec::with_capacity(clip_count);
        for _ in 0..clip_count {
            clips.push(self.read_clip(clip_events)?);
        }

        let (ragdoll_capsules, sockets) = if extended_skin {
            let cap_count = self.read_count(
                MAX_RAGDOLL_CAPSULES,
                MIN_RAGDOLL_CAPSULE_BYTES,
                "skin ragdoll_capsules",
            )?;
            let mut ragdoll_capsules = Vec::with_capacity(cap_count);
            for _ in 0..cap_count {
                let bone_index = self.read_u32()?;
                let bone_name = self.read_str("ragdoll capsule bone_name")?;
                let parent_bone = self.read_opt_u32("ragdoll capsule parent_bone")?;
                let start = self.read_f32_array::<3>()?;
                let end = self.read_f32_array::<3>()?;
                let radius = self.read_f32()?;
                let mass_kg = self.read_f32()?;
                let swing_x_rad = self.read_f32()?;
                let swing_y_rad = self.read_f32()?;
                let twist_min_rad = self.read_f32()?;
                let twist_max_rad = self.read_f32()?;
                let damping = self.read_f32()?;
                let has_joint_limit = self.read_bool("ragdoll capsule has_joint_limit")?;
                ragdoll_capsules.push(PackRagdollCapsule {
                    bone_index,
                    bone_name,
                    parent_bone,
                    start,
                    end,
                    radius,
                    mass_kg,
                    swing_x_rad,
                    swing_y_rad,
                    twist_min_rad,
                    twist_max_rad,
                    damping,
                    has_joint_limit,
                });
            }

            let socket_count = self.read_count(MAX_SOCKETS, MIN_SOCKET_BYTES, "skin sockets")?;
            let mut sockets = Vec::with_capacity(socket_count);
            for _ in 0..socket_count {
                let name = self.read_str("socket name")?;
                let bone_index = self.read_u32()?;
                let bone_name = self.read_str("socket bone_name")?;
                let local_translation = self.read_f32_array::<3>()?;
                let local_rotation_quat = self.read_f32_array::<4>()?;
                sockets.push(PackSocket {
                    name,
                    bone_index,
                    bone_name,
                    local_translation,
                    local_rotation_quat,
                });
            }
            (ragdoll_capsules, sockets)
        } else {
            (Vec::new(), Vec::new())
        };

        Ok(PackSkin {
            bones,
            joints,
            weights,
            morph_targets,
            clips,
            ragdoll_capsules,
            sockets,
        })
    }

    fn read_asset(
        &mut self,
        extended_skin: bool,
        extended_materials: bool,
        clip_events: bool,
    ) -> std::result::Result<PackAsset, RuntimeError> {
        let name = self.read_str("asset name")?;

        let mat_count = self.read_count(MAX_MATERIALS, MIN_MATERIAL_BYTES, "asset materials")?;
        let mut materials = Vec::with_capacity(mat_count);
        for _ in 0..mat_count {
            materials.push(self.read_material(extended_materials)?);
        }

        let tex_count = self.read_count(MAX_TEXTURES, MIN_TEXTURE_BYTES, "asset textures")?;
        let mut textures = Vec::with_capacity(tex_count);
        for _ in 0..tex_count {
            let uri = self.read_str("texture uri")?;
            let byte_len = self.read_count(MAX_TEXTURE_BYTES, 1, "texture png_bytes")?;
            let png_bytes = self.read_bytes(byte_len)?.to_vec();
            textures.push(PackTexture { uri, png_bytes });
        }

        let lod_count = self.read_count(MAX_LODS, MIN_MESH_BYTES, "asset lods")?;
        let mut lods = Vec::with_capacity(lod_count);
        for _ in 0..lod_count {
            lods.push(self.read_mesh()?);
        }

        let col_count = self.read_count(MAX_COLLIDERS, MIN_COLLIDER_BYTES, "asset colliders")?;
        let mut colliders = Vec::with_capacity(col_count);
        for _ in 0..col_count {
            colliders.push(self.read_collider()?);
        }

        let skin = if self.read_bool("asset has_skin")? {
            Some(self.read_skin(extended_skin, clip_events)?)
        } else {
            None
        };

        Ok(PackAsset {
            name,
            materials,
            textures,
            lods,
            colliders,
            skin,
        })
    }

    fn read_scene(&mut self) -> std::result::Result<PackScene, RuntimeError> {
        let name = self.read_str("scene name")?;
        let bounds = self.read_bounds()?;
        let inst_count = self.read_count(
            MAX_SCENE_INSTANCES,
            MIN_SCENE_INSTANCE_BYTES,
            "scene instances",
        )?;
        let mut instances = Vec::with_capacity(inst_count);
        for _ in 0..inst_count {
            let inst_name = self.read_str("instance name")?;
            let prototype = self.read_str("instance prototype")?;
            let layer = self.read_str("instance layer")?;
            let translation = self.read_f32_array::<3>()?;
            let rotation_quat = self.read_f32_array::<4>()?;
            let scale = self.read_f32_array::<3>()?;
            let matrix = self.read_f32_array::<16>()?;
            instances.push(PackSceneInstance {
                name: inst_name,
                prototype,
                layer,
                translation,
                rotation_quat,
                scale,
                matrix,
            });
        }
        Ok(PackScene {
            name,
            bounds,
            instances,
        })
    }

    fn read_directory(
        &mut self,
        header: MoldPackHeader,
        total_bytes: usize,
    ) -> std::result::Result<MoldPackIndex, RuntimeError> {
        let asset_dir_count = self.read_count(MAX_ASSETS, MIN_DIR_ENTRY_BYTES, "index assets")?;
        if asset_dir_count != header.asset_count as usize {
            return Err(invalid(format!(
                "MOLDPAK1 index asset count {asset_dir_count} does not match header asset_count {}",
                header.asset_count
            )));
        }
        let mut assets = Vec::with_capacity(asset_dir_count);
        for i in 0..asset_dir_count {
            let name = self.read_str("index asset name")?;
            let byte_offset = self.read_u64()?;
            let byte_len = self.read_u64()?;
            assets.push(PackEntryRef {
                name,
                index: i as u32,
                byte_offset,
                byte_len,
            });
        }

        let scene_dir_count = self.read_count(MAX_SCENES, MIN_DIR_ENTRY_BYTES, "index scenes")?;
        if scene_dir_count != header.scene_count as usize {
            return Err(invalid(format!(
                "MOLDPAK1 index scene count {scene_dir_count} does not match header scene_count {}",
                header.scene_count
            )));
        }
        let mut scenes = Vec::with_capacity(scene_dir_count);
        for i in 0..scene_dir_count {
            let name = self.read_str("index scene name")?;
            let byte_offset = self.read_u64()?;
            let byte_len = self.read_u64()?;
            scenes.push(PackEntryRef {
                name,
                index: i as u32,
                byte_offset,
                byte_len,
            });
        }

        let data_start = self.pos as u64;
        let total_len = total_bytes as u64;
        let mut prev_end = data_start;

        for entry in &assets {
            if entry.byte_offset < data_start {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' byte_offset {} precedes payload start {data_start}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_offset < prev_end {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' byte_offset {} overlaps previous entry end {prev_end}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_len < MIN_ASSET_BYTES as u64 {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' byte_len {} is smaller than minimum record size {MIN_ASSET_BYTES}",
                    entry.name, entry.byte_len
                )));
            }
            let end = entry
                .byte_offset
                .checked_add(entry.byte_len)
                .ok_or_else(|| {
                    invalid(format!(
                        "MOLDPAK1 index asset '{}' byte range overflow",
                        entry.name
                    ))
                })?;
            if end > total_len {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' range {}..{end} exceeds buffer length {total_len}",
                    entry.name, entry.byte_offset
                )));
            }
            prev_end = end;
        }

        for entry in &scenes {
            if entry.byte_offset < data_start {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' byte_offset {} precedes payload start {data_start}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_offset < prev_end {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' byte_offset {} overlaps previous entry end {prev_end}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_len < MIN_SCENE_BYTES as u64 {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' byte_len {} is smaller than minimum record size {MIN_SCENE_BYTES}",
                    entry.name, entry.byte_len
                )));
            }
            let end = entry
                .byte_offset
                .checked_add(entry.byte_len)
                .ok_or_else(|| {
                    invalid(format!(
                        "MOLDPAK1 index scene '{}' byte range overflow",
                        entry.name
                    ))
                })?;
            if end > total_len {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' range {}..{end} exceeds buffer length {total_len}",
                    entry.name, entry.byte_offset
                )));
            }
            prev_end = end;
        }

        Ok(MoldPackIndex {
            header,
            assets,
            scenes,
        })
    }
}

fn entry_slice<'a>(
    bytes: &'a [u8],
    entry: &PackEntryRef,
    kind: &str,
) -> std::result::Result<&'a [u8], RuntimeError> {
    let start = usize::try_from(entry.byte_offset).map_err(|_| {
        invalid(format!(
            "MOLDPAK1 {kind} '{}' byte_offset exceeds usize",
            entry.name
        ))
    })?;
    let len = usize::try_from(entry.byte_len).map_err(|_| {
        invalid(format!(
            "MOLDPAK1 {kind} '{}' byte_len exceeds usize",
            entry.name
        ))
    })?;
    let end = start.checked_add(len).ok_or_else(|| {
        invalid(format!(
            "MOLDPAK1 {kind} '{}' byte range overflow",
            entry.name
        ))
    })?;
    bytes.get(start..end).ok_or_else(|| {
        invalid(format!(
            "MOLDPAK1 {kind} '{}' range {start}..{end} out of bounds ({})",
            entry.name,
            bytes.len()
        ))
    })
}

fn estimate_opt_str_bytes(value: Option<&str>) -> usize {
    match value {
        None => 1,
        Some(s) => 5usize.saturating_add(s.len()),
    }
}

fn estimate_opt_tex_ref_bytes(tex: Option<&TextureReference>) -> usize {
    match tex {
        None => 1,
        Some(t) => 9usize.saturating_add(t.uri.len()),
    }
}

fn estimate_material_bytes(mat: &Material, extended_materials: bool) -> usize {
    let mut size = estimate_opt_str_bytes(mat.name.as_deref());
    size = size.saturating_add(42);
    size = size.saturating_add(if mat.normal_scale.is_some() { 5 } else { 1 });
    size = size.saturating_add(if mat.occlusion_strength.is_some() {
        5
    } else {
        1
    });
    size = size.saturating_add(estimate_opt_tex_ref_bytes(mat.base_color_texture.as_ref()));
    size = size.saturating_add(estimate_opt_tex_ref_bytes(
        mat.metallic_roughness_texture.as_ref(),
    ));
    size = size.saturating_add(estimate_opt_tex_ref_bytes(mat.normal_texture.as_ref()));
    size = size.saturating_add(estimate_opt_tex_ref_bytes(mat.occlusion_texture.as_ref()));
    if extended_materials {
        size = size.saturating_add(estimate_opt_tex_ref_bytes(mat.emissive_texture.as_ref()));
        size = size.saturating_add(if mat.emissive_strength.is_some() {
            5
        } else {
            1
        });
        size = size.saturating_add(if mat.uv_transform.is_some() { 21 } else { 1 });
        size = size.saturating_add(if mat.clearcoat.is_some() { 9 } else { 1 });
        size = size.saturating_add(if mat.transmission_factor.is_some() {
            5
        } else {
            1
        });
        size = size.saturating_add(if mat.ior.is_some() { 5 } else { 1 });
    }
    size
}

fn estimate_mesh_bytes(mesh: &PackMesh) -> usize {
    let mut size = 8usize.saturating_add(mesh.name.len());
    size = size.saturating_add(4usize.saturating_add(mesh.positions.len().saturating_mul(12)));
    size = size.saturating_add(4usize.saturating_add(mesh.normals.len().saturating_mul(12)));
    size = size.saturating_add(4usize.saturating_add(mesh.uvs.len().saturating_mul(8)));
    size = size.saturating_add(4usize.saturating_add(mesh.tangents.len().saturating_mul(16)));
    size = size.saturating_add(4usize.saturating_add(mesh.colors.len().saturating_mul(16)));
    size = size.saturating_add(4usize.saturating_add(mesh.indices.len().saturating_mul(4)));
    size = size.saturating_add(4usize.saturating_add(mesh.submeshes.len().saturating_mul(16)));
    size.saturating_add(32)
}

fn estimate_collider_bytes(collider: &PackCollider) -> usize {
    let mut size = 8usize
        .saturating_add(collider.name.len())
        .saturating_add(collider.kind.len());
    size = size.saturating_add(4usize.saturating_add(collider.positions.len().saturating_mul(12)));
    size = size.saturating_add(4usize.saturating_add(collider.normals.len().saturating_mul(12)));
    size = size.saturating_add(4usize.saturating_add(collider.indices.len().saturating_mul(4)));
    size.saturating_add(24)
}

fn estimate_clip_bytes(clip: &Clip, clip_events: bool) -> usize {
    let mut size = 8usize.saturating_add(clip.name.len());
    for key in &clip.keys {
        size = size.saturating_add(12);
        size = size.saturating_add(key.pose.local_transforms.len().saturating_mul(48));
        for morph_name in key.pose.morph_weights.keys() {
            size = size.saturating_add(8usize.saturating_add(morph_name.len()));
        }
    }
    if clip_events {
        size = size.saturating_add(4);
        for ev in &clip.events {
            size = size.saturating_add(14usize.saturating_add(ev.name.len()));
            if let ClipEventKind::Custom(tag) = &ev.kind {
                size = size.saturating_add(4usize.saturating_add(tag.len()));
            }
            if let Some(b) = &ev.bone {
                size = size.saturating_add(4usize.saturating_add(b.len()));
            }
        }
    }
    size
}

fn estimate_skin_bytes(skin: &PackSkin, extended_skin: bool, clip_events: bool) -> usize {
    let mut size = 4usize;
    for bone in &skin.bones {
        size = size.saturating_add(120usize.saturating_add(bone.name.len()));
        size = size.saturating_add(if bone.parent.is_some() { 5 } else { 1 });
    }
    size = size.saturating_add(4usize.saturating_add(skin.joints.len().saturating_mul(8)));
    size = size.saturating_add(4usize.saturating_add(skin.weights.len().saturating_mul(16)));
    size = size.saturating_add(4);
    for target in &skin.morph_targets {
        size = size.saturating_add(12usize.saturating_add(target.name.len()));
        size = size.saturating_add(target.position_deltas.len().saturating_mul(12));
        size = size.saturating_add(target.normal_deltas.len().saturating_mul(12));
    }
    size = size.saturating_add(4);
    for clip in &skin.clips {
        size = size.saturating_add(estimate_clip_bytes(clip, clip_events));
    }
    if extended_skin {
        size = size.saturating_add(4);
        for cap in &skin.ragdoll_capsules {
            size = size.saturating_add(61usize.saturating_add(cap.bone_name.len()));
            size = size.saturating_add(if cap.parent_bone.is_some() { 5 } else { 1 });
        }
        size = size.saturating_add(4);
        for socket in &skin.sockets {
            size = size.saturating_add(
                40usize
                    .saturating_add(socket.name.len())
                    .saturating_add(socket.bone_name.len()),
            );
        }
    }
    size
}

fn estimate_asset_encoded_bytes(
    asset: &PackAsset,
    extended_skin: bool,
    extended_materials: bool,
    clip_events: bool,
) -> usize {
    let mut size = 4usize.saturating_add(asset.name.len());
    size = size.saturating_add(4);
    for mat in &asset.materials {
        size = size.saturating_add(estimate_material_bytes(mat, extended_materials));
    }
    size = size.saturating_add(4);
    for tex in &asset.textures {
        size = size.saturating_add(
            8usize
                .saturating_add(tex.uri.len())
                .saturating_add(tex.png_bytes.len()),
        );
    }
    size = size.saturating_add(4);
    for lod in &asset.lods {
        size = size.saturating_add(estimate_mesh_bytes(lod));
    }
    size = size.saturating_add(4);
    for collider in &asset.colliders {
        size = size.saturating_add(estimate_collider_bytes(collider));
    }
    size = size.saturating_add(1);
    if let Some(skin) = &asset.skin {
        size = size.saturating_add(estimate_skin_bytes(skin, extended_skin, clip_events));
    }
    size
}

fn estimate_scene_encoded_bytes(scene: &PackScene) -> usize {
    let mut size = 32usize.saturating_add(scene.name.len());
    for inst in &scene.instances {
        size = size.saturating_add(
            116usize
                .saturating_add(inst.name.len())
                .saturating_add(inst.prototype.len())
                .saturating_add(inst.layer.len()),
        );
    }
    size
}

fn encode_assets_sequential(
    assets: &[PackAsset],
    extended_skin: bool,
    extended_materials: bool,
    clip_events: bool,
) -> std::result::Result<Vec<Vec<u8>>, RuntimeError> {
    let mut encoded = Vec::with_capacity(assets.len());
    for asset in assets {
        let mut entry_buf = Vec::with_capacity(estimate_asset_encoded_bytes(
            asset,
            extended_skin,
            extended_materials,
            clip_events,
        ));
        write_asset(
            &mut entry_buf,
            asset,
            extended_skin,
            extended_materials,
            clip_events,
        )?;
        encoded.push(entry_buf);
    }
    Ok(encoded)
}

fn encode_assets_parallel(
    assets: &[PackAsset],
    extended_skin: bool,
    extended_materials: bool,
    clip_events: bool,
) -> std::result::Result<Vec<Vec<u8>>, RuntimeError> {
    #[cfg(target_arch = "wasm32")]
    {
        encode_assets_sequential(assets, extended_skin, extended_materials, clip_events)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(assets.len())
            .min(8);
        if assets.len() < 2 || workers <= 1 {
            return encode_assets_sequential(
                assets,
                extended_skin,
                extended_materials,
                clip_events,
            );
        }
        let chunk_size = assets.len().div_ceil(workers);
        let mut chunks = assets.chunks(chunk_size);
        let first_chunk = chunks.next().unwrap_or(&[]);
        let (first_res, rest_results) = std::thread::scope(|scope| {
            let handles: Vec<_> = chunks
                .map(|chunk| {
                    scope.spawn(move || {
                        encode_assets_sequential(
                            chunk,
                            extended_skin,
                            extended_materials,
                            clip_events,
                        )
                    })
                })
                .collect();
            let first = encode_assets_sequential(
                first_chunk,
                extended_skin,
                extended_materials,
                clip_events,
            );
            let rest: Vec<_> = handles
                .into_iter()
                .map(|h| h.join().expect("MOLDPAK1 asset encoder worker panicked"))
                .collect();
            (first, rest)
        });
        let mut out = Vec::with_capacity(assets.len());
        out.extend(first_res?);
        for res in rest_results {
            out.extend(res?);
        }
        Ok(out)
    }
}

fn encode_scenes_preallocated(
    scenes: &[PackScene],
) -> std::result::Result<(Vec<Vec<u8>>, usize), RuntimeError> {
    let mut encoded_scenes = Vec::with_capacity(scenes.len());
    let mut total_scene_bytes = 0usize;
    for scene in scenes {
        let mut entry_buf = Vec::with_capacity(estimate_scene_encoded_bytes(scene));
        write_scene(&mut entry_buf, scene)?;
        total_scene_bytes = total_scene_bytes
            .checked_add(entry_buf.len())
            .ok_or_else(|| invalid("MOLDPAK1 scene payload byte length overflow"))?;
        encoded_scenes.push(entry_buf);
    }
    Ok((encoded_scenes, total_scene_bytes))
}

impl MoldPack {
    fn has_extended_skin(&self) -> bool {
        self.assets.iter().any(|a| {
            a.skin
                .as_ref()
                .is_some_and(|s| !s.ragdoll_capsules.is_empty() || !s.sockets.is_empty())
        })
    }

    fn has_extended_materials(&self) -> bool {
        self.assets
            .iter()
            .any(|a| a.materials.iter().any(Material::has_extensions))
    }

    fn has_clip_events(&self) -> bool {
        self.assets.iter().any(|a| {
            a.skin
                .as_ref()
                .is_some_and(|s| s.clips.iter().any(|c| !c.events.is_empty()))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble_indexed_bytes(
        &self,
        asset_count: u32,
        scene_count: u32,
        extended_skin: bool,
        extended_materials: bool,
        clip_events: bool,
        encoded_assets: Vec<Vec<u8>>,
        encoded_scenes: Vec<Vec<u8>>,
        total_scene_bytes: usize,
    ) -> std::result::Result<Vec<u8>, RuntimeError> {
        let mut total_asset_bytes = 0usize;
        for entry_buf in &encoded_assets {
            total_asset_bytes = total_asset_bytes
                .checked_add(entry_buf.len())
                .ok_or_else(|| invalid("MOLDPAK1 asset payload byte length overflow"))?;
        }

        let mut dir_len = 4usize; // asset_dir_count: u32
        for asset in &self.assets {
            let name_len =
                check_len(asset.name.len(), MAX_STRING_BYTES, "index asset name")? as usize;
            dir_len = dir_len
                .checked_add(4 + name_len + 8 + 8)
                .ok_or_else(|| invalid("MOLDPAK1 directory length overflow"))?;
        }
        dir_len = dir_len
            .checked_add(4) // scene_dir_count: u32
            .ok_or_else(|| invalid("MOLDPAK1 directory length overflow"))?;
        for scene in &self.scenes {
            let name_len =
                check_len(scene.name.len(), MAX_STRING_BYTES, "index scene name")? as usize;
            dir_len = dir_len
                .checked_add(4 + name_len + 8 + 8)
                .ok_or_else(|| invalid("MOLDPAK1 directory length overflow"))?;
        }

        let data_start = MOLDPAK_HEADER_BYTES
            .checked_add(dir_len)
            .ok_or_else(|| invalid("MOLDPAK1 data start overflow"))?;
        let total_size = data_start
            .checked_add(total_asset_bytes)
            .and_then(|v| v.checked_add(total_scene_bytes))
            .ok_or_else(|| invalid("MOLDPAK1 total buffer size overflow"))?;

        let flags = MOLDPAK_FLAG_INDEXED
            | if extended_skin {
                MOLDPAK_FLAG_EXTENDED_SKIN
            } else {
                0
            }
            | if extended_materials {
                MOLDPAK_FLAG_EXTENDED_MATERIALS
            } else {
                0
            }
            | if clip_events {
                MOLDPAK_FLAG_CLIP_EVENTS
            } else {
                0
            };
        let mut buf = Vec::with_capacity(total_size);
        // 32-byte header: magic (8), version (4), flags (4), asset_count (4),
        // scene_count (4), content_hash placeholder (8).
        buf.extend_from_slice(MOLDPAK_MAGIC);
        write_u32(&mut buf, MOLDPAK_VERSION);
        write_u32(&mut buf, flags);
        write_u32(&mut buf, asset_count);
        write_u32(&mut buf, scene_count);
        write_u64(&mut buf, 0);
        debug_assert_eq!(buf.len(), MOLDPAK_HEADER_BYTES);

        let mut cursor = data_start as u64;
        write_u32(&mut buf, asset_count);
        for (asset, encoded) in self.assets.iter().zip(&encoded_assets) {
            let entry_len = encoded.len() as u64;
            write_str(&mut buf, &asset.name, "index asset name")?;
            write_u64(&mut buf, cursor);
            write_u64(&mut buf, entry_len);
            cursor += entry_len;
        }
        write_u32(&mut buf, scene_count);
        for (scene, encoded) in self.scenes.iter().zip(&encoded_scenes) {
            let entry_len = encoded.len() as u64;
            write_str(&mut buf, &scene.name, "index scene name")?;
            write_u64(&mut buf, cursor);
            write_u64(&mut buf, entry_len);
            cursor += entry_len;
        }
        debug_assert_eq!(buf.len(), data_start);

        for encoded in &encoded_assets {
            buf.extend_from_slice(encoded);
        }
        for encoded in &encoded_scenes {
            buf.extend_from_slice(encoded);
        }
        debug_assert_eq!(buf.len(), total_size);

        let content_hash = fnv1a64(&buf[MOLDPAK_HEADER_BYTES..]);
        buf[24..32].copy_from_slice(&content_hash.to_le_bytes());
        Ok(buf)
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble_unindexed_bytes(
        asset_count: u32,
        scene_count: u32,
        extended_skin: bool,
        extended_materials: bool,
        clip_events: bool,
        encoded_assets: Vec<Vec<u8>>,
        encoded_scenes: Vec<Vec<u8>>,
        total_scene_bytes: usize,
    ) -> std::result::Result<Vec<u8>, RuntimeError> {
        let mut total_asset_bytes = 0usize;
        for entry_buf in &encoded_assets {
            total_asset_bytes = total_asset_bytes
                .checked_add(entry_buf.len())
                .ok_or_else(|| invalid("MOLDPAK1 asset payload byte length overflow"))?;
        }
        let total_size = MOLDPAK_HEADER_BYTES
            .checked_add(total_asset_bytes)
            .and_then(|v| v.checked_add(total_scene_bytes))
            .ok_or_else(|| invalid("MOLDPAK1 total buffer size overflow"))?;

        let flags = (if extended_skin {
            MOLDPAK_FLAG_EXTENDED_SKIN
        } else {
            0
        }) | (if extended_materials {
            MOLDPAK_FLAG_EXTENDED_MATERIALS
        } else {
            0
        }) | (if clip_events {
            MOLDPAK_FLAG_CLIP_EVENTS
        } else {
            0
        });
        let mut buf = Vec::with_capacity(total_size);
        buf.extend_from_slice(MOLDPAK_MAGIC);
        write_u32(&mut buf, MOLDPAK_VERSION);
        write_u32(&mut buf, flags);
        write_u32(&mut buf, asset_count);
        write_u32(&mut buf, scene_count);
        write_u64(&mut buf, 0);
        debug_assert_eq!(buf.len(), MOLDPAK_HEADER_BYTES);

        for encoded in &encoded_assets {
            buf.extend_from_slice(encoded);
        }
        for encoded in &encoded_scenes {
            buf.extend_from_slice(encoded);
        }
        debug_assert_eq!(buf.len(), total_size);

        let content_hash = fnv1a64(&buf[MOLDPAK_HEADER_BYTES..]);
        buf[24..32].copy_from_slice(&content_hash.to_le_bytes());
        Ok(buf)
    }

    /// Encode this pack into a deterministic little-endian `MOLDPAK1` binary buffer
    /// with the `MOLDPAK_FLAG_INDEXED` directory for O(1) lazy asset/scene loading.
    pub fn to_bytes(&self) -> std::result::Result<Vec<u8>, RuntimeError> {
        let asset_count = check_len(self.assets.len(), MAX_ASSETS, "assets")?;
        let scene_count = check_len(self.scenes.len(), MAX_SCENES, "scenes")?;
        let extended_skin = self.has_extended_skin();
        let extended_materials = self.has_extended_materials();
        let clip_events = self.has_clip_events();
        let encoded_assets =
            encode_assets_parallel(&self.assets, extended_skin, extended_materials, clip_events)?;
        let (encoded_scenes, total_scene_bytes) = encode_scenes_preallocated(&self.scenes)?;
        self.assemble_indexed_bytes(
            asset_count,
            scene_count,
            extended_skin,
            extended_materials,
            clip_events,
            encoded_assets,
            encoded_scenes,
            total_scene_bytes,
        )
    }

    /// Encode this pack along with optional [`WorldPhysicsNav`] (`TrimeshBvh` & `NavMesh`) and
    /// GPU block-compressed [`PackCompressedTexture`] (KTX2 BC1/BC4/BC5) trailing sections.
    /// When both extensions are empty, emits the exact legacy `flags = 0..7` binary layout.
    pub fn to_bytes_with_extensions(
        &self,
        world: &WorldPhysicsNav,
        compressed_textures: &[PackCompressedTexture],
    ) -> std::result::Result<Vec<u8>, RuntimeError> {
        if world.is_empty() && compressed_textures.is_empty() {
            return self.to_bytes();
        }
        let mut buf = self.to_bytes()?;
        let mut added_flags = 0u32;
        if !world.is_empty() {
            let section_offset = buf.len() as u64;
            write_world_physics_nav(&mut buf, world)?;
            write_u64(&mut buf, section_offset);
            added_flags |= MOLDPAK_FLAG_WORLD_PHYSICS_NAV;
        }
        if !compressed_textures.is_empty() {
            let section_offset = buf.len() as u64;
            write_compressed_textures(&mut buf, compressed_textures)?;
            write_u64(&mut buf, section_offset);
            added_flags |= MOLDPAK_FLAG_COMPRESSED_TEXTURES;
        }
        let cur_flags = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let new_flags = cur_flags | added_flags;
        buf[12..16].copy_from_slice(&new_flags.to_le_bytes());
        let content_hash = fnv1a64(&buf[MOLDPAK_HEADER_BYTES..]);
        buf[24..32].copy_from_slice(&content_hash.to_le_bytes());
        Ok(buf)
    }

    /// Encode this pack along with optional [`WorldPhysicsNav`] (`TrimeshBvh` & `NavMesh`) records.
    /// When `world.is_empty()`, emits the exact legacy `flags = 0..7` binary layout identically.
    pub fn to_bytes_with_world_data(
        &self,
        world: &WorldPhysicsNav,
    ) -> std::result::Result<Vec<u8>, RuntimeError> {
        self.to_bytes_with_extensions(world, &[])
    }

    /// Encode this pack along with optional GPU block-compressed [`PackCompressedTexture`]
    /// (KTX2 BC1/BC4/BC5) records under [`MOLDPAK_FLAG_COMPRESSED_TEXTURES`].
    /// When `compressed_textures.is_empty()`, emits the exact legacy binary layout identically.
    pub fn to_bytes_with_compressed_textures(
        &self,
        compressed_textures: &[PackCompressedTexture],
    ) -> std::result::Result<Vec<u8>, RuntimeError> {
        self.to_bytes_with_extensions(&WorldPhysicsNav::default(), compressed_textures)
    }

    /// Lazily stream ONLY the trailing [`PackCompressedTexture`] section from a byte-range
    /// [`PackSource`] using its 8-byte footer offset (reading zero asset/PNG/world bytes).
    pub fn load_compressed_textures_from_source<S: PackSource + ?Sized>(
        source: &mut S,
    ) -> std::result::Result<Vec<PackCompressedTexture>, RuntimeError> {
        let total_len = source.total_len();
        if total_len < MOLDPAK_HEADER_BYTES as u64 {
            return Err(invalid("MOLDPAK1 source too short for header"));
        }
        let header_bytes = source.read_range(0, MOLDPAK_HEADER_BYTES)?;
        let header = Self::inspect_header(&header_bytes)?;
        if header.flags & !MOLDPAK_KNOWN_FLAGS != 0 {
            return Err(invalid(format!(
                "unsupported MOLDPAK1 header flags: {:#x}",
                header.flags
            )));
        }
        if (header.flags & MOLDPAK_FLAG_COMPRESSED_TEXTURES) == 0 {
            return Ok(Vec::new());
        }
        if total_len < MOLDPAK_HEADER_BYTES as u64 + 8 {
            return Err(invalid("MOLDPAK1 compressed textures footer truncated"));
        }
        let footer = source.read_range(total_len - 8, 8)?;
        let section_offset = u64::from_le_bytes([
            footer[0], footer[1], footer[2], footer[3], footer[4], footer[5], footer[6], footer[7],
        ]);
        if section_offset < MOLDPAK_HEADER_BYTES as u64 || section_offset > total_len - 8 {
            return Err(invalid(format!(
                "MOLDPAK1 compressed textures section offset {section_offset} out of range"
            )));
        }
        let section_len = usize::try_from((total_len - 8) - section_offset)
            .map_err(|_| invalid("MOLDPAK1 compressed textures section length exceeds usize"))?;
        let section_bytes = source.read_range(section_offset, section_len)?;
        read_compressed_textures(&section_bytes)
    }

    /// Lazily stream ONLY the trailing [`WorldPhysicsNav`] section from a byte-range
    /// [`PackSource`] using its 8-byte footer offset (reading zero asset/texture bytes).
    pub fn load_world_data_from_source<S: PackSource + ?Sized>(
        source: &mut S,
    ) -> std::result::Result<WorldPhysicsNav, RuntimeError> {
        let total_len = source.total_len();
        if total_len < MOLDPAK_HEADER_BYTES as u64 {
            return Err(invalid("MOLDPAK1 source too short for header"));
        }
        let header_bytes = source.read_range(0, MOLDPAK_HEADER_BYTES)?;
        let header = Self::inspect_header(&header_bytes)?;
        if header.flags & !MOLDPAK_KNOWN_FLAGS != 0 {
            return Err(invalid(format!(
                "unsupported MOLDPAK1 header flags: {:#x}",
                header.flags
            )));
        }
        if (header.flags & MOLDPAK_FLAG_WORLD_PHYSICS_NAV) == 0 {
            return Ok(WorldPhysicsNav::default());
        }
        let mut world_end = total_len;
        if (header.flags & MOLDPAK_FLAG_COMPRESSED_TEXTURES) != 0 {
            if world_end < MOLDPAK_HEADER_BYTES as u64 + 8 {
                return Err(invalid("MOLDPAK1 compressed textures footer truncated"));
            }
            let ktx_footer = source.read_range(world_end - 8, 8)?;
            let ktx_offset = u64::from_le_bytes([
                ktx_footer[0],
                ktx_footer[1],
                ktx_footer[2],
                ktx_footer[3],
                ktx_footer[4],
                ktx_footer[5],
                ktx_footer[6],
                ktx_footer[7],
            ]);
            if ktx_offset < MOLDPAK_HEADER_BYTES as u64 || ktx_offset > world_end - 8 {
                return Err(invalid(format!(
                    "MOLDPAK1 compressed textures section offset {ktx_offset} out of range"
                )));
            }
            world_end = ktx_offset;
        }
        if world_end < MOLDPAK_HEADER_BYTES as u64 + 8 {
            return Err(invalid("MOLDPAK1 world physics/nav footer truncated"));
        }
        let footer = source.read_range(world_end - 8, 8)?;
        let section_offset = u64::from_le_bytes([
            footer[0], footer[1], footer[2], footer[3], footer[4], footer[5], footer[6], footer[7],
        ]);
        if section_offset < MOLDPAK_HEADER_BYTES as u64 || section_offset > world_end - 8 {
            return Err(invalid(format!(
                "MOLDPAK1 world physics/nav section offset {section_offset} out of range"
            )));
        }
        let section_len = usize::try_from((world_end - 8) - section_offset)
            .map_err(|_| invalid("MOLDPAK1 world physics/nav section length exceeds usize"))?;
        let section_bytes = source.read_range(section_offset, section_len)?;
        read_world_physics_nav(&section_bytes)
    }

    /// Verify checksum and decode the [`MoldPack`] together with its optional [`WorldPhysicsNav`]
    /// and GPU block-compressed [`PackCompressedTexture`] trailing sections.
    pub fn from_bytes_with_extensions(
        bytes: &[u8],
    ) -> std::result::Result<(Self, WorldPhysicsNav, Vec<PackCompressedTexture>), RuntimeError>
    {
        let header = Self::verify_checksum(bytes)?;
        if header.flags & !MOLDPAK_KNOWN_FLAGS != 0 {
            return Err(invalid(format!(
                "unsupported MOLDPAK1 header flags: {:#x}",
                header.flags
            )));
        }
        let extended_skin = (header.flags & MOLDPAK_FLAG_EXTENDED_SKIN) != 0;
        let extended_materials = (header.flags & MOLDPAK_FLAG_EXTENDED_MATERIALS) != 0;
        let clip_events = (header.flags & MOLDPAK_FLAG_CLIP_EVENTS) != 0;
        let has_world_data = (header.flags & MOLDPAK_FLAG_WORLD_PHYSICS_NAV) != 0;
        let has_compressed_textures = (header.flags & MOLDPAK_FLAG_COMPRESSED_TEXTURES) != 0;

        let mut reader = Reader::new(bytes, MOLDPAK_HEADER_BYTES);
        let index = if header.flags & MOLDPAK_FLAG_INDEXED != 0 {
            Some(reader.read_directory(header, bytes.len())?)
        } else {
            None
        };

        let asset_count = reader.check_count(
            header.asset_count as usize,
            MAX_ASSETS,
            MIN_ASSET_BYTES,
            "assets",
        )?;
        let mut assets = Vec::with_capacity(asset_count);
        for i in 0..asset_count {
            let start_pos = reader.pos as u64;
            let asset = reader.read_asset(extended_skin, extended_materials, clip_events)?;
            if let Some(idx) = &index {
                let entry = &idx.assets[i];
                let expected_end = entry.byte_offset + entry.byte_len;
                if start_pos != entry.byte_offset || reader.pos as u64 != expected_end {
                    return Err(invalid(format!(
                        "MOLDPAK1 asset '{}' bounds mismatch: decoded {}..{}, index {}..{expected_end}",
                        entry.name, start_pos, reader.pos, entry.byte_offset
                    )));
                }
                if asset.name != entry.name {
                    return Err(invalid(format!(
                        "MOLDPAK1 asset directory name '{}' does not match record name '{}'",
                        entry.name, asset.name
                    )));
                }
            }
            assets.push(asset);
        }

        let scene_count = reader.check_count(
            header.scene_count as usize,
            MAX_SCENES,
            MIN_SCENE_BYTES,
            "scenes",
        )?;
        let mut scenes = Vec::with_capacity(scene_count);
        for i in 0..scene_count {
            let start_pos = reader.pos as u64;
            let scene = reader.read_scene()?;
            if let Some(idx) = &index {
                let entry = &idx.scenes[i];
                let expected_end = entry.byte_offset + entry.byte_len;
                if start_pos != entry.byte_offset || reader.pos as u64 != expected_end {
                    return Err(invalid(format!(
                        "MOLDPAK1 scene '{}' bounds mismatch: decoded {}..{}, index {}..{expected_end}",
                        entry.name, start_pos, reader.pos, entry.byte_offset
                    )));
                }
                if scene.name != entry.name {
                    return Err(invalid(format!(
                        "MOLDPAK1 scene directory name '{}' does not match record name '{}'",
                        entry.name, scene.name
                    )));
                }
            }
            scenes.push(scene);
        }

        let mut tail_end = bytes.len();
        let compressed_textures = if has_compressed_textures {
            if tail_end < reader.pos + 8 {
                return Err(invalid("MOLDPAK1 compressed textures footer truncated"));
            }
            let footer_start = tail_end - 8;
            let recorded_offset = u64::from_le_bytes([
                bytes[footer_start],
                bytes[footer_start + 1],
                bytes[footer_start + 2],
                bytes[footer_start + 3],
                bytes[footer_start + 4],
                bytes[footer_start + 5],
                bytes[footer_start + 6],
                bytes[footer_start + 7],
            ]);
            let section_start = usize::try_from(recorded_offset)
                .map_err(|_| invalid("MOLDPAK1 compressed textures offset exceeds usize"))?;
            if section_start < reader.pos || section_start > footer_start {
                return Err(invalid(format!(
                    "MOLDPAK1 compressed textures offset {recorded_offset} out of range ({}..={footer_start})",
                    reader.pos
                )));
            }
            let decoded = read_compressed_textures(&bytes[section_start..footer_start])?;
            tail_end = section_start;
            decoded
        } else {
            Vec::new()
        };

        let world = if has_world_data {
            if tail_end < reader.pos + 8 {
                return Err(invalid("MOLDPAK1 world physics/nav footer truncated"));
            }
            let footer_start = tail_end - 8;
            let recorded_offset = u64::from_le_bytes([
                bytes[footer_start],
                bytes[footer_start + 1],
                bytes[footer_start + 2],
                bytes[footer_start + 3],
                bytes[footer_start + 4],
                bytes[footer_start + 5],
                bytes[footer_start + 6],
                bytes[footer_start + 7],
            ]);
            let section_start = usize::try_from(recorded_offset)
                .map_err(|_| invalid("MOLDPAK1 world physics/nav offset exceeds usize"))?;
            if section_start != reader.pos || section_start > footer_start {
                return Err(invalid(format!(
                    "MOLDPAK1 world physics/nav offset mismatch: footer={recorded_offset}, actual={}",
                    reader.pos
                )));
            }
            let decoded = read_world_physics_nav(&bytes[section_start..footer_start])?;
            tail_end = section_start;
            decoded
        } else {
            WorldPhysicsNav::default()
        };

        if reader.pos != tail_end {
            return Err(invalid(format!(
                "trailing {} bytes after MOLDPAK1 payload",
                tail_end.saturating_sub(reader.pos)
            )));
        }

        Ok((Self { assets, scenes }, world, compressed_textures))
    }

    /// Verify checksum and decode both the [`MoldPack`] and its optional [`WorldPhysicsNav`].
    pub fn from_bytes_with_world_data(
        bytes: &[u8],
    ) -> std::result::Result<(Self, WorldPhysicsNav), RuntimeError> {
        Self::from_bytes_with_extensions(bytes).map(|(pack, world, _)| (pack, world))
    }

    /// Verify checksum and decode both the [`MoldPack`] and its optional GPU block-compressed
    /// [`PackCompressedTexture`] records.
    pub fn from_bytes_with_compressed_textures(
        bytes: &[u8],
    ) -> std::result::Result<(Self, Vec<PackCompressedTexture>), RuntimeError> {
        Self::from_bytes_with_extensions(bytes).map(|(pack, _, compressed)| (pack, compressed))
    }

    /// Encode this pack in legacy unindexed v1 (`flags == 0`, or optional extended skin/material
    /// flag bits when ragdoll capsules, sockets, or extended PBR materials are present) format.
    pub fn to_bytes_unindexed(&self) -> std::result::Result<Vec<u8>, RuntimeError> {
        let asset_count = check_len(self.assets.len(), MAX_ASSETS, "assets")?;
        let scene_count = check_len(self.scenes.len(), MAX_SCENES, "scenes")?;
        let extended_skin = self.has_extended_skin();
        let extended_materials = self.has_extended_materials();
        let clip_events = self.has_clip_events();
        let encoded_assets =
            encode_assets_parallel(&self.assets, extended_skin, extended_materials, clip_events)?;
        let (encoded_scenes, total_scene_bytes) = encode_scenes_preallocated(&self.scenes)?;
        Self::assemble_unindexed_bytes(
            asset_count,
            scene_count,
            extended_skin,
            extended_materials,
            clip_events,
            encoded_assets,
            encoded_scenes,
            total_scene_bytes,
        )
    }

    /// Inspect and validate the 32-byte `MOLDPAK1` header without decoding the payload.
    pub fn inspect_header(bytes: &[u8]) -> std::result::Result<MoldPackHeader, RuntimeError> {
        if bytes.len() < MOLDPAK_HEADER_BYTES {
            return Err(invalid(format!(
                "MOLDPAK1 buffer too short for header ({} < {MOLDPAK_HEADER_BYTES} bytes)",
                bytes.len()
            )));
        }
        if &bytes[0..8] != MOLDPAK_MAGIC {
            return Err(invalid("invalid MOLDPAK1 magic bytes"));
        }
        let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if version != MOLDPAK_VERSION {
            return Err(invalid(format!(
                "unsupported MOLDPAK1 version {version} (expected {MOLDPAK_VERSION})"
            )));
        }
        let flags = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let asset_count = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let scene_count = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        let content_hash = u64::from_le_bytes([
            bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30], bytes[31],
        ]);
        Ok(MoldPackHeader {
            version,
            flags,
            asset_count,
            scene_count,
            content_hash,
        })
    }

    /// Validate the 32-byte `MOLDPAK1` header and verify the FNV-1a64 checksum over `&bytes[32..]`.
    pub fn verify_checksum(bytes: &[u8]) -> std::result::Result<MoldPackHeader, RuntimeError> {
        let header = Self::inspect_header(bytes)?;
        let actual_hash = fnv1a64(&bytes[MOLDPAK_HEADER_BYTES..]);
        if actual_hash != header.content_hash {
            return Err(invalid(format!(
                "MOLDPAK1 payload checksum mismatch: header={:#018x}, computed={:#018x}",
                header.content_hash, actual_hash
            )));
        }
        Ok(header)
    }

    /// Parse ONLY the 32-byte header and directory table without decoding any mesh or PNG data.
    pub fn inspect_index(bytes: &[u8]) -> std::result::Result<MoldPackIndex, RuntimeError> {
        let header = Self::inspect_header(bytes)?;
        if header.flags & !MOLDPAK_KNOWN_FLAGS != 0 {
            return Err(invalid(format!(
                "unsupported MOLDPAK1 header flags: {:#x}",
                header.flags
            )));
        }
        if header.flags & MOLDPAK_FLAG_INDEXED == 0 {
            return Err(invalid(
                "MOLDPAK1 pack is unindexed (v1 flags=0); use MoldPack::from_bytes to decode",
            ));
        }
        let mut reader = Reader::new(bytes, MOLDPAK_HEADER_BYTES);
        reader.read_directory(header, bytes.len())
    }

    /// Lazily read ONLY the 32-byte header and directory table from a byte-range [`PackSource`]
    /// without reading any asset mesh, texture, skin, or scene payload bytes.
    pub fn inspect_index_from_source<S: PackSource + ?Sized>(
        source: &mut S,
    ) -> std::result::Result<MoldPackIndex, RuntimeError> {
        const MAX_DIR_PREFETCH: u64 = 4 * 1024 * 1024;
        const DIR_CHUNK_BYTES: usize = 4096;

        let total_len = source.total_len();
        if total_len < MOLDPAK_HEADER_BYTES as u64 {
            return Err(invalid(format!(
                "MOLDPAK1 source too short for header ({total_len} < {MOLDPAK_HEADER_BYTES} bytes)"
            )));
        }

        let header_bytes = source.read_range(0, MOLDPAK_HEADER_BYTES)?;
        let header = Self::inspect_header(&header_bytes)?;
        if header.flags & !MOLDPAK_KNOWN_FLAGS != 0 {
            return Err(invalid(format!(
                "unsupported MOLDPAK1 header flags: {:#x}",
                header.flags
            )));
        }
        if header.flags & MOLDPAK_FLAG_INDEXED == 0 {
            return Err(invalid(
                "MOLDPAK1 pack is unindexed (v1 flags=0); use MoldPack::from_bytes to decode",
            ));
        }
        if header.asset_count as usize > MAX_ASSETS {
            return Err(invalid(format!(
                "MOLDPAK1 index assets count {} exceeds maximum {MAX_ASSETS}",
                header.asset_count
            )));
        }
        if header.scene_count as usize > MAX_SCENES {
            return Err(invalid(format!(
                "MOLDPAK1 index scenes count {} exceeds maximum {MAX_SCENES}",
                header.scene_count
            )));
        }

        // Incremental buffered reader over the directory section only; stops strictly at
        // `data_start` without pulling asset or scene payload bytes.
        struct DirStream<'a, S: PackSource + ?Sized> {
            source: &'a mut S,
            total_len: u64,
            fetched_end: u64,
            pos: u64,
            buf: Vec<u8>,
            known_dir_end: Option<u64>,
        }

        impl<'a, S: PackSource + ?Sized> DirStream<'a, S> {
            fn remaining_total(&self) -> u64 {
                self.total_len.saturating_sub(self.pos)
            }

            fn ensure(&mut self, needed: usize) -> RuntimeResult<()> {
                let target_end = self
                    .pos
                    .checked_add(needed as u64)
                    .ok_or_else(|| invalid("MOLDPAK1 directory read overflow"))?;
                if target_end > self.total_len {
                    return Err(invalid(format!(
                        "unexpected EOF in MOLDPAK1 directory: needed {needed} bytes at offset {} (len={})",
                        self.pos, self.total_len
                    )));
                }
                if target_end <= self.fetched_end {
                    return Ok(());
                }
                let fetch_end = if let Some(dir_end) = self.known_dir_end {
                    if dir_end >= target_end && dir_end <= self.total_len {
                        let capped = self
                            .fetched_end
                            .saturating_add(MAX_DIR_PREFETCH)
                            .min(dir_end);
                        capped.max(target_end)
                    } else {
                        target_end
                            .max(self.fetched_end.saturating_add(DIR_CHUNK_BYTES as u64))
                            .min(self.total_len)
                    }
                } else {
                    target_end
                };
                let to_read = usize::try_from(fetch_end - self.fetched_end)
                    .map_err(|_| invalid("MOLDPAK1 directory chunk size exceeds usize"))?;
                let chunk = self.source.read_range(self.fetched_end, to_read)?;
                if chunk.len() != to_read {
                    return Err(invalid(format!(
                        "MOLDPAK1 source returned {} bytes, expected {to_read}",
                        chunk.len()
                    )));
                }
                self.buf.extend_from_slice(&chunk);
                self.fetched_end = fetch_end;
                Ok(())
            }

            fn read_exact_slice(&mut self, len: usize) -> RuntimeResult<&[u8]> {
                self.ensure(len)?;
                let start = (self.pos - MOLDPAK_HEADER_BYTES as u64) as usize;
                let end = start + len;
                self.pos += len as u64;
                Ok(&self.buf[start..end])
            }

            fn read_u32(&mut self) -> RuntimeResult<u32> {
                let b = self.read_exact_slice(4)?;
                Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            }

            fn read_u64(&mut self) -> RuntimeResult<u64> {
                let b = self.read_exact_slice(8)?;
                Ok(u64::from_le_bytes([
                    b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
                ]))
            }

            fn read_str(&mut self, label: &str) -> RuntimeResult<String> {
                let len = self.read_u32()? as usize;
                if len > MAX_STRING_BYTES {
                    return Err(invalid(format!(
                        "MOLDPAK1 {label} length {len} exceeds maximum {MAX_STRING_BYTES}"
                    )));
                }
                let bytes = self.read_exact_slice(len)?;
                let s = std::str::from_utf8(bytes)
                    .map_err(|_| invalid(format!("invalid UTF-8 in MOLDPAK1 {label}")))?;
                Ok(s.to_owned())
            }
        }

        let mut stream = DirStream {
            source,
            total_len,
            fetched_end: MOLDPAK_HEADER_BYTES as u64,
            pos: MOLDPAK_HEADER_BYTES as u64,
            buf: Vec::new(),
            known_dir_end: None,
        };

        let asset_dir_count = stream.read_u32()? as usize;
        if asset_dir_count > MAX_ASSETS {
            return Err(invalid(format!(
                "MOLDPAK1 index assets count {asset_dir_count} exceeds maximum {MAX_ASSETS}"
            )));
        }
        if asset_dir_count != header.asset_count as usize {
            return Err(invalid(format!(
                "MOLDPAK1 index asset count {asset_dir_count} does not match header asset_count {}",
                header.asset_count
            )));
        }
        let min_asset_dir_bytes = (asset_dir_count as u64)
            .checked_mul(MIN_DIR_ENTRY_BYTES as u64)
            .ok_or_else(|| invalid("MOLDPAK1 index assets byte size overflow"))?;
        if min_asset_dir_bytes > stream.remaining_total() {
            return Err(invalid(format!(
                "MOLDPAK1 index assets count {asset_dir_count} exceeds remaining payload bytes ({})",
                stream.remaining_total()
            )));
        }

        let mut assets = Vec::with_capacity(asset_dir_count);
        for i in 0..asset_dir_count {
            let name = stream.read_str("index asset name")?;
            let byte_offset = stream.read_u64()?;
            let byte_len = stream.read_u64()?;
            if i == 0 && byte_offset > stream.pos && byte_offset <= total_len {
                // First asset offset equals `data_start`, letting us prefetch the exact
                // remainder of the directory in one range read without touching payload bytes.
                stream.known_dir_end = Some(byte_offset);
            }
            assets.push(PackEntryRef {
                name,
                index: i as u32,
                byte_offset,
                byte_len,
            });
        }

        let scene_dir_count = stream.read_u32()? as usize;
        if scene_dir_count > MAX_SCENES {
            return Err(invalid(format!(
                "MOLDPAK1 index scenes count {scene_dir_count} exceeds maximum {MAX_SCENES}"
            )));
        }
        if scene_dir_count != header.scene_count as usize {
            return Err(invalid(format!(
                "MOLDPAK1 index scene count {scene_dir_count} does not match header scene_count {}",
                header.scene_count
            )));
        }
        let min_scene_dir_bytes = (scene_dir_count as u64)
            .checked_mul(MIN_DIR_ENTRY_BYTES as u64)
            .ok_or_else(|| invalid("MOLDPAK1 index scenes byte size overflow"))?;
        if min_scene_dir_bytes > stream.remaining_total() {
            return Err(invalid(format!(
                "MOLDPAK1 index scenes count {scene_dir_count} exceeds remaining payload bytes ({})",
                stream.remaining_total()
            )));
        }

        let mut scenes = Vec::with_capacity(scene_dir_count);
        for i in 0..scene_dir_count {
            let name = stream.read_str("index scene name")?;
            let byte_offset = stream.read_u64()?;
            let byte_len = stream.read_u64()?;
            if i == 0
                && stream.known_dir_end.is_none()
                && byte_offset > stream.pos
                && byte_offset <= total_len
            {
                stream.known_dir_end = Some(byte_offset);
            }
            scenes.push(PackEntryRef {
                name,
                index: i as u32,
                byte_offset,
                byte_len,
            });
        }

        let data_start = stream.pos;
        let mut prev_end = data_start;

        for entry in &assets {
            if entry.byte_offset < data_start {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' byte_offset {} precedes payload start {data_start}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_offset < prev_end {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' byte_offset {} overlaps previous entry end {prev_end}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_len < MIN_ASSET_BYTES as u64 {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' byte_len {} is smaller than minimum record size {MIN_ASSET_BYTES}",
                    entry.name, entry.byte_len
                )));
            }
            let end = entry
                .byte_offset
                .checked_add(entry.byte_len)
                .ok_or_else(|| {
                    invalid(format!(
                        "MOLDPAK1 index asset '{}' byte range overflow",
                        entry.name
                    ))
                })?;
            if end > total_len {
                return Err(invalid(format!(
                    "MOLDPAK1 index asset '{}' range {}..{end} exceeds buffer length {total_len}",
                    entry.name, entry.byte_offset
                )));
            }
            prev_end = end;
        }

        for entry in &scenes {
            if entry.byte_offset < data_start {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' byte_offset {} precedes payload start {data_start}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_offset < prev_end {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' byte_offset {} overlaps previous entry end {prev_end}",
                    entry.name, entry.byte_offset
                )));
            }
            if entry.byte_len < MIN_SCENE_BYTES as u64 {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' byte_len {} is smaller than minimum record size {MIN_SCENE_BYTES}",
                    entry.name, entry.byte_len
                )));
            }
            let end = entry
                .byte_offset
                .checked_add(entry.byte_len)
                .ok_or_else(|| {
                    invalid(format!(
                        "MOLDPAK1 index scene '{}' byte range overflow",
                        entry.name
                    ))
                })?;
            if end > total_len {
                return Err(invalid(format!(
                    "MOLDPAK1 index scene '{}' range {}..{end} exceeds buffer length {total_len}",
                    entry.name, entry.byte_offset
                )));
            }
            prev_end = end;
        }

        Ok(MoldPackIndex {
            header,
            assets,
            scenes,
        })
    }

    /// Lazily read and decode ONLY the single [`PackAsset`] described by `entry` from `source`,
    /// reading strictly `[entry.byte_offset .. entry.byte_offset + entry.byte_len]`.
    pub fn load_asset_by_ref<S: PackSource + ?Sized>(
        source: &mut S,
        entry: &PackEntryRef,
        extended_skin: bool,
    ) -> std::result::Result<PackAsset, RuntimeError> {
        let flags = if extended_skin {
            MOLDPAK_FLAG_EXTENDED_SKIN
        } else {
            0
        };
        Self::load_asset_by_ref_with_flags(source, entry, flags)
    }

    /// Lazily read and decode ONLY the single [`PackAsset`] described by `entry` from `source`
    /// using the pack header `flags` (supporting [`MOLDPAK_FLAG_EXTENDED_SKIN`] and
    /// [`MOLDPAK_FLAG_EXTENDED_MATERIALS`]).
    pub fn load_asset_by_ref_with_flags<S: PackSource + ?Sized>(
        source: &mut S,
        entry: &PackEntryRef,
        header_flags: u32,
    ) -> std::result::Result<PackAsset, RuntimeError> {
        let extended_skin = (header_flags & MOLDPAK_FLAG_EXTENDED_SKIN) != 0;
        let extended_materials = (header_flags & MOLDPAK_FLAG_EXTENDED_MATERIALS) != 0;
        let clip_events = (header_flags & MOLDPAK_FLAG_CLIP_EVENTS) != 0;
        let len = usize::try_from(entry.byte_len).map_err(|_| {
            invalid(format!(
                "MOLDPAK1 asset '{}' byte_len exceeds usize",
                entry.name
            ))
        })?;
        let slice = source.read_range(entry.byte_offset, len)?;
        if slice.len() != len {
            return Err(invalid(format!(
                "MOLDPAK1 asset '{}' source returned {} bytes, expected {len}",
                entry.name,
                slice.len()
            )));
        }
        let mut reader = Reader::new(&slice, 0);
        let asset = reader.read_asset(extended_skin, extended_materials, clip_events)?;
        if reader.pos != slice.len() {
            return Err(invalid(format!(
                "MOLDPAK1 asset '{}' decoded {} bytes, expected exact directory byte_len {}",
                entry.name,
                reader.pos,
                slice.len()
            )));
        }
        if asset.name != entry.name {
            return Err(invalid(format!(
                "MOLDPAK1 asset directory name '{}' does not match decoded record name '{}'",
                entry.name, asset.name
            )));
        }
        Ok(asset)
    }

    /// Lazily read and decode ONLY the single [`PackScene`] described by `entry` from `source`,
    /// reading strictly `[entry.byte_offset .. entry.byte_offset + entry.byte_len]`.
    pub fn load_scene_by_ref<S: PackSource + ?Sized>(
        source: &mut S,
        entry: &PackEntryRef,
    ) -> std::result::Result<PackScene, RuntimeError> {
        let len = usize::try_from(entry.byte_len).map_err(|_| {
            invalid(format!(
                "MOLDPAK1 scene '{}' byte_len exceeds usize",
                entry.name
            ))
        })?;
        let slice = source.read_range(entry.byte_offset, len)?;
        if slice.len() != len {
            return Err(invalid(format!(
                "MOLDPAK1 scene '{}' source returned {} bytes, expected {len}",
                entry.name,
                slice.len()
            )));
        }
        let mut reader = Reader::new(&slice, 0);
        let scene = reader.read_scene()?;
        if reader.pos != slice.len() {
            return Err(invalid(format!(
                "MOLDPAK1 scene '{}' decoded {} bytes, expected exact directory byte_len {}",
                entry.name,
                reader.pos,
                slice.len()
            )));
        }
        if scene.name != entry.name {
            return Err(invalid(format!(
                "MOLDPAK1 scene directory name '{}' does not match decoded record name '{}'",
                entry.name, scene.name
            )));
        }
        Ok(scene)
    }

    /// Convenience helper: look up `name` in an already-inspected [`MoldPackIndex`] and lazily
    /// stream ONLY that asset from `source`.
    pub fn load_asset_from_source<S: PackSource + ?Sized>(
        source: &mut S,
        index: &MoldPackIndex,
        name: &str,
    ) -> std::result::Result<PackAsset, RuntimeError> {
        let entry = index
            .find_asset(name)
            .ok_or_else(|| invalid(format!("MOLDPAK1 asset '{name}' not found in index")))?;
        Self::load_asset_by_ref_with_flags(source, entry, index.header.flags)
    }

    /// Convenience helper: look up `name` in an already-inspected [`MoldPackIndex`] and lazily
    /// stream ONLY that scene from `source`.
    pub fn load_scene_from_source<S: PackSource + ?Sized>(
        source: &mut S,
        index: &MoldPackIndex,
        name: &str,
    ) -> std::result::Result<PackScene, RuntimeError> {
        let entry = index
            .find_scene(name)
            .ok_or_else(|| invalid(format!("MOLDPAK1 scene '{name}' not found in index")))?;
        Self::load_scene_by_ref(source, entry)
    }

    /// Decode ONLY the single [`PackAsset`] at `index` using the indexed directory.
    pub fn load_asset_by_index(
        bytes: &[u8],
        index: usize,
    ) -> std::result::Result<PackAsset, RuntimeError> {
        let idx = Self::inspect_index(bytes)?;
        let extended_skin = idx.extended_skin();
        let extended_materials = idx.extended_materials();
        let clip_events = idx.clip_events();
        let entry = idx.assets.get(index).ok_or_else(|| {
            invalid(format!(
                "MOLDPAK1 asset index {index} out of bounds (asset_count={})",
                idx.assets.len()
            ))
        })?;
        let slice = entry_slice(bytes, entry, "asset")?;
        let mut reader = Reader::new(slice, 0);
        let asset = reader.read_asset(extended_skin, extended_materials, clip_events)?;
        if reader.pos != slice.len() {
            return Err(invalid(format!(
                "MOLDPAK1 asset '{}' decoded {} bytes, expected exact directory byte_len {}",
                entry.name,
                reader.pos,
                slice.len()
            )));
        }
        if asset.name != entry.name {
            return Err(invalid(format!(
                "MOLDPAK1 asset directory name '{}' does not match decoded record name '{}'",
                entry.name, asset.name
            )));
        }
        Ok(asset)
    }

    /// Decode ONLY the single [`PackAsset`] matching exact `name` using the indexed directory.
    pub fn load_asset_by_name(
        bytes: &[u8],
        name: &str,
    ) -> std::result::Result<PackAsset, RuntimeError> {
        let idx = Self::inspect_index(bytes)?;
        let extended_skin = idx.extended_skin();
        let extended_materials = idx.extended_materials();
        let clip_events = idx.clip_events();
        let entry = idx
            .assets
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| invalid(format!("MOLDPAK1 asset '{name}' not found in index")))?;
        let slice = entry_slice(bytes, entry, "asset")?;
        let mut reader = Reader::new(slice, 0);
        let asset = reader.read_asset(extended_skin, extended_materials, clip_events)?;
        if reader.pos != slice.len() {
            return Err(invalid(format!(
                "MOLDPAK1 asset '{}' decoded {} bytes, expected exact directory byte_len {}",
                entry.name,
                reader.pos,
                slice.len()
            )));
        }
        if asset.name != entry.name {
            return Err(invalid(format!(
                "MOLDPAK1 asset directory name '{}' does not match decoded record name '{}'",
                entry.name, asset.name
            )));
        }
        Ok(asset)
    }

    /// Decode ONLY the single [`PackScene`] matching exact `name` using the indexed directory.
    pub fn load_scene_by_name(
        bytes: &[u8],
        name: &str,
    ) -> std::result::Result<PackScene, RuntimeError> {
        let idx = Self::inspect_index(bytes)?;
        let entry = idx
            .scenes
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| invalid(format!("MOLDPAK1 scene '{name}' not found in index")))?;
        let slice = entry_slice(bytes, entry, "scene")?;
        let mut reader = Reader::new(slice, 0);
        let scene = reader.read_scene()?;
        if reader.pos != slice.len() {
            return Err(invalid(format!(
                "MOLDPAK1 scene '{}' decoded {} bytes, expected exact directory byte_len {}",
                entry.name,
                reader.pos,
                slice.len()
            )));
        }
        if scene.name != entry.name {
            return Err(invalid(format!(
                "MOLDPAK1 scene directory name '{}' does not match decoded record name '{}'",
                entry.name, scene.name
            )));
        }
        Ok(scene)
    }

    /// Verify checksum and decode a `MOLDPAK1` binary buffer without allocating unbounded buffers.
    pub fn from_bytes(bytes: &[u8]) -> std::result::Result<Self, RuntimeError> {
        Self::from_bytes_with_world_data(bytes).map(|(pack, _)| pack)
    }
}

fn write_world_physics_nav(
    out: &mut Vec<u8>,
    world: &WorldPhysicsNav,
) -> std::result::Result<(), RuntimeError> {
    write_len(
        out,
        world.trimesh_bvhs.len(),
        MAX_ASSETS,
        "world trimesh_bvhs",
    )?;
    for (name, bvh) in &world.trimesh_bvhs {
        write_str(out, name, "world trimesh_bvh name")?;
        let raw = bvh.to_bytes()?;
        write_u64(out, raw.len() as u64);
        out.extend_from_slice(&raw);
    }
    write_len(out, world.navmeshes.len(), MAX_SCENES, "world navmeshes")?;
    for (name, nav) in &world.navmeshes {
        write_str(out, name, "world navmesh name")?;
        let raw = nav.to_bytes()?;
        write_u64(out, raw.len() as u64);
        out.extend_from_slice(&raw);
    }
    Ok(())
}

fn read_world_physics_nav(bytes: &[u8]) -> std::result::Result<WorldPhysicsNav, RuntimeError> {
    let mut reader = Reader::new(bytes, 0);
    let bvh_count = reader.read_count(MAX_ASSETS, 12, "world trimesh_bvhs")?;
    let mut trimesh_bvhs = BTreeMap::new();
    for _ in 0..bvh_count {
        let name = reader.read_str("world trimesh_bvh name")?;
        let len_u64 = reader.read_u64()?;
        let len = usize::try_from(len_u64)
            .map_err(|_| invalid("MOLDPAK1 trimesh_bvh byte length exceeds usize"))?;
        let raw = reader.read_bytes(len)?;
        let bvh = TrimeshBvh::from_bytes(raw)?;
        trimesh_bvhs.insert(name, bvh);
    }
    let nav_count = reader.read_count(MAX_SCENES, 12, "world navmeshes")?;
    let mut navmeshes = BTreeMap::new();
    for _ in 0..nav_count {
        let name = reader.read_str("world navmesh name")?;
        let len_u64 = reader.read_u64()?;
        let len = usize::try_from(len_u64)
            .map_err(|_| invalid("MOLDPAK1 navmesh byte length exceeds usize"))?;
        let raw = reader.read_bytes(len)?;
        let nav = NavMesh::from_bytes(raw)?;
        navmeshes.insert(name, nav);
    }
    if reader.pos != bytes.len() {
        return Err(invalid(
            "MOLDPAK1 world physics/nav section has trailing bytes",
        ));
    }
    Ok(WorldPhysicsNav {
        trimesh_bvhs,
        navmeshes,
    })
}

fn write_compressed_textures(
    out: &mut Vec<u8>,
    textures: &[PackCompressedTexture],
) -> std::result::Result<(), RuntimeError> {
    write_len(out, textures.len(), MAX_TEXTURES, "compressed textures")?;
    for tex in textures {
        write_str(out, &tex.asset_name, "compressed texture asset_name")?;
        write_str(out, &tex.uri, "compressed texture uri")?;
        out.push(tex.format as u8);
        write_u32(out, tex.width);
        write_u32(out, tex.height);
        write_u32(out, tex.mip_levels);
        if tex.ktx2_bytes.len() > MAX_TEXTURE_BYTES {
            return Err(invalid(format!(
                "compressed texture '{}' exceeds {} byte limit",
                tex.uri, MAX_TEXTURE_BYTES
            )));
        }
        write_u64(out, tex.ktx2_bytes.len() as u64);
        out.extend_from_slice(&tex.ktx2_bytes);
    }
    Ok(())
}

fn read_compressed_textures(
    bytes: &[u8],
) -> std::result::Result<Vec<PackCompressedTexture>, RuntimeError> {
    const MIN_COMPRESSED_TEX_BYTES: usize = 29;
    let mut reader = Reader::new(bytes, 0);
    let count = reader.read_count(
        MAX_TEXTURES,
        MIN_COMPRESSED_TEX_BYTES,
        "compressed textures",
    )?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let asset_name = reader.read_str("compressed texture asset_name")?;
        let uri = reader.read_str("compressed texture uri")?;
        let format = PackTextureFormat::from_u8(reader.read_u8()?)?;
        let width = reader.read_u32()?;
        let height = reader.read_u32()?;
        let mip_levels = reader.read_u32()?;
        let len_u64 = reader.read_u64()?;
        let len = usize::try_from(len_u64)
            .map_err(|_| invalid("MOLDPAK1 compressed texture byte length exceeds usize"))?;
        if len > MAX_TEXTURE_BYTES {
            return Err(invalid(format!(
                "MOLDPAK1 compressed texture '{uri}' length {len} exceeds {MAX_TEXTURE_BYTES}"
            )));
        }
        let ktx2_bytes = reader.read_bytes(len)?.to_vec();
        out.push(PackCompressedTexture {
            asset_name,
            uri,
            format,
            width,
            height,
            mip_levels,
            ktx2_bytes,
        });
    }
    if reader.pos != bytes.len() {
        return Err(invalid(
            "MOLDPAK1 compressed textures section has trailing bytes",
        ));
    }
    Ok(out)
}

/// Read, verify the FNV-1a64 payload checksum, and decode a `.moldpack` file from disk.
#[cfg(feature = "fs")]
pub fn read_moldpack(path: impl AsRef<Path>) -> RuntimeResult<MoldPack> {
    let bytes = std::fs::read(path.as_ref())?;
    MoldPack::from_bytes(&bytes)
}

/// Read and validate only the 32-byte `MOLDPAK1` header of a `.moldpack` file on disk without
/// decoding the asset or scene payload.
#[cfg(feature = "fs")]
pub fn inspect_moldpack(path: impl AsRef<Path>) -> RuntimeResult<MoldPackHeader> {
    let mut file = File::open(path.as_ref())?;
    let mut header_buf = [0u8; MOLDPAK_HEADER_BYTES];
    let mut filled = 0usize;
    while filled < MOLDPAK_HEADER_BYTES {
        let n = file.read(&mut header_buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    MoldPack::inspect_header(&header_buf[..filled])
}

/// Read and decode only the `MOLDPAK1` header and streaming byte-offset directory table of a
/// `.moldpack` file on disk via seekable [`FilePackSource`] without reading asset or scene
/// payloads into RAM.
#[cfg(feature = "fs")]
pub fn inspect_moldpack_index(path: impl AsRef<Path>) -> RuntimeResult<MoldPackIndex> {
    let mut source = FilePackSource::open(path)?;
    MoldPack::inspect_index_from_source(&mut source)
}

/// Lazily seek and stream ONLY the single named [`PackAsset`] from an indexed `.moldpack` file
/// on disk via [`FilePackSource`] without reading other assets or scenes into RAM.
#[cfg(feature = "fs")]
pub fn load_moldpack_asset(path: impl AsRef<Path>, name: &str) -> RuntimeResult<PackAsset> {
    let mut source = FilePackSource::open(path)?;
    let index = MoldPack::inspect_index_from_source(&mut source)?;
    MoldPack::load_asset_from_source(&mut source, &index, name)
}

/// Lazily seek and stream ONLY the single named [`PackScene`] from an indexed `.moldpack` file
/// on disk via [`FilePackSource`] without reading asset geometry or PNG textures into RAM.
#[cfg(feature = "fs")]
pub fn load_moldpack_scene(path: impl AsRef<Path>, name: &str) -> RuntimeResult<PackScene> {
    let mut source = FilePackSource::open(path)?;
    let index = MoldPack::inspect_index_from_source(&mut source)?;
    MoldPack::load_scene_from_source(&mut source, &index, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pack() -> MoldPack {
        let mesh = PackMesh {
            name: "tile_0_0_lod0".to_owned(),
            lod_level: 0,
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.5]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3],
            colors: vec![],
            indices: vec![0, 1, 2],
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: 3,
            }],
            bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.5]),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        };
        let asset = PackAsset {
            name: "tile_0_0".to_owned(),
            materials: vec![Material::default()],
            textures: vec![PackTexture {
                uri: "albedo.png".to_owned(),
                png_bytes: vec![137, 80, 78, 71],
            }],
            lods: vec![mesh],
            colliders: vec![],
            skin: None,
        };
        let scene = PackScene {
            name: "main".to_owned(),
            bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.5]),
            instances: vec![PackSceneInstance {
                name: "tile_inst".to_owned(),
                prototype: "tile_0_0".to_owned(),
                layer: "terrain".to_owned(),
                translation: [0.0, 0.0, 0.0],
                rotation_quat: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
                matrix: [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
                ],
            }],
        };
        MoldPack {
            assets: vec![asset],
            scenes: vec![scene],
        }
    }

    #[test]
    fn roundtrip_indexed_and_checksum_verification() {
        let pack = sample_pack();
        let bytes = pack.to_bytes().unwrap();
        let hdr = MoldPack::verify_checksum(&bytes).unwrap();
        assert_eq!(hdr.version, MOLDPAK_VERSION);
        assert_eq!(hdr.flags, MOLDPAK_FLAG_INDEXED);
        assert_eq!(hdr.asset_count, 1);
        assert_eq!(hdr.scene_count, 1);

        let idx = MoldPack::inspect_index(&bytes).unwrap();
        assert_eq!(idx.assets.len(), 1);
        assert_eq!(idx.assets[0].name, "tile_0_0");
        assert_eq!(idx.scenes[0].name, "main");

        let loaded_asset = MoldPack::load_asset_by_name(&bytes, "tile_0_0").unwrap();
        assert_eq!(loaded_asset, pack.assets[0]);
        let loaded_scene = MoldPack::load_scene_by_name(&bytes, "main").unwrap();
        assert_eq!(loaded_scene, pack.scenes[0]);
        let decoded = MoldPack::from_bytes(&bytes).unwrap();
        assert_eq!(decoded, pack);

        let mut corrupted = bytes;
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xff;
        assert!(MoldPack::from_bytes(&corrupted).is_err());
    }
}
