use engine_assets::{SpriteRigFrame, SpriteRigOptions, prepare_sprite_rig};
fn image(width: u32, height: u32, visible: impl Fn(u32, u32) -> bool) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([200, 100, 50, if visible(x, y) { 255 } else { 0 }])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}
fn frame() -> SpriteRigFrame {
    SpriteRigFrame {
        pixel_rect: [0, 0, 16, 32],
        size: [1., 2.],
        anchor: [0.5, 0.5],
        flip: [false, false],
    }
}
#[test]
fn silhouette_chain_is_deterministic_bounded_normalized_and_follows_flips() {
    let bytes = image(16, 32, |x, y| (2..=6 + y / 8).contains(&x));
    let options = SpriteRigOptions {
        cells: [8, 16],
        joints: 4,
        axis: Some([0., 1.]),
        ..Default::default()
    };
    let result = prepare_sprite_rig(&bytes, &frame(), &options).unwrap();
    assert_eq!(
        result,
        prepare_sprite_rig(&bytes, &frame(), &options).unwrap()
    );
    assert_eq!(result.bone_positions.len(), 4);
    assert!(result.vertices.len() <= 484 && result.triangles.len() <= 882);
    assert!(result.bone_positions.windows(2).all(|p| p[1][1] > p[0][1]));
    for v in &result.vertices {
        assert!((v.weights.iter().sum::<f32>() - 1.).abs() < 1e-6);
        assert!(v.joints.iter().all(|i| *i < 4));
        assert!(v.uv.iter().all(|n| (0. ..=1.).contains(n)));
    }
    let mut flipped = frame();
    flipped.flip[0] = true;
    let other = prepare_sprite_rig(&bytes, &flipped, &options).unwrap();
    for (a, b) in result.bone_positions.iter().zip(&other.bone_positions) {
        assert!((a[0] + b[0]).abs() < 1e-6);
        assert_eq!(a[1], b[1]);
    }
    let inferred = prepare_sprite_rig(&bytes, &frame(), &SpriteRigOptions::default()).unwrap();
    assert!(inferred.axis[1] > 0.9);
}
#[test]
fn ambiguity_disconnection_empty_crop_and_budgets_fail_explicitly() {
    let square = image(16, 16, |_, _| true);
    let mut f = frame();
    f.pixel_rect = [0, 0, 16, 16];
    f.size = [1., 1.];
    assert!(
        prepare_sprite_rig(&square, &f, &Default::default())
            .unwrap_err()
            .contains("ambiguous")
    );
    let mut options = SpriteRigOptions {
        axis: Some([0., 1.]),
        ..Default::default()
    };
    assert!(prepare_sprite_rig(&square, &f, &options).is_ok());
    options.axis = Some([0., 0.]);
    assert!(prepare_sprite_rig(&square, &f, &options).is_err());
    options.axis = Some([0., 1.]);
    options.cells = [22, 2];
    assert!(prepare_sprite_rig(&square, &f, &options).is_err());
    options.cells = [16, 16];
    let disconnected = image(16, 16, |x, _| !(3..=12).contains(&x));
    assert!(
        prepare_sprite_rig(&disconnected, &f, &options)
            .unwrap_err()
            .contains("connected")
    );
    let empty = image(16, 16, |_, _| false);
    assert!(prepare_sprite_rig(&empty, &f, &options).is_err());
    f.pixel_rect = [1, 0, 16, 16];
    assert!(prepare_sprite_rig(&square, &f, &options).is_err());
}
