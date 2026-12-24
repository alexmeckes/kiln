use engine_assets::moldpack::{
    CharacterAnimator, Clip, ClipEvent, ClipEventKind, CompressedTextureFormat, KTX2_IDENTIFIER,
    MOLDPAK_FLAG_CLIP_EVENTS, MOLDPAK_FLAG_COMPRESSED_TEXTURES, MOLDPAK_HEADER_BYTES, MoldPack,
    NO_NEIGHBOR, NavMesh, NavPoly, PackAsset, PackBone, PackCompressedTexture, PackMaterial,
    PackMesh, PackScene, PackSceneInstance, PackSkin, PackSource, PackSubMesh, PackTextureFormat,
    Pose, PoseKey, RangeCachePackSource, TrimeshBvh, VK_FORMAT_BC1_RGB_SRGB_BLOCK,
    VK_FORMAT_BC1_RGB_UNORM_BLOCK, VK_FORMAT_BC4_UNORM_BLOCK, VK_FORMAT_BC5_UNORM_BLOCK,
    VK_FORMAT_BC7_SRGB_BLOCK, VK_FORMAT_BC7_UNORM_BLOCK, VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK,
    VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK, WorldPhysicsNav, decode_bc1_to_rgba8, decode_bc4_to_rgba8,
    decode_bc5_to_rgba8, decode_bc7_to_rgba8, decode_etc2_to_rgba8, decode_ktx2_mip_to_rgba8,
    inspect_header_bytes, inspect_index_from_source, is_ktx2, load_moldpack_bytes, parse_ktx2,
    plan_directory_range, plan_missing_asset_ranges,
};

/// Build a valid uncompressed KTX2 container matching Mold's exact writer layout.
fn build_test_ktx2(width: u32, height: u32, vk_format: u32, mips: &[Vec<u8>]) -> Vec<u8> {
    let level_count = mips.len();
    let header_bytes = 80usize;
    let level_index_bytes = level_count * 24;
    let align = 16usize;
    let mut cursor = header_bytes + level_index_bytes;
    let mut offsets = vec![0u64; level_count];
    for lvl in (0..level_count).rev() {
        let rem = cursor % align;
        if rem != 0 {
            cursor += align - rem;
        }
        offsets[lvl] = cursor as u64;
        cursor += mips[lvl].len();
    }
    let mut out = Vec::with_capacity(cursor);
    out.extend_from_slice(&KTX2_IDENTIFIER);
    out.extend_from_slice(&vk_format.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(level_count as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // dfdOffset
    out.extend_from_slice(&0u32.to_le_bytes()); // dfdLength
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdOffset
    out.extend_from_slice(&0u32.to_le_bytes()); // kvdLength
    out.extend_from_slice(&0u64.to_le_bytes()); // sgdOffset
    out.extend_from_slice(&0u64.to_le_bytes()); // sgdLength
    for lvl in 0..level_count {
        let len = mips[lvl].len() as u64;
        out.extend_from_slice(&offsets[lvl].to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    for lvl in (0..level_count).rev() {
        let target = offsets[lvl] as usize;
        if out.len() < target {
            out.resize(target, 0);
        }
        out.extend_from_slice(&mips[lvl]);
    }
    out
}

fn sample_asset(name: &str) -> PackAsset {
    PackAsset {
        name: name.into(),
        materials: vec![PackMaterial::default()],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: format!("{name}_lod0"),
            lod_level: 0,
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            tangents: vec![[1.0, 0.0, 0.0, 1.0]; 3],
            colors: Vec::new(),
            indices: vec![0, 1, 2],
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: 3,
            }],
            bounds: ([0.0, 0.0, 0.0], [1.0, 1.0, 0.0]),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }],
        colliders: Vec::new(),
        skin: None,
    }
}

#[test]
fn max_joints_is_lifted_to_256() {
    assert_eq!(engine_assets::MAX_JOINTS, 256);
}

#[test]
fn ktx2_parse_and_cpu_fallback_decode_bc1_bc4_bc5() {
    // BC1 8x8 -> 4x4 -> 2x2 -> 1x1 (c0 = pure white 0xFFFF > c1 = pure black 0x0000, index 0 -> white)
    let mut bc1_block = [0u8; 8];
    bc1_block[0..2].copy_from_slice(&0xFFFFu16.to_le_bytes());
    bc1_block[2..4].copy_from_slice(&0x0000u16.to_le_bytes());
    // All 16 pixels select palette[0] (white).
    let bc1_mips = vec![
        bc1_block.repeat(4), // 8x8 = 2x2 blocks
        bc1_block.to_vec(),  // 4x4 = 1x1 block
        bc1_block.to_vec(),  // 2x2 = 1x1 block
        bc1_block.to_vec(),  // 1x1 = 1x1 block
    ];
    let ktx_bc1 = build_test_ktx2(8, 8, VK_FORMAT_BC1_RGB_SRGB_BLOCK, &bc1_mips);
    assert!(is_ktx2(&ktx_bc1));
    let parsed = parse_ktx2(&ktx_bc1).unwrap();
    assert_eq!(parsed.format, CompressedTextureFormat::Bc1RgbaUnormSrgb);
    assert_eq!(parsed.width, 8);
    assert_eq!(parsed.height, 8);
    assert!(parsed.is_block_aligned());
    assert_eq!(parsed.levels.len(), 4);
    assert_eq!(parsed.levels[0].bytes_per_row, 16);
    assert_eq!(parsed.gpu_bytes(), 7 * 8);

    let rgba = decode_bc1_to_rgba8(8, 8, &parsed.levels[0].data).unwrap();
    assert_eq!(rgba.len(), 8 * 8 * 4);
    assert!(
        rgba.as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [255, 255, 255, 255])
    );

    // BC1 3-color + transparent punch-through mode (c0 <= c1, code 3 -> [0,0,0,0])
    let mut bc1_alpha = [0u8; 8];
    bc1_alpha[0..2].copy_from_slice(&0x0000u16.to_le_bytes());
    bc1_alpha[2..4].copy_from_slice(&0xFFFFu16.to_le_bytes());
    bc1_alpha[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // all index 3
    let alpha_rgba = decode_bc1_to_rgba8(4, 4, &bc1_alpha).unwrap();
    assert!(
        alpha_rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [0, 0, 0, 0])
    );

    // BC4 single-channel AO (r0 = 200, r1 = 100, all indices = 0 -> [200, 200, 200, 255])
    let bc4_block = [200u8, 100, 0, 0, 0, 0, 0, 0];
    let ktx_bc4 = build_test_ktx2(4, 4, VK_FORMAT_BC4_UNORM_BLOCK, &[bc4_block.to_vec()]);
    let parsed_bc4 = parse_ktx2(&ktx_bc4).unwrap();
    assert_eq!(parsed_bc4.format, CompressedTextureFormat::Bc4RUnorm);
    let rgba_bc4 = decode_bc4_to_rgba8(4, 4, &parsed_bc4.levels[0].data).unwrap();
    assert!(
        rgba_bc4
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [200, 200, 200, 255])
    );

    // BC5 flat tangent normal (r=128, g=128 -> reconstructed Z ~= 255)
    let mut bc5_block = [0u8; 16];
    bc5_block[0] = 128;
    bc5_block[1] = 128;
    bc5_block[8] = 128;
    bc5_block[9] = 128;
    let ktx_bc5 = build_test_ktx2(4, 4, VK_FORMAT_BC5_UNORM_BLOCK, &[bc5_block.to_vec()]);
    let parsed_bc5 = parse_ktx2(&ktx_bc5).unwrap();
    assert_eq!(parsed_bc5.format, CompressedTextureFormat::Bc5RgUnorm);
    let rgba_bc5 = decode_bc5_to_rgba8(4, 4, &parsed_bc5.levels[0].data).unwrap();
    assert!(
        rgba_bc5
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[0] == 128 && px[1] == 128 && px[2] >= 254 && px[3] == 255)
    );

    // Linear BC1 format check + bad magic rejection
    let ktx_lin = build_test_ktx2(4, 4, VK_FORMAT_BC1_RGB_UNORM_BLOCK, &[bc1_block.to_vec()]);
    assert_eq!(
        parse_ktx2(&ktx_lin).unwrap().format,
        CompressedTextureFormat::Bc1RgbaUnorm
    );
    assert!(parse_ktx2(b"not a ktx2 file").is_err());
}

#[test]
fn range_cache_pack_source_streams_partial_ranges_and_world_data() {
    let pack = MoldPack {
        assets: vec![sample_asset("pillar"), sample_asset("statue")],
        scenes: vec![PackScene {
            name: "courtyard".into(),
            bounds: ([0.0; 3], [10.0, 10.0, 5.0]),
            instances: vec![PackSceneInstance {
                name: "pillar_0".into(),
                prototype: "pillar".into(),
                layer: "architecture".into(),
                translation: [1.0, 2.0, 0.0],
                rotation_quat: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
                matrix: [
                    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 2.0, 0.0, 1.0,
                ],
            }],
        }],
    };
    let bvh = TrimeshBvh::build(
        vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]],
        vec![[0, 1, 2]],
    )
    .unwrap();
    let nav = NavMesh {
        vertices: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]],
        polys: vec![NavPoly {
            vertices: vec![0, 1, 2],
            neighbors: vec![NO_NEIGHBOR; 3],
            center: [6.666_667, 3.333_333, 0.0],
            bounds_min: [0.0, 0.0, 0.0],
            bounds_max: [10.0, 10.0, 0.0],
            area: 0,
            flags: 1,
        }],
        portals: Vec::new(),
        off_mesh_links: Vec::new(),
        cell_size: 0.5,
        agent_height: 1.8,
        agent_radius: 0.35,
    };
    let mut world = WorldPhysicsNav::default();
    world.trimesh_bvhs.insert("courtyard".into(), bvh);
    world.navmeshes.insert("courtyard".into(), nav);

    let ktx_bytes = build_test_ktx2(4, 4, VK_FORMAT_BC1_RGB_SRGB_BLOCK, &[vec![0xFF; 8]]);
    let compressed = vec![PackCompressedTexture {
        asset_name: "pillar".into(),
        uri: "albedo.png".into(),
        format: PackTextureFormat::Ktx2Bc1,
        width: 4,
        height: 4,
        mip_levels: 1,
        ktx2_bytes: ktx_bytes,
    }];

    let archive = pack.to_bytes_with_extensions(&world, &compressed).unwrap();

    // Full decode round-trip check.
    let loaded = load_moldpack_bytes(&archive).unwrap();
    assert_eq!(loaded.pack.assets.len(), 2);
    assert_eq!(loaded.world.trimesh_bvhs.len(), 1);
    assert_eq!(loaded.world.navmeshes.len(), 1);
    assert_eq!(loaded.compressed_textures.len(), 1);

    // Partial HTTP Range cache streaming: fetch 64-byte prefix -> exact remaining directory -> ONLY "pillar".
    let mut cache = RangeCachePackSource::new(archive.len() as u64);
    let initial_prefix = 64usize.min(archive.len());
    cache
        .insert_range(0, archive[..initial_prefix].to_vec())
        .unwrap();
    let header = inspect_header_bytes(&cache.read_range(0, MOLDPAK_HEADER_BYTES).unwrap()).unwrap();
    assert_eq!(header.asset_count, 2);
    if let Some(dir_range) =
        plan_directory_range(&cache.read_range(0, initial_prefix).unwrap()).unwrap()
    {
        let dir_start = dir_range.offset as usize;
        cache
            .insert_range(
                dir_range.offset,
                archive[dir_start..dir_start + dir_range.len].to_vec(),
            )
            .unwrap();
    }
    // Adjacent range coalesced into 1 contiguous span.
    assert_eq!(cache.span_count(), 1);

    let index = inspect_index_from_source(&mut cache).unwrap();
    assert!(index.world_physics_nav());
    assert!(index.compressed_textures());

    let missing = plan_missing_asset_ranges(&index, &["pillar"], &cache).unwrap();
    assert_eq!(missing.len(), 1);
    let (off, len) = missing[0];
    cache
        .insert_range(off, archive[off as usize..off as usize + len].to_vec())
        .unwrap();
    assert!(cache.cached_bytes() < archive.len());

    let pillar = MoldPack::load_asset_from_source(&mut cache, &index, "pillar").unwrap();
    assert_eq!(pillar.name, "pillar");
    // Unfetched asset "statue" fails cleanly without reading out-of-cache bytes.
    assert!(MoldPack::load_asset_from_source(&mut cache, &index, "statue").is_err());

    // Evicting pillar reclaims cached bytes.
    let before = cache.cached_bytes();
    cache.evict_range(off, len);
    assert!(cache.cached_bytes() < before);
}

struct TestBitWriter {
    bits: u128,
    pos: u32,
}

impl TestBitWriter {
    fn new() -> Self {
        Self { bits: 0, pos: 0 }
    }

    fn write(&mut self, value: u32, count: u32) {
        let mask = if count == 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        self.bits |= u128::from(value & mask) << self.pos;
        self.pos += count;
    }

    fn finish(self) -> [u8; 16] {
        assert_eq!(self.pos, 128);
        self.bits.to_le_bytes()
    }
}

/// Build a Khronos BC7 Mode 6 block with endpoints `ep0`/`ep1` (exact 8-bit RGBA when even/odd p-bits match).
fn make_bc7_mode6_block(ep0: [u8; 4], ep1: [u8; 4], indices: [u8; 16]) -> [u8; 16] {
    let p0 = ep0[0] & 1;
    let p1 = ep1[0] & 1;
    let mut w = TestBitWriter::new();
    w.write(1 << 6, 7); // Mode 6
    for c in 0..4 {
        w.write(u32::from(ep0[c] >> 1), 7);
        w.write(u32::from(ep1[c] >> 1), 7);
    }
    w.write(u32::from(p0), 1);
    w.write(u32::from(p1), 1);
    w.write(u32::from(indices[0] & 0x7), 3);
    for &idx in &indices[1..] {
        w.write(u32::from(idx & 0xF), 4);
    }
    w.finish()
}

#[test]
fn ktx2_parse_and_cpu_fallback_decode_bc7_all_modes() {
    // 1. Mode 6 smooth translucent RGBA gradient in a full 8x8 -> 1x1 KTX2 BC7 sRGB mip pyramid.
    let ep0 = [20u8, 40, 60, 128];
    let ep1 = [220u8, 180, 140, 254];
    let mut m6_indices = [0u8; 16];
    for (i, dst) in m6_indices.iter_mut().enumerate() {
        *dst = if i == 0 { 0 } else { i as u8 };
    }
    let m6_block = make_bc7_mode6_block(ep0, ep1, m6_indices);
    let bc7_mips = vec![
        m6_block.repeat(4), // 8x8 = 2x2 blocks (64 B)
        m6_block.to_vec(),  // 4x4 = 1x1 block (16 B)
        m6_block.to_vec(),  // 2x2 = 1x1 block (16 B)
        m6_block.to_vec(),  // 1x1 = 1x1 block (16 B)
    ];
    let ktx_srgb = build_test_ktx2(8, 8, VK_FORMAT_BC7_SRGB_BLOCK, &bc7_mips);
    assert!(is_ktx2(&ktx_srgb));
    let parsed = parse_ktx2(&ktx_srgb).unwrap();
    assert_eq!(parsed.format, CompressedTextureFormat::Bc7RgbaUnormSrgb);
    assert!(parsed.format.is_srgb());
    assert_eq!(parsed.format.block_bytes(), 16);
    assert_eq!(parsed.format.vk_format(), VK_FORMAT_BC7_SRGB_BLOCK);
    assert!(parsed.is_block_aligned());
    assert_eq!(parsed.levels.len(), 4);
    assert_eq!(parsed.levels[0].bytes_per_row, 32);
    assert_eq!(parsed.gpu_bytes(), 7 * 16);

    let rgba_m6 = decode_bc7_to_rgba8(4, 4, &m6_block).unwrap();
    assert_eq!(&rgba_m6[0..4], &ep0);
    assert_eq!(&rgba_m6[15 * 4..16 * 4], &ep1);
    // Mid-gradient pixel 7 (weight 30/64) smoothly interpolates between ep0 and ep1.
    let mid_px = &rgba_m6[7 * 4..8 * 4];
    assert!(mid_px[0] > 100 && mid_px[0] < 130);
    assert!(mid_px[3] > 175 && mid_px[3] < 200);

    // 2. Linear BC7 UNORM container check.
    let ktx_unorm = build_test_ktx2(4, 4, VK_FORMAT_BC7_UNORM_BLOCK, &[m6_block.to_vec()]);
    let parsed_unorm = parse_ktx2(&ktx_unorm).unwrap();
    assert_eq!(parsed_unorm.format, CompressedTextureFormat::Bc7RgbaUnorm);
    assert!(!parsed_unorm.format.is_srgb());
    assert_eq!(parsed_unorm.format.vk_format(), VK_FORMAT_BC7_UNORM_BLOCK);

    // 3. Mode 1 (2 subsets, partition 0 splits x < 2 vs x >= 2; anchor1 = 15).
    let mut w1 = TestBitWriter::new();
    w1.write(0b10, 2);
    w1.write(0, 6); // partition 0 (mask 0xCCCC: cols 0..1 subset 0, cols 2..3 subset 1)
    // R0, R1, R2, R3; G0..G3; B0..B3 (6-bit each)
    let m1_rgb = [[60u32, 8, 8], [60, 8, 8], [8, 56, 60], [8, 56, 60]];
    for c in 0..3 {
        for ep in &m1_rgb {
            w1.write(ep[c], 6);
        }
    }
    w1.write(1, 1); // shared p0
    w1.write(0, 1); // shared p1
    for i in 0..16 {
        w1.write(0, if i == 0 || i == 15 { 2 } else { 3 });
    }
    let m1_rgba = decode_bc7_to_rgba8(4, 4, &w1.finish()).unwrap();
    // Pixel (0,0) in subset 0 is reddish; pixel (2,0) in subset 1 is cyanish; opaque alpha.
    assert!(m1_rgba[0] > 230 && m1_rgba[1] < 40 && m1_rgba[3] == 255);
    assert!(m1_rgba[2 * 4] < 40 && m1_rgba[2 * 4 + 1] > 215 && m1_rgba[2 * 4 + 2] > 230);

    // 4. Mode 3 (2 subsets, partition 0, 7-bit RGB + unique P-bits, 2-bit indices).
    let mut w3 = TestBitWriter::new();
    w3.write(0b1000, 4);
    w3.write(0, 6);
    let m3_rgb = [
        [120u32, 10, 10],
        [120, 10, 10],
        [10, 120, 20],
        [10, 120, 20],
    ];
    for c in 0..3 {
        for ep in &m3_rgb {
            w3.write(ep[c], 7);
        }
    }
    for _ in 0..4 {
        w3.write(0, 1);
    }
    for i in 0..16 {
        w3.write(0, if i == 0 || i == 15 { 1 } else { 2 });
    }
    let m3_rgba = decode_bc7_to_rgba8(4, 4, &w3.finish()).unwrap();
    assert_eq!(&m3_rgba[0..4], &[240, 20, 20, 255]);
    assert_eq!(&m3_rgba[2 * 4..3 * 4], &[20, 240, 40, 255]);

    // 5. Mode 4 (rotation=1 swaps R <-> A) & Mode 5 (rotation=2 swaps G <-> A) & Mode 7 (2-subset RGBA).
    let mut w4 = TestBitWriter::new();
    w4.write(0b10000, 5);
    w4.write(1, 2); // swap R and A
    w4.write(0, 1); // idxMode = 0
    for c in [31u32, 0, 16] {
        w4.write(c, 5);
        w4.write(c, 5);
    }
    w4.write(32, 6); // a0 -> becomes R after rotation=1
    w4.write(32, 6);
    for i in 0..16 {
        w4.write(0, if i == 0 { 1 } else { 2 });
    }
    for i in 0..16 {
        w4.write(0, if i == 0 { 2 } else { 3 });
    }
    let m4_rgba = decode_bc7_to_rgba8(4, 4, &w4.finish()).unwrap();
    assert_eq!(m4_rgba[3], 255); // original R=255 swapped into A
    assert!(m4_rgba[0] >= 128 && m4_rgba[0] <= 132); // original A swapped into R

    let mut w5 = TestBitWriter::new();
    w5.write(0b100000, 6);
    w5.write(2, 2); // swap G and A
    for c in [10u32, 127, 20] {
        w5.write(c, 7);
        w5.write(c, 7);
    }
    w5.write(99, 8);
    w5.write(99, 8);
    for i in 0..16 {
        w5.write(0, if i == 0 { 1 } else { 2 });
    }
    for i in 0..16 {
        w5.write(0, if i == 0 { 1 } else { 2 });
    }
    let m5_rgba = decode_bc7_to_rgba8(4, 4, &w5.finish()).unwrap();
    assert_eq!(m5_rgba[1], 99);
    assert_eq!(m5_rgba[3], 255);

    let mut w7 = TestBitWriter::new();
    w7.write(0b10000000, 8);
    w7.write(0, 6);
    for c in 0..4 {
        let v = if c == 3 { 16u32 } else { 31 };
        for _ in 0..4 {
            w7.write(v, 5);
        }
    }
    for _ in 0..4 {
        w7.write(1, 1);
    }
    for i in 0..16 {
        w7.write(0, if i == 0 || i == 15 { 1 } else { 2 });
    }
    let m7_rgba = decode_bc7_to_rgba8(4, 4, &w7.finish()).unwrap();
    assert_eq!(m7_rgba[0], 255);
    assert!(m7_rgba[3] >= 130 && m7_rgba[3] <= 140);

    // 6. Reserved BC7 block (low byte 0x00) decodes cleanly to transparent black.
    let reserved = decode_bc7_to_rgba8(4, 4, &[0u8; 16]).unwrap();
    assert!(
        reserved
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px == [0, 0, 0, 0])
    );
}

#[test]
fn moldpack_clip_events_and_bc7_compressed_texture_roundtrip() {
    let mut asset = sample_asset("knight");
    let events = vec![
        ClipEvent {
            time: 0.0,
            kind: ClipEventKind::FootstepLeft,
            name: "step_l".into(),
            bone: Some("foot_l".into()),
            weight: 1.0,
        },
        ClipEvent {
            time: 0.25,
            kind: ClipEventKind::HitFrame,
            name: "slash_impact".into(),
            bone: Some("hand_r".into()),
            weight: 1.0,
        },
        ClipEvent {
            time: 0.5,
            kind: ClipEventKind::FootstepRight,
            name: "step_r".into(),
            bone: Some("foot_r".into()),
            weight: 1.0,
        },
        ClipEvent {
            time: 0.75,
            kind: ClipEventKind::VfxTrigger,
            name: "blade_spark".into(),
            bone: Some("hand_r".into()),
            weight: 0.85,
        },
        ClipEvent {
            time: 0.9,
            kind: ClipEventKind::SoundCue,
            name: "armor_clank".into(),
            bone: None,
            weight: 0.7,
        },
        ClipEvent {
            time: 1.0,
            kind: ClipEventKind::Custom("combo_window".into()),
            name: "chain_open".into(),
            bone: None,
            weight: 1.0,
        },
    ];
    let clip = Clip {
        name: "sword_slash".into(),
        keys: vec![
            PoseKey {
                time: 0.0,
                pose: Pose::default(),
            },
            PoseKey {
                time: 1.0,
                pose: Pose::default(),
            },
        ],
        events: events.clone(),
    };
    asset.skin = Some(PackSkin {
        bones: vec![PackBone {
            index: 0,
            name: "root".into(),
            parent: None,
            rest_translation: [0.0, 0.0, 0.0],
            rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            inverse_bind_matrix: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        }],
        joints: vec![[0, 0, 0, 0]; 3],
        weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
        morph_targets: Vec::new(),
        clips: vec![clip],
        ragdoll_capsules: Vec::new(),
        sockets: Vec::new(),
    });

    let bc7_block = make_bc7_mode6_block([220, 180, 120, 255], [220, 180, 120, 255], [0; 16]);
    let ktx_bc7 = build_test_ktx2(4, 4, VK_FORMAT_BC7_SRGB_BLOCK, &[bc7_block.to_vec()]);
    let compressed = vec![PackCompressedTexture {
        asset_name: "knight".into(),
        uri: "knight_albedo.png".into(),
        format: PackTextureFormat::Ktx2Bc7Srgb,
        width: 4,
        height: 4,
        mip_levels: 1,
        ktx2_bytes: ktx_bc7,
    }];

    let pack = MoldPack {
        assets: vec![asset],
        scenes: Vec::new(),
    };
    let archive = pack
        .to_bytes_with_extensions(&WorldPhysicsNav::default(), &compressed)
        .unwrap();

    let header = inspect_header_bytes(&archive[..MOLDPAK_HEADER_BYTES]).unwrap();
    assert_ne!(header.flags & MOLDPAK_FLAG_CLIP_EVENTS, 0);
    assert_ne!(header.flags & MOLDPAK_FLAG_COMPRESSED_TEXTURES, 0);

    let loaded = load_moldpack_bytes(&archive).unwrap();
    assert_eq!(loaded.compressed_textures.len(), 1);
    assert_eq!(
        loaded.compressed_textures[0].format,
        PackTextureFormat::Ktx2Bc7Srgb
    );
    let skin = loaded.pack.assets[0].skin.as_ref().unwrap();
    assert_eq!(skin.clips.len(), 1);
    assert_eq!(skin.clips[0].events, events);

    // Verify CharacterAnimator fires all 6 ClipEvents deterministically on advance.
    let mut anim = CharacterAnimator::from_pack_skin(skin.clone()).unwrap();
    anim.play_clip("sword_slash", false).unwrap();
    let mut fired = Vec::new();
    anim.take_fired_events(&mut fired);
    for _ in 0..4 {
        anim.tick(0.25);
        anim.take_fired_events(&mut fired);
    }
    let fired_names: Vec<&str> = fired.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        fired_names,
        vec![
            "step_l",
            "slash_impact",
            "step_r",
            "blade_spark",
            "armor_clank",
            "chain_open"
        ]
    );
}

fn pack_etc2_test_selectors(row_major_sel: &[u8; 16]) -> u32 {
    let mut lo = 0u32;
    for y in 0..4usize {
        for x in 0..4usize {
            let sel = u32::from(row_major_sel[y * 4 + x] & 0x3);
            let col_idx = x * 4 + y;
            lo |= (sel & 1) << col_idx;
            lo |= ((sel >> 1) & 1) << (col_idx + 16);
        }
    }
    lo
}

fn force_etc2_5bit_overflow(low2_base: u32, low2_delta: u32) -> (u32, u32) {
    let lb = low2_base & 0x3;
    let ld = low2_delta & 0x3;
    if lb + ld >= 4 && ld > 0 {
        (7, 0)
    } else {
        (0, 1)
    }
}

#[test]
fn ktx2_parse_and_cpu_fallback_decode_etc2_all_modes() {
    // 1. Individual mode (diff = 0, flip = 0: left half vs right half) + full 8x8 -> 1x1 KTX2 sRGB pyramid.
    let ind_hi: u32 = (0xEu32 << 28) // R1 = 14 -> 238
        | (0x2u32 << 24) // R2 = 2 -> 34
        | (0x4u32 << 20) // G1 = 4 -> 68
        | (0xCu32 << 16) // G2 = 12 -> 204
        | (0x2u32 << 12) // B1 = 2 -> 34
        | (0xEu32 << 8) // B2 = 14 -> 238
        | (1u32 << 5) // t1 = 1 (+5/+17/-5/-17)
        | (2u32 << 2); // t2 = 2 (+9/+29/-9/-29), diff = 0, flip = 0
    let mut ind_sels = [0u8; 16];
    ind_sels[0] = 0; // (0,0) left -> +5
    ind_sels[1] = 2; // (1,0) left -> -5
    ind_sels[2] = 1; // (2,0) right -> +29
    ind_sels[3] = 3; // (3,0) right -> -29
    let ind_block =
        ((u64::from(ind_hi) << 32) | u64::from(pack_etc2_test_selectors(&ind_sels))).to_be_bytes();

    let etc2_mips = vec![
        ind_block.repeat(4), // 8x8 = 2x2 blocks (32 B)
        ind_block.to_vec(),  // 4x4 = 1x1 block (8 B)
        ind_block.to_vec(),  // 2x2 = 1x1 block (8 B)
        ind_block.to_vec(),  // 1x1 = 1x1 block (8 B)
    ];
    let ktx_srgb = build_test_ktx2(8, 8, VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK, &etc2_mips);
    assert!(is_ktx2(&ktx_srgb));
    let parsed = parse_ktx2(&ktx_srgb).unwrap();
    assert_eq!(parsed.format, CompressedTextureFormat::Etc2Rgb8UnormSrgb);
    assert!(parsed.format.is_srgb());
    assert!(parsed.format.is_etc2());
    assert!(!parsed.format.is_bc());
    assert!(parsed.format.supported_by_gpu(false, true));
    assert!(!parsed.format.supported_by_gpu(true, false));
    assert_eq!(parsed.format.block_bytes(), 8);
    assert_eq!(parsed.format.vk_format(), VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK);
    assert!(parsed.is_block_aligned());
    assert_eq!(parsed.levels.len(), 4);
    assert_eq!(parsed.levels[0].bytes_per_row, 16);
    assert_eq!(parsed.gpu_bytes(), 7 * 8);

    let rgba_ind = decode_ktx2_mip_to_rgba8(parsed.format, &parsed.levels[1]).unwrap();
    assert_eq!(&rgba_ind[0..4], &[243, 73, 39, 255]); // (238,68,34) + 5
    assert_eq!(&rgba_ind[4..8], &[233, 63, 29, 255]); // (238,68,34) - 5
    assert_eq!(&rgba_ind[8..12], &[63, 233, 255, 255]); // (34,204,238) + 29 (clamped B)
    assert_eq!(&rgba_ind[12..16], &[5, 175, 209, 255]); // (34,204,238) - 29

    // 2. Differential mode (diff = 1, flip = 1: top 2 rows vs bottom 2 rows).
    // R1=16 (132), dR=+2 -> R2=18 (148); G1=10 (82), dG=-2 -> G2=8 (66); B1=20 (165), dB=+1 -> B2=21 (173).
    let diff_hi: u32 = (16u32 << 27)
        | (2u32 << 24)
        | (10u32 << 19)
        | (6u32 << 16) // -2 in 3-bit two's complement = 0b110 = 6
        | (20u32 << 11)
        | (1u32 << 8)
        // t1 = 0 (+2/+8/-2/-8), t2 = 0
        | (1u32 << 1) // diff = 1
        | 1u32; // flip = 1
    let mut diff_sels = [0u8; 16];
    diff_sels[0] = 1; // (0,0) top -> +8
    diff_sels[8] = 2; // (0,2) bottom -> -2
    let diff_block = ((u64::from(diff_hi) << 32) | u64::from(pack_etc2_test_selectors(&diff_sels)))
        .to_be_bytes();
    let ktx_unorm = build_test_ktx2(
        4,
        4,
        VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK,
        &[diff_block.to_vec()],
    );
    let parsed_unorm = parse_ktx2(&ktx_unorm).unwrap();
    assert_eq!(parsed_unorm.format, CompressedTextureFormat::Etc2Rgb8Unorm);
    assert!(!parsed_unorm.format.is_srgb());
    assert_eq!(
        parsed_unorm.format.vk_format(),
        VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK
    );
    let rgba_diff = decode_etc2_to_rgba8(4, 4, &diff_block).unwrap();
    assert_eq!(&rgba_diff[0..4], &[140, 90, 173, 255]); // (132,82,165) + 8
    assert_eq!(&rgba_diff[8 * 4..9 * 4], &[146, 64, 171, 255]); // (148,66,173) - 2

    // 3. T-mode (red overflow, diff = 1): c0 = 4-bit (15,0,0)->(255,0,0), c1 = (4,8,12)->(68,136,204), dist_idx=3 (d=16).
    let r1a = 3u64;
    let r1b = 3u64;
    let (top3_r, dr_sign) = force_etc2_5bit_overflow(r1a as u32, r1b as u32);
    let t_sels = [0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3];
    let t_word: u64 = (u64::from(top3_r) << 61)
        | (r1a << 59)
        | (u64::from(dr_sign) << 58)
        | (r1b << 56)
        // g1 = 0, b1 = 0
        | (4u64 << 44) // r2 = 4 -> 68
        | (8u64 << 40) // g2 = 8 -> 136
        | (12u64 << 36) // b2 = 12 -> 204
        | (1u64 << 34) // da = 1
        | (1u64 << 33) // diff = 1
        | (1u64 << 32) // db = 1 -> (da<<1)|db = 3 -> d = 16
        | u64::from(pack_etc2_test_selectors(&t_sels));
    let rgba_t = decode_etc2_to_rgba8(4, 4, &t_word.to_be_bytes()).unwrap();
    assert_eq!(&rgba_t[0..4], &[255, 0, 0, 255]); // pal[0] = c0
    assert_eq!(&rgba_t[4..8], &[84, 152, 220, 255]); // pal[1] = c1 + 16
    assert_eq!(&rgba_t[8..12], &[68, 136, 204, 255]); // pal[2] = c1
    assert_eq!(&rgba_t[12..16], &[52, 120, 188, 255]); // pal[3] = c1 - 16

    // 4. H-mode (no red overflow, green overflow, diff = 1):
    // c0 = 4-bit (10,6,2)->(170,102,34), c1 = (4,12,8)->(68,204,136), val1(0xA62) >= val2(0x4C8) -> dc=1.
    // Choose da=0, db=1 -> dist_idx = (0<<2)|(1<<1)|1 = 3 -> d = 16.
    let (r1_4, g1_4, b1_4) = (10u64, 6u64, 2u64);
    let (r2_4, g2_4, b2_4) = (4u64, 12u64, 8u64);
    let g1a = (g1_4 >> 1) & 0x7;
    let g1b = g1_4 & 0x1;
    let b1a = (b1_4 >> 3) & 0x1;
    let b1b = b1_4 & 0x7;
    // Ensure r_hi(5b) + dr(3b) in 0..=31: r_hi = (b63<<4)|r1_4, dr = g1a(3b) -> g1a=3 (+3), b63=0 -> 10+3=13 ok.
    // Trigger green overflow: g_hi = (top3_g<<2)|(g1b<<1)|b1a, dg = (dg_sign<<2)|(b1b>>1).
    let (top3_g, dg_sign) =
        force_etc2_5bit_overflow(((g1b << 1) | b1a) as u32, ((b1b >> 1) & 0x3) as u32);
    let h_sels = [0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3];
    let h_word: u64 = (r1_4 << 59)
        | (g1a << 56)
        | (u64::from(top3_g) << 53)
        | (g1b << 52)
        | (b1a << 51)
        | (u64::from(dg_sign) << 50)
        | (b1b << 47)
        | (r2_4 << 43)
        | (g2_4 << 39)
        | (b2_4 << 35)
        // da = 0
        | (1u64 << 33) // diff = 1
        | (1u64 << 32) // db = 1
        | u64::from(pack_etc2_test_selectors(&h_sels));
    let rgba_h = decode_etc2_to_rgba8(4, 4, &h_word.to_be_bytes()).unwrap();
    assert_eq!(&rgba_h[0..4], &[186, 118, 50, 255]); // c0 + 16
    assert_eq!(&rgba_h[4..8], &[154, 86, 18, 255]); // c0 - 16
    assert_eq!(&rgba_h[8..12], &[84, 220, 152, 255]); // c1 + 16
    assert_eq!(&rgba_h[12..16], &[52, 188, 120, 255]); // c1 - 16

    // 5. Planar mode (blue overflow, diff = 1): O=(0,0,0), H=(63,0,0)->(255,0,0), V=(0,127,63)->(0,255,255).
    let (ro, go, bo) = (0u64, 0u64, 0u64);
    let (rh, gh, bh) = (63u64, 0u64, 0u64);
    let (rv, gv, bv) = (0u64, 127u64, 63u64);
    let (top3_b, b42) = force_etc2_5bit_overflow(0, 0);
    let planar_word: u64 = (ro << 57)
        | ((go >> 6) << 56)
        | ((go & 0x3F) << 49)
        | ((bo >> 5) << 48)
        | (u64::from(top3_b) << 45)
        | (((bo >> 3) & 0x3) << 43)
        | (u64::from(b42) << 42)
        | ((bo & 0x7) << 39)
        | ((rh >> 1) << 34)
        | (1u64 << 33) // diff = 1
        | ((rh & 1) << 32)
        | (gh << 25)
        | (bh << 19)
        | (rv << 13)
        | (gv << 6)
        | bv;
    let rgba_p = decode_etc2_to_rgba8(4, 4, &planar_word.to_be_bytes()).unwrap();
    // (0,0) => O = (0,0,0,255)
    assert_eq!(&rgba_p[0..4], &[0, 0, 0, 255]);
    // (3,0) => (3*255 + 2) >> 2 = 191
    assert_eq!(&rgba_p[3 * 4..4 * 4], &[191, 0, 0, 255]);
    // (0,3) => (0, 191, 191, 255)
    assert_eq!(&rgba_p[12 * 4..13 * 4], &[0, 191, 191, 255]);
    // (3,3) => (191, 191, 191, 255)
    assert_eq!(&rgba_p[15 * 4..16 * 4], &[191, 191, 191, 255]);

    // 6. Non-block-aligned (3x2) clip verification.
    let rgba_clip = decode_etc2_to_rgba8(3, 2, &planar_word.to_be_bytes()).unwrap();
    assert_eq!(rgba_clip.len(), 3 * 2 * 4);
    assert_eq!(&rgba_clip[0..4], &[0, 0, 0, 255]);
}

#[test]
fn moldpack_etc2_compressed_texture_roundtrip() {
    let ind_block = ((0xCC88_4400u64) << 32).to_be_bytes();
    let ktx_srgb = build_test_ktx2(
        4,
        4,
        VK_FORMAT_ETC2_R8G8B8_SRGB_BLOCK,
        &[ind_block.to_vec()],
    );
    let ktx_unorm = build_test_ktx2(
        4,
        4,
        VK_FORMAT_ETC2_R8G8B8_UNORM_BLOCK,
        &[ind_block.to_vec()],
    );
    let compressed = vec![
        PackCompressedTexture {
            asset_name: "mobile_prop".into(),
            uri: "albedo.png".into(),
            format: PackTextureFormat::Ktx2Etc2Srgb,
            width: 4,
            height: 4,
            mip_levels: 1,
            ktx2_bytes: ktx_srgb,
        },
        PackCompressedTexture {
            asset_name: "mobile_prop".into(),
            uri: "mr.png".into(),
            format: PackTextureFormat::Ktx2Etc2Unorm,
            width: 4,
            height: 4,
            mip_levels: 1,
            ktx2_bytes: ktx_unorm,
        },
    ];
    let pack = MoldPack {
        assets: vec![sample_asset("mobile_prop")],
        scenes: Vec::new(),
    };
    let archive = pack
        .to_bytes_with_extensions(&WorldPhysicsNav::default(), &compressed)
        .unwrap();

    let loaded = load_moldpack_bytes(&archive).unwrap();
    assert_eq!(loaded.compressed_textures.len(), 2);
    assert_eq!(
        loaded.compressed_textures[0].format,
        PackTextureFormat::Ktx2Etc2Srgb
    );
    assert_eq!(
        loaded.compressed_textures[1].format,
        PackTextureFormat::Ktx2Etc2Unorm
    );
    let parsed_srgb = parse_ktx2(&loaded.compressed_textures[0].ktx2_bytes).unwrap();
    let parsed_unorm = parse_ktx2(&loaded.compressed_textures[1].ktx2_bytes).unwrap();
    assert_eq!(
        parsed_srgb.format,
        CompressedTextureFormat::Etc2Rgb8UnormSrgb
    );
    assert_eq!(parsed_unorm.format, CompressedTextureFormat::Etc2Rgb8Unorm);
}

#[test]
fn moldpack_wind_params_lod_selector_and_material_classifiers() {
    use engine_assets::moldpack::{
        AlphaMode, MoldPackLodSelector, MoldPackWindParams, pack_asset_is_foliage_wind,
        pack_material_is_splatmap,
    };

    let wind = MoldPackWindParams {
        time_sec: 1.5,
        strength: 0.75,
        direction_xz: [3.0, 4.0],
    };
    let u = wind.to_uniform_vec4();
    assert_eq!(u[0], 1.5);
    assert_eq!(u[1], 0.75);
    assert!((u[2] - 0.6).abs() < 1e-6);
    assert!((u[3] - 0.8).abs() < 1e-6);

    let sel = MoldPackLodSelector::default();
    assert_eq!(sel.select_lod_index(3.0, 2.0, 3), 0); // ratio 0.66 >= 0.18 -> LOD0
    assert_eq!(sel.select_lod_index(16.0, 2.0, 3), 1); // ratio 0.125 in [0.06, 0.18) -> LOD1
    assert_eq!(sel.select_lod_index(60.0, 2.0, 3), 2); // ratio 0.033 < 0.06 -> LOD2 Impostor
    assert_eq!(sel.select_lod_index(100.0, 2.0, 1), 0);
    // Hysteresis keeps current LOD0 right inside deadband around 0.18 (ratio = 0.172).
    assert_eq!(sel.select_lod_index_with_hysteresis(11.6, 2.0, 3, 0), 0);
    assert_eq!(sel.select_lod_index_with_hysteresis(16.0, 2.0, 3, 0), 1);

    // Foliage wind classifier distinguishes wind-gradient botanical assets from flat RGB tints.
    let wind_grad = [[0.0, 0.0, 0.1, 0.4], [0.85, 0.6, 0.5, 0.9]];
    let flat_red = [[0.95, 0.05, 0.05, 1.0]; 4];
    assert!(pack_asset_is_foliage_wind(
        "pine_tree_0",
        Some("leaf_cards"),
        Some(&AlphaMode::Mask),
        &wind_grad,
        false
    ));
    assert!(pack_asset_is_foliage_wind(
        "custom_prop",
        None,
        None,
        &wind_grad,
        false
    ));
    assert!(!pack_asset_is_foliage_wind(
        "socket_sword",
        Some("sword_steel"),
        None,
        &flat_red,
        false
    ));
    assert!(!pack_asset_is_foliage_wind(
        "hero_pine_costume",
        None,
        None,
        &wind_grad,
        true
    ));

    assert!(pack_material_is_splatmap(Some(
        "ribstone_reach_terrain_splatmap.png"
    )));
    assert!(pack_material_is_splatmap(Some("zone_splatmap.ktx2")));
    assert!(!pack_material_is_splatmap(Some("albedo_stone.png")));
    assert!(!pack_material_is_splatmap(None));
}
