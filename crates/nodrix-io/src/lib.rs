//! Nodrix file IO.
//!
//! * [`obj`]: Wavefront OBJ import/export (interchange).
//! * [`glb`]: glTF 2.0 binary export (games, web, AR).
//! * [`nodrix_format`]: the native chunked binary `.nodrix` project format.

pub mod glb;
pub mod nodrix_format;
pub mod obj;

#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("parse error at line {line}: {msg}")]
    Parse { line: usize, msg: String },
    #[error("invalid .nodrix file: {0}")]
    Format(String),
    #[error("geometry: {0}")]
    Geometry(#[from] nodrix_geometry::GeometryError),
}
