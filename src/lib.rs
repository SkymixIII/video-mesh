//! video-mesh : photos (JPEG, PNG, TIFF, RAW…) ou vidéos (MP4, MOV, MXF…) vers mesh 3D texturé.
//!
//! Le gros du calcul est confié à des outils éprouvés, lancés en sous-processus :
//! ffmpeg (vidéos), COLMAP (positions des caméras) et OpenMVS (nuage dense, mesh, texture).

pub mod ingest;
pub mod pipeline;
pub mod ply;
pub mod tools;

pub use pipeline::{Event, Format, Gpu, Matcher, Options, Outcome, Quality, STEPS, run_pipeline};
