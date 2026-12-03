mod common;

use common::TestDir;
use std::path::{Path, PathBuf};
use std::process::Command;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-3d");

fn package_modules() -> Vec<PathBuf> {
    let root = Path::new(PACKAGE);
    vec![
        root.join("vec3.rift"),
        root.join("sdf.rift"),
        root.join("png.rift"),
        root.join("render.rift"),
        root.join("mesh.rift"),
        root.join("demo.rift"),
    ]
}

fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
}

fn read_u32_be(bytes: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(bytes[off..off + 4].try_into().unwrap())
}

#[test]
fn rift_3d_checks_cleanly_and_installs_as_package() {
    let output = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["check", PACKAGE])
        .output()
        .unwrap();
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(report.contains("0 error(s), 0 lint(s), 0 of "), "{report}");
    assert!(report.contains("example(s) failed"), "{report}");

    // Verify rift.json installs cleanly via `rift pkg add`.
    let project = TestDir::new("rift-3d-pkg");
    let store = TestDir::new("rift-3d-store");
    let init = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["pkg", "init"])
        .env("RIFT_STORE_DIR", &store)
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&init.stdout),
        String::from_utf8_lossy(&init.stderr)
    );
    let add = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["pkg", "add", "rift-3d", PACKAGE])
        .env("RIFT_STORE_DIR", &store)
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&add.stdout),
        String::from_utf8_lossy(&add.stderr)
    );
}

#[test]
fn rift_3d_renders_valid_png_and_exports_valid_stl_obj_and_glb() {
    let out_dir = TestDir::new("rift-3d-out");
    let png_path = out_dir.join("preview.png");
    let stl_path = out_dir.join("part.stl");
    let obj_path = out_dir.join("part.obj");
    let glb_path = out_dir.join("part.glb");

    let esc = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let harness = format!(
        r#"module harness

import demo
import mesh
import render
import vec3

function must_bytes(res: Result<Unit, Text>) -> Unit {{
  match res {{
    Ok(_) => return ()
    Err(e) => {{
      const _ = e
      return ()
    }}
  }}
}}

function main() -> Unit
effects {{ fs, io }}
{{
  const part = demo.mounting_flange(1.0, 0.32, 0.22, 6)
  const img = render.render_hero_png(part, 24, 18)
  must_bytes(file_write_bytes("{}", img))

  const m = mesh.extract_mesh(part, 12)
  must_bytes(file_write_bytes("{}", mesh.to_stl_binary(m)))
  must_bytes(file_write("{}", mesh.to_obj(m)))
  must_bytes(file_write_bytes("{}", mesh.to_glb(m, vec3.mat_aluminum())))
  print("OK")
}}
"#,
        esc(&png_path),
        esc(&stl_path),
        esc(&obj_path),
        esc(&glb_path)
    );

    let harness_path = out_dir.join("harness.rift");
    std::fs::write(&harness_path, harness).unwrap();

    let mut paths = package_modules();
    paths.push(harness_path);

    let output = Command::new(env!("CARGO_BIN_EXE_rift"))
        .args(["run", "--max-steps", "50000000", "--entry", "harness.main"])
        .args(&paths)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stdout={stdout}\nstderr={stderr}");
    assert_eq!(stdout.trim(), "OK");

    // 1. Validate PNG signature, IHDR dimensions (24x18 RGB), and IEND trailer.
    let png = std::fs::read(&png_path).unwrap();
    assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(read_u32_be(&png, 16), 24);
    assert_eq!(read_u32_be(&png, 20), 18);
    assert_eq!(png[24], 8); // 8-bit depth
    assert_eq!(png[25], 2); // RGB color type
    assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");

    // 2. Validate binary STL size == 84 + 50 * tri_count.
    let stl = std::fs::read(&stl_path).unwrap();
    assert!(stl.len() > 84);
    let tri_count = read_u32_le(&stl, 80) as usize;
    assert!(tri_count > 100, "expected >100 tris, got {tri_count}");
    assert_eq!(stl.len(), 84 + 50 * tri_count);

    // 3. Validate Wavefront OBJ vertices, normals, and face count.
    let obj = std::fs::read_to_string(&obj_path).unwrap();
    let nv = obj.lines().filter(|l| l.starts_with("v ")).count();
    let nvn = obj.lines().filter(|l| l.starts_with("vn ")).count();
    let nf = obj.lines().filter(|l| l.starts_with("f ")).count();
    assert!(nv > 50);
    assert_eq!(nv, nvn);
    assert_eq!(nf, tri_count);

    // 4. Validate glTF 2.0 binary GLB header + JSON & BIN chunks.
    let glb = std::fs::read(&glb_path).unwrap();
    assert_eq!(read_u32_le(&glb, 0), 0x4654_6C67); // "glTF"
    assert_eq!(read_u32_le(&glb, 4), 2); // version 2
    assert_eq!(read_u32_le(&glb, 8) as usize, glb.len());
    let json_len = read_u32_le(&glb, 12) as usize;
    assert_eq!(read_u32_le(&glb, 16), 0x4E4F_534A); // "JSON"
    let json_text = std::str::from_utf8(&glb[20..20 + json_len]).unwrap();
    assert!(json_text.contains("\"version\":\"2.0\""));
    assert!(json_text.contains("\"generator\":\"rift-3d\""));
    let bin_hdr = 20 + json_len;
    let bin_len = read_u32_le(&glb, bin_hdr) as usize;
    assert_eq!(read_u32_le(&glb, bin_hdr + 4), 0x004E_4942); // "BIN\0"
    assert_eq!(bin_hdr + 8 + bin_len, glb.len());
}
