# rift-vision

Zero-dependency pure-Rift computer vision and image processing package. Compiles to native machine code (ARM64 / x86_64) or standalone zero-import WebAssembly (`rift build --wasm --js`).

## Modules

- `image`: `GrayImage`, `RgbImage`, perceptual BT.709 grayscale conversion (`rgb_to_gray`, `gray_to_rgb`), bilinear `resize_gray`, `crop_gray`, `draw_rect`, `draw_line`, pure-Rift 8-bit RGB PNG encoder (`encode_png`) and stored-PNG decoder (`decode_stored_png`).
- `filters`: separable 3×3 `gaussian_blur_3x3`, `sobel_gradients` (magnitude + orientation), `canny_edges` (Gaussian → Sobel → non-maximum suppression → hysteresis), `otsu_threshold`, `threshold_binary`, and morphological `dilate_3x3` / `erode_3x3`.
- `features`: Standard Hough Transform line detector (`hough_lines`, `draw_hough_line`), gradient-weighted `dominant_manhattan_angle` orientation estimator (`[0°, 90°)`), and 4-connected component labeling (`connected_components`) returning sorted `Blob`s with bounding boxes, area, and centroids.
- `demo`: Generates a rotated synthetic L-shaped aerial roof scene (`22°`), runs the full edge → Hough → Manhattan orientation → Otsu → morphology → connected-components pipeline, and saves `/tmp/rift-vision-demo/{input,edges,annotated}.png`.

## Usage

```sh
# Check types, contracts, and inline examples
rift check packages/rift-vision

# Run the synthetic vision pipeline demo
mkdir -p /tmp/rift-vision-demo
rift run --max-steps 500000000 --entry demo.main packages/rift-vision
```

Use as a local dependency in any Rift project:

```sh
rift pkg add rift-vision path/to/packages/rift-vision
```
