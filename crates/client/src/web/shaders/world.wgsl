@group(0) @binding(1) var lm_tex: texture_2d<f32>;
@group(0) @binding(2) var lm_samp: sampler;
@group(1) @binding(0) var d_tex: texture_2d<f32>;
@group(1) @binding(1) var d_samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) luv: vec2<f32>,
    @location(2) world: vec3<f32>,
};

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>, @location(2) luv: vec2<f32>) -> VOut {
    var o: VOut;
    o.pos = g.view_proj * vec4<f32>(pos, 1.0);
    o.uv = uv;
    o.luv = luv;
    o.world = pos;
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let d = textureSample(d_tex, d_samp, i.uv);
    let l = textureSample(lm_tex, lm_samp, i.luv).rgb + nvg_light(i.world);
    // '{' textures: palette index 255 is transparent (alpha-tested, like GoldSrc).
    if (d.a < 0.5) {
        discard;
    }
    let c = min(d.rgb * l * g.params.x, vec3<f32>(1.0));
    return vec4<f32>(pow(c, vec3<f32>(g.params.y)), 1.0);
}
