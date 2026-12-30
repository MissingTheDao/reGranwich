# Changelog

## 0.1.2 with reGranwich's additions
- `render::COLOR_BY_Q` (off by default): draws with a texture weight q interpolate their colours by it too.
- A draw call without vertices is skipped.
- Projective texture coordinates: `State::tex_coord4(s, t, r, q)` (glTexCoord4; r unused), `Vertex::q` (1 for
  `tex_coord`), carried through perspective subdivision and near clipping. A textured primitive with a q other than 1
  gets `PipelineKey::projective` and is drawn with retro-wgpu's `Semantic::TexCoordProj` layout: sampled at
  (s / q, t / q) per fragment, as GL does. Everything else keeps its draw path unchanged. `Vertex` and `PipelineKey`
  gain a field (struct literals need it).

## 0.1.2
- Stencil groups: `PipelineKey::stencil` / `State::stencil` values `0x40 | g` (write group g, 1..=63, where drawn;
  `0x40` writes 0), `0x80 | g` (draw only where group g was written, without the depth test) and `0xC0 | g` (draw
  everywhere else, depth as set). For hosts that draw a layer over its own surface in order rather than by depth.
  The existing values 0, 1 and 2 are unchanged.

## 0.1.1
- `set_vsync` / `set_frame_latency` on the window device; retro-wgpu 0.4.1.

## 0.1.0
- First release.
