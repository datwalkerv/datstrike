//! Builds the real dust2 world from the baked pak (`assets/baked/de_dust2.pak`, see docs/DEVELOPMENT.md).

use client::camera::Camera;
use client::vis::{Frustum, VisState};
use client::world::WorldMesh;
use formats::{bsp::Bsp, pak::Pak};
use glam::Vec3;

#[test]
fn dust2_mesh_and_visibility() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/baked/de_dust2.pak");
    let Ok(data) = std::fs::read(path) else {
        eprintln!("SKIP: {path} not baked");
        return;
    };
    let pak = Pak::parse(&data).unwrap();
    let bsp = Bsp::parse(pak.require("map.bsp").unwrap()).unwrap();
    let mesh = WorldMesh::build(&bsp, Some(&pak)).unwrap();

    let drawable = mesh.faces.iter().flatten().count();
    assert!(drawable > 3500 && drawable < bsp.faces.len(), "sky/tool faces excluded: {drawable}");
    assert!(mesh.face_indices.iter().all(|&i| (i as usize) < mesh.vertices.len()));
    assert!(mesh.lightmap.height <= 1024, "atlas {}x{}", mesh.lightmap.width, mesh.lightmap.height);
    for v in &mesh.vertices {
        assert!((0.0..=1.0).contains(&v.luv[0]) && (0.0..=1.0).contains(&v.luv[1]), "luv {:?}", v.luv);
    }

    let spawn = bsp.entities.iter().find(|e| e.classname() == "info_player_start").unwrap();
    let cam = Camera { origin: Vec3::from(spawn.origin().unwrap()) + Vec3::Z * 28.0, pitch: 0.0, yaw: 0.0, fov_x: 90.0 };
    let frustum = Frustum::from_view_proj(&cam.view_proj(16.0 / 9.0));
    let mut vis = VisState::new(&bsp, &mesh);
    vis.update(&bsp, &mesh, cam.origin, &frustum, true);
    let with_pvs = vis.stats.faces_drawn;
    vis.update(&bsp, &mesh, cam.origin, &frustum, false);
    let without_pvs = vis.stats.faces_drawn;
    eprintln!("faces drawn from CT spawn: {with_pvs} with PVS, {without_pvs} frustum-only, {drawable} drawable; draw calls {}", vis.stats.draw_calls);
    assert!(with_pvs > 50 && with_pvs < without_pvs && without_pvs < drawable as u32);
    assert_eq!(vis.indices.len() as u32, vis.draws.iter().map(|d| d.2).sum::<u32>());
}
