// Skybox drawn as one full-screen triangle at the far plane, after the world,
// so only pixels no geometry covered are shaded. Face orientation follows the
// GoldSrc/Quake2 skybox convention (Z up): layers rt, lf, bk, ft, up, dn.
@group(1) @binding(0) var sky_tex: texture_2d_array<f32>;
@group(1) @binding(1) var sky_samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VOut {
    let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u)) * 2.0 - 1.0;
    var o: VOut;
    o.pos = vec4<f32>(p, 1.0, 1.0);
    o.ndc = p;
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let w = g.inv_view_proj * vec4<f32>(i.ndc, 1.0, 1.0);
    let d = w.xyz / w.w - g.eye.xyz;
    let a = abs(d);
    var layer = 0;
    var st = vec2<f32>(0.0);
    if (a.x >= a.y && a.x >= a.z) {
        if (d.x > 0.0) { layer = 0; st = vec2<f32>(-d.y, d.z) / a.x; } else { layer = 1; st = vec2<f32>(d.y, d.z) / a.x; }
    } else if (a.y >= a.z) {
        if (d.y > 0.0) { layer = 2; st = vec2<f32>(d.x, d.z) / a.y; } else { layer = 3; st = vec2<f32>(-d.x, d.z) / a.y; }
    } else {
        if (d.z > 0.0) { layer = 4; st = vec2<f32>(-d.y, -d.x) / a.z; } else { layer = 5; st = vec2<f32>(-d.y, d.x) / a.z; }
    }
    let uv = vec2<f32>((st.x + 1.0) * 0.5, (1.0 - st.y) * 0.5);
    let c = textureSampleLevel(sky_tex, sky_samp, uv, layer, 0.0).rgb;
    return vec4<f32>(pow(c, vec3<f32>(g.params.y)), 1.0);
}
