mod support;
use engine_assets::{AlphaMode, CharacterAsset, Wrap};
use serde_json::json;
use std::io::Cursor;
use support::Fixture;

fn mapped_fixture() -> Fixture {
    let mut fixture = Fixture::new();
    let uv = fixture.floats(&[0., 0., 1., 0., 0., 1.], 3, "VEC2");
    let tangent = fixture.floats(
        &[1., 0., 0., -1., 1., 0., 0., -1., 1., 0., 0., -1.],
        3,
        "VEC4",
    );
    fixture.document["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"] = json!(uv);
    fixture.document["meshes"][0]["primitives"][0]["attributes"]["TANGENT"] = json!(tangent);
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([128, 96, 192, 64]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let bytes = png.into_inner();
    let view = fixture.document["bufferViews"].as_array().unwrap().len();
    let offset = fixture.binary.len();
    fixture.document["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(json!({"buffer":0,"byteOffset":offset,"byteLength":bytes.len()}));
    fixture.binary.extend(bytes);
    fixture.document["images"] = json!([{"bufferView":view,"mimeType":"image/png"}]);
    fixture.document["samplers"] = json!([
        {"wrapS":33071,"wrapT":33648,"minFilter":9728,"magFilter":9728},
        {"wrapS":10497,"wrapT":10497,"minFilter":9987,"magFilter":9729}
    ]);
    fixture.document["textures"] = json!([
        {"source":0,"sampler":0},{"source":0,"sampler":1},
        {"source":0,"sampler":0},{"source":0,"sampler":1}
    ]);
    fixture.document["materials"] = json!([{
        "pbrMetallicRoughness":{
            "baseColorFactor":[0.2,0.4,0.6,0.3],"baseColorTexture":{"index":0},
            "metallicFactor":0.7,"roughnessFactor":0.8,"metallicRoughnessTexture":{"index":2}
        },
        "normalTexture":{"index":1,"scale":1.5},
        "emissiveTexture":{"index":3},"emissiveFactor":[0.1,0.2,0.3],
        "alphaMode":"MASK","alphaCutoff":0.4,"doubleSided":true
    }]);
    fixture.document["meshes"][0]["primitives"][0]["material"] = json!(0);
    fixture
}

#[test]
fn mapped_material_retains_channels_tangents_and_independent_samplers() {
    let asset = CharacterAsset::parse(&mapped_fixture().bytes()).unwrap();
    let primitive = &asset.primitives[0];
    let material = &primitive.material;
    assert_eq!(material.color, [0.2, 0.4, 0.6]);
    assert_eq!(material.opacity, 0.3);
    assert_eq!(material.alpha_mode, AlphaMode::Mask);
    assert_eq!(material.alpha_cutoff, 0.4);
    assert_eq!(material.normal_scale, 1.5);
    assert_eq!(material.emissive, [0.1, 0.2, 0.3]);
    assert!(material.double_sided);
    assert_eq!(
        material.texture_indices().collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    assert_eq!(
        asset.images.len(),
        1,
        "Shared source bytes are decoded once; role-specific GPU variants are a host responsibility"
    );
    assert_eq!(asset.images[&0].rgba, [128, 96, 192, 64]);
    assert_eq!(asset.textures.len(), 4);
    assert_eq!(asset.textures[&0].sampler.u, Wrap::Clamp);
    assert_eq!(asset.textures[&0].sampler.v, Wrap::Mirror);
    assert!(!asset.textures[&0].sampler.mipmaps);
    assert!(asset.textures[&1].sampler.mipmaps);
    assert_eq!(primitive.vertices[0].tangent, [1., 0., 0., -1.]);
}

#[test]
fn each_map_is_admitted_without_a_base_color_map() {
    for (field, index) in [
        ("normalTexture", 1),
        ("emissiveTexture", 3),
        ("metallicRoughnessTexture", 2),
    ] {
        let mut fixture = mapped_fixture();
        let material = &mut fixture.document["materials"][0];
        material.as_object_mut().unwrap().remove("normalTexture");
        material.as_object_mut().unwrap().remove("emissiveTexture");
        material["pbrMetallicRoughness"]
            .as_object_mut()
            .unwrap()
            .remove("baseColorTexture");
        material["pbrMetallicRoughness"]
            .as_object_mut()
            .unwrap()
            .remove("metallicRoughnessTexture");
        if field == "metallicRoughnessTexture" {
            material["pbrMetallicRoughness"][field] = json!({"index":index});
        } else {
            material[field] = json!({"index":index});
        }
        let asset = CharacterAsset::parse(&fixture.bytes()).unwrap();
        assert_eq!(
            asset.textures.keys().copied().collect::<Vec<_>>(),
            vec![index as usize]
        );
    }
}

#[test]
fn unsupported_map_coordinates_and_malformed_tangents_fail_explicitly() {
    let mut absent_uv = mapped_fixture();
    absent_uv.document["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("TEXCOORD_0");
    assert_eq!(
        CharacterAsset::parse(&absent_uv.bytes()).unwrap_err()[0].code,
        "missing_uv"
    );
    let mut wrong_uv = mapped_fixture();
    wrong_uv.document["materials"][0]["normalTexture"]["texCoord"] = json!(2);
    assert_eq!(
        CharacterAsset::parse(&wrong_uv.bytes()).unwrap_err()[0].code,
        "unsupported_uv_set"
    );
    let mut occlusion = mapped_fixture();
    occlusion.document["materials"][0]["occlusionTexture"] = json!({"index":0});
    let imported = CharacterAsset::parse(&occlusion.bytes()).unwrap();
    assert_eq!(imported.primitives[0].material.occlusion_texture, Some(0));
    for value in [0., 2., f32::NAN] {
        let mut tangent = mapped_fixture();
        let accessor = tangent.document["meshes"][0]["primitives"][0]["attributes"]["TANGENT"]
            .as_u64()
            .unwrap() as usize;
        let view = tangent.document["accessors"][accessor]["bufferView"]
            .as_u64()
            .unwrap() as usize;
        let offset = tangent.document["bufferViews"][view]["byteOffset"]
            .as_u64()
            .unwrap() as usize;
        tangent.binary[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert_eq!(
            CharacterAsset::parse(&tangent.bytes()).unwrap_err()[0].code,
            "tangent_values"
        );
    }
    let asset = CharacterAsset::parse(&Fixture::new().bytes()).unwrap();
    assert_eq!(asset.primitives[0].vertices[0].tangent, [0., 0., 0., 1.]);
}

#[test]
fn uv1_occlusion_and_per_map_texture_transforms_preserve_source_contract() {
    let mut f = mapped_fixture();
    let uv = f.floats(&[0.2, 0.3, 0.7, 0.8, 0.1, 0.9], 3, "VEC2");
    f.document["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_1"] = json!(uv);
    f.document["extensionsUsed"] = json!(["KHR_texture_transform"]);
    f.document["extensionsRequired"] = json!(["KHR_texture_transform"]);
    f.document["materials"][0]["occlusionTexture"] = json!({"index":0,"strength":0.4,"texCoord":1,"extensions":{"KHR_texture_transform":{"offset":[0.25,-0.1],"rotation":0.3,"scale":[2,0.5]}}});
    f.document["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["extensions"] =
        json!({"KHR_texture_transform":{"offset":[1,2],"texCoord":1}});
    f.document["materials"][0]["normalTexture"]["extensions"] =
        json!({"KHR_texture_transform":{"scale":[-1,1],"texCoord":1}});
    let asset = CharacterAsset::parse(&f.bytes()).unwrap();
    let p = &asset.primitives[0];
    assert_eq!(p.vertices[0].uv1, [0.2, 0.3]);
    assert!(p.has_uv1);
    assert_eq!(p.material.occlusion_texture, Some(0));
    assert_eq!(p.material.occlusion_strength, 0.4);
    assert_eq!(p.material.texture_transforms[0].offset, [1., 2.]);
    assert_eq!(p.material.texture_transforms[0].tex_coord, 1);
    assert_eq!(p.material.texture_transforms[1].scale, [-1., 1.]);
    assert_eq!(p.material.texture_transforms[1].tex_coord, 1);
    assert_eq!(p.material.texture_transforms[4].rotation, 0.3);
    assert_eq!(p.material.texture_transforms[4].scale, [2., 0.5]);
    assert_eq!(p.material.texture_transforms[4].tex_coord, 1);
}

#[test]
fn material_names_are_kept_only_when_they_can_key_a_toon_part() {
    let named = |name: &str| {
        let mut f = Fixture::new();
        f.document["materials"] = json!([{"name": name}]);
        f.document["meshes"][0]["primitives"][0]["material"] = json!(0);
        CharacterAsset::parse(&f.bytes()).unwrap().primitives[0]
            .material
            .clone()
    };
    assert_eq!(named("body").name.as_deref(), Some("body"));
    assert_eq!(
        named(&"n".repeat(64)).name.as_deref(),
        Some(&*"n".repeat(64))
    );
    assert_eq!(named(&"n".repeat(65)).name, None);
    assert_eq!(named("").name, None);
    // No name serializes to no key, so unnamed materials report exactly as before.
    let unnamed = CharacterAsset::parse(&Fixture::new().bytes()).unwrap();
    assert_eq!(unnamed.primitives[0].material.name, None);
    assert!(
        serde_json::to_value(&unnamed.primitives[0].material)
            .unwrap()
            .get("name")
            .is_none()
    );
}

/// An 8x8 KTX2 with the given 16-byte blocks per level, all zero.
fn ktx2(vk_format: u32, blocks: &[usize]) -> Vec<u8> {
    ktx2_bytes(
        vk_format,
        &blocks.iter().map(|n| n * 16).collect::<Vec<_>>(),
    )
}
fn ktx2_bytes(vk_format: u32, levels: &[usize]) -> Vec<u8> {
    let mut out = b"\xabKTX 20\xbb\r\n\x1a\n".to_vec();
    for word in [
        vk_format,
        1,
        8,
        8,
        0,
        0,
        1,
        levels.len() as u32,
        0,
        0,
        0,
        0,
        0,
    ] {
        out.extend(word.to_le_bytes());
    }
    out.extend([0u8; 16]);
    let mut at = 80 + 24 * levels.len() as u64;
    for bytes in levels {
        let bytes = *bytes as u64;
        for word in [at, bytes, bytes] {
            out.extend(word.to_le_bytes());
        }
        at += bytes;
    }
    out.resize(at as usize, 0);
    out
}
/// The mapped fixture with one image for its color maps and one for its data maps.
fn with_images(color: Vec<u8>, data: Vec<u8>, mime: &str) -> Vec<u8> {
    let mut fixture = mapped_fixture();
    let mut images = Vec::new();
    for bytes in [color, data] {
        fixture
            .binary
            .resize(fixture.binary.len().next_multiple_of(16), 0);
        let views = fixture.document["bufferViews"].as_array_mut().unwrap();
        views.push(json!({"buffer":0,"byteOffset":fixture.binary.len(),"byteLength":bytes.len()}));
        images.push(json!({"bufferView":views.len() - 1,"mimeType":mime}));
        fixture.binary.extend(bytes);
    }
    fixture.document["images"] = json!(images);
    fixture.document["textures"] = json!([{"source":0},{"source":1}]);
    let material = &mut fixture.document["materials"][0];
    material["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index":0});
    material["pbrMetallicRoughness"]["metallicRoughnessTexture"] = json!({"index":1});
    material["normalTexture"] = json!({"index":1});
    material["occlusionTexture"] = json!({"index":1});
    material["emissiveTexture"] = json!({"index":0});
    fixture.bytes()
}

#[test]
fn embedded_ktx2_stays_compressed_with_every_authored_mip() {
    const BC5: u32 = 141;
    const BC7: u32 = 145;
    const BC7_SRGB: u32 = 146;
    let full = [4, 1, 1, 1];
    let color = || ktx2(BC7_SRGB, &full);
    let data = || ktx2(BC7, &full);
    let asset = CharacterAsset::parse(&with_images(color(), data(), "image/ktx2")).unwrap();
    assert!(asset.images.is_empty());
    assert_eq!((asset.textures[&0].image, asset.textures[&1].image), (0, 1));
    let image = &asset.compressed_images[&0];
    assert_eq!((image.width, image.levels.len()), (8, 4));
    assert_eq!(image.gpu_bytes(), 7 * 16);

    let code = |color: Vec<u8>, data: Vec<u8>, mime: &str| {
        CharacterAsset::parse(&with_images(color, data, mime)).unwrap_err()[0]
            .code
            .clone()
    };
    let ktx = "image/ktx2";
    assert_eq!(code(ktx2(BC7_SRGB, &full[..2]), data(), ktx), "image_mips");
    // Unsupported vkFormat (e.g. ASTC 4x4 = 157) is refused cleanly.
    assert_eq!(code(color(), ktx2(157, &full), ktx), "image_encoding");
    assert_eq!(code(vec![0; 90], data(), ktx), "image_encoding");
    assert_eq!(code(color(), data(), "image/png"), "image_encoding");
    // The GPU decodes by format, so a map in the wrong color space is refused.
    assert_eq!(code(data(), data(), ktx), "image_color_space");
    assert_eq!(code(color(), color(), ktx), "image_color_space");
    // BC5 is admitted for linear data maps and refused for sRGB color maps.
    let bc5_asset = CharacterAsset::parse(&with_images(color(), ktx2(BC5, &full), ktx)).unwrap();
    assert_eq!(
        bc5_asset.compressed_images[&1].format,
        engine_assets::moldpack::CompressedTextureFormat::Bc5RgUnorm
    );
    assert_eq!(code(ktx2(BC5, &full), data(), ktx), "image_color_space");
}

#[test]
fn embedded_bc1_bc4_etc2_ktx2_serve_color_and_data_maps() {
    use engine_assets::moldpack::CompressedTextureFormat;
    const BC1: u32 = 131;
    const BC1_SRGB: u32 = 132;
    const BC4: u32 = 139;
    const ETC2: u32 = 147;
    const ETC2_SRGB: u32 = 148;
    let levels = [32, 8, 8, 8];

    let bc1_asset = CharacterAsset::parse(&with_images(
        ktx2_bytes(BC1_SRGB, &levels),
        ktx2_bytes(BC1, &levels),
        "image/ktx2",
    ))
    .unwrap();
    assert!(bc1_asset.compressed_images[&0].format.is_srgb());
    assert!(!bc1_asset.compressed_images[&1].format.is_srgb());

    let bc4_asset = CharacterAsset::parse(&with_images(
        ktx2_bytes(ETC2_SRGB, &levels),
        ktx2_bytes(BC4, &levels),
        "image/ktx2",
    ))
    .unwrap();
    assert_eq!(
        bc4_asset.compressed_images[&0].format,
        CompressedTextureFormat::Etc2Rgb8UnormSrgb
    );
    assert_eq!(
        bc4_asset.compressed_images[&1].format,
        CompressedTextureFormat::Bc4RUnorm
    );

    let etc2_asset = CharacterAsset::parse(&with_images(
        ktx2_bytes(ETC2_SRGB, &levels),
        ktx2_bytes(ETC2, &levels),
        "image/ktx2",
    ))
    .unwrap();
    assert_eq!(
        etc2_asset.compressed_images[&0].format,
        CompressedTextureFormat::Etc2Rgb8UnormSrgb
    );
    assert_eq!(
        etc2_asset.compressed_images[&1].format,
        CompressedTextureFormat::Etc2Rgb8Unorm
    );
}
