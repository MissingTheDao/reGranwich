//! a2m-gdi: a software GDI for GDI-drawn screens (front-end menus and similar) of ported originals. `gdi`: surfaces,
//! BMP decode, objects and device contexts under the caller's handle tokens, BitBlt and FillRect. `text`: fonts
//! registered from their files, the GDI cell-metrics law, GetTextExtentPoint32A and DrawTextA. The caller owns the
//! Win32 boundary (trace/replay rows, handle token policy, measured stock-font tables). Game-agnostic.
pub mod gdi;
pub mod text;
