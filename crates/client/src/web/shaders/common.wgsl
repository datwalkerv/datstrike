struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    eye: vec4<f32>,
    // x: lightmap brightness, y: output gamma exponent
    params: vec4<f32>,
};
@group(0) @binding(0) var<uniform> g: Globals;
