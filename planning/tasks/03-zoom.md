# 03 `zoom`

## Goal

Add the computer use tool's `zoom`: an enlarged image of a region of a window, so the
agent can read small text and see small controls.

## Spec

- Parameters: `window_id`, `region`: `[x0, y0, x1, y1]`, the top-left and
  bottom-right corners in the pixel space of the window's latest screenshot.
  Decide whether `x1, y1` are inclusive and say so in the description; exclusive
  matches how most image APIs work.
- Result: the region as an image, scaled up to fit the normal screenshot size (the
  output size, 1280×720) with its aspect ratio kept, plus a short text before the
  image: the region and the scale factor, e.g. `Region [100, 40, 420, 220] at 4×`.
- Zoom does **not** change the window's coordinate frame: later clicks still use
  the full screenshot's pixels, as in the computer use tool. Say so in the
  description.
- Errors (tool errors): no screenshot yet, window resized since (same checks as
  `Tessera::pointer_move`; factor them into one helper), region outside the
  screenshot, empty or inverted region.
- `read_only_hint = true`.

## Design notes

- In the computer use tool, screenshots are downscaled, and zoom shows a region at
  full resolution. Here screenshots are already at full resolution (1 image pixel =
  1 logical pixel at scale 1), so zoom can only upscale. That still helps: vision
  models read small text better when it is bigger. If task 08 adds downscaled
  screenshots, zoom first gains real resolution; keep the code general (map region
  → logical pixels → buffer pixels).
- Render the window anew rather than cropping the last screenshot (the server
  doesn't keep it): content may have changed since, which is fine, but the stale
  frame check above must still pass.
- Rendering must not count as a screenshot. `Tessera::screenshot` records the frame
  (`record_screenshot`); split rendering from recording, e.g. a private
  `render_window_image(id) -> Result<Screenshot, ScreenshotError>` used by both
  `screenshot` and a new `Tessera::zoom(id, region) -> Result<Screenshot, ...>`,
  or have the library return the full image and crop/scale in the MCP layer.
  Prefer the library: the stdin example may want zoom too.
- Scaling: cap the factor (8× is plenty; tiny regions shouldn't become 1280-wide
  blurs of 10 pixels) and use a smooth filter (bilinear or better). Options: the
  `image` crate (`imageops::resize` with `FilterType::CatmullRom` or `Lanczos3`),
  `fast_image_resize`, or a small hand-written bilinear scaler. Mind compile time
  and dependency weight; `image` with default features off is fine. Integer
  factors with nearest-neighbour keep pixels crisp, but text reads better smoothed;
  try both on small GTK text and pick by looking at the results.
- PNG encoding goes through `spawn_blocking`, as in `screenshot`.
- Add "Use zoom to read small text" to `INSTRUCTIONS`.

## Testing

- Zoom on the GTK test app's menu bar and on a Chromium list row; look at the images.
- Errors: inverted region, region outside, no screenshot, resized window
  (resize via a test page that calls `window.resizeTo`, or task 04's
  `resize_window`).
- Clicking after a zoom uses full-screenshot coordinates (smoke test).
- Unit tests for the region validation and the target-size calculation.

## Done when

- `zoom` works, is in README.md, and DECISIONS.md records the scaling choice.
