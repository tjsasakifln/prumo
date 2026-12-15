#![forbid(unsafe_code)]
//! Prumo linear static engine (PRU-021 to PRU-025).
//!
//! Pure Rust, independent of the BIM model: the product translates an immutable
//! project snapshot into [`AnalysisInput`] and receives an [`AnalysisResult`]
//! whose status is explicit. Singular, ill-conditioned, refused, cancelled or
//! limited analyses never carry results, and no result approves a design
//! (`engineering_release` is always false).
pub mod analysis;
pub mod condensation;
pub mod constraints;
pub mod contract;
pub mod convergence;
pub mod coupling;
pub mod element;
pub mod grillage;
pub mod load_flow;
pub mod mesh;
pub mod process;
pub mod shell;
pub mod shell_analysis;
pub mod sparse;

pub use analysis::{
    ENGINE_NAME, ENGINE_VERSION, FreeSystem, analyse, analyse_capturing, analyse_with_cancel,
    engine_identity, input_sha256, shell_mesh_report, validate,
};
pub use contract::*;
pub use coupling::*;
