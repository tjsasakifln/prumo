//! Nonlinear static analysis.
//!
//! Two formulations share one contract ([`contract`]): the same tolerance
//! caps, criteria definitions and residual scale ([`newton`]), the same
//! stability (Sturm) count at the converged state, the same blocking of
//! unconverged, unstable, mechanism and out-of-domain answers, and the same
//! client tolerances ([`recheck`]).
//!
//! * [`geometric`]: second order, stability and state-dependent members and
//!   supports (PRU-026), selected by `settings.nonlinear`.
//! * [`material`]: physical nonlinearity (PRU-027): uniaxial laws, fiber
//!   sections and elements, nonlinear springs, load paths and section
//!   studies, selected by `AnalysisInput::physical`.
//!
//! The two are not combined yet: an input with both is refused with
//! `combined_nonlinearity_not_qualified`. Each formulation keeps its own
//! incremental-iterative loop (the geometric one with the active set and the
//! co-rotational bar, the physical one with displacement control and the
//! fiber state); both evaluate convergence and stability through
//! [`newton`].
pub mod contract;
pub mod geometric;
pub mod material;
pub mod newton;
pub mod recheck;

pub use geometric::{
    CRITERIA, METHOD_COROTATIONAL, METHOD_FIRST_ORDER, METHOD_PDELTA, check_equilibrium,
    clear_results, equilibrium_tolerance, min_segments, second_order_moment, validate_nonlinear,
};
pub use material::*;

use crate::analysis::{diagnostic, empty_result};
use crate::contract::*;
use std::sync::atomic::AtomicBool;

/// Code of the refusal of an input with geometric and physical nonlinearity.
pub const COMBINED_REFUSAL: &str = "combined_nonlinearity_not_qualified";

/// Runs the nonlinear analysis selected by the input. Called only when
/// `settings.nonlinear` or `physical` is present.
pub fn run(input: &AnalysisInput, cancel: &AtomicBool) -> AnalysisResult {
    if input.settings.nonlinear.is_some() && input.physical.is_some() {
        let mut result = empty_result(input);
        result.status = AnalysisStatus::Refused;
        result.diagnostics.push(diagnostic(
            Severity::Error,
            COMBINED_REFUSAL,
            "A entrada combina não linearidade geométrica (`settings.nonlinear`, PRU-026) e física (`physical`, PRU-027). O motor combinado ainda não existe nem foi qualificado; nenhuma das duas é executada isoladamente no lugar da outra.".into(),
        ));
        return result;
    }
    if input.settings.nonlinear.is_some() {
        return geometric::run(input, cancel);
    }
    let mut result = empty_result(input);
    material::analyse_nonlinear(input, cancel, &mut result);
    recheck::enforce_blocking(&mut result);
    result.engineering_release = false;
    result
}

/// Client check of a nonlinear result (both formulations): the common
/// blocking rule first, then the replay of the formulation.
pub fn recheck(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    recheck::recheck(input, result)
}
