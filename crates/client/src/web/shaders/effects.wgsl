// Shot effects: textured quads, one atlas. `layer` picks the world or viewmodel projection.
struct Fx {
    world: mat4x4<f32>,
    view: mat4x4<f32>,
};
@group(1) @binding(0) var<uniform> fx: Fx;
@group(1) @binding(1) var fx_tex: texture_2d<f32>;
@group(1) @binding(2) var fx_samp: sampler;

struct FxOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) layer: f32, @location(2) uv: vec2<f32>, @location(3) color: vec4<f32>) -> FxOut {
    var o: FxOut;
    let p = vec4<f32>(pos, 1.0);
    o.pos = select(fx.world * p, fx.view * p, layer > 0.5);
    o.uv = uv;
    o.color = color;
    return o;
}

@fragment
fn fs(i: FxOut) -> @location(0) vec4<f32> {
    let t = textureSample(fx_tex, fx_samp, i.uv) * i.color;
    return vec4<f32>(pow(t.rgb, vec3<f32>(g.params.y)), t.a);
}
