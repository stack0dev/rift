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
    let output = common::bounded("rift check rift-3d", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["check", PACKAGE])
            .output()
            .unwrap()
    });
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
    let init = common::bounded("rift pkg init", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["pkg", "init"])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
    assert!(
        init.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&init.stdout),
        String::from_utf8_lossy(&init.stderr)
    );
    let add = common::bounded("rift pkg add rift-3d", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["pkg", "add", "rift-3d", PACKAGE])
            .env("RIFT_STORE_DIR", &store)
            .current_dir(&project)
            .output()
            .unwrap()
    });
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

    let output = common::bounded("rift run rift-3d harness", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", "--max-steps", "50000000", "--entry", "harness.main"])
            .args(&paths)
            .output()
            .unwrap()
    });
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

#[test]
fn rift_3d_compiles_to_standalone_wasm() {
    let out_dir = TestDir::new("rift-3d-wasm");
    let entry_path = out_dir.join("wasm_entry.rift");
    std::fs::write(
        &entry_path,
        r#"module wasm_entry

import mesh
import png
import sdf
import vec3

function make_flange_glb(resolution: I64) -> Bytes {
  const disc = sdf.bevel(sdf.cylinder(1.0, 0.22), 0.03)
  const hole = sdf.move_by(sdf.cylinder(0.09, 0.5), 0.65, 0.0, 0.0)
  const part = sdf.cut(disc, sdf.polar_array(hole, 6))
  const m = mesh.extract_mesh(part, resolution)
  return mesh.to_glb(m, vec3.mat_aluminum())
}

function make_tiny_png() -> Bytes {
  return png.encode_rgb(2, 2, bytes_of_text("RGBRGBRGBRGB"))
}

function main() -> I64 {
  return bytes_length(make_flange_glb(8)) + bytes_length(make_tiny_png())
}
"#,
    )
    .unwrap();

    let out_wasm = out_dir.join("rift3d.wasm");
    let root = Path::new(PACKAGE);
    let build = common::bounded("rift-3d wasm build", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "build",
                "--wasm",
                "--js",
                "--entry",
                "wasm_entry.main",
                "-o",
                out_wasm.to_str().unwrap(),
            ])
            .arg(root.join("vec3.rift"))
            .arg(root.join("sdf.rift"))
            .arg(root.join("png.rift"))
            .arg(root.join("mesh.rift"))
            .arg(&entry_path)
            .output()
            .unwrap()
    });
    assert!(
        build.status.success(),
        "rift-3d wasm build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let wasm_bytes = std::fs::read(&out_wasm).unwrap();
    assert!(wasm_bytes.starts_with(b"\0asm"));
    assert!(out_dir.join("rift3d.mjs").exists());
    assert!(out_dir.join("rift3d.d.ts").exists());
}

#[test]
fn rift_3d_regression_watertight_cone_polar_and_empty_glb() {
    let out_dir = TestDir::new("rift-3d-reg");
    let obj_path = out_dir.join("sphere.obj");
    let empty_glb_path = out_dir.join("empty.glb");
    let esc = |p: &Path| p.to_string_lossy().replace('\\', "/");

    let harness = format!(
        r#"module harness

import mesh
import sdf
import vec3

function must(res: Result<Unit, Text>) -> Unit {{
  match res {{
    Ok(_) => return ()
    Err(_) => return ()
  }}
}}

function main() -> Unit
effects {{ fs, io }}
{{
  // 1. Exact capped-cone distance at rim outside corner (1.1, -1.1, 0) -> sqrt(0.02) ~= 0.141421
  const d_cone = sdf.eval_sdf(sdf.cone(1.0, 2.0), vec3.v3(1.1, -1.1, 0.0))
  const cone_ok = f64_abs(d_cone - f64_sqrt(0.02)) < 0.0001

  // 2. polar_array preserves the original instance at (0, 0, 2)
  const pa = sdf.polar_array(sdf.move_by(sdf.sphere(0.25), 0.0, 0.0, 2.0), 4)
  const polar_ok = sdf.eval_sdf(pa, vec3.v3(0.0, 0.0, 2.0)) < -0.24 && sdf.eval_sdf(pa, vec3.v3(2.0, 0.0, 0.0)) < -0.24

  // 3. Negative smooth blend radius does not shrink bounds
  const su_bb = sdf.bounds_of(sdf.smooth_union(sdf.sphere(1.0), sdf.sphere(1.0), -1.0))
  const bounds_ok = su_bb.min.x <= -0.99 && su_bb.max.x >= 0.99

  // 4. Watertight sphere mesh (including x=0, y=0, z=0 boundary edge intervals)
  const sm = mesh.extract_mesh(sdf.sphere(1.0), 10)
  must(file_write("{}", mesh.to_obj(sm)))

  // 5. Empty mesh produces a valid glTF 2.0 empty scene without zero-length BIN chunk
  const em = mesh.extract_mesh(sdf.cut(sdf.sphere(1.0), sdf.sphere(1.0)), 8)
  must(file_write_bytes("{}", mesh.to_glb(em, vec3.mat_aluminum())))

  if cone_ok && polar_ok && bounds_ok {{
    print("OK")
  }} else {{
    print("FAIL cone=" + text_of_f64(d_cone))
  }}
}}
"#,
        esc(&obj_path),
        esc(&empty_glb_path)
    );
    let harness_path = out_dir.join("harness.rift");
    std::fs::write(&harness_path, harness).unwrap();
    let mut paths = package_modules();
    paths.push(harness_path);

    let output = common::bounded("rift run rift-3d regressions", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["run", "--max-steps", "50000000", "--entry", "harness.main"])
            .args(&paths)
            .output()
            .unwrap()
    });
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "OK");

    // Verify sphere mesh is closed (every undirected edge has incidence 2).
    let obj = std::fs::read_to_string(&obj_path).unwrap();
    let mut edge_counts: std::collections::HashMap<(usize, usize), usize> =
        std::collections::HashMap::new();
    for line in obj.lines() {
        if let Some(rest) = line.strip_prefix("f ") {
            let verts: Vec<usize> = rest
                .split_whitespace()
                .map(|tok| tok.split('/').next().unwrap().parse::<usize>().unwrap())
                .collect();
            assert_eq!(verts.len(), 3);
            for (a, b) in [
                (verts[0], verts[1]),
                (verts[1], verts[2]),
                (verts[2], verts[0]),
            ] {
                let key = if a < b { (a, b) } else { (b, a) };
                *edge_counts.entry(key).or_insert(0) += 1;
            }
        }
    }
    assert!(edge_counts.len() > 50, "expected nonempty closed mesh");
    let open_edges = edge_counts.values().filter(|&&c| c != 2).count();
    assert_eq!(
        open_edges, 0,
        "sphere mesh has {open_edges} non-manifold/open edges"
    );

    // Verify empty GLB has JSON chunk only and no zero-count accessors.
    let glb = std::fs::read(&empty_glb_path).unwrap();
    assert_eq!(read_u32_le(&glb, 0), 0x4654_6C67);
    assert_eq!(read_u32_le(&glb, 8) as usize, glb.len());
    let json_len = read_u32_le(&glb, 12) as usize;
    assert_eq!(20 + json_len, glb.len(), "empty GLB should omit BIN chunk");
    let json_text = std::str::from_utf8(&glb[20..20 + json_len]).unwrap();
    assert!(!json_text.contains("\"accessors\""));
    assert!(!json_text.contains("\"nodes\""));
}

#[test]
fn rift_3d_exact_polygon_roof_builder_exports_glb_obj_png_and_textured_ortho() {
    let out_dir = TestDir::new("rift-3d-roof");
    let glb_path = out_dir.join("demo_house.glb");
    let obj_path = out_dir.join("demo_house.obj");
    let png_path = out_dir.join("demo_hero.png");
    let sheet_path = out_dir.join("demo_sheet.png");

    // 1. Run `roof_cli.main --demo --validate --strict` CLI end-to-end.
    let demo_run = common::bounded("rift run roof_cli.main --demo", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--demo",
                "--validate",
                "--strict",
                "--glb",
                glb_path.to_str().unwrap(),
                "--obj",
                obj_path.to_str().unwrap(),
                "--png",
                png_path.to_str().unwrap(),
                "--sheet",
                sheet_path.to_str().unwrap(),
                "--width",
                "48",
                "--height",
                "36",
            ])
            .output()
            .unwrap()
    });
    let stdout = String::from_utf8_lossy(&demo_run.stdout);
    let stderr = String::from_utf8_lossy(&demo_run.stderr);
    assert!(
        demo_run.status.success(),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("\"ok\":true"), "{stdout}");
    assert!(stdout.contains("\"error_count\":0"), "{stdout}");

    // Validate multi-part GLB structure: header, JSON chunk, BIN chunk, materials, named nodes.
    let glb = std::fs::read(&glb_path).unwrap();
    assert_eq!(read_u32_le(&glb, 0), 0x4654_6C67);
    assert_eq!(read_u32_le(&glb, 4), 2);
    assert_eq!(read_u32_le(&glb, 8) as usize, glb.len());
    let json_len = read_u32_le(&glb, 12) as usize;
    assert_eq!(read_u32_le(&glb, 16), 0x4E4F_534A);
    let json_txt = std::str::from_utf8(&glb[20..20 + json_len]).unwrap();
    assert!(json_txt.contains("\"name\":\"house_walls\""), "{json_txt}");
    assert!(json_txt.contains("\"name\":\"edges_ridge\""), "{json_txt}");
    assert!(json_txt.contains("\"name\":\"edges_valley\""), "{json_txt}");
    assert!(json_txt.contains("\"name\":\"edges_eave\""), "{json_txt}");
    assert!(json_txt.contains("\"name\":\"edges_rake\""), "{json_txt}");
    assert!(
        json_txt.contains("\"name\":\"edges_flashing\""),
        "{json_txt}"
    );
    let bin_hdr = 20 + json_len;
    let bin_len = read_u32_le(&glb, bin_hdr) as usize;
    assert_eq!(read_u32_le(&glb, bin_hdr + 4), 0x004E_4942);
    assert_eq!(bin_hdr + 8 + bin_len, glb.len());

    // Validate named OBJ groups and companion MTL library.
    let obj = std::fs::read_to_string(&obj_path).unwrap();
    assert!(obj.contains("mtllib demo_house.mtl"), "{obj}");
    assert!(obj.contains("o house_walls"), "{obj}");
    assert!(obj.contains("usemtl house_walls"), "{obj}");
    assert!(obj.contains("o edges_ridge"), "{obj}");
    let mtl = std::fs::read_to_string(out_dir.join("demo_house.mtl")).unwrap();
    assert!(mtl.contains("newmtl house_walls"), "{mtl}");

    // Validate hero PNG (48x36) and 2x2 contact sheet PNG (96x72).
    let hero = std::fs::read(&png_path).unwrap();
    assert_eq!(&hero[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(read_u32_be(&hero, 16), 48);
    assert_eq!(read_u32_be(&hero, 20), 36);
    let sheet = std::fs::read(&sheet_path).unwrap();
    assert_eq!(&sheet[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(read_u32_be(&sheet, 16), 96);
    assert_eq!(read_u32_be(&sheet, 20), 72);

    // 2. Run `roof.main --in roof.json --ortho <png>` and verify embedded PNG texture + TEXCOORD_0 in GLB.
    let json_in = out_dir.join("rafter_roof.json");
    let textured_glb = out_dir.join("textured_house.glb");
    let textured_obj = out_dir.join("textured_house.obj");
    std::fs::write(
        &json_in,
        r#"{
  "facets": [
    {
      "id": "south",
      "outer": [[0, 0], [10, 0], [10, 5], [0, 5]],
      "holes": [[ [3, 1], [5, 1], [5, 3], [3, 3] ]],
      "plane": [0.0, 0.5, 3.0],
      "pitch_12": 6.0
    },
    {
      "id": "north",
      "outer": [[0, 5], [10, 5], [10, 10], [0, 10]],
      "plane": [0.0, -0.5, 8.0],
      "pitch_12": 6.0
    }
  ],
  "edges": [
    { "p0": [0, 5], "p1": [10, 5], "kind": "ridge" },
    { "p0": [0, 0], "p1": [10, 0], "kind": "eave" },
    { "p0": [0, 10], "p1": [10, 10], "kind": "eave" }
  ],
  "uv_bounds": [0, 0, 10, 10],
  "wall_height": 3.0
}"#,
    )
    .unwrap();

    let tex_run = common::bounded("rift run roof_cli.main --in --ortho", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                json_in.to_str().unwrap(),
                "--ortho",
                png_path.to_str().unwrap(),
                "--glb",
                textured_glb.to_str().unwrap(),
                "--obj",
                textured_obj.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        tex_run.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&tex_run.stdout),
        String::from_utf8_lossy(&tex_run.stderr)
    );
    let tglb = std::fs::read(&textured_glb).unwrap();
    assert_eq!(read_u32_le(&tglb, 0), 0x4654_6C67);
    assert_eq!(read_u32_le(&tglb, 8) as usize, tglb.len());
    let tjson_len = read_u32_le(&tglb, 12) as usize;
    let tjson = std::str::from_utf8(&tglb[20..20 + tjson_len]).unwrap();
    assert!(tjson.contains("\"TEXCOORD_0\""), "{tjson}");
    assert!(tjson.contains("\"baseColorTexture\""), "{tjson}");
    assert!(tjson.contains("\"mimeType\":\"image/png\""), "{tjson}");
    assert!(tjson.contains("\"name\":\"roof_textured\""), "{tjson}");
    let tbin_hdr = 20 + tjson_len;
    let tbin_len = read_u32_le(&tglb, tbin_hdr) as usize;
    assert_eq!(read_u32_le(&tglb, tbin_hdr + 4), 0x004E_4942);
    assert_eq!(tbin_hdr + 8 + tbin_len, tglb.len());
    // Verify textured OBJ writes vt UVs, mtllib/usemtl, MTL map_Kd, and companion PNG texture.
    let tobj = std::fs::read_to_string(&textured_obj).unwrap();
    assert!(tobj.contains("mtllib textured_house.mtl"), "{tobj}");
    assert!(tobj.contains("vt "), "{tobj}");
    assert!(tobj.contains("usemtl roof_orthophoto"), "{tobj}");
    let tmtl = std::fs::read_to_string(out_dir.join("textured_house.mtl")).unwrap();
    assert!(
        tmtl.contains("map_Kd -clamp on textured_house_tex_0.png"),
        "{tmtl}"
    );
    assert!(out_dir.join("textured_house_tex_0.png").exists());

    // 3. Broken roof JSON triggers seam_gap, plan_gap, facet_overlap, dangling_edge, fails --strict,
    //    and writes bright-magenta `defects_highlight` overlays into the GLB.
    let broken_in = out_dir.join("broken_roof.json");
    let broken_glb = out_dir.join("broken_house.glb");
    std::fs::write(
        &broken_in,
        r#"{
  "facets": [
    { "id": "a", "outer": [[0, 0], [10, 0], [10, 5], [0, 5]], "plane": [0.0, 0.5, 3.0], "pitch_12": 6.0 },
    { "id": "b", "outer": [[0, 5], [10, 5], [10, 10], [0, 10]], "plane": [0.0, -0.5, 9.0], "pitch_12": 6.0 },
    { "id": "c", "outer": [[10.15, 0], [14, 0], [14, 5], [10.15, 5]], "plane": [0.0, 0.5, 3.0], "pitch_12": 6.0 },
    { "id": "d", "outer": [[2, 1], [4, 1], [4, 3], [2, 3]], "plane": [0.0, 0.25, 4.5], "pitch_12": 3.0 }
  ],
  "edges": [
    { "p0": [20, 20], "p1": [24, 20], "kind": "ridge" }
  ],
  "ground_z": 0.0
}"#,
    )
    .unwrap();
    let broken_run = common::bounded("rift run roof_cli.main --strict broken", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                broken_in.to_str().unwrap(),
                "--validate",
                "--strict",
                "--highlight-errors",
                "--glb",
                broken_glb.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        !broken_run.status.success(),
        "expected --strict to fail on broken roof"
    );
    let b_out = String::from_utf8_lossy(&broken_run.stdout);
    assert!(b_out.contains("\"ok\":false"), "{b_out}");
    assert!(b_out.contains("\"seam_gap\""), "{b_out}");
    assert!(b_out.contains("\"plan_gap\""), "{b_out}");
    assert!(b_out.contains("\"facet_overlap\""), "{b_out}");
    assert!(b_out.contains("\"dangling_edge\""), "{b_out}");
    let bglb = std::fs::read(&broken_glb).unwrap();
    let bjson_len = read_u32_le(&bglb, 12) as usize;
    let bjson = std::str::from_utf8(&bglb[20..20 + bjson_len]).unwrap();
    assert!(bjson.contains("\"name\":\"defects_highlight\""), "{bjson}");
    assert!(bjson.contains("\"name\":\"edge_defect\""), "{bjson}");
}

#[test]
fn rift_3d_global_roof_solver_snaps_seams_plan_gaps_and_roundtrips_json() {
    let out_dir = TestDir::new("rift-3d-solve");
    let solved_json = out_dir.join("solved.json");
    let solved_glb = out_dir.join("solved.glb");

    // 1. Run --demo-broken --solve --validate --strict --out-json --glb: must converge to 0 errors.
    let solve_run = common::bounded("rift run roof_cli --demo-broken --solve", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--demo-broken",
                "--solve",
                "--validate",
                "--strict",
                "--out-json",
                solved_json.to_str().unwrap(),
                "--glb",
                solved_glb.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        solve_run.status.success(),
        "solve failed:\n{}\n{}",
        String::from_utf8_lossy(&solve_run.stdout),
        String::from_utf8_lossy(&solve_run.stderr)
    );
    let s_out = String::from_utf8_lossy(&solve_run.stdout);
    assert!(s_out.contains("\"ok\":true"), "{s_out}");
    assert!(s_out.contains("\"before_errors\":4"), "{s_out}");
    assert!(s_out.contains("\"after_errors\":0"), "{s_out}");
    assert!(s_out.contains("\"plan_gaps_closed\":1"), "{s_out}");
    assert!(s_out.contains("\"vertices_snapped\":0"), "{s_out}");
    assert!(solved_json.exists());
    assert!(solved_glb.exists());

    // 2. Re-validate the exported --out-json file directly under --strict (0 errors, round-trip fidelity).
    let recheck = common::bounded("rift run roof_cli --in solved.json --strict", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                solved_json.to_str().unwrap(),
                "--validate",
                "--strict",
            ])
            .output()
            .unwrap()
    });
    assert!(
        recheck.status.success(),
        "recheck failed:\n{}\n{}",
        String::from_utf8_lossy(&recheck.stdout),
        String::from_utf8_lossy(&recheck.stderr)
    );
    let r_out = String::from_utf8_lossy(&recheck.stdout);
    assert!(r_out.contains("\"ok\":true"), "{r_out}");
    assert!(r_out.contains("\"error_count\":0"), "{r_out}");

    // 3. Explicit JSON `lidar_stats` (without optional `szz`) anchors high-count facet while snapping ridge gap.
    let lidar_in = out_dir.join("lidar_anchored.json");
    let lidar_out = out_dir.join("lidar_solved.json");
    std::fs::write(
        &lidar_in,
        r#"{
  "facets": [
    {
      "id": "main_south",
      "outer": [[0, 0], [10, 0], [10, 4], [0, 4]],
      "plane": [0.0, 0.5, 3.0],
      "pitch_12": 6.0,
      "lidar_stats": {
        "ox": 5.0, "oy": 2.0, "n": 4000.0,
        "sx": 0.0, "sy": 0.0, "sz": 16000.0,
        "sxx": 32000.0, "sxy": 0.0, "syy": 5333.333333333333,
        "sxz": 0.0, "syz": 2666.6666666666665
      }
    },
    {
      "id": "main_north",
      "outer": [[0, 4], [10, 4], [10, 8], [0, 8]],
      "plane": [0.0, -0.5, 7.35],
      "pitch_12": 6.0,
      "lidar_stats": {
        "ox": 5.0, "oy": 6.0, "n": 4.0,
        "sx": 0.0, "sy": 0.0, "sz": 17.4,
        "sxx": 32.0, "sxy": 0.0, "syy": 5.333333333333333,
        "sxz": 0.0, "syz": -2.6666666666666665
      }
    }
  ],
  "edges": [
    { "p0": [0, 4], "p1": [10, 4], "kind": "ridge" }
  ],
  "ground_z": 0.0
}"#,
    )
    .unwrap();
    let lidar_run = common::bounded("rift run roof_cli --in lidar_anchored.json --solve", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                lidar_in.to_str().unwrap(),
                "--solve",
                "--validate",
                "--strict",
                "--out-json",
                lidar_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        lidar_run.status.success(),
        "lidar solve failed:\n{}\n{}",
        String::from_utf8_lossy(&lidar_run.stdout),
        String::from_utf8_lossy(&lidar_run.stderr)
    );
    let l_out = String::from_utf8_lossy(&lidar_run.stdout);
    assert!(l_out.contains("\"ok\":true"), "{l_out}");
    assert!(l_out.contains("\"before_errors\":1"), "{l_out}");
    assert!(l_out.contains("\"after_errors\":0"), "{l_out}");
    assert!(l_out.contains("\"facet_diagnostics\":["), "{l_out}");
    assert!(lidar_out.exists());

    // 4. v2 contract end-to-end: dsm_stats, data_weight_scale, seam_role="step", lossless metadata
    //    passthrough in --out-json, and per-facet diagnostics (including height_rms_before/after & clamped).
    let v2_in = out_dir.join("v2_contract.json");
    let v2_out = out_dir.join("v2_contract_solved.json");
    std::fs::write(
        &v2_in,
        r#"{
  "facets": [
    {
      "id": "upper_main",
      "outer": [[0, 0], [4, 0], [4, 4], [0, 4]],
      "plane": [0.0, 0.0, 5.0],
      "pitch_12": 0.0,
      "lidar_stats": {
        "ox": 2.0, "oy": 2.0, "n": 100.0,
        "sx": 0.0, "sy": 0.0, "sz": 500.0,
        "sxx": 100.0, "sxy": 0.0, "syy": 100.0,
        "sxz": 0.0, "syz": 0.0, "szz": 2500.0
      },
      "dsm_stats": {
        "ox": 2.0, "oy": 2.0, "n": 100.0,
        "sx": 0.0, "sy": 0.0, "sz": 490.0,
        "sxx": 100.0, "sxy": 0.0, "syy": 100.0,
        "sxz": 0.0, "syz": 0.0, "szz": 2401.0
      },
      "data_weight_scale": 1.0,
      "evidence": { "accepted_count": 100, "weak_evidence": false }
    },
    {
      "id": "lower_porch",
      "outer": [[4, 0], [8, 0], [8, 4], [4, 4]],
      "plane": [0.0, 0.0, 4.4],
      "pitch_12": 0.0,
      "dsm_stats": {
        "ox": 6.0, "oy": 2.0, "n": 100.0,
        "sx": 0.0, "sy": 0.0, "sz": 440.0,
        "sxx": 100.0, "sxy": 0.0, "syy": 100.0,
        "sxz": 0.0, "syz": 0.0, "szz": 1936.0
      },
      "data_weight_scale": 0.25,
      "evidence": { "accepted_count": 100, "weak_evidence": true }
    }
  ],
  "edges": [
    {
      "p0": [4, 0], "p1": [4, 4],
      "kind": "eave",
      "seam_role": "step",
      "rafter_kind": "step_eave",
      "left_id": "upper_main",
      "right_id": "lower_porch",
      "upper_edge": true
    },
    {
      "p0": [0, 0], "p1": [4, 0],
      "kind": "eave",
      "seam_role": "outer"
    }
  ],
  "ground_z": 0.0
}"#,
    )
    .unwrap();
    let v2_run = common::bounded("rift run roof_cli --in v2_contract.json --solve", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                v2_in.to_str().unwrap(),
                "--solve",
                "--validate",
                "--strict",
                "--out-json",
                v2_out.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    });
    assert!(
        v2_run.status.success(),
        "v2 contract solve failed:\n{}\n{}",
        String::from_utf8_lossy(&v2_run.stdout),
        String::from_utf8_lossy(&v2_run.stderr)
    );
    let v2_stdout = String::from_utf8_lossy(&v2_run.stdout);
    assert!(v2_stdout.contains("\"ok\":true"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"after_errors\":0"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"facet_diagnostics\":["), "{v2_stdout}");
    assert!(v2_stdout.contains("\"id\":\"upper_main\""), "{v2_stdout}");
    assert!(v2_stdout.contains("\"id\":\"lower_porch\""), "{v2_stdout}");
    assert!(v2_stdout.contains("\"pitch_drift_12\":"), "{v2_stdout}");
    assert!(
        v2_stdout.contains("\"height_rms_before_m\":"),
        "{v2_stdout}"
    );
    assert!(v2_stdout.contains("\"height_rms_after_m\":"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"clamped\":false"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"max_section_disp_m\":"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"any_hit_limit\":false"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"sections_diag\":["), "{v2_stdout}");
    assert!(v2_stdout.contains("\"delta_pitch_deg\":"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"max_disp_m\":"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"hit_limit\":false"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"rms_before_m\":"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"rms_after_m\":"), "{v2_stdout}");
    assert!(v2_stdout.contains("\"sample_count\":100"), "{v2_stdout}");

    let v2_exported = std::fs::read_to_string(&v2_out).unwrap();
    assert!(v2_exported.contains("\"dsm_stats\":"), "{v2_exported}");
    assert!(
        v2_exported.contains("\"data_weight_scale\":0.25"),
        "{v2_exported}"
    );
    assert!(v2_exported.contains("\"evidence\":{"), "{v2_exported}");
    assert!(
        v2_exported.contains("\"seam_role\":\"step\""),
        "{v2_exported}"
    );
    assert!(
        v2_exported.contains("\"seam_role\":\"outer\""),
        "{v2_exported}"
    );
    assert!(
        v2_exported.contains("\"rafter_kind\":\"step_eave\""),
        "{v2_exported}"
    );
    assert!(
        v2_exported.contains("\"left_id\":\"upper_main\""),
        "{v2_exported}"
    );
    assert!(v2_exported.contains("\"upper_edge\":true"), "{v2_exported}");

    // 5. Opt-in --slope-aware-seam-snap: steep 12/12 gable crease with 0.95 m vertical offset
    //    (horiz = 0.475 m) stays unadmitted by default, closes to 0 errors with --slope-aware-seam-snap,
    //    while a genuine 1.50 m vertical step stays rejected.
    let steep_in = out_dir.join("steep_12_gable.json");
    std::fs::write(
        &steep_in,
        r#"{
  "facets": [
    {
      "id": "south_12",
      "outer": [[0, 0], [8, 0], [8, 4.475], [0, 4.475]],
      "plane": [0.0, 1.0, 3.0],
      "pitch_12": 12.0,
      "lidar_stats": {
        "ox": 0.0, "oy": 0.0, "n": 4.0,
        "sx": 16.0, "sy": 8.0, "sz": 20.0,
        "sxx": 100.0, "sxy": 32.0, "syy": 20.0,
        "sxz": 80.0, "syz": 44.0, "szz": 104.0
      }
    },
    {
      "id": "north_12",
      "outer": [[0, 4.475], [8, 4.475], [8, 8], [0, 8]],
      "plane": [0.0, -1.0, 11.0],
      "pitch_12": 12.0,
      "lidar_stats": {
        "ox": 0.0, "oy": 0.0, "n": 4.0,
        "sx": 16.0, "sy": 24.0, "sz": 20.0,
        "sxx": 100.0, "sxy": 96.0, "syy": 148.0,
        "sxz": 80.0, "syz": 116.0, "szz": 104.0
      }
    }
  ],
  "edges": [
    {
      "p0": [0, 4.475], "p1": [8, 4.475],
      "kind": "ridge",
      "seam_role": "continuous"
    }
  ],
  "ground_z": 0.0
}"#,
    )
    .unwrap();
    let steep_default = common::bounded("roof_cli steep default", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                steep_in.to_str().unwrap(),
                "--solve",
                "--lock-outer-xy",
                "--max-vertex-shift",
                "0.60",
                "--validate",
            ])
            .output()
            .unwrap()
    });
    assert!(
        steep_default.status.success(),
        "steep default failed:\n{}",
        String::from_utf8_lossy(&steep_default.stderr)
    );
    let steep_default_out = String::from_utf8_lossy(&steep_default.stdout);
    assert!(
        steep_default_out.contains("\"after_errors\":1"),
        "expected default flat cap to leave 0.95 m steep seam open: {steep_default_out}"
    );

    let steep_aware = common::bounded("roof_cli steep slope-aware", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                steep_in.to_str().unwrap(),
                "--solve",
                "--lock-outer-xy",
                "--max-vertex-shift",
                "0.60",
                "--slope-aware-seam-snap",
                "--validate",
                "--strict",
            ])
            .output()
            .unwrap()
    });
    assert!(
        steep_aware.status.success(),
        "steep slope-aware solve failed:\n{}\n{}",
        String::from_utf8_lossy(&steep_aware.stdout),
        String::from_utf8_lossy(&steep_aware.stderr)
    );
    let steep_aware_out = String::from_utf8_lossy(&steep_aware.stdout);
    assert!(
        steep_aware_out.contains("\"ok\":true") && steep_aware_out.contains("\"after_errors\":0"),
        "expected --slope-aware-seam-snap to close 0.95 m 12/12 seam cleanly: {steep_aware_out}"
    );

    // 5b. CLI rejects --slope-aware-seam-snap without --snap-vertices or --lock-outer-xy.
    let steep_missing_snap = common::bounded("roof_cli steep missing snap", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                steep_in.to_str().unwrap(),
                "--solve",
                "--slope-aware-seam-snap",
                "--validate",
            ])
            .output()
            .unwrap()
    });
    assert!(
        !steep_missing_snap.status.success(),
        "expected --slope-aware-seam-snap without --snap-vertices/--lock-outer-xy to fail"
    );

    // 5c. 1.20 m steep ridge with unmovable boundary endpoints (--snap-vertices only, no --lock-outer-xy)
    //     must prune the provisional span before LM so planes stay untouched (0 distortion).
    let steep_120_in = out_dir.join("steep_12_gable_120.json");
    std::fs::write(
        &steep_120_in,
        r#"{
  "facets": [
    {
      "id": "south_12",
      "outer": [[0, 0], [8, 0], [8, 4.60], [0, 4.60]],
      "plane": [0.0, 1.0, 3.0],
      "pitch_12": 12.0,
      "lidar_stats": {
        "ox": 0.0, "oy": 0.0, "n": 4.0,
        "sx": 16.0, "sy": 8.0, "sz": 20.0,
        "sxx": 100.0, "sxy": 32.0, "syy": 20.0,
        "sxz": 80.0, "syz": 44.0, "szz": 104.0
      }
    },
    {
      "id": "north_12",
      "outer": [[0, 4.60], [8, 4.60], [8, 8], [0, 8]],
      "plane": [0.0, -1.0, 11.0],
      "pitch_12": 12.0,
      "lidar_stats": {
        "ox": 0.0, "oy": 0.0, "n": 4.0,
        "sx": 16.0, "sy": 24.0, "sz": 20.0,
        "sxx": 100.0, "sxy": 96.0, "syy": 148.0,
        "sxz": 80.0, "syz": 116.0, "szz": 104.0
      }
    }
  ],
  "edges": [
    {
      "p0": [0, 4.60], "p1": [8, 4.60],
      "kind": "ridge",
      "seam_role": "continuous"
    }
  ],
  "ground_z": 0.0
}"#,
    )
    .unwrap();
    let steep_120_immovable = common::bounded("roof_cli steep 120 immovable", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args([
                "run",
                "--max-steps",
                "100000000",
                "--entry",
                "roof_cli.main",
                PACKAGE,
                "--",
                "--in",
                steep_120_in.to_str().unwrap(),
                "--solve",
                "--snap-vertices",
                "--max-vertex-shift",
                "0.60",
                "--slope-aware-seam-snap",
                "--validate",
            ])
            .output()
            .unwrap()
    });
    assert!(
        steep_120_immovable.status.success(),
        "steep 120 immovable failed:\n{}",
        String::from_utf8_lossy(&steep_120_immovable.stderr)
    );
    let s120_out = String::from_utf8_lossy(&steep_120_immovable.stdout);
    assert!(
        s120_out.contains("\"after_errors\":1")
            && s120_out.contains("\"vertices_snapped\":0")
            && s120_out.contains("\"max_plane_shift_m\":0"),
        "expected unclosed 1.20 m provisional span to be pruned without distorting planes: {s120_out}"
    );
}
