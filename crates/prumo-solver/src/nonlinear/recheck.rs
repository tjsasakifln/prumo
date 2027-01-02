//! Client replay of a nonlinear result. Common rules for both formulations
//! (blocking of unconverged, unstable, mechanism and out-of-domain results;
//! fixed equilibrium and comparison tolerances) and the replay of the
//! physically nonlinear analysis (PRU-027).
//!
//! The physical replay runs the same engine code again in the client, from
//! the input alone, and compares every reported value. It detects a worker
//! that lies, truncates or corrupts the answer; it is not an independent
//! implementation and does not detect an error of the engine itself.

use super::contract::{CLIENT_COMPARISON_TOLERANCE, NonlinearReport, NonlinearState};
use super::material::*;
use crate::contract::*;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Time budget of the client replay when the caller gives none.
pub const DEFAULT_RECHECK_BUDGET: Duration = Duration::from_secs(600);

// --------------------------------------------------- common rules (026/027) ---

/// Statuses whose answer is never a result: no case and no state value.
pub fn is_blocked(status: AnalysisStatus) -> bool {
    status != AnalysisStatus::Solved
}

/// Removes every computed value of a physically nonlinear report (review
/// N1): integration point and spring states, step displacements, control
/// values and load factors (under displacement control λ is the computed
/// load, often the ultimate one), stage load factors and the section studies
/// (diagram and initial stiffness). What remains is the diagnosis: step
/// indices, the imposed fraction, convergence ratios, iterations, pivot and
/// point counts, and the failure.
pub fn clear_physical(report: &mut PhysicalReport) {
    report.states.clear();
    for path in &mut report.paths {
        for step in &mut path.steps {
            step.displacements.clear();
            step.control_value = None;
            step.load_factor = None;
        }
        for stage in &mut path.stages {
            stage.load_factor = None;
        }
    }
    report.section_studies.clear();
}

/// Common blocking rule of both formulations: an answer that is not
/// `solved` (not converged, unstable, mechanism, out of domain, cancelled,
/// refused, limited) has no case and no state value in its history.
pub fn blocking(
    status: AnalysisStatus,
    cases: &[CaseResult],
    report: &NonlinearReport,
) -> Result<(), String> {
    if !is_blocked(status) {
        if report
            .cases
            .iter()
            .any(|c| c.state != NonlinearState::Converged)
        {
            return Err("caso não convergido num resultado resolvido".into());
        }
        return Ok(());
    }
    if !cases.is_empty() {
        return Err("casos num resultado bloqueado".into());
    }
    for case in &report.cases {
        let mut cleared = case.clone();
        super::geometric::clear_results(&mut cleared);
        if cleared != *case {
            return Err(format!("valores de estado no caso '{}'", case.case));
        }
    }
    if let Some(physical) = &report.physical {
        let mut cleared = physical.clone();
        clear_physical(&mut cleared);
        if cleared != *physical {
            return Err("valores de estado no histórico físico".into());
        }
    }
    Ok(())
}

/// Applies the blocking rule to an engine answer.
pub fn enforce_blocking(result: &mut AnalysisResult) {
    if !is_blocked(result.status) {
        return;
    }
    result.cases.clear();
    if let Some(report) = &mut result.nonlinear {
        for case in &mut report.cases {
            super::geometric::clear_results(case);
        }
        if let Some(physical) = &mut report.physical {
            clear_physical(physical);
        }
    }
}

/// Client check of a nonlinear result of either formulation.
pub fn recheck(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    if let Some(report) = &result.nonlinear {
        blocking(result.status, &result.cases, report)?;
    }
    if input.settings.nonlinear.is_some() {
        return super::geometric::recheck(input, result);
    }
    recheck_physical(input, result)
}

// ------------------------------------------------- physical replay (PRU-027) ---

/// Client replay of a physically nonlinear answer, with the default budget
/// and no external cancellation.
pub fn recheck_physical(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    recheck_physical_with(
        input,
        result,
        &AtomicBool::new(false),
        DEFAULT_RECHECK_BUDGET,
    )
}

/// Client replay of a physically nonlinear answer: the analysis is run again
/// from the input (same engine code, same bounds on memory, stopped by
/// `cancel` or after `budget`), and the status, diagnostics, degree counts,
/// stage results and the whole nonlinear report (laws, members and their
/// characteristic lengths, controls, method, hypotheses, every step with its
/// fraction, load factor, ratios, iterations, bisection level and negative
/// pivots, load reversal, path dependence, failures, point and spring states,
/// section studies) must agree within [`CLIENT_COMPARISON_TOLERANCE`]; texts,
/// integers and flags exactly. The common blocking rule is checked first.
pub fn recheck_physical_with(
    input: &AnalysisInput,
    result: &AnalysisResult,
    cancel: &AtomicBool,
    budget: Duration,
) -> Result<(), String> {
    let declared = result.nonlinear.as_ref().and_then(|r| r.physical.as_ref());
    if input.physical.is_none() {
        return if declared.is_none() {
            Ok(())
        } else {
            Err("relatório físico sem entrada física".into())
        };
    }
    let Some(report) = &result.nonlinear else {
        return Err("resultado sem relatório não linear".into());
    };
    if declared.is_none() {
        return Err("resultado sem relatório físico".into());
    }
    blocking(result.status, &result.cases, report)?;
    let stop = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    let timed_out = AtomicBool::new(false);
    let started = Instant::now();
    let expected = std::thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            while !done.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire) {
                    stop.store(true, Ordering::Release);
                }
                if start.elapsed() > budget {
                    timed_out.store(true, Ordering::Release);
                    stop.store(true, Ordering::Release);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let expected = super::run(input, &stop);
        done.store(true, Ordering::Release);
        expected
    });
    if cancel.load(Ordering::Acquire) {
        return Err("conferência cancelada".into());
    }
    if timed_out.load(Ordering::Acquire) || started.elapsed() > budget {
        return Err(format!(
            "conferência interrompida pelo limite de tempo de {} s",
            budget.as_secs()
        ));
    }
    if expected.status != result.status {
        return Err(format!(
            "estado declarado {:?}, recalculado {:?}",
            result.status, expected.status
        ));
    }
    let pairs = [
        (
            "diagnósticos",
            to_value(&result.diagnostics)?,
            to_value(&expected.diagnostics)?,
        ),
        (
            "graus de liberdade",
            to_value(&result.dofs)?,
            to_value(&expected.dofs)?,
        ),
        (
            "etapas",
            to_value(&result.cases)?,
            to_value(&expected.cases)?,
        ),
        (
            "relatório não linear",
            to_value(&result.nonlinear)?,
            to_value(&expected.nonlinear)?,
        ),
    ];
    for (what, got, want) in &pairs {
        let mut at = String::new();
        if !same(got, want, &mut at) {
            return Err(format!("{what} não conferem em {at}"));
        }
    }
    Ok(())
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Equal within [`CLIENT_COMPARISON_TOLERANCE`] (relative, per number);
/// texts, flags, integers, keys and lengths exactly. `at` receives the path
/// of the first difference.
fn same(a: &Value, b: &Value, at: &mut String) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(i), Some(j)) = (x.as_i64(), y.as_i64()) {
                return i == j;
            }
            if let (Some(i), Some(j)) = (x.as_u64(), y.as_u64()) {
                return i == j;
            }
            match (x.as_f64(), y.as_f64()) {
                (Some(p), Some(q)) => {
                    p == q || (p - q).abs() <= CLIENT_COMPARISON_TOLERANCE * p.abs().max(q.abs())
                }
                _ => false,
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                at.push_str("[tamanho]");
                return false;
            }
            for (k, (p, q)) in x.iter().zip(y).enumerate() {
                if !same(p, q, at) {
                    *at = format!("[{k}]{at}");
                    return false;
                }
            }
            true
        }
        (Value::Object(x), Value::Object(y)) => {
            if x.len() != y.len() || x.keys().zip(y.keys()).any(|(p, q)| p != q) {
                at.push_str(".{chaves}");
                return false;
            }
            for (key, p) in x {
                if !same(p, &y[key], at) {
                    *at = format!(".{key}{at}");
                    return false;
                }
            }
            true
        }
        _ => a == b,
    }
}
