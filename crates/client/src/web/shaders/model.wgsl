// Skinned studio models. One uniform block per instance (bound with a dynamic offset):
// its own view-projection (the viewmodel uses a different near plane), lighting, and bones.
struct Instance {
    view_proj: mat4x4<f32>,
    // rgb: light sampled from the world lightmap below the model; a: brightness multiplier
    light: vec4<f32>,
    // xyz: direction light travels; w: share of directional (vs ambient) lighting
    light_dir: vec4<f32>,
    bones: array<mat4x4<f32>, 64>,
};
@group(0) @binding(0) var<uniform> inst: Instance;
@group(1) @binding(0) var d_tex: texture_2d<f32>;
@group(1) @binding(1) var d_samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) normal: vec3<f32>,
};

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32>, @location(3) bone: u32) -> VOut {
    let m = inst.bones[min(bone, 63u)];
    var o: VOut;
    o.pos = inst.view_proj * (m * vec4<f32>(pos, 1.0));
    o.normal = (m * vec4<f32>(normal, 0.0)).xyz;
    o.uv = uv;
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let d = textureSample(d_tex, d_samp, i.uv);
    if (d.a < 0.5) {
        discard;
    }
    let lambert = max(dot(normalize(i.normal), -inst.light_dir.xyz), 0.0);
    let shade = (1.0 - inst.light_dir.w) + inst.light_dir.w * lambert;
    return vec4<f32>(min(d.rgb * inst.light.rgb * shade * inst.light.a, vec3<f32>(1.0)), 1.0);
}
