//! PRU-026: second order, elastic stability, imperfections and
//! state-dependent members against references written in this file
//! (closed forms, transcendental equations solved here by bisection, the
//! elastica integrated here by Runge-Kutta, and linear models of the engine
//! with the active set imposed by hand). Every tolerance is fixed before the
//! comparison it controls.
#![allow(clippy::needless_range_loop)]
mod common;
use common::*;
use prumo_solver::*;
use std::f64::consts::PI;

const L: f64 = 4.0;
const AREA: f64 = 0.01;
const I: f64 = 8.0e-6;
const J: f64 = 1.4e-5;

fn origin() -> ImperfectionOrigin {
    ImperfectionOrigin {
        source: "informado pelo usuário (ensaio)".into(),
        justification: "Amplitude de ensaio, sem valor normativo.".into(),
    }
}

fn settings(formulation: GeometricFormulation, segments: u32) -> NonlinearSettings {
    NonlinearSettings {
        formulation,
        segments_per_member: segments,
        load_steps: 1,
        max_iterations: 100,
        force_tolerance: 1.0e-9,
        displacement_tolerance: 1.0e-9,
        energy_tolerance: 1.0e-14,
        max_active_set_iterations: 20,
        buckling: None,
        imperfections: Vec::new(),
        monitor: None,
    }
}

fn with(mut model: AnalysisInput, s: NonlinearSettings) -> AnalysisInput {
    model.settings.nonlinear = Some(s);
    model
}

fn run(model: &AnalysisInput) -> AnalysisResult {
    let result = analyse(model);
    assert!(!result.engineering_release);
    assert!(result.nonlinear.is_some(), "relatório não linear ausente");
    result
}

#[track_caller]
fn solved_nl(model: &AnalysisInput) -> AnalysisResult {
    let result = run(model);
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    // The client's independent recomputation accepts the answer.
    nonlinear::recheck(model, &result).unwrap();
    result
}

fn report(result: &AnalysisResult) -> &NonlinearCaseReport {
    &result.nonlinear.as_ref().unwrap().cases[0]
}

fn lambda1(result: &AnalysisResult) -> f64 {
    report(result).buckling.as_ref().unwrap().modes[0].load_factor
}

/// Vertical column along +Z, base node "A", top node "B", load P downward.
fn column(
    base: [SupportCondition; 6],
    top: Option<[SupportCondition; 6]>,
    loads: Vec<Load>,
) -> AnalysisInput {
    let mut supports = vec![support("A", base)];
    if let Some(top) = top {
        supports.push(support("B", top));
    }
    input(
        vec![node("A", [0.0; 3]), node("B", [0.0, 0.0, L])],
        vec![frame("c", "A", "B", [0.0, 1.0, 0.0], props(AREA, I, I, J))],
        supports,
        vec![case("P", loads)],
    )
}

fn euler(k: f64) -> f64 {
    PI * PI * E * I / (k * L).powi(2)
}

/// Root of f in [a, b] by bisection (f(a), f(b) of opposite signs).
fn bisect(mut a: f64, mut b: f64, f: impl Fn(f64) -> f64) -> f64 {
    let fa = f(a);
    for _ in 0..100 {
        let m = 0.5 * (a + b);
        if (f(m) > 0.0) == (fa > 0.0) {
            a = m;
        } else {
            b = m;
        }
    }
    0.5 * (a + b)
}

#[test]
fn euler_columns_converge_with_subdivision_for_four_end_conditions() {
    let p = 1000.0;
    // Fixed-pinned: tan(kL) = kL, first root 4.493409457909064 (solved here).
    let kl_fp = bisect(4.0, 4.7, |x| x.tan() - x);
    let cases = [
        (
            "biapoiada",
            [F, F, F, O, O, F],
            Some([F, F, O, O, O, O]),
            PI * PI,
        ),
        ("engastada-livre", [F; 6], None, PI * PI / 4.0),
        (
            "engastada-apoiada",
            [F; 6],
            Some([F, F, O, O, O, O]),
            kl_fp * kl_fp,
        ),
        (
            "biengastada",
            [F; 6],
            Some([F, F, O, F, F, F]),
            4.0 * PI * PI,
        ),
    ];
    for (name, base, top, coefficient) in cases {
        let exact = coefficient * E * I / (L * L);
        let mut errors = Vec::new();
        for segments in [1, 2, 4, 8, 16] {
            let mut s = settings(GeometricFormulation::FirstOrder, segments);
            s.buckling = Some(BucklingSettings {
                modes: 4,
                ..BucklingSettings::default()
            });
            let model = with(
                column(base, top, vec![nodal("B", [0.0, 0.0, -p], [0.0; 3])]),
                s,
            );
            let result = if segments == 1 && name == "biengastada" {
                // One element with both ends clamped has no free bending dof.
                let r = run(&model);
                errors.push(f64::NAN);
                assert!(r.nonlinear.unwrap().cases[0].buckling.is_some());
                continue;
            } else {
                solved_nl(&model)
            };
            let buckling = report(&result).buckling.as_ref().unwrap();
            assert_eq!(buckling.state, BucklingState::Converged, "{name}");
            assert!(buckling.sturm_check_passed, "{name}");
            assert!(!buckling.usable_as_resistance && !buckling.lateral_torsional_covered);
            // Both bending planes have the same inertia: double factor.
            assert_eq!(buckling.modes[0].multiplicity, 2, "{name} {segments}");
            errors.push((buckling.modes[0].load_factor * p - exact) / exact);
        }
        println!("{name}: erros relativos 1, 2, 4, 8, 16 subelementos = {errors:?}");
        let last = errors[4];
        // 16 sub-elements within 2e-4, error from above (the cubic field is
        // stiffer than the exact one) and fourth-order convergence (ratio of
        // successive errors above 10 once in the asymptotic range).
        assert!(last.abs() <= 2.0e-4, "{name}: {last:e}");
        assert!(
            errors[2..].iter().all(|e| *e >= 0.0),
            "{name}: aproximação cúbica deve ficar acima"
        );
        assert!(
            errors[3] / last > 10.0 && errors[2] / errors[3] > 10.0,
            "{name}"
        );
    }
}

#[test]
fn torsional_buckling_uses_the_wagner_term_and_reports_multiplicity() {
    // Saint-Venant torsion only: P_T = G·J·A / Ip, independent of length.
    let (area, inertia, j) = (0.01, 1.0e-4, 1.0e-9);
    let exact = G * j * area / (2.0 * inertia);
    let mut model = input(
        vec![node("A", [0.0; 3]), node("B", [0.0, 0.0, L])],
        vec![frame(
            "c",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(area, inertia, inertia, j),
        )],
        vec![
            support("A", [F, F, F, O, O, F]),
            support("B", [F, F, O, O, O, F]),
        ],
        vec![case("P", vec![nodal("B", [0.0, 0.0, -1000.0], [0.0; 3])])],
    );
    let mut s = settings(GeometricFormulation::FirstOrder, 4);
    s.buckling = Some(BucklingSettings {
        modes: 3,
        ..BucklingSettings::default()
    });
    model = with(model, s);
    let result = solved_nl(&model);
    let buckling = report(&result).buckling.as_ref().unwrap();
    assert!(buckling.sturm_check_passed);
    close(buckling.modes[0].load_factor * 1000.0, exact, 1.0e-8, 0.0);
    // Three interior twist rotations, all with the same factor.
    assert_eq!(buckling.modes[0].multiplicity, 3);
    assert!(buckling.modes[0].shape.iter().all(|c| c.dof == "rz"));
}

/// Cantilever (fixed base) with axial P and lateral H at the top. Exact
/// linearized second order: Δ = H (tan kL − kL)/(P k), M_base = H tan(kL)/k.
fn cantilever_pdelta(p: f64, h: f64, segments: u32) -> AnalysisResult {
    let model = with(
        column([F; 6], None, vec![nodal("B", [h, 0.0, -p], [0.0; 3])]),
        settings(GeometricFormulation::PDelta, segments),
    );
    solved_nl(&model)
}

#[test]
fn pdelta_cantilever_matches_closed_form_amplification() {
    let pcr = euler(2.0);
    let h = 1000.0;
    for alpha in [0.2, 0.5, 0.8, 0.95] {
        let p = alpha * pcr;
        let k = (p / (E * I)).sqrt();
        let delta = h * ((k * L).tan() - k * L) / (p * k);
        let moment = h * (k * L).tan() / k;
        let first_order = h * L.powi(3) / (3.0 * E * I);
        let mut previous = f64::INFINITY;
        for segments in [1, 2, 4, 8, 16] {
            let result = cantilever_pdelta(p, h, segments);
            let ux = displacement(&result, 0, "B")[0];
            let error = (ux - delta).abs() / delta;
            assert!(error < previous || error < 1.0e-9, "{alpha} {segments}");
            previous = error;
            if segments == 16 {
                println!("α = {alpha}: Δ = {ux:.6e} (exato {delta:.6e}), erro {error:.2e}");
                // Pre-registered: 16 sub-elements within 1e-4 of the exact value.
                close(ux, delta, 1.0e-4, 0.0);
                close(-reaction(&result, 0, "A")[4], moment, 1.0e-4, 0.0);
                let r = report(&result);
                // Amplification of the largest translation; the axial
                // shortening P·L/EA is the same in both orders.
                let shortening = p * L / (E * AREA);
                let expected = delta.hypot(shortening) / first_order.hypot(shortening);
                close(r.amplification.unwrap(), expected, 1.0e-4, 0.0);
                assert!(result.cases[0].equilibrium.passed);
                // P-Δ moment Σ N e × Δu equals P·Δ about the base.
                close(r.second_order_moment_nm[1].abs(), p * ux, 1.0e-6, 0.0);
            }
        }
    }
}

#[test]
fn sway_portal_frame_buckling_matches_slope_deflection_equation() {
    // Pinned-base portal, rigid joints, beam and columns equal (I, L):
    // antisymmetric buckling kL·tan(kL) = 6·(I_b/L_b)/(I_c/L_c) = 6.
    let kl = bisect(0.5, 1.5, |x| x * x.tan() - 6.0);
    let exact = kl * kl * E * I / (L * L);
    let pinned = [F, F, F, O, O, F];
    let guided = [O, F, O, F, O, F];
    let p = 1000.0;
    let mut s = settings(GeometricFormulation::FirstOrder, 8);
    s.buckling = Some(BucklingSettings {
        modes: 2,
        ..BucklingSettings::default()
    });
    let model = with(
        input(
            vec![
                node("A", [0.0, 0.0, 0.0]),
                node("B", [L, 0.0, 0.0]),
                node("C", [L, 0.0, L]),
                node("D", [0.0, 0.0, L]),
            ],
            vec![
                frame("AD", "A", "D", [0.0, 1.0, 0.0], props(AREA, I, I, J)),
                frame("BC", "B", "C", [0.0, 1.0, 0.0], props(AREA, I, I, J)),
                frame("DC", "D", "C", [0.0, 1.0, 0.0], props(AREA, I, I, J)),
            ],
            vec![
                support("A", pinned),
                support("B", pinned),
                support("C", guided),
                support("D", guided),
            ],
            vec![case(
                "P",
                vec![
                    nodal("C", [0.0, 0.0, -p], [0.0; 3]),
                    nodal("D", [0.0, 0.0, -p], [0.0; 3]),
                ],
            )],
        ),
        s,
    );
    let result = solved_nl(&model);
    let pcr = lambda1(&result) * p;
    println!("pórtico: Pcr = {pcr:.6e} N, equação {exact:.6e} N (kL = {kl:.9})");
    close(pcr, exact, 5.0e-4, 0.0);
    // The first mode is the sway: both top nodes move the same way in X.
    let shape = &report(&result).buckling.as_ref().unwrap().modes[0].shape;
    let ux: Vec<f64> = shape
        .iter()
        .filter(|c| c.dof == "ux" && (c.node == "C" || c.node == "D"))
        .map(|c| c.value)
        .collect();
    assert_eq!(ux.len(), 2);
    assert!(ux[0] * ux[1] > 0.0);
}

#[test]
fn load_above_critical_and_non_convergence_block_the_results() {
    let pcr = euler(2.0);
    // P-Δ above the critical load: the tangent is not positive definite.
    let model = with(
        column(
            [F; 6],
            None,
            vec![nodal("B", [1000.0, 0.0, -1.05 * pcr], [0.0; 3])],
        ),
        settings(GeometricFormulation::PDelta, 8),
    );
    let result = run(&model);
    assert_eq!(result.status, AnalysisStatus::Unstable);
    assert!(result.cases.is_empty());
    assert_eq!(report(&result).state, NonlinearState::Unstable);
    assert!(report(&result).nodes.is_empty());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "tangent_not_positive_definite")
    );
    assert!(nonlinear::recheck(&model, &result).is_err());
    // Incremental path: the last stable increment is reported.
    let mut s = settings(GeometricFormulation::PDelta, 8);
    s.load_steps = 10;
    let model = with(
        column(
            [F; 6],
            None,
            vec![nodal("B", [1000.0, 0.0, -1.05 * pcr], [0.0; 3])],
        ),
        s,
    );
    let result = run(&model);
    assert_eq!(result.status, AnalysisStatus::Unstable);
    let r = report(&result);
    close(r.load_factor_reached, 0.9, 0.0, 1.0e-12);
    assert_eq!(r.steps.len(), 9);
    // First order with buckling: the elastic critical factor below 1 blocks.
    let mut s = settings(GeometricFormulation::FirstOrder, 8);
    s.buckling = Some(BucklingSettings::default());
    let model = with(
        column(
            [F; 6],
            None,
            vec![nodal("B", [0.0, 0.0, -1.05 * pcr], [0.0; 3])],
        ),
        s,
    );
    let result = run(&model);
    assert_eq!(result.status, AnalysisStatus::Unstable);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "load_above_elastic_critical")
    );
    // Iteration limit: not converged, nothing delivered.
    let mut s = settings(GeometricFormulation::PDelta, 8);
    s.max_iterations = 1;
    let model = with(
        column(
            [F; 6],
            None,
            vec![nodal("B", [1000.0, 0.0, -0.5 * pcr], [0.0; 3])],
        ),
        s,
    );
    let result = run(&model);
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    assert!(result.cases.is_empty());
    assert!(!report(&result).steps.is_empty() && !report(&result).steps[0].converged);
    assert!(result.diagnostics.iter().any(|d| d.code == "not_converged"));
}

#[test]
fn bow_imperfection_grows_with_amplitude_and_tends_to_the_critical_load() {
    // Pinned column, sinusoidal bow e0: extra mid deflection e0·α/(1 − α).
    let pcr = euler(1.0);
    let mut previous = 0.0;
    for alpha in [0.2, 0.5, 0.8, 0.9, 0.97] {
        for e0 in [0.004, -0.008] {
            let mut s = settings(GeometricFormulation::PDelta, 16);
            s.imperfections = vec![Imperfection::MemberBow {
                member: "c".into(),
                axis: BowAxis::Z,
                amplitude_m: e0,
                origin: origin(),
            }];
            let model = with(
                column(
                    [F, F, F, O, O, F],
                    Some([F, F, O, O, O, O]),
                    vec![nodal("B", [0.0, 0.0, -alpha * pcr], [0.0; 3])],
                ),
                s,
            );
            let result = solved_nl(&model);
            let r = report(&result);
            let mid = r.nodes.iter().find(|n| n.node == "c#8").unwrap();
            // Local z of the column is Z × Y = −X.
            let w = -mid.translation_m[0];
            let expected = e0 * alpha / (1.0 - alpha);
            // Pre-registered: 0.5 % (discretization of Pcr amplified near 1).
            close(w, expected, 5.0e-3, 0.0);
            assert_eq!(w.signum(), e0.signum(), "sinal da imperfeição respeitado");
            assert_eq!(r.imperfections[0].source, origin().source);
            if e0 > 0.0 {
                assert!(w > previous, "resposta cresce com a carga");
                previous = w;
            }
        }
    }
    // Twice the amplitude, twice the response, up to the geometric terms of
    // order (e0/L)² that the bowed chords bring: the departure from
    // linearity is small and falls about four times when e0 is halved.
    let response = |e0: f64| {
        let mut s = settings(GeometricFormulation::PDelta, 16);
        s.imperfections = vec![Imperfection::MemberBow {
            member: "c".into(),
            axis: BowAxis::Z,
            amplitude_m: e0,
            origin: origin(),
        }];
        let model = with(
            column(
                [F, F, F, O, O, F],
                Some([F, F, O, O, O, O]),
                vec![nodal("B", [0.0, 0.0, -0.5 * pcr], [0.0; 3])],
            ),
            s,
        );
        let result = solved_nl(&model);
        report(&result)
            .nodes
            .iter()
            .find(|n| n.node == "c#8")
            .unwrap()
            .translation_m[0]
    };
    let departure = |e0: f64| response(e0) / (2.0 * response(0.5 * e0)) - 1.0;
    let (large, small) = (departure(0.01), departure(0.005));
    println!(
        "arqueamento: afastamento da linearidade {large:.3e} (e0 = 0,01 m), {small:.3e} (e0 = 0,005 m)"
    );
    assert!(large.abs() < 5.0e-5 && small.abs() < large.abs() / 3.0);
}

#[test]
fn modal_imperfection_amplifies_like_the_first_mode() {
    // Pinned-pinned column: Pcr = π²EI/L² (closed form, not the engine λ).
    // An imperfection affine to the first mode (half sine, amplitude e0)
    // grows by e0·α/(1 − α) with α = P/Pcr. The reference uses the analytic
    // Pcr; the discrete error must fall with the subdivision.
    let pcr = euler(1.0);
    let alpha = 0.6;
    let e0 = 0.005;
    let exact = e0 * alpha / (1.0 - alpha);
    let mut errors = Vec::new();
    for segments in [4, 8, 16] {
        let mut s = settings(GeometricFormulation::PDelta, segments);
        s.buckling = Some(BucklingSettings {
            modes: 2,
            ..BucklingSettings::default()
        });
        s.imperfections = vec![Imperfection::Modal {
            mode: 1,
            amplitude_m: e0,
            origin: origin(),
        }];
        let model = with(
            column(
                [F, F, F, O, O, F],
                Some([F, F, O, O, O, O]),
                vec![nodal("B", [0.0, 0.0, -alpha * pcr], [0.0; 3])],
            ),
            s,
        );
        let result = solved_nl(&model);
        let r = report(&result);
        assert_eq!(r.imperfections[0].kind, "modal_1");
        let largest = r
            .nodes
            .iter()
            .map(|n| {
                let t = n.translation_m;
                (t[0] * t[0] + t[1] * t[1]).sqrt()
            })
            .fold(0.0_f64, f64::max);
        let error = (largest - exact).abs() / exact;
        println!(
            "modal {segments}: {largest:.6e} contra e0·α/(1 − α) = {exact:.6e}, erro {error:.3e}"
        );
        errors.push(error);
    }
    // h-convergence: the error falls at each refinement and the finest mesh
    // is within 0,5 % (chord loading of the bowed geometry, see the bow test).
    assert!(errors[1] < errors[0] && errors[2] < errors[1], "{errors:?}");
    assert!(errors[2] <= 5.0e-3, "{errors:?}");
}

#[test]
fn global_sway_and_equivalent_notional_load_give_the_same_second_order_state() {
    // Linearized theory: a tilt φ under P equals a notional load φ·P, except
    // that the axial shortening P·L/EA of the tilted bar also moves the top
    // by −φ·P·L/EA. What remains is of higher order in φ.
    let pcr = euler(2.0);
    let p = 0.5 * pcr;
    let run_with = |imperfection: Imperfection| {
        let mut s = settings(GeometricFormulation::PDelta, 8);
        s.imperfections = vec![imperfection];
        let model = with(
            column([F; 6], None, vec![nodal("B", [0.0, 0.0, -p], [0.0; 3])]),
            s,
        );
        let result = solved_nl(&model);
        (
            displacement(&result, 0, "B")[0],
            reaction(&result, 0, "A")[4],
        )
    };
    let compare = |phi: f64| {
        let sway = run_with(Imperfection::GlobalSway {
            direction: [1.0, 0.0, 0.0],
            ratio: phi,
            origin: origin(),
        });
        let notional = run_with(Imperfection::NotionalLoads {
            direction: [1.0, 0.0, 0.0],
            ratio: phi,
            origin: origin(),
        });
        let shortening = phi * p * L / (E * AREA);
        let top = ((sway.0 - (notional.0 - shortening)) / notional.0).abs();
        let base = ((sway.1 - notional.1) / notional.1).abs();
        (sway, notional, top, base)
    };
    let phi = 1.0 / 300.0;
    let (sway, notional, top, base) = compare(phi);
    let (_, _, top_half, base_half) = compare(0.5 * phi);
    println!(
        "desaprumo × carga nocional: topo {top:.2e} / {top_half:.2e}, base {base:.2e} / {base_half:.2e}"
    );
    assert!(top < 2.0e-5 && base < 1.0e-5);
    // Second order in φ: halving φ divides the relative difference by about 4.
    assert!(top_half < top / 3.0 && base_half < base / 3.0);
    // And the notional load equals the exact response to H = φ·P.
    let k = (p / (E * I)).sqrt();
    let h = phi * p;
    close(
        notional.0,
        h * ((k * L).tan() - k * L) / (p * k),
        1.0e-4,
        0.0,
    );
    // Opposite direction, opposite response.
    let opposite = run_with(Imperfection::GlobalSway {
        direction: [-1.0, 0.0, 0.0],
        ratio: phi,
        origin: origin(),
    });
    close(opposite.0, -sway.0, 1.0e-9, 0.0);
}

/// Elastica of a cantilever (length L, EI) with a dead tip load P
/// perpendicular to the initial axis, by shooting on φ'(0) with RK4.
/// Returns (horizontal shortening, deflection) of the tip.
fn elastica_tip(p: f64, ei: f64, length: f64) -> (f64, f64) {
    let steps = 4_000;
    let integrate = |kappa0: f64| {
        let h = length / steps as f64;
        let mut y = [0.0, kappa0, 0.0, 0.0];
        let f = |y: &[f64; 4]| [y[1], -(p / ei) * y[0].cos(), y[0].cos(), y[0].sin()];
        for _ in 0..steps {
            let k1 = f(&y);
            let a: [f64; 4] = std::array::from_fn(|i| y[i] + 0.5 * h * k1[i]);
            let k2 = f(&a);
            let b: [f64; 4] = std::array::from_fn(|i| y[i] + 0.5 * h * k2[i]);
            let k3 = f(&b);
            let c: [f64; 4] = std::array::from_fn(|i| y[i] + h * k3[i]);
            let k4 = f(&c);
            for i in 0..4 {
                y[i] += h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]);
            }
        }
        y
    };
    let kappa = bisect(0.0, p * length / ei, |k| integrate(k)[1]);
    let y = integrate(kappa);
    (length - y[2], y[3])
}

fn corotational(segments: u32, steps: u32) -> NonlinearSettings {
    let mut s = settings(GeometricFormulation::Corotational, segments);
    s.load_steps = steps;
    s.force_tolerance = 1.0e-8;
    s.displacement_tolerance = 1.0e-8;
    s.energy_tolerance = 1.0e-12;
    s.monitor = Some(MonitoredDof {
        node: "B".into(),
        dof: 2,
    });
    s
}

/// Cantilever along +X. The area is 1 m² so that the bar is practically
/// inextensible (P/EA ≤ 5e-6), as the elastica assumes.
fn horizontal_cantilever(loads: Vec<Load>, s: NonlinearSettings) -> AnalysisInput {
    with(
        input(
            vec![node("A", [0.0; 3]), node("B", [L, 0.0, 0.0])],
            vec![frame("b", "A", "B", [0.0, 1.0, 0.0], props(1.0, I, I, J))],
            vec![fixed("A")],
            vec![case("carga", loads)],
        ),
        s,
    )
}

#[test]
fn corotational_cantilever_rolls_into_a_circle_under_tip_moment() {
    // Exact: radius R = EI/M; tip at (R sin(L/R), R(1 − cos(L/R))). Each
    // straight sub-element replaces an arc of angle θe by its chord, so the
    // tip error is of order θe²/24 per unit length and falls four times when
    // the subdivision doubles; the extrapolated value must be exact.
    let (fraction, segments) = (0.25, 16_u32);
    let m = fraction * 2.0 * PI * E * I / L;
    let r = E * I / m;
    let (x, z) = (r * (L / r).sin(), r * (1.0 - (L / r).cos()));
    let tip = |n: u32| {
        let model = horizontal_cantilever(
            vec![nodal("B", [0.0; 3], [0.0, -m, 0.0])],
            corotational(n, 40),
        );
        let result = solved_nl(&model);
        assert!(report(&result).max_local_rotation_rad.unwrap() <= MAX_LOCAL_ROTATION_RAD);
        let t = displacement(&result, 0, "B");
        (L + t[0], t[2])
    };
    let coarse = tip(segments);
    let fine = tip(2 * segments);
    let theta = fraction * 2.0 * PI / f64::from(segments);
    let error = |p: (f64, f64)| (p.0 - x).hypot(p.1 - z);
    println!(
        "círculo {fraction}: erros {:.3e} ({segments}) e {:.3e} ({}), limite θe²/24·L = {:.3e}",
        error(coarse),
        error(fine),
        2 * segments,
        theta * theta / 24.0 * L
    );
    assert!(error(coarse) <= theta * theta / 24.0 * L);
    assert!(error(fine) < error(coarse) / 3.5);
    let extrapolated = (
        fine.0 + (fine.0 - coarse.0) / 3.0,
        fine.1 + (fine.1 - coarse.1) / 3.0,
    );
    assert!(
        error(extrapolated) <= 1.0e-6 * L,
        "{:e}",
        error(extrapolated)
    );
    // Known limit, recorded in the evidence: with the couple kept as a fixed
    // global vector, the path to the full circle stops converging near
    // M/M_circle ≈ 0.36 (tip rotation ≈ 130°). The engine must say so and
    // deliver nothing.
    let m = 2.0 * PI * E * I / L;
    let result = run(&horizontal_cantilever(
        vec![nodal("B", [0.0; 3], [0.0, -m, 0.0])],
        corotational(40, 40),
    ));
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    assert!(result.cases.is_empty());
    let reached = report(&result).load_factor_reached;
    println!("círculo completo: fator alcançado {reached:.4}, sem resultado aceito");
    assert!(reached > 0.3 && reached < 1.0);
}

#[test]
fn corotational_load_path_matches_the_elastica_and_is_step_independent() {
    // Dead tip load perpendicular to the axis, PL²/EI from 0.5 to 10.
    let ei = E * I;
    let top = 10.0 * ei / (L * L);
    // Reference elastica integrated here, checked against the literature:
    // Mattiasson (1981), PL²/EI = 10: v/L = 0.81061, u/L = 0.55500.
    let (shortening, deflection) = elastica_tip(top, ei, L);
    close(deflection / L, 0.81061, 0.0, 1.0e-5);
    close(shortening / L, 0.55500, 0.0, 1.0e-5);
    let steps = 20;
    let path = |segments: u32| {
        let result = solved_nl(&horizontal_cantilever(
            vec![nodal("B", [0.0, 0.0, -top], [0.0; 3])],
            corotational(segments, steps),
        ));
        let records = report(&result).steps.clone();
        assert_eq!(records.len(), steps as usize, "sem divisão de incrementos");
        (records, displacement(&result, 0, "B"))
    };
    let (coarse, coarse_tip) = path(32);
    let (fine, fine_tip) = path(64);
    let mut worst: f64 = 0.0;
    for (a, b) in coarse.iter().zip(&fine) {
        assert_eq!(a.load_factor, b.load_factor);
        let (_, exact) = elastica_tip(a.load_factor * top, ei, L);
        let (va, vb) = (-a.monitored_value.unwrap(), -b.monitored_value.unwrap());
        // Second-order convergence; Richardson value within 2e-5·L.
        let extrapolated = vb + (vb - va) / 3.0;
        worst = worst.max((extrapolated - exact).abs());
        assert!(
            (vb - exact).abs() <= (va - exact).abs() / 3.0 + 1.0e-7 * L,
            "{}",
            a.load_factor
        );
    }
    println!(
        "elástica: maior erro extrapolado ao longo do caminho {:.3e}·L",
        worst / L
    );
    assert!(worst <= 2.0e-5 * L);
    let u = -(fine_tip[0] + (fine_tip[0] - coarse_tip[0]) / 3.0);
    let v = -(fine_tip[2] + (fine_tip[2] - coarse_tip[2]) / 3.0);
    println!(
        "PL²/EI = 10: v/L = {:.5} (elástica {:.5}), u/L = {:.5} (elástica {:.5})",
        v / L,
        deflection / L,
        u / L,
        shortening / L
    );
    close(u, shortening, 0.0, 2.0e-5 * L);
    close(v, deflection, 0.0, 2.0e-5 * L);
    // Step independence: 10 and 40 increments reach the same state.
    let coarse = solved_nl(&horizontal_cantilever(
        vec![nodal("B", [0.0, 0.0, -top], [0.0; 3])],
        corotational(32, 10),
    ));
    let fine = solved_nl(&horizontal_cantilever(
        vec![nodal("B", [0.0, 0.0, -top], [0.0; 3])],
        corotational(32, 40),
    ));
    let a = displacement(&coarse, 0, "B");
    let b = displacement(&fine, 0, "B");
    for k in 0..3 {
        close(a[k], b[k], 0.0, 1.0e-8 * L);
    }
}

#[test]
fn corotational_agrees_with_pdelta_at_small_displacements() {
    // Cantilever at P = 0,3 Pcr: the second-order effect (≈ 43 %) is far
    // above every tolerance below. The corotational element carries the
    // geometric effect through the chord rotations of its sub-elements, so
    // its difference to the consistent P-Δ is a discretization error O(h²)
    // plus a constant of the order of the axial strain P/EA (the shortening
    // ignored by P-Δ), and it does not depend on the drift Δ/L. Criteria fixed
    // before the comparison: the two Richardson estimates of the h² constant
    // agree within 5 %, the extrapolated constant is below 5·P/EA, and a
    // fourfold drift changes the difference by less than 5 %.
    let pcr = euler(2.0);
    let p = 0.3 * pcr;
    let tip = |h: f64, formulation: GeometricFormulation, segments: u32| {
        let loads = vec![nodal("B", [h, 0.0, -p], [0.0; 3])];
        let s = if formulation == GeometricFormulation::Corotational {
            let mut s = corotational(segments, 4);
            s.monitor = None;
            s
        } else {
            settings(formulation, segments)
        };
        displacement(&solved_nl(&with(column([F; 6], None, loads), s)), 0, "B")[0]
    };
    let first = tip(100.0, GeometricFormulation::FirstOrder, 8);
    let pdelta = tip(100.0, GeometricFormulation::PDelta, 8);
    assert!((pdelta - first) / first > 0.3, "{pdelta} {first}");
    let difference = |h: f64, segments: u32| {
        let a = tip(h, GeometricFormulation::PDelta, segments);
        let b = tip(h, GeometricFormulation::Corotational, segments);
        (b - a).abs() / a.abs()
    };
    let d: Vec<f64> = [8, 16, 32].iter().map(|n| difference(100.0, *n)).collect();
    let k1 = (d[0] - d[1]) / (1.0 / 64.0 - 1.0 / 256.0);
    let k2 = (d[1] - d[2]) / (1.0 / 256.0 - 1.0 / 1024.0);
    let constant = d[2] - k2 / 1024.0;
    let strain = p / (E * AREA);
    println!(
        "corrotacional contra P-Δ: {d:?}; constantes h² {k1:.4e} e {k2:.4e}; termo constante {constant:.3e} (P/EA = {strain:.3e})"
    );
    assert!((k1 - k2).abs() <= 0.05 * k2, "{k1} {k2}");
    assert!(constant.abs() <= 5.0 * strain, "{constant} {strain}");
    let d_large_drift = difference(400.0, 32);
    assert!(
        (d_large_drift - d[2]).abs() <= 0.05 * d[2],
        "{d_large_drift} {}",
        d[2]
    );
}

/// Pinned panel L×L in XZ with two tension-only diagonals.
fn braced_panel(h: f64, diagonals: &[&str], behavior: MemberBehavior) -> AnalysisInput {
    let mut members = vec![
        truss("AD", "A", "D", [0.0, 1.0, 0.0], AREA),
        truss("BC", "B", "C", [0.0, 1.0, 0.0], AREA),
        truss("DC", "D", "C", [0.0, 1.0, 0.0], AREA),
    ];
    for d in diagonals {
        let (a, b) = if *d == "AC" { ("A", "C") } else { ("B", "D") };
        members.push(Member {
            behavior,
            ..truss(d, a, b, [0.0, 1.0, 0.0], 0.5 * AREA)
        });
    }
    input(
        vec![
            node("A", [0.0; 3]),
            node("B", [L, 0.0, 0.0]),
            node("C", [L, 0.0, L]),
            node("D", [0.0, 0.0, L]),
        ],
        members,
        vec![
            support("A", [F, F, F, O, O, O]),
            support("B", [F, F, F, O, O, O]),
            support("C", [O, F, O, O, O, O]),
            support("D", [O, F, O, O, O, O]),
        ],
        vec![
            case("vento +X", vec![nodal("D", [h, 0.0, 0.0], [0.0; 3])]),
            case("vento -X", vec![nodal("D", [-h, 0.0, 0.0], [0.0; 3])]),
        ],
    )
}

#[test]
fn cross_bracing_switches_diagonal_under_wind_reversal() {
    let h = 20_000.0;
    for formulation in [
        GeometricFormulation::FirstOrder,
        GeometricFormulation::PDelta,
    ] {
        let model = with(
            braced_panel(h, &["AC", "BD"], MemberBehavior::TensionOnly),
            settings(formulation, 1),
        );
        let result = solved_nl(&model);
        let reports = &result.nonlinear.as_ref().unwrap().cases;
        // +X at the top: A–C (bottom left to top right) stretches, B–D goes
        // slack; reversed for −X.
        for (case_index, (tension, slack)) in [("AC", "BD"), ("BD", "AC")].iter().enumerate() {
            let activity = |id: &str| {
                reports[case_index]
                    .members
                    .iter()
                    .find(|m| m.member == id)
                    .unwrap()
                    .clone()
            };
            assert!(
                activity(tension).active && !activity(slack).active,
                "{formulation:?} {case_index} {:#?}",
                reports[case_index].members
            );
            assert_eq!(activity(slack).axial_force_n, 0.0);
            // Statics of the panel: N = H / cos 45°. With P-Δ the geometric
            // terms change it by at most 2·Δ/L (fixed before the comparison
            // from the drift of the linear reference, about 6e-5 here): the
            // effect is small in this case and the tolerance follows it.
            let drift = {
                let mut linear = braced_panel(h, &[tension], MemberBehavior::Truss);
                linear.load_cases = vec![linear.load_cases[case_index].clone()];
                displacement(&solved(&linear), 0, "D")[0].abs() / L
            };
            let tolerance = if formulation == GeometricFormulation::FirstOrder {
                1.0e-9
            } else {
                2.0 * drift
            };
            close(
                activity(tension).axial_force_n,
                h * 2.0_f64.sqrt(),
                tolerance,
                0.0,
            );
            // Independent check: linear engine with only the tensioned diagonal.
            let mut linear = braced_panel(h, &[tension], MemberBehavior::Truss);
            linear.load_cases = vec![linear.load_cases[case_index].clone()];
            let reference = solved(&linear);
            for node in ["C", "D"] {
                let a = displacement(&result, case_index, node);
                let b = displacement(&reference, 0, node);
                for k in 0..3 {
                    let tolerance = if formulation == GeometricFormulation::FirstOrder {
                        1.0e-9
                    } else {
                        2.0 * drift
                    };
                    close(
                        a[k],
                        b[k],
                        tolerance,
                        tolerance * b.iter().fold(1.0e-12_f64, |m, v| m.max(v.abs())),
                    );
                }
            }
        }
    }
    // A slack tie never stabilizes the model: with a single diagonal pushed
    // into compression the panel is a mechanism and nothing is delivered.
    let mut model = with(
        braced_panel(h, &["BD"], MemberBehavior::TensionOnly),
        settings(GeometricFormulation::FirstOrder, 1),
    );
    // +X: B–D is the compressed diagonal.
    model.load_cases.remove(1);
    let result = run(&model);
    assert_eq!(
        result.status,
        AnalysisStatus::SingularMechanism,
        "{:#?}",
        result.diagnostics
    );
    assert!(result.cases.is_empty());
    assert_eq!(report(&result).state, NonlinearState::Mechanism);
    // Active-set limit: one change allowed only, the switch is not accepted.
    let mut s = settings(GeometricFormulation::FirstOrder, 1);
    s.max_active_set_iterations = 1;
    let result = run(&with(
        braced_panel(h, &["AC", "BD"], MemberBehavior::TensionOnly),
        s,
    ));
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "active_set_not_converged")
    );
    // The linear engine refuses the tension-only bars.
    let linear = analyse(&braced_panel(h, &["AC", "BD"], MemberBehavior::TensionOnly));
    assert_eq!(linear.status, AnalysisStatus::Refused);
}

/// Horizontal cable A–M–B (two segments of length a) with pretension T0.
fn cable(t0: f64, load: [f64; 3]) -> AnalysisInput {
    let a = 2.0;
    let behavior = MemberBehavior::Cable { pretension_n: t0 };
    input(
        vec![
            node("A", [0.0; 3]),
            node("M", [a, 0.0, 0.0]),
            node("B", [2.0 * a, 0.0, 0.0]),
        ],
        vec![
            Member {
                behavior,
                ..truss("AM", "A", "M", [0.0, 1.0, 0.0], 1.0e-4)
            },
            Member {
                behavior,
                ..truss("MB", "M", "B", [0.0, 1.0, 0.0], 1.0e-4)
            },
        ],
        vec![
            support("A", [F, F, F, O, O, O]),
            support("B", [F, F, F, O, O, O]),
        ],
        vec![case("P", vec![nodal("M", load, [0.0; 3])])],
    )
}

#[test]
fn pretensioned_cable_against_closed_form_and_slackening() {
    let (a, ea, t0, p) = (2.0, E * 1.0e-4, 50_000.0, 4_000.0);
    // First order: no transverse stiffness at M, a mechanism, never stiffened.
    let first = run(&with(
        cable(t0, [0.0, 0.0, -p]),
        settings(GeometricFormulation::FirstOrder, 1),
    ));
    assert_eq!(first.status, AnalysisStatus::SingularMechanism);
    // Linearized: string stiffness 2·T0/a, δ = P·a/(2·T0).
    let pdelta = solved_nl(&with(
        cable(t0, [0.0, 0.0, -p]),
        settings(GeometricFormulation::PDelta, 1),
    ));
    close(
        -displacement(&pdelta, 0, "M")[2],
        p * a / (2.0 * t0),
        1.0e-9,
        0.0,
    );
    // Large displacement: 2·T·sinθ = P with T = T0 + EA(√(a²+δ²) − a)/a.
    let mut s = settings(GeometricFormulation::Corotational, 1);
    s.load_steps = 10;
    let corot = solved_nl(&with(cable(t0, [0.0, 0.0, -p]), s));
    let delta = bisect(0.0, 0.5, |d| {
        let l = (a * a + d * d).sqrt();
        2.0 * (t0 + ea * (l - a) / a) * d / l - p
    });
    println!(
        "cabo: δ = {:.9e} (equação {:.9e})",
        -displacement(&corot, 0, "M")[2],
        delta
    );
    close(-displacement(&corot, 0, "M")[2], delta, 1.0e-6, 0.0);
    let tension = report(&corot).members[0].axial_force_n;
    close(
        tension,
        t0 + ea * ((a * a + delta * delta).sqrt() - a) / a,
        1.0e-6,
        0.0,
    );
    // Pulling M along +X by 3·T0: M–B goes slack, A–M carries 3·T0 and
    // δ = 2·T0·a/EA. With 1·T0 both stay taut (re-engaged state).
    for (factor, slack) in [(3.0, true), (1.0, false)] {
        let result = solved_nl(&with(
            cable(t0, [factor * t0, 0.0, 0.0]),
            settings(GeometricFormulation::PDelta, 1),
        ));
        let r = report(&result);
        assert_eq!(r.members[1].active, !slack);
        let expected = if slack {
            (factor - 1.0) * t0 * a / ea
        } else {
            factor * t0 * a / (2.0 * ea)
        };
        close(displacement(&result, 0, "M")[0], expected, 1.0e-9, 0.0);
        let expected_n = if slack {
            factor * t0
        } else {
            t0 + factor * t0 / 2.0
        };
        close(r.members[0].axial_force_n, expected_n, 1.0e-9, 0.0);
    }
}

#[test]
fn unilateral_support_lifts_off_or_bears_against_linear_references() {
    // Continuous beam A–M1–B–M2–C along X; C rests on a contact that only
    // prevents downward movement.
    let build = |c: SupportCondition, load_at: &str| {
        let nodes = vec![
            node("A", [0.0; 3]),
            node("M1", [2.0, 0.0, 0.0]),
            node("B", [4.0, 0.0, 0.0]),
            node("M2", [6.0, 0.0, 0.0]),
            node("C", [8.0, 0.0, 0.0]),
        ];
        let members = ["A", "M1", "B", "M2", "C"]
            .windows(2)
            .map(|w| {
                frame(
                    &format!("{}{}", w[0], w[1]),
                    w[0],
                    w[1],
                    [0.0, 1.0, 0.0],
                    props(AREA, I, I, J),
                )
            })
            .collect();
        input(
            nodes,
            members,
            vec![
                support("A", [F, F, F, F, O, O]),
                support("B", [O, F, F, O, O, O]),
                support("C", [O, F, c, O, O, O]),
            ],
            vec![case(
                "P",
                vec![nodal(load_at, [0.0, 0.0, -10_000.0], [0.0; 3])],
            )],
        )
    };
    let contact = SupportCondition::Unilateral {
        prevents_positive: false,
    };
    for (load_at, engaged) in [("M1", false), ("M2", true)] {
        let result = solved_nl(&with(
            build(contact, load_at),
            settings(GeometricFormulation::FirstOrder, 1),
        ));
        let state = &report(&result).supports[0];
        assert_eq!(state.engaged, engaged, "{load_at}");
        let reference = solved(&build(if engaged { F } else { O }, load_at));
        for node in ["M1", "B", "M2", "C"] {
            let a = displacement(&result, 0, node);
            let b = displacement(&reference, 0, node);
            for k in 0..6 {
                close(a[k], b[k], 1.0e-9, 1.0e-15);
            }
        }
        if engaged {
            assert!(state.reaction > 0.0, "o contato só empurra para cima");
        } else {
            assert!(state.displacement > 0.0, "a barra levanta do contato");
        }
    }
}

#[test]
fn refusals_and_declared_limits() {
    let base = || {
        column(
            [F; 6],
            None,
            vec![nodal("B", [0.0, 0.0, -1000.0], [0.0; 3])],
        )
    };
    let refused = |model: &AnalysisInput, code: &str| {
        let result = run(model);
        assert_eq!(result.status, AnalysisStatus::Refused, "{code}");
        assert!(
            result.diagnostics.iter().any(|d| d.code == code),
            "{code}: {:#?}",
            result.diagnostics
        );
        assert!(result.cases.is_empty());
    };
    let mut s = settings(GeometricFormulation::PDelta, 4);
    s.imperfections = vec![Imperfection::GlobalSway {
        direction: [1.0, 0.0, 0.0],
        ratio: 1.0 / 200.0,
        origin: ImperfectionOrigin {
            source: " ".into(),
            justification: "x".into(),
        },
    }];
    refused(&with(base(), s), "imperfection_without_origin");
    let mut s = settings(GeometricFormulation::PDelta, 4);
    s.imperfections = vec![Imperfection::Modal {
        mode: 1,
        amplitude_m: 0.01,
        origin: origin(),
    }];
    refused(&with(base(), s), "modal_imperfection_without_mode");
    let mut s = settings(GeometricFormulation::PDelta, 4);
    s.imperfections = vec![Imperfection::GlobalSway {
        direction: [0.0, 0.0, 1.0],
        ratio: 0.01,
        origin: origin(),
    }];
    refused(&with(base(), s), "invalid_imperfection");
    let mut model = base();
    model.members[0].releases[1][4] = EndCondition::Released;
    refused(
        &with(model, settings(GeometricFormulation::Corotational, 4)),
        "corotational_release_not_supported",
    );
    refused(
        &with(
            base(),
            NonlinearSettings {
                max_iterations: 0,
                ..settings(GeometricFormulation::PDelta, 4)
            },
        ),
        "invalid_nonlinear_settings",
    );
    // PRU-024 couplings are not carried by the second order yet: refused,
    // never dropped.
    let mut model = base();
    model.nodes.push(node("C", [0.5, 0.0, L]));
    model.coupling.rigid_links.push(RigidLink {
        id: "ligação".into(),
        master_node: "B".into(),
        slave_node: "C".into(),
        coupled: [true; 6],
    });
    refused(
        &with(model, settings(GeometricFormulation::PDelta, 4)),
        "nonlinear_coupling_not_supported",
    );
    // The report declares the limits for bars, plates and large displacements.
    let result = solved_nl(&with(
        base(),
        settings(GeometricFormulation::Corotational, 4),
    ));
    let domain = result.nonlinear.as_ref().unwrap().domain.join(" ");
    for text in [
        "flambagem lateral",
        "Placas e cascas",
        "Corotacional",
        "rotações locais",
    ] {
        assert!(domain.contains(text), "{text}");
    }
    // Bending in the reference state: lateral-torsional buckling not covered.
    let mut s = settings(GeometricFormulation::FirstOrder, 4);
    s.buckling = Some(BucklingSettings::default());
    let result = solved_nl(&with(
        column(
            [F; 6],
            None,
            vec![nodal("B", [500.0, 0.0, -1000.0], [0.0; 3])],
        ),
        s,
    ));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "lateral_torsional_buckling_not_covered")
    );
}

#[test]
fn client_recheck_detects_altered_reactions_and_displacements() {
    let pcr = euler(2.0);
    let model = with(
        column(
            [F; 6],
            None,
            vec![nodal("B", [1000.0, 0.0, -0.5 * pcr], [0.0; 3])],
        ),
        settings(GeometricFormulation::PDelta, 8),
    );
    let result = solved_nl(&model);
    let mut altered = result.clone();
    altered.cases[0].reactions[0].moment_nm[1] *= 1.01;
    assert!(nonlinear::recheck(&model, &altered).is_err());
    let mut altered = result.clone();
    // Dropping the P-Δ moment (a first-order answer passed as second order).
    for s in &mut altered.nonlinear.as_mut().unwrap().cases[0].segments {
        s.axial_force_n = 0.0;
    }
    assert!(nonlinear::recheck(&model, &altered).is_err());
    let mut altered = result;
    altered.cases[0].displacements[1]
        .translation_m
        .as_mut()
        .unwrap()[0] *= 0.5;
    assert!(nonlinear::recheck(&model, &altered).is_err());
}

#[test]
fn client_recheck_recomputes_declared_derived_quantities() {
    let pcr = euler(2.0);
    let mut s = settings(GeometricFormulation::PDelta, 8);
    s.buckling = Some(BucklingSettings::default());
    let model = with(
        column(
            [F; 6],
            None,
            vec![nodal("B", [1000.0, 0.0, -0.5 * pcr], [0.0; 3])],
        ),
        s,
    );
    let result = solved_nl(&model);
    let tamper = |change: &dyn Fn(&mut NonlinearCaseReport)| {
        let mut altered = result.clone();
        change(&mut altered.nonlinear.as_mut().unwrap().cases[0]);
        nonlinear::recheck(&model, &altered).is_err()
    };
    assert!(tamper(
        &|r| r.amplification = Some(r.amplification.unwrap() * 0.9)
    ));
    assert!(tamper(
        &|r| r.max_translation_m = Some(r.max_translation_m.unwrap() * 0.9)
    ));
    assert!(tamper(&|r| r.second_order_moment_nm[1] *= 0.5));
    assert!(tamper(&|r| r
        .buckling
        .as_mut()
        .unwrap()
        .usable_as_resistance = true));
    assert!(tamper(
        &|r| r.buckling.as_mut().unwrap().modes[0].multiplicity = 1
    ));
    assert!(tamper(
        &|r| r.buckling.as_mut().unwrap().modes[0].load_factor = 0.9
    ));
    assert!(tamper(&|r| r.load_factor_reached = 0.5));
    // Active set of the braced panel and state of a unilateral contact.
    let h = 20_000.0;
    let panel = with(
        braced_panel(h, &["AC", "BD"], MemberBehavior::TensionOnly),
        settings(GeometricFormulation::FirstOrder, 1),
    );
    let solved_panel = solved_nl(&panel);
    let mut altered = solved_panel.clone();
    // The slack diagonal declared active with a compressive force.
    let members = &mut altered.nonlinear.as_mut().unwrap().cases[0].members;
    let slack = members.iter_mut().find(|m| !m.active).unwrap();
    slack.active = true;
    slack.axial_force_n = -1000.0;
    assert!(nonlinear::recheck(&panel, &altered).is_err());
    let mut altered = solved_panel;
    altered.nonlinear.as_mut().unwrap().cases[0].members.pop();
    assert!(nonlinear::recheck(&panel, &altered).is_err());
}
