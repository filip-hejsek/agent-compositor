# 08 Configurable output and screenshot limits

## Goal

Make the virtual output's size (and optionally scale) configurable, and keep every
screenshot within the model's image limits by downscaling when needed. This replaces
the TODO.md open question about the output size.

## Image limits

Images in tool results are not downscaled by the Claude API, and oversized ones are
rejected; don't count on MCP hosts to resize either. Limits (Nov 2026):

- Current models (Opus 4.7 and later): at most 2576 px on the long edge and at most
  4784 visual tokens, where tokens = ⌈w/28⌉ × ⌈h/28⌉ (about 3.75 MP).
- Earlier models: at most 1568 px on the long edge, about 1.15 MP.
- When one request carries more than 20 images, a stricter per-side limit applies.
  Long sessions reach that quickly, so smaller default screenshots are worth it.
- Each screenshot costs roughly 1,000–1,800 input tokens; the host owns the context,
  so the server can't prune old screenshots.

Today screenshots are at most 1280×720 (46 × 26 = 1196 tokens), inside every limit.
A larger output or scale 2 would break that.

## Design

1. **Configuration**: command-line options for the binary, e.g.
   `agent-compositor --output-size 1920x1080 --scale 2 --max-screenshot 1568`.
   Keep the parsing small (no clap needed for three options, though clap is fine).
   `Tessera::new` takes the output size and scale (a small config struct, with the
   current values as `Default`). The MCP server passes it through.
2. **Downscaling**: `Tessera` keeps rendering at full resolution; the MCP layer (or
   a library helper) downscales images whose long edge exceeds `max_screenshot`
   (default: 1568, safe for all models) or whose token count exceeds the budget.
   Use the same resampling as `zoom` (`resample` in `src/resample.rs`).
3. **Coordinate mapping**: the stale-screenshot frame (`ScreenshotFrame` in
   `src/input.rs`) stores the output scale today; generalize it to the factor from
   image pixels to logical pixels (output scale × downscale factor), and use it in
   `pointer_move`, `cursor_position` and `zoom` (`Tessera::zoom` already maps the
   region through `frame.scale`). Coordinates from the model are in the downscaled
   image's pixels.
4. **Scale**: setting a scale on the output (`Output::change_current_state` with
   `Scale::Integer(2)` or fractional) makes clients render HiDPI buffers. The
   renderer already uses the output scale; check that screenshots, popups and input
   mapping are right at scale 2. If fractional scales need
   `wp_fractional_scale_v1` and `wp_viewporter`, leave fractional out.
5. **Zoom gains resolution**: with downscaled screenshots, `zoom` shows the region at
   up to full resolution before upscaling. Update its description if needed.
6. `screenshot`'s text (`Window 3, 668×458 pixels.`) and `list_windows`' `size`
   must give the downscaled size, since that is the coordinate space.

## Testing

- `--output-size 2560x1440`: a maximized Chromium window (`--start-maximized` or
  `resize_window`) screenshots at most 1568 wide; clicks on known elements land
  right.
- `--scale 2`: GTK and Chromium render sharp text; screenshots are 2× the logical
  size (then downscaled if over the limit); clicks land right.
- Unit tests for the downscale-factor calculation (long edge, token budget, never
  upscale) and for the generalized coordinate mapping.

## Done when

- Options are documented in README.md, defaults unchanged (1280×720, scale 1),
  screenshots never exceed the configured limit, and DECISIONS.md records the
  defaults and why.
