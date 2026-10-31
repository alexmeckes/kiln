struct _engine_TrailInput {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) soft_distance: f32,
};

@vertex fn _engine_trail_vertex(input: _engine_TrailInput) -> _engine_SpriteOutput {
    var output: _engine_SpriteOutput;
    output.clip = _engine_camera.view_projection * vec4(input.position, 1.);
    output.uv = input.uv;
    output.uv_rect = vec4(0., 0., 1., 1.);
    output.tint = input.color;
    // Negative W selects the shared sprite/particle opaque-depth fade.
    output.lighting = vec4(0., 0., 0., -input.soft_distance);
    output.world = input.position;
    // The default unlit fragment hook does not use the normal. No authored
    // material program or light receiver is admitted on this ribbon path.
    output.normal = vec3(0., 0., 1.);
    return output;
}
