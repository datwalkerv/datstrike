struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    // x: lightmap brightness, y: output gamma exponent, z: night-vision light radius at the eye (0: off)
    params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> g: Globals;

// CS night vision lights the world around the eye with a GoldSrc dynamic light of colour
// (1, 20, 1): it adds (radius - distance) * colour / 256 lightmap units (lightmaps are 0..255).
fn nvg_light(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(1.0, 20.0, 1.0) * max(g.params.z - distance(p, g.eye.xyz), 0.0) / (256.0 * 255.0);
}
