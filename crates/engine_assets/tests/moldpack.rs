use engine_assets::moldpack::{
    CompressedTextureFormat, KTX2_IDENTIFIER, MOLDPAK_HEADER_BYTES, MoldPack, NO_NEIGHBOR, NavMesh,
    NavPoly, PackAsset, PackCompressedTexture, PackMaterial, PackMesh, PackScene,
    PackSceneInstance, PackSource, PackSubMesh, PackTextureFormat, RangeCachePackSource,
    TrimeshBvh, VK_FORMAT_BC1_RGB_SRGB_BLOCK, VK_FORMAT_BC1_RGB_UNORM_BLOCK,
    VK_FORMAT_BC4_UNORM_BLOCK, VK_FORMAT_BC5_UNORM_BLOCK, WorldPhysicsNav, decode_bc1_to_rgba8,
    decode_bc4_to_rgba8, decode_bc5_to_rgba8, inspect_header_bytes, inspect_index_from_source,
    is_ktx2, load_moldpack_bytes, parse_ktx2, plan_directory_range, plan_missing_asset_ranges,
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
    assert!(rgba.chunks_exact(4).all(|px| px == [255, 255, 255, 255]));

    // BC1 3-color + transparent punch-through mode (c0 <= c1, code 3 -> [0,0,0,0])
    let mut bc1_alpha = [0u8; 8];
    bc1_alpha[0..2].copy_from_slice(&0x0000u16.to_le_bytes());
    bc1_alpha[2..4].copy_from_slice(&0xFFFFu16.to_le_bytes());
    bc1_alpha[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes()); // all index 3
    let alpha_rgba = decode_bc1_to_rgba8(4, 4, &bc1_alpha).unwrap();
    assert!(alpha_rgba.chunks_exact(4).all(|px| px == [0, 0, 0, 0]));

    // BC4 single-channel AO (r0 = 200, r1 = 100, all indices = 0 -> [200, 200, 200, 255])
    let bc4_block = [200u8, 100, 0, 0, 0, 0, 0, 0];
    let ktx_bc4 = build_test_ktx2(4, 4, VK_FORMAT_BC4_UNORM_BLOCK, &[bc4_block.to_vec()]);
    let parsed_bc4 = parse_ktx2(&ktx_bc4).unwrap();
    assert_eq!(parsed_bc4.format, CompressedTextureFormat::Bc4RUnorm);
    let rgba_bc4 = decode_bc4_to_rgba8(4, 4, &parsed_bc4.levels[0].data).unwrap();
    assert!(
        rgba_bc4
            .chunks_exact(4)
            .all(|px| px == [200, 200, 200, 255])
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
            .chunks_exact(4)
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
