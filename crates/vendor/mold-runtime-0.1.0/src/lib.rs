#![forbid(unsafe_code)]
//! Lightweight, `#![forbid(unsafe_code)]` runtime loader, lazy byte-range world streamer, and
//! zero-allocation skeletal character animator for `MOLDPAK1` binary asset packs.
//!
//! Depends ONLY on `serde`, `thiserror`, and `std` (plus optional `schemars` when enabled by
//! authoring tools)—no `mesh-model`, no exact-arithmetic `num-bigint`, and no `wgpu`.
//! Disable the default `fs` feature for pure `wasm32-unknown-unknown` / browser builds.

pub mod animator;
pub mod error;
pub mod ik;
pub mod moldpack;
pub mod navmesh;
pub mod trimesh_bvh;
pub mod types;
pub mod world_streamer;

#[cfg(feature = "fs")]
pub use animator::animator_from_moldpack_file;
pub use animator::{
    BlendSpace2DSample, CharacterAnimator, CrossfadeState, LookAtConfig, LookAtResult,
    PlaybackState, SpringChainConfig, WorldCapsule, animator_from_moldpack_asset,
    bake_spring_chain_to_clip_for_bones,
};
pub use error::{Result, RuntimeError};
pub use ik::{TwoBoneIkResult, solve_two_bone_ik};
#[cfg(feature = "fs")]
pub use moldpack::{
    FilePackSource, inspect_moldpack, inspect_moldpack_index, load_moldpack_asset,
    load_moldpack_scene, read_moldpack,
};
pub use moldpack::{
    MOLDPAK_FLAG_CLIP_EVENTS, MOLDPAK_FLAG_COMPRESSED_TEXTURES, MOLDPAK_FLAG_EXTENDED_MATERIALS,
    MOLDPAK_FLAG_EXTENDED_SKIN, MOLDPAK_FLAG_INDEXED, MOLDPAK_FLAG_WORLD_PHYSICS_NAV,
    MOLDPAK_HEADER_BYTES, MOLDPAK_MAGIC, MOLDPAK_VERSION, MemoryPackSource, MoldPack,
    MoldPackHeader, MoldPackIndex, PackAsset, PackBone, PackCollider, PackCompressedTexture,
    PackEntryRef, PackMesh, PackMorphTarget, PackRagdollCapsule, PackScene, PackSceneInstance,
    PackSkin, PackSocket, PackSource, PackSubMesh, PackTexture, PackTextureFormat, WorldPhysicsNav,
};
pub use navmesh::{
    NO_NEIGHBOR, NavMesh, NavPathScratch, NavPoly, NavPortal, OffMeshLink, stitch_navmesh_chunks,
};
pub use trimesh_bvh::{BvhNode, CapsuleSweepHit, RayHit, SphereCastHit, TrimeshBvh};
pub use types::{
    AlphaMode, BoneCapsule, ClearcoatSpec, Clip, ClipEvent, ClipEventKind, Frame, JointLimit,
    MAX_BONES, Material, PackClip, PackMaterial, Pose, PoseKey, TextureReference, UvTransform,
};
#[cfg(feature = "fs")]
pub use world_streamer::world_streamer_from_moldpack_file;
pub use world_streamer::{
    Frustum, InstanceBatch, StreamedInstance, StreamingDelta, TerrainSample, TerrainSampleRef,
    WorldStreamer, WorldStreamerConfig,
};
