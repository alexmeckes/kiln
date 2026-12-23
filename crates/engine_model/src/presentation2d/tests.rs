use super::interpolation::{interpolate_batch_instances_into, interpolate_instance};
use super::*;
use crate::ComponentRegistry;

#[test]
fn rejects_invalid_atlas_and_sprite_contracts() {
    let mut sprite = Sprite {
        texture: "a".repeat(64),
        ..Default::default()
    };
    assert!(sprite.validate().is_ok());
    sprite.uv_rect = [0.75, 0., 0.5, 1.];
    assert!(sprite.validate().is_err());
    let mut map = Tilemap {
        texture: "b".repeat(64),
        atlas_columns: 2,
        columns: 2,
        tiles: vec![Some(0), None, Some(1), Some(0)],
        ..Default::default()
    };
    assert!(map.validate().is_ok());
    map.tiles[0] = Some(2);
    assert!(map.validate().is_err());
    map.tiles = vec![None; 3];
    assert!(map.validate().is_err());
}

#[test]
fn pixel_sprite_fields_default_to_todays_bytes_and_validate() {
    let mut sprite = Sprite {
        texture: "a".repeat(64),
        ..Default::default()
    };
    // Main's serialization before the pixel fields existed.
    let today = format!(
        r#"{{"texture":"{}","size":[1.0,1.0],"anchor":[0.5,0.5],"uv_rect":[0.0,0.0,1.0,1.0],"flip_x":false,"flip_y":false,"tint":[1.0,1.0,1.0,1.0],"layer":0,"filter":"nearest"}}"#,
        "a".repeat(64)
    );
    assert_eq!(serde_json::to_string(&sprite).unwrap(), today);
    assert_eq!(serde_json::from_str::<Sprite>(&today).unwrap(), sprite);
    assert!(!sprite.is_pixel_sprite());

    let authored = serde_json::json!({
        "texture": "a".repeat(64), "orientation": "camera_plane", "pixel_scale": true,
        "depth": "pivot", "alpha": "cutout", "outline_ids": false
    });
    let parsed: Sprite = serde_json::from_value(authored.clone()).unwrap();
    assert_eq!(parsed.orientation, SpriteOrientation::CameraPlane);
    assert_eq!(parsed.depth, SpriteDepth::Pivot);
    assert_eq!(parsed.alpha, SpriteAlpha::Cutout);
    assert!(parsed.pixel_scale && !parsed.outline_ids && parsed.is_pixel_sprite());
    assert!(parsed.validate().is_ok());
    let round: serde_json::Value = serde_json::to_value(&parsed).unwrap();
    for key in [
        "orientation",
        "pixel_scale",
        "depth",
        "alpha",
        "outline_ids",
    ] {
        assert_eq!(round[key], authored[key], "{key}");
    }

    for field in ["orientation", "depth", "alpha"] {
        let mut bad = authored.clone();
        bad[field] = "sideways".into();
        assert!(serde_json::from_value::<Sprite>(bad).is_err(), "{field}");
    }
    sprite.pixel_scale = true;
    assert!(sprite.validate().is_ok());
    sprite.filter = "linear".into();
    assert_eq!(
        sprite.validate(),
        Err("pixel sprites need nearest filtering".into())
    );
}

#[test]
fn camera_plane_sprite_rejects_a_2d_light_receiver() {
    let scene = |orientation: &str| -> crate::Scene {
        serde_json::from_value(serde_json::json!({
            "schema_version": 1, "id": "e9000000-0000-4000-8000-000000000000", "label": "x",
            "entities": {"e9000000-0000-4000-8000-000000000001": {
                "label": "s", "parent": null, "components": {
                    "engine.transform3d@1": {"translation": [0,0,0], "rotation": [0,0,0,1], "scale": [1,1,1]},
                    "engine.sprite@1": {"texture": "a".repeat(64), "orientation": orientation},
                    "engine.light2d_receiver@1": {}
                }}}
        }))
        .unwrap()
    };
    let codes = |scene: &crate::Scene| -> Vec<String> {
        scene.validate().into_iter().map(|d| d.code).collect()
    };
    assert!(codes(&scene("camera_plane")).contains(&"sprite_camera_plane_light".to_string()));
    assert!(!codes(&scene("xy")).contains(&"sprite_camera_plane_light".to_string()));
}

fn built_in_2d_registry() -> ComponentRegistry {
    let mut registry = ComponentRegistry::new();
    register(&mut registry);
    registry
}

fn sample_sprite_json() -> serde_json::Value {
    serde_json::json!({
        "texture": "a".repeat(64),
        "size": [1.0, 1.0],
        "anchor": [0.5, 0.5],
        "uv_rect": [0.0, 0.0, 1.0, 1.0],
        "tint": [1.0, 1.0, 1.0, 1.0],
        "layer": 0,
        "filter": "nearest"
    })
}

#[test]
fn sprite_blend_defaults_omitted_and_additive_roundtrips() {
    let sprite = Sprite {
        texture: "a".repeat(64),
        ..Default::default()
    };
    let encoded = serde_json::to_value(&sprite).unwrap();
    assert!(encoded.get("blend").is_none());

    let additive = Sprite {
        texture: "a".repeat(64),
        blend: SpriteBlend::Additive,
        ..Default::default()
    };
    let encoded_add = serde_json::to_value(&additive).unwrap();
    assert_eq!(
        encoded_add.get("blend"),
        Some(&serde_json::json!("additive"))
    );
    let decoded: Sprite = serde_json::from_value(encoded_add.clone()).unwrap();
    assert_eq!(decoded.blend, SpriteBlend::Additive);

    let registry = built_in_2d_registry();
    assert!(
        registry
            .validate_component("engine.sprite@1", &encoded_add)
            .is_empty()
    );

    let mut bad = sample_sprite_json();
    bad["blend"] = serde_json::json!("multiply");
    assert!(
        !registry
            .validate_component("engine.sprite@1", &bad)
            .is_empty()
    );
}

#[test]
fn hdr_linear_tint_bounds_on_sprite_tilemap_and_batch_instance() {
    let registry = built_in_2d_registry();

    let mut hdr = sample_sprite_json();
    hdr["tint"] = serde_json::json!([2.5, 16.0, 0.0, 1.0]);
    assert!(
        registry
            .validate_component("engine.sprite@1", &hdr)
            .is_empty()
    );

    hdr["tint"] = serde_json::json!([16.1, 1.0, 1.0, 1.0]);
    assert!(
        !registry
            .validate_component("engine.sprite@1", &hdr)
            .is_empty()
    );

    hdr["tint"] = serde_json::json!([1.0, 1.0, 1.0, 1.05]);
    assert!(
        !registry
            .validate_component("engine.sprite@1", &hdr)
            .is_empty()
    );

    let mut tilemap = serde_json::json!({
        "texture": "b".repeat(64),
        "columns": 1,
        "tile_size": [1.0, 1.0],
        "atlas_columns": 1,
        "atlas_rows": 1,
        "tiles": [0],
        "tint": [4.0, 2.0, 0.5, 0.8]
    });
    assert!(
        registry
            .validate_component("engine.tilemap@1", &tilemap)
            .is_empty()
    );
    tilemap["tint"] = serde_json::json!([4.0, 2.0, 0.5, 1.5]);
    assert!(
        !registry
            .validate_component("engine.tilemap@1", &tilemap)
            .is_empty()
    );

    let mut inst = SpriteInstance2d {
        tint: [3.5, 1.0, 0.25, 0.9],
        ..Default::default()
    };
    assert!(inst.validate().is_ok());
    inst.tint = [17.0, 1.0, 1.0, 1.0];
    assert!(inst.validate().is_err());
}

#[test]
fn camera2d_offset_omitted_at_zero_and_bounded() {
    let default_cam = Camera2d {
        height: 10.0,
        minimum_width: 0.0,
        viewport_insets: [0.0; 4],
        offset: [0.0; 2],
    };
    let encoded = serde_json::to_value(&default_cam).unwrap();
    assert!(encoded.get("offset").is_none());

    let registry = built_in_2d_registry();
    let shifted = serde_json::json!({
        "height": 10.0,
        "offset": [1.5, -2.25]
    });
    assert!(
        registry
            .validate_component("engine.camera2d@1", &shifted)
            .is_empty()
    );
    let decoded: Camera2d = serde_json::from_value(shifted).unwrap();
    assert_eq!(decoded.offset, [1.5, -2.25]);

    let out_of_bounds = serde_json::json!({
        "height": 10.0,
        "offset": [4001.0, 0.0]
    });
    assert!(
        !registry
            .validate_component("engine.camera2d@1", &out_of_bounds)
            .is_empty()
    );
}

#[test]
fn sprite_batches_support_over_entity_cap_and_interpolate_by_id_and_position() {
    let mut prev_instances = Vec::with_capacity(5000);
    let mut curr_instances = Vec::with_capacity(5000);
    for i in 0..5000u32 {
        let id = i + 1;
        prev_instances.push(SpriteInstance2d {
            id,
            position: [i as f32, 0.0, 0.0],
            rotation: 3.0,
            ..Default::default()
        });
        curr_instances.push(SpriteInstance2d {
            id,
            position: [i as f32 + 2.0, 4.0, 1.0],
            rotation: -3.0,
            ..Default::default()
        });
    }
    // Reverse order in current to verify ID matching rather than positional matching.
    curr_instances.reverse();
    // Add a newly spawned instance (id 9999) that must snap to current.
    curr_instances.push(SpriteInstance2d {
        id: 9999,
        position: [42.0, -7.0, 0.5],
        rotation: 0.25,
        ..Default::default()
    });

    let prev = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: "b".repeat(64),
            blend: SpriteBlend::Additive,
            instances: prev_instances,
            ..Default::default()
        }],
    };
    let curr = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: "b".repeat(64),
            blend: SpriteBlend::Additive,
            instances: curr_instances,
            ..Default::default()
        }],
    };
    assert_eq!(curr.total_instances(), 5001);
    assert!(curr.validate().is_ok());

    let mid = interpolate_sprite_batches(&prev, &curr, 0.5).unwrap();
    assert_eq!(mid.batches.len(), 1);
    assert_eq!(mid.batches[0].instances.len(), 5001);
    // First element in reversed curr is id 5000 (i = 4999)
    let first = &mid.batches[0].instances[0];
    assert_eq!(first.id, 5000);
    assert!((first.position[0] - 5000.0).abs() < 1e-4);
    assert!((first.position[1] - 2.0).abs() < 1e-4);
    assert!((first.position[2] - 0.5).abs() < 1e-4);
    // Shortest arc from 3.0 to -3.0 crosses +PI (~3.14159)
    assert!((first.rotation - std::f32::consts::PI).abs() < 1e-4);
    // Newly spawned instance snaps directly to current
    let spawned = mid.batches[0].instances.last().unwrap();
    assert_eq!(spawned.id, 9999);
    assert_eq!(spawned.position, [42.0, -7.0, 0.5]);

    // Exceeding MAX_2D_QUADS is rejected.
    let too_many = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: "b".repeat(64),
            instances: vec![SpriteInstance2d::default(); MAX_2D_QUADS + 1],
            ..Default::default()
        }],
    };
    assert!(too_many.validate().is_err());
}

#[test]
fn sprite_batches_builders_reuse_matching_batches_and_retain_capacity() {
    let tex_a = "a".repeat(64);
    let tex_b = "b".repeat(64);
    let mut batches = SpriteBatches2d::default();
    batches.push_instance(
        &tex_a,
        "nearest",
        0,
        SpriteBlend::Alpha,
        SpriteInstance2d {
            id: 1,
            ..Default::default()
        },
    );
    batches.push_instance(
        &tex_a,
        "nearest",
        0,
        SpriteBlend::Alpha,
        SpriteInstance2d {
            id: 2,
            ..Default::default()
        },
    );
    batches.push_instance(
        &tex_b,
        "linear",
        2,
        SpriteBlend::Additive,
        SpriteInstance2d {
            id: 3,
            ..Default::default()
        },
    );
    assert_eq!(batches.batches.len(), 2);
    assert_eq!(batches.total_instances(), 3);
    assert_eq!(
        batches
            .batch_mut(&tex_a, "nearest", 0, SpriteBlend::Alpha)
            .instances
            .len(),
        2
    );

    batches.retain_instances(|inst| inst.id % 2 == 1);
    assert_eq!(batches.total_instances(), 2);
    assert_eq!(batches.batches[0].instances.len(), 1);
    assert_eq!(batches.batches[0].instances[0].id, 1);
    assert_eq!(batches.batches[1].instances.len(), 1);
    assert_eq!(batches.batches[1].instances[0].id, 3);

    let cap0 = batches.batches[0].instances.capacity();
    batches.clear_instances();
    assert_eq!(batches.batches.len(), 2);
    assert_eq!(batches.total_instances(), 0);
    assert_eq!(batches.batches[0].instances.capacity(), cap0);
    assert!(batches.validate().is_ok());
}

#[test]
fn interpolate_sprite_batches_fast_paths_match_fallback_and_reuse_capacity() {
    let tex = "a".repeat(64);

    // 1. Fast path A: strictly ascending 1:1 IDs + buffer reuse via validated_into.
    let prev_a = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex.clone(),
            instances: (1..=64u32)
                .map(|id| SpriteInstance2d {
                    id,
                    position: [id as f32, 0.0, 0.0],
                    rotation: 0.2,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }],
    };
    let curr_a = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex.clone(),
            instances: (1..=64u32)
                .map(|id| SpriteInstance2d {
                    id,
                    position: [id as f32 + 4.0, 2.0, 0.0],
                    rotation: 0.6,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }],
    };
    let mut scratch = SpriteBatches2d::default();
    interpolate_sprite_batches_validated_into(&prev_a, &curr_a, 0.5, &mut scratch).unwrap();
    let expected_a = interpolate_sprite_batches(&prev_a, &curr_a, 0.5).unwrap();
    assert_eq!(scratch, expected_a);
    assert!((scratch.batches[0].instances[0].position[0] - 3.0).abs() < 1e-5);
    assert!((scratch.batches[0].instances[0].rotation - 0.4).abs() < 1e-5);

    let ptr_before = scratch.batches[0].instances.as_ptr();
    let cap_before = scratch.batches[0].instances.capacity();
    interpolate_sprite_batches_validated_into(&prev_a, &curr_a, 0.25, &mut scratch).unwrap();
    assert_eq!(scratch.batches[0].instances.as_ptr(), ptr_before);
    assert_eq!(scratch.batches[0].instances.capacity(), cap_before);
    assert!((scratch.batches[0].instances[0].position[0] - 2.0).abs() < 1e-5);

    // 2. Fast path B: two-pointer merge with despawned ID (2) and newly spawned ID (4).
    let prev_b = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex.clone(),
            instances: vec![
                SpriteInstance2d {
                    id: 1,
                    position: [0.0, 0.0, 0.0],
                    rotation: 3.0,
                    ..Default::default()
                },
                SpriteInstance2d {
                    id: 2,
                    position: [10.0, 0.0, 0.0],
                    ..Default::default()
                },
                SpriteInstance2d {
                    id: 3,
                    position: [20.0, 0.0, 0.0],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
    };
    let curr_b = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex.clone(),
            instances: vec![
                SpriteInstance2d {
                    id: 1,
                    position: [2.0, 0.0, 0.0],
                    rotation: -3.0,
                    ..Default::default()
                },
                SpriteInstance2d {
                    id: 3,
                    position: [24.0, 0.0, 0.0],
                    ..Default::default()
                },
                SpriteInstance2d {
                    id: 4,
                    position: [99.0, 0.0, 0.0],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
    };
    interpolate_sprite_batches_validated_into(&prev_b, &curr_b, 0.5, &mut scratch).unwrap();
    assert_eq!(scratch.batches[0].instances.len(), 3);
    assert!((scratch.batches[0].instances[0].position[0] - 1.0).abs() < 1e-5);
    assert!((scratch.batches[0].instances[0].rotation - std::f32::consts::PI).abs() < 1e-4);
    assert!((scratch.batches[0].instances[1].position[0] - 22.0).abs() < 1e-5);
    // Spawned id 4 snaps directly to current.
    assert_eq!(scratch.batches[0].instances[2].position[0], 99.0);

    // 3. Fallback path: duplicate IDs in prev snap cleanly rather than mis-interpolating.
    let prev_dup = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex.clone(),
            instances: vec![
                SpriteInstance2d {
                    id: 7,
                    position: [0.0, 0.0, 0.0],
                    ..Default::default()
                },
                SpriteInstance2d {
                    id: 7,
                    position: [5.0, 0.0, 0.0],
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
    };
    let curr_dup = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex,
            instances: vec![SpriteInstance2d {
                id: 7,
                position: [10.0, 0.0, 0.0],
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    let dup_out = interpolate_sprite_batches(&prev_dup, &curr_dup, 0.5).unwrap();
    assert_eq!(dup_out.batches[0].instances[0].position[0], 10.0);
}

fn assert_instances_bit_exact(actual: &[SpriteInstance2d], expected: &[SpriteInstance2d]) {
    assert_eq!(actual.len(), expected.len());
    for (idx, (a, b)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_eq!(a.id, b.id, "id mismatch at {idx}");
        assert_eq!(
            [
                a.position[0].to_bits(),
                a.position[1].to_bits(),
                a.position[2].to_bits()
            ],
            [
                b.position[0].to_bits(),
                b.position[1].to_bits(),
                b.position[2].to_bits()
            ],
            "position bits mismatch at {idx}"
        );
        assert_eq!(
            a.rotation.to_bits(),
            b.rotation.to_bits(),
            "rotation bits mismatch at {idx}"
        );
        assert_eq!(a.flip_x, b.flip_x, "flip_x mismatch at {idx}");
        assert_eq!(a.flip_y, b.flip_y, "flip_y mismatch at {idx}");
        assert_eq!(a, b, "instance mismatch at {idx}");
    }
}

fn sequential_oracle_batch(
    prev: &[SpriteInstance2d],
    curr: &[SpriteInstance2d],
    alpha: f32,
) -> Vec<SpriteInstance2d> {
    let any_prev_id = prev.iter().any(|i| i.id != 0);
    let any_curr_id = curr.iter().any(|i| i.id != 0);
    let prev_by_id = if any_prev_id && any_curr_id {
        let mut map = std::collections::HashMap::<u32, Option<usize>>::with_capacity(prev.len());
        for (idx, inst) in prev.iter().enumerate() {
            if inst.id != 0 {
                map.entry(inst.id)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(idx));
            }
        }
        Some(map)
    } else {
        None
    };
    let positional_ok = prev.len() == curr.len();
    curr.iter()
        .enumerate()
        .map(|(idx, c)| {
            let matched = if c.id != 0 {
                prev_by_id
                    .as_ref()
                    .and_then(|map| map.get(&c.id).copied().flatten())
                    .map(|prev_idx| &prev[prev_idx])
            } else if positional_ok {
                let candidate = &prev[idx];
                (candidate.id == 0).then_some(candidate)
            } else {
                None
            };
            match matched {
                Some(p) => interpolate_instance(p, c, alpha),
                None => *c,
            }
        })
        .collect()
}

#[test]
fn parallel_sprite_interpolation_matches_sequential_bit_exact() {
    let tex = "c".repeat(64);
    let n = 8_192u32;
    let alpha = 0.375f32;

    // 1. Fast path A: strictly ascending 1:1 non-zero IDs (N >= 4,096) + buffer reuse.
    let prev_a: Vec<SpriteInstance2d> = (1..=n)
        .map(|id| SpriteInstance2d {
            id,
            position: [id as f32 * 0.25, -(id as f32) * 0.5, (id % 17) as f32],
            rotation: if id % 3 == 0 {
                3.0
            } else {
                (id % 7) as f32 * 0.3
            },
            ..Default::default()
        })
        .collect();
    let curr_a: Vec<SpriteInstance2d> = (1..=n)
        .map(|id| SpriteInstance2d {
            id,
            position: [
                id as f32 * 0.25 + 1.75,
                -(id as f32) * 0.5 + 3.25,
                (id % 17) as f32 + 0.5,
            ],
            rotation: if id % 3 == 0 {
                -3.0
            } else {
                (id % 7) as f32 * 0.3 + 0.15
            },
            ..Default::default()
        })
        .collect();
    let expected_a = sequential_oracle_batch(&prev_a, &curr_a, alpha);
    let prev_batches_a = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex.clone(),
            instances: prev_a.clone(),
            ..Default::default()
        }],
    };
    let curr_batches_a = SpriteBatches2d {
        batches: vec![SpriteBatch2d {
            texture: tex.clone(),
            instances: curr_a.clone(),
            ..Default::default()
        }],
    };
    let mut out = SpriteBatches2d::default();
    interpolate_sprite_batches_validated_into(&prev_batches_a, &curr_batches_a, alpha, &mut out)
        .unwrap();
    assert_instances_bit_exact(&out.batches[0].instances, &expected_a);

    // Second call reuses existing allocation pointer without reallocating.
    let ptr_before = out.batches[0].instances.as_ptr();
    interpolate_sprite_batches_validated_into(&prev_batches_a, &curr_batches_a, alpha, &mut out)
        .unwrap();
    assert_eq!(out.batches[0].instances.as_ptr(), ptr_before);
    assert_instances_bit_exact(&out.batches[0].instances, &expected_a);

    // 2. Fast path A (all-zero IDs, positional).
    let prev_zero: Vec<SpriteInstance2d> = prev_a
        .iter()
        .map(|inst| SpriteInstance2d { id: 0, ..*inst })
        .collect();
    let curr_zero: Vec<SpriteInstance2d> = curr_a
        .iter()
        .map(|inst| SpriteInstance2d { id: 0, ..*inst })
        .collect();
    let expected_zero = sequential_oracle_batch(&prev_zero, &curr_zero, alpha);
    let mut out_zero = Vec::new();
    interpolate_batch_instances_into(&prev_zero, &curr_zero, alpha, &mut out_zero);
    assert_instances_bit_exact(&out_zero, &expected_zero);

    // 3. Fast path B: strictly ascending non-zero IDs with despawns & spawns.
    let prev_b: Vec<SpriteInstance2d> = prev_a
        .iter()
        .copied()
        .filter(|inst| inst.id % 5 != 0)
        .collect();
    let curr_b: Vec<SpriteInstance2d> = curr_a
        .iter()
        .copied()
        .filter(|inst| inst.id % 7 != 0)
        .collect();
    let expected_b = sequential_oracle_batch(&prev_b, &curr_b, alpha);
    let mut out_b = Vec::new();
    interpolate_batch_instances_into(&prev_b, &curr_b, alpha, &mut out_b);
    assert_instances_bit_exact(&out_b, &expected_b);

    // 4. General fallback: reversed/unsorted + duplicate + zero IDs.
    let mut prev_c = prev_a;
    prev_c[100].id = 0;
    prev_c[200].id = prev_c[201].id;
    let mut curr_c = curr_a;
    curr_c[100].id = 0;
    curr_c.reverse();
    let expected_c = sequential_oracle_batch(&prev_c, &curr_c, alpha);
    let mut out_c = Vec::new();
    interpolate_batch_instances_into(&prev_c, &curr_c, alpha, &mut out_c);
    assert_instances_bit_exact(&out_c, &expected_c);

    // 5. Multi-batch path (8 batches x 600 instances = 4,800 >= 4,096).
    let mut multi_prev = SpriteBatches2d::default();
    let mut multi_curr = SpriteBatches2d::default();
    let mut multi_expected = Vec::new();
    for layer in 0..8i32 {
        let p: Vec<SpriteInstance2d> = (1..=600u32)
            .map(|id| SpriteInstance2d {
                id,
                position: [id as f32, layer as f32, 0.0],
                rotation: 0.1 * layer as f32,
                ..Default::default()
            })
            .collect();
        let c: Vec<SpriteInstance2d> = (1..=600u32)
            .map(|id| SpriteInstance2d {
                id,
                position: [id as f32 + 2.0, layer as f32 - 1.0, 0.5],
                rotation: 0.1 * layer as f32 + 0.5,
                ..Default::default()
            })
            .collect();
        multi_expected.push(sequential_oracle_batch(&p, &c, alpha));
        multi_prev.batches.push(SpriteBatch2d {
            texture: tex.clone(),
            layer,
            instances: p,
            ..Default::default()
        });
        multi_curr.batches.push(SpriteBatch2d {
            texture: tex.clone(),
            layer,
            instances: c,
            ..Default::default()
        });
    }
    let mut multi_out = SpriteBatches2d::default();
    interpolate_sprite_batches_validated_into(&multi_prev, &multi_curr, alpha, &mut multi_out)
        .unwrap();
    assert_eq!(multi_out.batches.len(), 8);
    for (batch, expected) in multi_out.batches.iter().zip(multi_expected.iter()) {
        assert_instances_bit_exact(&batch.instances, expected);
    }
}

#[test]
fn wave50_fused_parallel_boundary_violation_and_branchless_validate_parity() {
    let tex = "d".repeat(64);
    let alpha = 0.25f32;

    // 1. Branchless `SpriteInstance2d::validate` matches `validate_slow` across valid & invalid cases.
    let base = SpriteInstance2d::default();
    assert!(base.validate().is_ok());
    assert!(base.validate_slow().is_ok());

    let mut bad_cases = Vec::new();
    for mut inst in [base; 10] {
        let idx = bad_cases.len();
        match idx {
            0 => inst.position[0] = f32::NAN,
            1 => inst.position[2] = 100_001.0,
            2 => inst.rotation = -100_001.0,
            3 => inst.tint[0] = -0.1,
            4 => inst.tint[3] = 1.1,
            5 => inst.size[0] = 0.0,
            6 => inst.size[1] = 1001.0,
            7 => inst.anchor[1] = 1.5,
            8 => inst.uv_rect = [0.6, 0.0, 0.4, 1.0],
            _ => inst.uv_rect = [0.0, 0.5, 1.0, 0.5],
        }
        bad_cases.push(inst);
    }
    for inst in &bad_cases {
        assert_eq!(inst.validate(), inst.validate_slow());
        assert!(inst.validate().is_err());
    }

    // 2. Non-monotonic ID strictly across a parallel chunk boundary (511 -> 512) must
    // detect the boundary violation and match the sequential oracle bit-for-bit.
    let n = 2_500u32;
    let mut prev: Vec<SpriteInstance2d> = (1..=n)
        .map(|id| SpriteInstance2d {
            id,
            position: [id as f32, -(id as f32) * 0.25, 0.0],
            rotation: 0.2,
            ..Default::default()
        })
        .collect();
    let mut curr: Vec<SpriteInstance2d> = (1..=n)
        .map(|id| SpriteInstance2d {
            id,
            position: [id as f32 + 4.0, -(id as f32) * 0.25 + 1.0, 0.5],
            rotation: 0.6,
            ..Default::default()
        })
        .collect();
    prev.swap(511, 512);
    curr.swap(511, 512);
    let expected = sequential_oracle_batch(&prev, &curr, alpha);
    let mut out = SpriteBatches2d::default();
    interpolate_sprite_batches_validated_into(
        &SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: prev,
                ..Default::default()
            }],
        },
        &SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: curr,
                ..Default::default()
            }],
        },
        alpha,
        &mut out,
    )
    .unwrap();
    assert_instances_bit_exact(&out.batches[0].instances, &expected);

    // 3. Mixed zero + non-zero IDs across chunk boundaries must also fall back accurately.
    let prev_mixed: Vec<SpriteInstance2d> = (0..n)
        .map(|i| SpriteInstance2d {
            id: if i < 1_000 { 0 } else { i + 1 },
            position: [i as f32, 0.0, 0.0],
            ..Default::default()
        })
        .collect();
    let curr_mixed: Vec<SpriteInstance2d> = (0..n)
        .map(|i| SpriteInstance2d {
            id: if i < 1_000 { 0 } else { i + 1 },
            position: [i as f32 + 2.0, 1.0, 0.0],
            ..Default::default()
        })
        .collect();
    let expected_mixed = sequential_oracle_batch(&prev_mixed, &curr_mixed, alpha);
    interpolate_sprite_batches_validated_into(
        &SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex.clone(),
                instances: prev_mixed,
                ..Default::default()
            }],
        },
        &SpriteBatches2d {
            batches: vec![SpriteBatch2d {
                texture: tex,
                instances: curr_mixed,
                ..Default::default()
            }],
        },
        alpha,
        &mut out,
    )
    .unwrap();
    assert_instances_bit_exact(&out.batches[0].instances, &expected_mixed);
}
