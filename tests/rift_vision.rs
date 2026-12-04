mod common;

use common::TestDir;
use std::path::{Path, PathBuf};
use std::process::Command;

const PACKAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/packages/rift-vision");

fn package_modules() -> Vec<PathBuf> {
    let root = Path::new(PACKAGE);
    vec![
        root.join("image.rift"),
        root.join("filters.rift"),
        root.join("features.rift"),
        root.join("demo.rift"),
    ]
}

fn read_u32_be(bytes: &[u8], off: usize) -> u32 {
    u32::from_be_bytes(bytes[off..off + 4].try_into().unwrap())
}

#[test]
fn rift_vision_checks_cleanly_and_installs_as_package() {
    let output = common::bounded("rift check rift-vision", || {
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
    let project = TestDir::new("rift-vision-pkg");
    let store = TestDir::new("rift-vision-store");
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
    let add = common::bounded("rift pkg add rift-vision", || {
        Command::new(env!("CARGO_BIN_EXE_rift"))
            .args(["pkg", "add", "rift-vision", PACKAGE])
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
fn rift_vision_pipeline_detects_orientation_lines_blobs_and_roundtrips_png() {
    let out_dir = TestDir::new("rift-vision-out");
    let png_path = out_dir.join("annotated.png");
    let esc = |p: &Path| p.to_string_lossy().replace('\\', "/");

    let harness = format!(
        r#"module harness

import image
import filters
import features
import demo

function main() -> Unit
effects {{ fs, io }}
{{
  // 1. Encode -> decode stored PNG roundtrip on a small RGB image
  const small_gray = image.resize_gray(demo.make_synthetic_scene(60, 45, 22.0), 16, 12)
  const small_rgb = image.gray_to_rgb(small_gray)
  const encoded = image.encode_png(small_rgb)
  const roundtrip_ok = match image.decode_stored_png(encoded) {{
    Ok(dec) => dec.width == 16 && dec.height == 12 && bytes_length(dec.rgb) == bytes_length(small_rgb.rgb) && dec.rgb[0] == small_rgb.rgb[0] && dec.rgb[100] == small_rgb.rgb[100]
    Err(_) => false
  }}

  // 2. Full CV pipeline on a 96x72 rotated L-shaped synthetic scene (22 deg)
  const scene = demo.make_synthetic_scene(96, 72, 22.0)
  const edges = filters.canny_edges(scene, 0.08, 0.18)
  const est_angle = features.dominant_manhattan_angle(scene)
  const lines = features.hough_lines(edges, 12, 6)
  const thresh = filters.otsu_threshold(scene)
  const mask = filters.erode_3x3(filters.dilate_3x3(filters.threshold_binary(scene, thresh)))
  const blobs = features.connected_components(mask, 10)

  var edge_count = 0
  var i = 0
  while i < list_length<F64>(edges.pixels) {{
    if edges.pixels[i] >= 0.5 {{
      edge_count = edge_count + 1
    }}
    i = i + 1
  }}

  var ann = image.gray_to_rgb(scene)
  if list_length<features.HoughLine>(lines) > 0 {{
    ann = features.draw_hough_line(ann, lines[0], 34, 211, 238)
  }}
  if list_length<features.Blob>(blobs) > 0 {{
    const b0 = blobs[0]
    ann = image.draw_rect(ann, b0.x0, b0.y0, b0.x1, b0.y1, 52, 211, 153)
  }}
  match file_write_bytes("{}", image.encode_png(ann)) {{
    Ok(_) => {{}}
    Err(e) => print("ERR:" + e)
  }}

  const angle_ok = f64_abs(est_angle - 22.0) < 2.5
  const edges_ok = edge_count > 80
  const lines_ok = list_length<features.HoughLine>(lines) >= 3
  const thresh_ok = thresh >= 0.1 && thresh <= 0.65
  const blobs_ok = list_length<features.Blob>(blobs) == 2 && blobs[0].area > blobs[1].area

  if roundtrip_ok && angle_ok && edges_ok && lines_ok && thresh_ok && blobs_ok {{
    print("OK")
  }} else {{
    print("FAIL angle=" + text_of_f64(est_angle) + " edges=" + text_of_int(edge_count) + " lines=" + text_of_int(list_length<features.HoughLine>(lines)) + " thresh=" + text_of_f64(thresh) + " blobs=" + text_of_int(list_length<features.Blob>(blobs)))
  }}
}}
"#,
        esc(&png_path)
    );

    let harness_path = out_dir.join("harness.rift");
    std::fs::write(&harness_path, harness).unwrap();

    let mut paths = package_modules();
    paths.push(harness_path);

    let output = common::bounded("rift run rift-vision harness", || {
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

    // Validate PNG signature, IHDR (96x72 8-bit RGB), and IEND trailer.
    let png = std::fs::read(&png_path).unwrap();
    assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(read_u32_be(&png, 16), 96);
    assert_eq!(read_u32_be(&png, 20), 72);
    assert_eq!(png[24], 8);
    assert_eq!(png[25], 2);
    assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
}

#[test]
fn rift_vision_regressions_otsu_hysteresis_hough_seam_and_png_checks() {
    let out_dir = TestDir::new("rift-vision-reg");
    let harness = r#"module harness

import image
import filters
import features

function main() -> Unit
effects { io }
{
  // 1. Otsu preserves both classes on pure black-and-white [0.0, 1.0] input
  const bw = image.GrayImage { width: 2, height: 1, pixels: [0.0, 1.0] }
  const t_bw = filters.otsu_threshold(bw)
  const bin_bw = filters.threshold_binary(bw, t_bw)
  const otsu_ok = bin_bw.pixels[0] < 0.5 && bin_bw.pixels[1] > 0.5

  // 2. Canny hysteresis propagates through a long chain of connected weak edges
  var px: List<F64> = []
  var y = 0
  while y < 32 {
    var x = 0
    while x < 32 {
      if x < 16 {
        px = list_push<F64>(px, 0.0)
      } else if y < 8 {
        px = list_push<F64>(px, 1.0)
      } else if y < 15 {
        px = list_push<F64>(px, 1.0 - f64_of_int(y - 7) * 0.1)
      } else {
        px = list_push<F64>(px, 0.3)
      }
      x = x + 1
    }
    y = y + 1
  }
  const step_img = image.GrayImage { width: 32, height: 32, pixels: px }
  const edges = filters.canny_edges(step_img, 0.08, 0.40)
  // Row 28 is >15 pixels below the strong section (rows 0..10) and must stay connected via hysteresis.
  var lower_hits = 0
  var xx = 14
  while xx <= 18 {
    if edges.pixels[28 * 32 + xx] >= 0.5 {
      lower_hits = lower_hits + 1
    }
    xx = xx + 1
  }
  const hyst_ok = lower_hits >= 1

  // 2b. low_thresh = 0.0 must not flood suppressed 0.0 pixels across the image
  const edges_zero = filters.canny_edges(step_img, 0.0, 0.40)
  const zero_flood_ok = edges_zero.pixels[0] < 0.5 && edges_zero.pixels[16 * 32 + 2] < 0.5 && edges_zero.pixels[16 * 32 + 29] < 0.5

  // 3. Hough deduplicates across the 0/180 angular seam for vertical line x = 20
  var hpx: List<F64> = []
  var hy = 0
  while hy < 80 {
    var hx = 0
    while hx < 80 {
      hpx = list_push<F64>(hpx, if hx == 20 { 1.0 } else { 0.0 })
      hx = hx + 1
    }
    hy = hy + 1
  }
  const vline = image.GrayImage { width: 80, height: 80, pixels: hpx }
  const hlines = features.hough_lines(vline, 40, 2)
  const hough_ok = list_length<features.HoughLine>(hlines) == 1

  // 4. Corrupt Adler-32 checksum is rejected by decode_stored_png
  const tiny_rgb = image.gray_to_rgb(bw)
  const valid_png = image.encode_png(tiny_rgb)
  const corrupt_idx = bytes_length(valid_png) - 20
  const corrupt_png = bytes_set(valid_png, corrupt_idx, u8_wrap(int_of_u8(valid_png[corrupt_idx]) ^ 1))
  const adler_ok = match image.decode_stored_png(corrupt_png) {
    Ok(_) => false
    Err(_) => true
  }

  if otsu_ok && hyst_ok && zero_flood_ok && hough_ok && adler_ok {
    print("OK")
  } else {
    print("FAIL otsu=" + (if otsu_ok { "1" } else { "0" }) + " hyst=" + (if hyst_ok { "1" } else { "0" }) + " hough=" + text_of_int(list_length<features.HoughLine>(hlines)) + " adler=" + (if adler_ok { "1" } else { "0" }))
  }
}
"#;
    let harness_path = out_dir.join("harness.rift");
    std::fs::write(&harness_path, harness).unwrap();
    let mut paths = package_modules();
    paths.push(harness_path);

    let output = common::bounded("rift run rift-vision regressions", || {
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
}
