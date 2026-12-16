//! PRU-028: natural modes, masses and modal participation, against closed
//! forms independent of the implementation. Tolerances are fixed below,
//! before any comparison, in proportion to the effect measured.
mod common;
use common::*;
use prumo_solver::*;
use std::f64::consts::PI;

/// Tolerance of comparisons with exact discrete solutions (the discrete model
/// is exact: spring-mass chains, condensed cantilevers): roundoff only.
const EXACT: f64 = 1.0e-9;

fn origin() -> ValueOrigin {
    ValueOrigin {
        source: "ensaio de referência".into(),
        justification: "valor do caso fechado".into(),
    }
}

fn settings(modes: u32, matrix: MassMatrixKind, segments: u32, mass: MassModel) -> ModalSettings {
    ModalSettings {
        modes,
        mass_matrix: matrix,
        segments_per_member: segments,
        max_iterations: 500,
        participation: ParticipationCriterion {
            directions: vec![Direction::X],
            minimum_ratio: 0.9,
            origin: origin(),
        },
        mass,
    }
}

fn nodal_mass(id: &str, node: &str, t: [f64; 3], r: [f64; 3]) -> NodalMass {
    NodalMass {
        id: id.into(),
        node: node.into(),
        translational_kg: t,
        rotational_kg_m2: r,
        origin: origin(),
    }
}

fn density(id: &str, member: &str, rho: f64) -> DensityMass {
    DensityMass {
        id: id.into(),
        target: MassTarget::Member(member.into()),
        density_kg_per_m3: rho,
        origin: origin(),
    }
}

fn modal_input(mut model: AnalysisInput, s: ModalSettings) -> AnalysisInput {
    model.settings.modal = Some(s);
    model
}

fn run(model: &AnalysisInput) -> AnalysisResult {
    let result = analyse(model);
    if result.status == AnalysisStatus::Solved {
        // Every solved answer also passes the client checks.
        prumo_solver::modal::recheck(model, &result).expect("reconferência do cliente");
    }
    result
}

fn modes(result: &AnalysisResult) -> &[ModalMode] {
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    let report = result.modal.as_ref().unwrap();
    assert_eq!(report.state, ModalState::Converged);
    &report.modes
}

fn codes(result: &AnalysisResult) -> Vec<String> {
    result.diagnostics.iter().map(|d| d.code.clone()).collect()
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs()
}

const L: f64 = 10.0;
const AREA: f64 = 0.01;
const RHO: f64 = 7850.0;

/// Cantilever along X, fixed at A, `segments` sub-elements.
fn cantilever(iy: f64, iz: f64) -> AnalysisInput {
    input(
        vec![node("A", [0.0; 3]), node("B", [L, 0.0, 0.0])],
        vec![frame(
            "b",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(AREA, iy, iz, 1.0e-5),
        )],
        vec![fixed("A")],
        vec![],
    )
}

#[test]
fn single_degree_oscillator_matches_k_over_m() {
    // Massless cantilever with a tip mass: k = 3EI/L³ per bending plane and
    // EA/L axially; the rotations are massless and condensed exactly.
    let (iy, iz, m) = (2.0e-5, 1.0e-5, 1_000.0);
    let model = modal_input(
        cantilever(iy, iz),
        settings(
            3,
            MassMatrixKind::Lumped,
            1,
            MassModel {
                nodal: vec![nodal_mass("ponta", "B", [m; 3], [0.0; 3])],
                ..Default::default()
            },
        ),
    );
    let result = run(&model);
    let modes = modes(&result);
    let mut expected = [
        3.0 * E * iz / L.powi(3) / m,
        3.0 * E * iy / L.powi(3) / m,
        E * AREA / L / m,
    ];
    expected.sort_by(f64::total_cmp);
    assert_eq!(modes.len(), 3);
    for (mode, w2) in modes.iter().zip(expected) {
        assert!(
            rel(mode.eigenvalue_rad2_per_s2, w2) < EXACT,
            "{} {w2}",
            mode.eigenvalue_rad2_per_s2
        );
        assert!(rel(mode.frequency_hz, w2.sqrt() / (2.0 * PI)) < EXACT);
        assert!(rel(mode.period_s, 2.0 * PI / w2.sqrt()) < EXACT);
        assert_eq!(mode.normalization, ModeNormalization::Mass);
        assert!(mode.units.contains("m/√kg") && mode.units.contains("Hz"));
        // One direction each, with all of its mobilized mass.
        let full = mode
            .effective_mass_ratio
            .iter()
            .filter(|r| (**r - 1.0).abs() < 1.0e-9)
            .count();
        assert_eq!(full, 1, "{:?}", mode.effective_mass_ratio);
        // Mass normalization: |φ_tip| = 1/√m.
        let tip = mode.shape.iter().find(|s| s.node == "B").unwrap();
        let t = tip.translation.unwrap();
        let norm = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
        assert!(rel(norm, 1.0 / m.sqrt()) < EXACT);
    }
    let codes = codes(&result);
    assert!(
        codes.contains(&"massless_free_equations".to_string()),
        "{codes:?}"
    );
    let report = result.modal.as_ref().unwrap();
    assert!(report.participation_criterion_met);
    let ledger = report.mass.as_ref().unwrap();
    assert_eq!(ledger.total_kg, [m; 3]);
    assert!(rel(ledger.mobilized_kg[0], m) < EXACT);
}

#[test]
fn requesting_more_modes_than_masses_returns_the_finite_ones() {
    let model = modal_input(
        cantilever(2.0e-5, 1.0e-5),
        settings(
            10,
            MassMatrixKind::Lumped,
            1,
            MassModel {
                nodal: vec![nodal_mass("ponta", "B", [1.0; 3], [0.0; 3])],
                ..Default::default()
            },
        ),
    );
    let result = run(&model);
    assert_eq!(modes(&result).len(), 3);
    assert!(codes(&result).contains(&"modes_limited_by_mass".to_string()));
}

/// Shear building: floors restrained except in X, columns fixed at both
/// floors (k = 12EI/h³ each). Closed form of the uniform chain:
/// ω_j = 2√(k/m)·sin((2j − 1)π / (2(2N + 1))).
fn shear_building(stories: usize, m: f64) -> (AnalysisInput, f64) {
    let h = 3.0;
    let i = 4.0e-5;
    let mut nodes = vec![node("F0", [0.0; 3])];
    let mut members = Vec::new();
    let mut supports = vec![fixed("F0")];
    let mut nodal = Vec::new();
    for s in 1..=stories {
        let id = format!("F{s}");
        nodes.push(node(&id, [0.0, 0.0, h * s as f64]));
        members.push(frame(
            &format!("C{s}"),
            &format!("F{}", s - 1),
            &id,
            [1.0, 0.0, 0.0],
            props(0.02, i, i, 1.0e-5),
        ));
        supports.push(support(&id, [O, F, F, F, F, F]));
        nodal.push(nodal_mass(&format!("m{s}"), &id, [m; 3], [0.0; 3]));
    }
    let k = 12.0 * E * i / h.powi(3);
    let model = modal_input(
        input(nodes, members, supports, vec![]),
        settings(
            stories as u32,
            MassMatrixKind::Lumped,
            1,
            MassModel {
                nodal,
                ..Default::default()
            },
        ),
    );
    (model, k)
}

#[test]
fn shear_building_matches_the_closed_form_and_participation_sums_to_one() {
    let stories = 6;
    let m = 2.0e4;
    let (model, k) = shear_building(stories, m);
    let result = run(&model);
    let modes = modes(&result);
    assert_eq!(modes.len(), stories);
    for (j, mode) in modes.iter().enumerate() {
        let n = stories as f64;
        let w = 2.0
            * (k / m).sqrt()
            * ((2.0 * (j as f64 + 1.0) - 1.0) * PI / (2.0 * (2.0 * n + 1.0))).sin();
        assert!(
            rel(mode.angular_frequency_rad_per_s, w) < EXACT,
            "modo {}: {} contra {w}",
            j + 1,
            mode.angular_frequency_rad_per_s
        );
        assert_eq!(mode.multiplicity, 1);
    }
    // All the modes: the effective masses sum to the mobilized mass.
    let last = modes.last().unwrap();
    assert!(
        (last.cumulative_ratio[0] - 1.0).abs() < 1.0e-10,
        "{:?}",
        last.cumulative_ratio
    );
    let sum: f64 = modes.iter().map(|m| m.effective_mass_kg[0]).sum();
    assert!(rel(sum, stories as f64 * m) < 1.0e-10);
    // The first mode alone mobilizes less than everything.
    assert!(modes[0].effective_mass_ratio[0] < 0.95);
}

#[test]
fn truncated_participation_is_reported_and_not_met() {
    let (mut model, _) = shear_building(6, 2.0e4);
    let s = model.settings.modal.as_mut().unwrap();
    s.modes = 1;
    s.participation.minimum_ratio = 0.95;
    let result = run(&model);
    let report = result.modal.as_ref().unwrap();
    assert_eq!(report.state, ModalState::Converged);
    assert!(!report.participation_criterion_met);
    assert!(!report.participation[0].met);
    assert!(codes(&result).contains(&"modal_truncation".to_string()));
}

/// Simply supported beam (torsion restrained at A) with a square section:
/// every bending frequency is double. ω_n = (nπ/L)²·√(EI/(ρA)).
fn simply_supported(segments: u32, matrix: MassMatrixKind, i: f64) -> AnalysisInput {
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [L, 0.0, 0.0])],
        vec![frame(
            "b",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(AREA, i, i, 1.4e-5),
        )],
        vec![
            support("A", [F, F, F, F, O, O]),
            support("B", [O, F, F, O, O, O]),
        ],
        vec![],
    );
    modal_input(
        model,
        settings(
            8,
            matrix,
            segments,
            MassModel {
                density: vec![density("aço", "b", RHO)],
                ..Default::default()
            },
        ),
    )
}

/// Independent discrete reference of the lumped model: exact nodal
/// flexibility of the simply supported beam (Green's function of
/// Euler-Bernoulli) with the masses ρ·A·h at the interior nodes. Only the
/// bending modes in one plane; no finite element is involved.
fn green_lumped_first(segments: usize, ei: f64, mu: f64) -> f64 {
    let h = L / segments as f64;
    let x: Vec<f64> = (1..segments).map(|k| k as f64 * h).collect();
    let n = x.len();
    let f = nalgebra::DMatrix::from_fn(n, n, |i, j| {
        let (u, v) = if x[i] <= x[j] {
            (x[i], x[j])
        } else {
            (x[j], x[i])
        };
        u * (L - v) * (L * L - u * u - (L - v).powi(2)) / (6.0 * ei * L)
    });
    // ω² are the eigenvalues of (F·m)⁻¹; F·m is symmetric up to the scalar m.
    let e = nalgebra::SymmetricEigen::new(f * (mu * h));
    let largest = e.eigenvalues.iter().fold(0.0_f64, |m, v| m.max(*v));
    (1.0 / largest).sqrt()
}

#[test]
fn simply_supported_beam_converges_to_euler_bernoulli_with_multiplicity_two() {
    let i = 8.33e-6;
    let exact = |n: f64| (n * PI / L).powi(2) * (E * i / (RHO * AREA)).sqrt();
    // Pre-registered: consistent mass is an upper bound with error O(h⁴)
    // (ratio of successive errors between 12 and 20) and ≤ 2e-6 with 16
    // sub-elements. Lumped mass is a lower bound; its discrete solution is
    // compared with the independent Green's-function model within 1e-9.
    // That model shows O(h⁴) here too (nodally exact cubic flexibility and
    // trapezoidal masses on sin² modes), so the same ratio window applies.
    let mut consistent = Vec::new();
    let mut lumped = Vec::new();
    for segments in [4, 8, 16] {
        for (matrix, errors) in [
            (MassMatrixKind::Consistent, &mut consistent),
            (MassMatrixKind::Lumped, &mut lumped),
        ] {
            let result = run(&simply_supported(segments, matrix, i));
            let modes = modes(&result);
            // Modes 1 and 2 are the first bending pair (y and z).
            assert_eq!(modes[0].multiplicity, 2, "{segments} {matrix:?}");
            assert_eq!(modes[1].multiplicity, 2);
            assert!(
                rel(
                    modes[0].eigenvalue_rad2_per_s2,
                    modes[1].eigenvalue_rad2_per_s2
                ) < CLUSTER_TOLERANCE
            );
            errors.push((modes[0].angular_frequency_rad_per_s - exact(1.0)) / exact(1.0));
            if matrix == MassMatrixKind::Lumped {
                let reference = green_lumped_first(segments as usize, E * i, RHO * AREA);
                assert!(
                    rel(modes[0].angular_frequency_rad_per_s, reference) < EXACT,
                    "{segments}: {} contra {reference}",
                    modes[0].angular_frequency_rad_per_s
                );
            }
            // Second bending pair.
            assert_eq!(modes[2].multiplicity, 2);
            if segments == 16 {
                let e2 = rel(modes[2].angular_frequency_rad_per_s, exact(2.0));
                assert!(e2 < 3.0e-5, "{e2}");
            }
        }
    }
    println!("consistente {consistent:?}\nconcentrada {lumped:?}");
    assert!(consistent.iter().all(|e| *e > 0.0));
    assert!(lumped.iter().all(|e| *e < 0.0));
    for errors in [&consistent, &lumped] {
        for w in errors.windows(2) {
            let ratio = w[0] / w[1];
            assert!((12.0..=20.0).contains(&ratio), "razão {ratio}");
        }
        assert!(errors[2].abs() <= 2.0e-6);
    }
}

#[test]
fn cantilever_converges_to_euler_bernoulli() {
    let (iy, iz) = (2.0e-5, 8.0e-6);
    // β₁L and β₂L of the clamped-free beam (roots of cos·cosh = −1).
    let beta = [1.875_104_068_711_961, 4.694_091_132_974_175];
    let exact = |b: f64, i: f64| b * b / (L * L) * (E * i / (RHO * AREA)).sqrt();
    // Pre-registered: consistent, O(h⁴), ≤ 1e-5 with 16 sub-elements;
    // lumped ≤ 5e-3 with 16, both monotone in h.
    let mut previous = [f64::INFINITY; 2];
    for segments in [4, 8, 16] {
        for (k, matrix) in [MassMatrixKind::Consistent, MassMatrixKind::Lumped]
            .into_iter()
            .enumerate()
        {
            let model = modal_input(
                cantilever(iy, iz),
                settings(
                    3,
                    matrix,
                    segments,
                    MassModel {
                        density: vec![density("aço", "b", RHO)],
                        ..Default::default()
                    },
                ),
            );
            let result = run(&model);
            let modes = modes(&result);
            // Weak axis (Iz, in y) first, then the strong axis (Iy).
            let e1 = rel(modes[0].angular_frequency_rad_per_s, exact(beta[0], iz));
            let e2 = rel(modes[1].angular_frequency_rad_per_s, exact(beta[0], iy));
            assert!(
                e1 < previous[k] && e2 < previous[k] * 1.01 + 1e-12,
                "{segments} {matrix:?} {e1}"
            );
            previous[k] = e1;
            if segments == 16 {
                assert!(
                    e1 <= if k == 0 { 1.0e-5 } else { 5.0e-3 },
                    "{matrix:?} {e1}"
                );
                assert!(e2 <= if k == 0 { 1.0e-5 } else { 5.0e-3 });
                // Second mode of the weak axis.
                let second = modes
                    .iter()
                    .map(|m| rel(m.angular_frequency_rad_per_s, exact(beta[1], iz)))
                    .fold(f64::INFINITY, f64::min);
                assert!(second <= if k == 0 { 1.0e-4 } else { 2.0e-2 }, "{second}");
            }
        }
    }
}

#[test]
fn all_modes_of_a_consistent_model_mobilize_all_the_mass() {
    let model = modal_input(
        cantilever(2.0e-5, 8.0e-6),
        settings(
            24,
            MassMatrixKind::Consistent,
            4,
            MassModel {
                density: vec![density("aço", "b", RHO)],
                ..Default::default()
            },
        ),
    );
    let result = run(&model);
    let modes = modes(&result);
    assert_eq!(modes.len(), 24);
    let last = modes.last().unwrap();
    let mass = RHO * AREA * L;
    let report = result.modal.as_ref().unwrap();
    let ledger = report.mass.as_ref().unwrap();
    for d in 0..3 {
        assert!(rel(ledger.total_kg[d], mass) < EXACT);
        assert!(rel(ledger.assembled_kg[d], mass) < EXACT);
        // The clamped node holds part of the mass.
        assert!(ledger.mobilized_kg[d] < mass);
        assert!(
            (last.cumulative_ratio[d] - 1.0).abs() < 1.0e-9,
            "{d} {:?}",
            last.cumulative_ratio
        );
    }
}

/// Four cantilever columns at the corners of a square, tops tied by a rigid
/// diaphragm with master at the centre. Closed forms: lateral (double)
/// ω² = 4k/(4m + M₀); torsion ω² = (4k·r² + 4GJ/h)/(4m·r² + J₀); vertical
/// (four-fold) ω² = EA/(h·m).
#[test]
fn rigid_diaphragm_rotational_inertia_and_multiplicities() {
    let (a, h, i, j, area) = (6.0, 4.0, 3.0e-5, 1.0e-6, 0.004);
    let (m, m0, j0) = (5.0e3, 2.0e4, 1.0e5);
    let corners = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)];
    let mut nodes = vec![node("M", [0.0, 0.0, h])];
    let mut members = Vec::new();
    let mut supports = Vec::new();
    let mut nodal = vec![nodal_mass("mestre", "M", [m0, m0, 0.0], [0.0, 0.0, j0])];
    let mut slaves = Vec::new();
    for (k, (x, y)) in corners.iter().enumerate() {
        let base = format!("B{k}");
        let top = format!("T{k}");
        nodes.push(node(&base, [x * a, y * a, 0.0]));
        nodes.push(node(&top, [x * a, y * a, h]));
        members.push(frame(
            &format!("C{k}"),
            &base,
            &top,
            [1.0, 0.0, 0.0],
            props(area, i, i, j),
        ));
        supports.push(fixed(&base));
        nodal.push(nodal_mass(&format!("m{k}"), &top, [m; 3], [0.0; 3]));
        slaves.push(top);
    }
    let mut model = input(nodes, members, supports, vec![]);
    model.coupling.diaphragms.push(prumo_solver::Diaphragm {
        id: "piso".into(),
        kind: DiaphragmKind::Rigid,
        master_node: "M".into(),
        nodes: slaves,
        mass_centre_m: None,
        in_plane: None,
    });
    let mut s = settings(
        7,
        MassMatrixKind::Lumped,
        1,
        MassModel {
            nodal,
            ..Default::default()
        },
    );
    s.participation.directions = vec![Direction::X, Direction::Y, Direction::Z];
    let model = modal_input(model, s);
    let result = run(&model);
    let modes = modes(&result);
    let k = 3.0 * E * i / h.powi(3);
    let r2 = a * a / 2.0;
    let lateral = 4.0 * k / (4.0 * m + m0);
    let torsion = (4.0 * k * r2 + 4.0 * G * j / h) / (4.0 * m * r2 + j0);
    let vertical = E * area / (h * m);
    let mut expected = vec![
        (lateral, 2),
        (lateral, 2),
        (torsion, 1),
        (vertical, 4),
        (vertical, 4),
        (vertical, 4),
        (vertical, 4),
    ];
    expected.sort_by(|x, y| x.0.total_cmp(&y.0));
    assert_eq!(modes.len(), 7);
    for (mode, (w2, mult)) in modes.iter().zip(&expected) {
        assert!(
            rel(mode.eigenvalue_rad2_per_s2, *w2) < EXACT,
            "{} contra {w2}",
            mode.eigenvalue_rad2_per_s2
        );
        assert_eq!(mode.multiplicity, *mult);
    }
    let report = result.modal.as_ref().unwrap();
    let ledger = report.mass.as_ref().unwrap();
    assert!(rel(ledger.total_kg[0], 4.0 * m + m0) < EXACT);
    assert!(rel(ledger.assembled_kg[0], 4.0 * m + m0) < EXACT);
    for p in &report.participation {
        assert!((p.ratio.unwrap() - 1.0).abs() < 1.0e-10, "{p:?}");
    }
}

#[test]
fn mass_on_an_inactive_degree_is_refused() {
    // The master of a diaphragm has no vertical degree: a Z mass is lost.
    let mut model = input(
        vec![
            node("A", [0.0; 3]),
            node("B", [0.0, 0.0, 3.0]),
            node("M", [1.0, 0.0, 3.0]),
        ],
        vec![frame(
            "c",
            "A",
            "B",
            [1.0, 0.0, 0.0],
            props(AREA, 1.0e-5, 1.0e-5, 1.0e-5),
        )],
        vec![fixed("A")],
        vec![],
    );
    model.coupling.diaphragms.push(prumo_solver::Diaphragm {
        id: "d".into(),
        kind: DiaphragmKind::Rigid,
        master_node: "M".into(),
        nodes: vec!["B".into()],
        mass_centre_m: None,
        in_plane: None,
    });
    let model = modal_input(
        model,
        settings(
            1,
            MassMatrixKind::Lumped,
            1,
            MassModel {
                nodal: vec![nodal_mass("m", "M", [1.0; 3], [0.0; 3])],
                ..Default::default()
            },
        ),
    );
    let result = run(&model);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert!(codes(&result).contains(&"mass_on_inactive_dof".to_string()));
    assert!(result.modal.as_ref().unwrap().modes.is_empty());
}

#[test]
fn rigid_body_and_mechanism_are_located_and_never_give_zero_frequency() {
    // Free-floating beam: rigid body motion.
    let mut model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    model.supports.clear();
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::SingularMechanism);
    let report = result.modal.as_ref().unwrap();
    assert_eq!(report.state, ModalState::Mechanism);
    assert!(report.modes.is_empty() && report.mass.is_none() && report.participation.is_empty());
    let located = result
        .diagnostics
        .iter()
        .find(|d| d.code == "singular_mechanism")
        .unwrap();
    assert!(located.node.is_some() && located.dof.is_some() && !located.mode.is_empty());
    // Insufficient restraint: torsion free everywhere.
    let mut model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    model.supports[0].conditions[3] = O;
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::SingularMechanism);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "singular_mechanism" && d.dof.as_deref() == Some("rx"))
    );
    assert!(result.modal.as_ref().unwrap().modes.is_empty());
}

#[test]
fn zero_and_negative_masses_are_refused() {
    let base = || simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    let refuse = |model: AnalysisInput, code: &str| {
        let result = analyse(&model);
        assert_eq!(result.status, AnalysisStatus::Refused, "{code}");
        assert!(
            codes(&result).contains(&code.to_string()),
            "{code}: {:?}",
            codes(&result)
        );
        let report = result.modal.as_ref().unwrap();
        assert!(report.modes.is_empty() && report.mass.is_none());
    };
    // No mass at all.
    let mut model = base();
    model.settings.modal.as_mut().unwrap().mass = MassModel::default();
    refuse(model, "no_mass");
    // Mass only on a fully restrained node: nothing is mobilized.
    let mut model = base();
    model.supports[0].conditions = [F; 6];
    model.settings.modal.as_mut().unwrap().mass = MassModel {
        nodal: vec![nodal_mass("apoio", "A", [10.0; 3], [0.0; 3])],
        ..Default::default()
    };
    refuse(model, "no_mass");
    // Negative density, zero density, negative nodal mass.
    let mut model = base();
    model.settings.modal.as_mut().unwrap().mass.density[0].density_kg_per_m3 = -7850.0;
    refuse(model, "negative_mass");
    let mut model = base();
    model.settings.modal.as_mut().unwrap().mass.density[0].density_kg_per_m3 = 0.0;
    refuse(model, "invalid_mass_value");
    let mut model = base();
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .nodal
        .push(nodal_mass("n", "B", [1.0, -1.0, 1.0], [0.0; 3]));
    refuse(model, "negative_mass");
    // Upward load converted to mass.
    let mut model = base();
    model
        .load_cases
        .push(case("g", vec![nodal("B", [0.0, 0.0, 10.0], [0.0; 3])]));
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .load_cases
        .push(LoadCaseMass {
            id: "g".into(),
            case: "g".into(),
            nature: LoadMassNature::Permanent,
            factor: 1.0,
            origin: origin(),
        });
    refuse(model, "negative_mass");
    // Origin is mandatory.
    let mut model = base();
    model.settings.modal.as_mut().unwrap().mass.density[0]
        .origin
        .source = " ".into();
    refuse(model, "mass_without_origin");
}

fn load_mass(id: &str, case: &str, nature: LoadMassNature, factor: f64) -> LoadCaseMass {
    LoadCaseMass {
        id: id.into(),
        case: case.into(),
        nature,
        factor,
        origin: origin(),
    }
}

#[test]
fn self_weight_and_variable_parts_are_not_counted_twice() {
    let base = || {
        let mut model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
        model.load_cases = vec![
            case(
                "pp",
                vec![Load::Distributed {
                    member: "b".into(),
                    frame: LoadFrame::Global,
                    start_n_per_m: [0.0, 0.0, -770.0],
                    end_n_per_m: [0.0, 0.0, -770.0],
                }],
            ),
            case("sc", vec![nodal("B", [0.0, 0.0, -1.0e3], [0.0; 3])]),
        ];
        model
    };
    let refuse = |model: AnalysisInput, code: &str| {
        let result = analyse(&model);
        assert_eq!(result.status, AnalysisStatus::Refused, "{code}");
        assert!(
            codes(&result).contains(&code.to_string()),
            "{code}: {:?}",
            codes(&result)
        );
    };
    // Density and a self-weight case together.
    let mut model = base();
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .load_cases
        .push(load_mass("pp", "pp", LoadMassNature::SelfWeight, 1.0));
    refuse(model, "self_weight_mass_duplicated");
    // The same case twice.
    let mut model = base();
    let s = model.settings.modal.as_mut().unwrap();
    s.mass
        .load_cases
        .push(load_mass("v1", "sc", LoadMassNature::Variable, 0.3));
    s.mass
        .load_cases
        .push(load_mass("v2", "sc", LoadMassNature::Variable, 0.3));
    refuse(model, "mass_duplicated");
    // Two densities for the same member.
    let mut model = base();
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .density
        .push(density("outra", "b", 2500.0));
    refuse(model, "mass_duplicated");
    // Permanent loads enter with factor 1; variable factor in (0, 1].
    let mut model = base();
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .load_cases
        .push(load_mass("p", "sc", LoadMassNature::Permanent, 0.5));
    refuse(model, "permanent_mass_factor");
    let mut model = base();
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .load_cases
        .push(load_mass("v", "sc", LoadMassNature::Variable, 1.5));
    refuse(model, "invalid_mass_factor");
    // Horizontal load in a mass case.
    let mut model = base();
    model
        .load_cases
        .push(case("w", vec![nodal("B", [5.0, 0.0, -1.0], [0.0; 3])]));
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .load_cases
        .push(load_mass("w", "w", LoadMassNature::Permanent, 1.0));
    refuse(model, "mass_case_non_gravity_load");
    // Self weight from the case only, plus a variable part with its factor:
    // the ledger has each once and the total is their sum.
    let mut model = base();
    let s = model.settings.modal.as_mut().unwrap();
    s.mass.density.clear();
    s.mass
        .load_cases
        .push(load_mass("pp", "pp", LoadMassNature::SelfWeight, 1.0));
    s.mass
        .load_cases
        .push(load_mass("sc", "sc", LoadMassNature::Variable, 0.4));
    let result = run(&model);
    modes(&result);
    let ledger = result.modal.as_ref().unwrap().mass.as_ref().unwrap();
    let g = STANDARD_GRAVITY_M_PER_S2;
    assert_eq!(ledger.sources.len(), 2);
    assert!(rel(ledger.sources[0].mass_kg[2], 770.0 * L / g) < EXACT);
    assert!(rel(ledger.sources[1].mass_kg[2], 0.4 * 1.0e3 / g) < EXACT);
    assert!(rel(ledger.total_kg[2], (770.0 * L + 400.0) / g) < EXACT);
    assert!(rel(ledger.assembled_kg[2], ledger.total_kg[2]) < EXACT);
}

#[test]
fn load_case_mass_gives_the_oscillator_frequency() {
    let (iy, iz, w) = (2.0e-5, 1.0e-5, 9.80665e3);
    let mut model = cantilever(iy, iz);
    model
        .load_cases
        .push(case("g", vec![nodal("B", [0.0, 0.0, -w], [0.0; 3])]));
    let model = modal_input(
        model,
        settings(
            1,
            MassMatrixKind::Consistent,
            1,
            MassModel {
                load_cases: vec![load_mass("g", "g", LoadMassNature::Permanent, 1.0)],
                ..Default::default()
            },
        ),
    );
    let result = run(&model);
    let m = w / STANDARD_GRAVITY_M_PER_S2;
    assert!(
        rel(
            modes(&result)[0].eigenvalue_rad2_per_s2,
            3.0 * E * iz / L.powi(3) / m
        ) < EXACT
    );
    // The static case is solved too.
    assert_eq!(result.cases.len(), 1);
}

#[test]
fn a_change_of_mass_changes_the_input_identity_and_the_modes() {
    let a = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    let mut b = a.clone();
    b.settings.modal.as_mut().unwrap().mass.density[0].density_kg_per_m3 = 2.0 * RHO;
    assert_ne!(input_sha256(&a), input_sha256(&b));
    let (ra, rb) = (run(&a), run(&b));
    let (wa, wb) = (
        modes(&ra)[0].eigenvalue_rad2_per_s2,
        modes(&rb)[0].eigenvalue_rad2_per_s2,
    );
    assert!(rel(wa / wb, 2.0) < EXACT);
    // The answer of one input does not pass the client check of the other.
    assert!(prumo_solver::modal::recheck(&b, &ra).is_err());
}

#[test]
fn releases_and_offsets_keep_the_total_mass() {
    // Hinged ends by releases on clamped nodes, with rigid offsets.
    let mut model = simply_supported(16, MassMatrixKind::Consistent, 8.33e-6);
    model.supports = vec![fixed("A"), fixed("B")];
    model.nodes[1].position_m = [L + 0.4, 0.0, 0.0];
    let member = &mut model.members[0];
    member.offsets_m = [[0.0; 3], [-0.4, 0.0, 0.0]];
    for end in 0..2 {
        member.releases[end][4] = EndCondition::Released;
        member.releases[end][5] = EndCondition::Released;
    }
    let result = run(&model);
    let modes = modes(&result);
    let ledger = result.modal.as_ref().unwrap().mass.as_ref().unwrap();
    assert!(rel(ledger.total_kg[0], RHO * AREA * L) < EXACT);
    assert!(rel(ledger.assembled_kg[1], RHO * AREA * L) < EXACT);
    // The released end rotations are condensed statically (Guyan inside the
    // end sub-element): pre-registered 1e-3 against the hinged beam.
    let exact = (PI / L).powi(2) * (E * 8.33e-6 / (RHO * AREA)).sqrt();
    let e = rel(modes[0].angular_frequency_rad_per_s, exact);
    assert!(e < 1.0e-3, "{e}");
}

/// A released end carries mass through the static shape of the element.
/// One sub-element, rotation free at A, clamped node B with the member
/// rotations released there: the only free degrees are the rotations at A.
/// The hinged-end static shape for a unit rotation at A is
/// w(ξ) = L (ξ − 3ξ²/2 + ξ³/2), so m = ρA L³ ∫w̃² = 2ρA L³/105 and
/// k = 3EI/L: ω² = 157.5 EI/(ρA L⁴) (without the shape the Hermite term
/// 4ρA L³/105 would give half of it).
#[test]
fn released_end_mass_follows_the_static_shape() {
    let i = 8.33e-6;
    let mut model = input(
        vec![node("A", [0.0; 3]), node("B", [L, 0.0, 0.0])],
        vec![frame(
            "b",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(AREA, i, i, 1.4e-5),
        )],
        vec![support("A", [F, F, F, F, O, O]), fixed("B")],
        vec![],
    );
    model.members[0].releases[1][4] = EndCondition::Released;
    model.members[0].releases[1][5] = EndCondition::Released;
    let model = modal_input(
        model,
        settings(
            2,
            MassMatrixKind::Consistent,
            1,
            MassModel {
                density: vec![density("aço", "b", RHO)],
                ..Default::default()
            },
        ),
    );
    let result = run(&model);
    let modes = modes(&result);
    let exact = 157.5 * E * i / (RHO * AREA * L.powi(4));
    assert_eq!(modes.len(), 2);
    for mode in modes {
        assert!(
            rel(mode.eigenvalue_rad2_per_s2, exact) < EXACT,
            "{} contra {exact}",
            mode.eigenvalue_rad2_per_s2
        );
        assert_eq!(mode.multiplicity, 2);
    }
}

/// A converged modal report inside an analysis that is not solved (another
/// part failed) is emptied by the blocking step.
#[test]
fn blocking_empties_a_converged_report_of_an_unsolved_analysis() {
    let model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    let good = run(&model);
    for status in [
        AnalysisStatus::NotConverged,
        AnalysisStatus::IllConditioned,
        AnalysisStatus::SingularMechanism,
        AnalysisStatus::Cancelled,
    ] {
        let mut bad = good.clone();
        bad.status = status;
        prumo_solver::modal::block(&model, &mut bad);
        let report = bad.modal.as_ref().unwrap();
        assert_ne!(report.state, ModalState::Converged, "{status:?}");
        assert!(report.modes.is_empty(), "{status:?}");
        assert!(report.mass.is_none() && report.sturm.is_none());
        assert!(report.participation.is_empty() && !report.participation_criterion_met);
    }
}

#[test]
fn unsupported_combinations_are_refused_explicitly() {
    let base = || simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    let refuse = |model: AnalysisInput, code: &str| {
        let result = analyse(&model);
        assert_ne!(result.status, AnalysisStatus::Solved, "{code}");
        assert!(
            codes(&result).contains(&code.to_string()),
            "{code}: {:?}",
            codes(&result)
        );
        let report = result.modal.as_ref().unwrap();
        assert!(
            report.modes.is_empty() && report.mass.is_none() && report.participation.is_empty()
        );
    };
    let mut model = base();
    model.members[0].releases[1][5] = EndCondition::Spring {
        stiffness_si: 1.0e6,
    };
    refuse(model, "modal_end_spring_not_supported");
    let mut model = base();
    model.settings.nonlinear = Some(NonlinearSettings::default());
    refuse(model, "modal_nonlinear_analysis_present");
    let mut model = base();
    model.settings.modal.as_mut().unwrap().modes = MAX_MODAL_MODES + 1;
    refuse(model, "invalid_modal_settings");
    let mut model = base();
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .participation
        .minimum_ratio = 1.5;
    refuse(model, "invalid_participation_criterion");
    let mut model = base();
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .participation
        .origin
        .justification
        .clear();
    refuse(model, "invalid_participation_criterion");
}

#[test]
fn resource_limits_and_cancellation_block_every_value() {
    // Enough memory for the factor of K, not for the subspace.
    let mut model = simply_supported(16, MassMatrixKind::Consistent, 8.33e-6);
    model.settings.max_memory_bytes = 40_000;
    let result = analyse(&model);
    assert_eq!(
        result.status,
        AnalysisStatus::LimitExceeded,
        "{:?}",
        codes(&result)
    );
    let report = result.modal.as_ref().unwrap();
    assert_eq!(report.state, ModalState::LimitExceeded);
    assert!(report.modes.is_empty() && report.mass.is_none());
    let cancel = std::sync::atomic::AtomicBool::new(true);
    let result = analyse_with_cancel(
        &simply_supported(4, MassMatrixKind::Consistent, 8.33e-6),
        &cancel,
    );
    assert_eq!(result.status, AnalysisStatus::Cancelled);
    assert!(result.modal.as_ref().unwrap().modes.is_empty());
    // Not converged within the iterations: nothing is shown.
    let mut model = simply_supported(16, MassMatrixKind::Consistent, 8.33e-6);
    model.settings.modal.as_mut().unwrap().max_iterations = 1;
    let result = analyse(&model);
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    let report = result.modal.as_ref().unwrap();
    assert_eq!(report.state, ModalState::NotConverged);
    assert!(report.modes.is_empty() && report.mass.is_none() && report.sturm.is_none());
}

/// Tampered answers are refused by the client checks.
#[test]
fn client_refuses_altered_frequency_omitted_mode_participation_shape_and_mass() {
    let model = simply_supported(8, MassMatrixKind::Consistent, 8.33e-6);
    let good = run(&model);
    let check = |change: &dyn Fn(&mut ModalReport)| {
        let mut bad = good.clone();
        change(bad.modal.as_mut().unwrap());
        prumo_solver::modal::recheck(&model, &bad)
    };
    // Frequency altered by 1 %, consistently in every field.
    let error = check(&|r| {
        let m = &mut r.modes[0];
        m.eigenvalue_rad2_per_s2 *= 1.0201;
        m.angular_frequency_rad_per_s *= 1.01;
        m.frequency_hz *= 1.01;
        m.period_s /= 1.01;
    })
    .unwrap_err();
    assert!(error.contains("Rayleigh"), "{error}");
    // First mode omitted and the others renumbered: Sturm finds it.
    let error = check(&|r| {
        r.modes.remove(0);
        for (k, m) in r.modes.iter_mut().enumerate() {
            m.index = k as u32 + 1;
        }
        let s = r.sturm.as_mut().unwrap();
        s.modes_returned -= 1;
        s.negative_pivots -= 1;
    })
    .unwrap_err();
    assert!(error.contains("esperados"), "{error}");
    // Participation altered.
    let error = check(&|r| r.modes[0].effective_mass_kg[1] *= 1.5).unwrap_err();
    assert!(error.contains("participação"), "{error}");
    let error = check(&|r| r.participation[0].met = !r.participation[0].met).unwrap_err();
    assert!(error.contains("participação"), "{error}");
    // Shape altered at one node.
    let error = check(&|r| {
        let s = &mut r.modes[0].shape[2];
        if let Some(t) = s.translation.as_mut() {
            t[1] *= 1.2;
            t[2] *= 1.2;
        }
    })
    .unwrap_err();
    assert!(
        error.contains("Rayleigh") || error.contains("resíduo"),
        "{error}"
    );
    // Derived fields altered alone, the eigenvalue kept: the client
    // recomputes them from the modes.
    for change in [
        &(|r: &mut ModalReport| r.modes[0].frequency_hz *= 1.01) as &dyn Fn(&mut ModalReport),
        &|r| r.modes[0].angular_frequency_rad_per_s *= 1.01,
        &|r| r.modes[0].period_s *= 1.01,
        &|r| r.modes[0].multiplicity = 3,
        &|r| r.modes[0].cumulative_ratio[1] = 1.0,
        &|r| r.modes[0].effective_mass_ratio[2] += 0.1,
        &|r| r.modes[0].dominant_node = "A".into(),
        &|r| r.modes[0].units = "Hz".into(),
    ] {
        let error = check(change).unwrap_err();
        assert!(error.contains("recalculada não confere"), "{error}");
    }
    // Mass ledger altered.
    let error = check(&|r| r.mass.as_mut().unwrap().sources[0].mass_kg[0] *= 0.5).unwrap_err();
    assert!(error.contains("massas"), "{error}");
    // Blocked state carrying values.
    let mut bad = good.clone();
    bad.status = AnalysisStatus::NotConverged;
    bad.cases.clear();
    assert!(prumo_solver::modal::recheck(&model, &bad).is_err());
}

#[test]
fn omitting_one_mode_of_a_double_pair_is_found_by_sturm() {
    // One mode requested on a double eigenvalue: the engine completes the
    // pair. Dropping the second mode leaves a consistent answer for every
    // other check (bending modes mobilize nothing in X); only the Sturm
    // count sees the missing mode.
    let mut model = simply_supported(8, MassMatrixKind::Consistent, 8.33e-6);
    model.settings.modal.as_mut().unwrap().modes = 1;
    let mut bad = run(&model);
    let r = bad.modal.as_mut().unwrap();
    assert_eq!(r.modes.len(), 2);
    assert!(codes(&bad).contains(&"multiplicity_completed".to_string()));
    let r = bad.modal.as_mut().unwrap();
    r.modes.truncate(1);
    r.modes[0].multiplicity = 1;
    let s = r.sturm.as_mut().unwrap();
    s.modes_returned = 1;
    s.negative_pivots = 1;
    let error = prumo_solver::modal::recheck(&model, &bad).unwrap_err();
    assert!(error.contains("Sturm"), "{error}");
}

#[test]
fn modal_analysis_alone_needs_no_load_case_and_static_cases_still_run() {
    let mut model = simply_supported(4, MassMatrixKind::Lumped, 8.33e-6);
    let result = run(&model);
    assert!(result.cases.is_empty());
    modes(&result);
    model
        .load_cases
        .push(case("q", vec![nodal("A", [0.0, 0.0, 0.0], [0.0; 3])]));
    model.settings.modal = None;
    let result = analyse(&model);
    assert!(result.modal.is_none());
}

// ---------------------------------------------------------------------------
// Corrections after the independent review (PRU-028).

/// A3: cantilever with a tip mass only, Iy = Iz·(1 + g): two bending
/// eigenvalues 3EI/(L³m) with relative separation g below the cluster
/// tolerance. The engine returns both (one cluster); an answer that drops
/// the second one is refused by the Sturm count at λ·(1 + CLUSTER_TOLERANCE)
/// for every g (the former shift λ·(1 + 1e-7) accepted g = 5e-7 and 9e-7).
#[test]
fn split_multiplicity_below_the_cluster_tolerance_is_refused() {
    let iz = 1.0e-5;
    for g in [2.0e-7, 5.0e-7, 9.0e-7] {
        let mut model = cantilever(iz * (1.0 + g), iz);
        model.members[0].section = SectionDefinition::Constant {
            properties: props(AREA, iz * (1.0 + g), iz, 1.0e-5),
        };
        let model = modal_input(
            model,
            settings(
                1,
                MassMatrixKind::Lumped,
                1,
                MassModel {
                    nodal: vec![nodal_mass("ponta", "B", [1.0e3; 3], [0.0; 3])],
                    ..Default::default()
                },
            ),
        );
        let good = run(&model);
        let modes = modes(&good);
        assert_eq!(modes.len(), 2, "g = {g}");
        assert_eq!(modes[0].multiplicity, 2);
        let exact = 3.0 * E * iz / L.powi(3) / 1.0e3;
        assert!(rel(modes[0].eigenvalue_rad2_per_s2, exact) < EXACT);
        assert!(rel(modes[1].eigenvalue_rad2_per_s2, exact * (1.0 + g)) < EXACT);
        let mut bad = good.clone();
        let r = bad.modal.as_mut().unwrap();
        r.modes.truncate(1);
        r.modes[0].multiplicity = 1;
        let s = r.sturm.as_mut().unwrap();
        s.modes_returned = 1;
        s.negative_pivots = 1;
        // The declared shift is the one the client recomputes, so only the
        // count at σ = λ·(1 + CLUSTER_TOLERANCE) can find the omitted mode.
        s.shift_rad2_per_s2 = prumo_solver::modal::sturm_shift(r.modes[0].eigenvalue_rad2_per_s2);
        assert!(
            (s.shift_rad2_per_s2 / r.modes[0].eigenvalue_rad2_per_s2 - 1.0)
                >= CLUSTER_TOLERANCE * 0.999
        );
        let error = prumo_solver::modal::recheck(&model, &bad).unwrap_err();
        assert!(error.contains("contagem de Sturm"), "g = {g}: {error}");
    }
}

/// M1: participation ratio, declared residual and Sturm shift are compared
/// with the recomputed values, not only by presence or bound.
#[test]
fn client_compares_ratio_residual_and_sturm_shift() {
    let model = simply_supported(8, MassMatrixKind::Consistent, 8.33e-6);
    let good = run(&model);
    let check = |change: &dyn Fn(&mut ModalReport)| {
        let mut bad = good.clone();
        change(bad.modal.as_mut().unwrap());
        prumo_solver::modal::recheck(&model, &bad)
    };
    let error = check(&|r| {
        let p = &mut r.participation[0];
        p.ratio = p.ratio.map(|v| v + 0.01);
    })
    .unwrap_err();
    assert!(error.contains("participação"), "{error}");
    // Still below the residual tolerance, but not the residual of the mode.
    let error = check(&|r| r.modes[0].relative_residual = 5.0e-7).unwrap_err();
    assert!(error.contains("recalculada"), "{error}");
    let error = check(&|r| r.sturm.as_mut().unwrap().shift_rad2_per_s2 *= 1.01).unwrap_err();
    assert!(error.contains("Sturm"), "{error}");
}

/// M2: the client check honours cancellation, the deadline and the memory
/// budget of the input before allocating the shapes and the factorization.
#[test]
fn client_check_is_cancelled_timed_and_bounded() {
    use prumo_solver::modal::{RecheckFailure, recheck_bounded, working_memory};
    use std::sync::atomic::AtomicBool;
    let model = simply_supported(16, MassMatrixKind::Consistent, 8.33e-6);
    let good = run(&model);
    assert_eq!(
        recheck_bounded(&model, &good, &AtomicBool::new(true), None),
        Err(RecheckFailure::Cancelled)
    );
    let past = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(
        recheck_bounded(&model, &good, &AtomicBool::new(false), Some(past)),
        Err(RecheckFailure::Timeout)
    );
    let system = prumo_solver::analysis::modal_system(&model).unwrap();
    let need = working_memory(&system, good.modal.as_ref().unwrap().modes.len());
    let mut tight = model.clone();
    tight.settings.max_memory_bytes = need - 1;
    match recheck_bounded(&tight, &good, &AtomicBool::new(false), None) {
        Err(RecheckFailure::Memory(m)) => assert!(m.contains("bytes"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        recheck_bounded(&model, &good, &AtomicBool::new(false), None),
        Ok(())
    );
    // Interrupted during the work, not before: a larger check (measured
    // first, so the precondition is explicit) with a deadline of 2 ms.
    let mut big = simply_supported(200, MassMatrixKind::Consistent, 8.33e-6);
    big.settings.modal.as_mut().unwrap().modes = 40;
    let good = run(&big);
    let start = std::time::Instant::now();
    assert_eq!(
        recheck_bounded(&big, &good, &AtomicBool::new(false), None),
        Ok(())
    );
    let full = start.elapsed();
    assert!(full > std::time::Duration::from_millis(40), "{full:?}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2);
    assert_eq!(
        recheck_bounded(&big, &good, &AtomicBool::new(false), Some(deadline)),
        Err(RecheckFailure::Timeout)
    );
}

/// A2: self weight with a deduction (PRU-025): a downward uniform load q and
/// an upward deduction q/4 on the same bar give the mass of 0.75·q/g, the
/// same modes as a density 0.75·ρ; a deduction larger than the weight of
/// the bar is refused, never a negative mass.
#[test]
fn deductions_are_paired_with_the_weight_of_the_same_bar() {
    let i = 8.33e-6;
    let q = RHO * AREA * STANDARD_GRAVITY_M_PER_S2;
    let with_case = |deduction: f64| {
        let mut model = simply_supported(8, MassMatrixKind::Consistent, i);
        let line = |w: f64| Load::Distributed {
            member: "b".into(),
            frame: LoadFrame::Global,
            start_n_per_m: [0.0, 0.0, w],
            end_n_per_m: [0.0, 0.0, w],
        };
        model
            .load_cases
            .push(case("pp", vec![line(-q), line(deduction * q)]));
        let s = model.settings.modal.as_mut().unwrap();
        s.mass.density.clear();
        s.mass.load_cases = vec![load_mass("pp", "pp", LoadMassNature::SelfWeight, 1.0)];
        model
    };
    let reference = {
        let mut model = simply_supported(8, MassMatrixKind::Consistent, i);
        model.settings.modal.as_mut().unwrap().mass.density[0].density_kg_per_m3 = 0.75 * RHO;
        run(&model)
    };
    let result = run(&with_case(0.25));
    let (a, b) = (modes(&result), modes(&reference));
    for (x, y) in a.iter().zip(b) {
        assert!(rel(x.eigenvalue_rad2_per_s2, y.eigenvalue_rad2_per_s2) < EXACT);
    }
    let ledger = result.modal.as_ref().unwrap().mass.as_ref().unwrap();
    assert!(rel(ledger.total_kg[2], 0.75 * RHO * AREA * L) < EXACT);
    assert_eq!(ledger.sources[0].nature, Some(LoadMassNature::SelfWeight));
    let refused = analyse(&with_case(1.5));
    assert_ne!(refused.status, AnalysisStatus::Solved);
    assert!(
        codes(&refused).contains(&"negative_mass".to_string()),
        "{:?}",
        codes(&refused)
    );
    assert!(refused.modal.as_ref().unwrap().modes.is_empty());
}

/// A2: point and trapezoidal loads become masses at the nodes of their
/// sub-element. A massless simply supported beam with a point weight W at
/// midspan: ω² = 48EI/(L³·W/g) (exact, the cubic flexibility is exact).
#[test]
fn point_loads_become_masses_at_the_sub_element_nodes() {
    let i = 8.33e-6;
    let w = 9.80665e3;
    let mut model = simply_supported(2, MassMatrixKind::Consistent, i);
    model.load_cases.push(case(
        "equipamento",
        vec![Load::Point {
            member: "b".into(),
            frame: LoadFrame::Global,
            fraction: 0.5,
            force_n: [0.0, 0.0, -w],
            moment_nm: [0.0; 3],
        }],
    ));
    let s = model.settings.modal.as_mut().unwrap();
    s.modes = 1;
    s.mass.density.clear();
    s.mass.load_cases = vec![load_mass(
        "equipamento",
        "equipamento",
        LoadMassNature::Permanent,
        1.0,
    )];
    let result = run(&model);
    let m = w / STANDARD_GRAVITY_M_PER_S2;
    assert!(
        rel(
            modes(&result)[0].eigenvalue_rad2_per_s2,
            48.0 * E * i / (L.powi(3) * m)
        ) < EXACT
    );
    // Trapezoidal line load 0 → q: total mass q·L/(2g), assembled equal.
    let mut model = simply_supported(4, MassMatrixKind::Lumped, i);
    let q = 1.0e4;
    model.load_cases.push(case(
        "trapezio",
        vec![Load::Distributed {
            member: "b".into(),
            frame: LoadFrame::Global,
            start_n_per_m: [0.0, 0.0, 0.0],
            end_n_per_m: [0.0, 0.0, -q],
        }],
    ));
    let s = model.settings.modal.as_mut().unwrap();
    s.mass.density.clear();
    s.mass.load_cases = vec![load_mass("t", "trapezio", LoadMassNature::Permanent, 1.0)];
    let result = run(&model);
    let ledger = result.modal.as_ref().unwrap().mass.as_ref().unwrap();
    let expected = q * L / 2.0 / STANDARD_GRAVITY_M_PER_S2;
    assert!(rel(ledger.total_kg[2], expected) < EXACT);
    assert!(rel(ledger.assembled_kg[2], expected) < EXACT);
    // Distribution, not only the total: massless beam, 2 sub-elements, the
    // trapezoid lumped at the nodes of each sub-element gives the midspan
    // mass L/2·(0 + 2·q/2)/6 + L/2·(2·q/2 + q)/6 = q·L/4 (over g), and
    // ω² = 48EI/(L³·m) exactly; a uniform average would spread it.
    let mut model = simply_supported(2, MassMatrixKind::Consistent, i);
    model.load_cases.push(case(
        "trapezio",
        vec![Load::Distributed {
            member: "b".into(),
            frame: LoadFrame::Global,
            start_n_per_m: [0.0, 0.0, 0.0],
            end_n_per_m: [0.0, 0.0, -q],
        }],
    ));
    let s = model.settings.modal.as_mut().unwrap();
    s.modes = 1;
    s.mass.density.clear();
    s.mass.load_cases = vec![load_mass("t", "trapezio", LoadMassNature::Permanent, 1.0)];
    let result = run(&model);
    let m = q * L / 4.0 / STANDARD_GRAVITY_M_PER_S2;
    assert!(
        rel(
            modes(&result)[0].eigenvalue_rad2_per_s2,
            48.0 * E * i / (L.powi(3) * m)
        ) < EXACT
    );
    // A point deduction larger than the local mass is refused.
    let mut model = simply_supported(4, MassMatrixKind::Consistent, i);
    model.load_cases.push(case(
        "pp",
        vec![Load::Point {
            member: "b".into(),
            frame: LoadFrame::Global,
            fraction: 0.5,
            force_n: [0.0, 0.0, 10.0 * RHO * AREA * L * STANDARD_GRAVITY_M_PER_S2],
            moment_nm: [0.0; 3],
        }],
    ));
    let s = model.settings.modal.as_mut().unwrap();
    s.mass.density.clear();
    s.mass.load_cases = vec![load_mass("pp", "pp", LoadMassNature::SelfWeight, 1.0)];
    let refused = analyse(&model);
    assert!(
        codes(&refused).contains(&"negative_mass".to_string()),
        "{:?}",
        codes(&refused)
    );
}

/// A mass case without vertical weight is a warning with its own code.
#[test]
fn a_mass_case_without_weight_is_a_warning() {
    let mut model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    model.load_cases.push(case("vazio", vec![]));
    model
        .settings
        .modal
        .as_mut()
        .unwrap()
        .mass
        .load_cases
        .push(load_mass("v", "vazio", LoadMassNature::Variable, 0.3));
    let result = run(&model);
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "mass_case_without_weight")
        .expect("aviso");
    assert_eq!(d.severity, Severity::Warning);
    assert_eq!(result.status, AnalysisStatus::Solved);
}

/// Etapa 3: any nonlinear feature refuses the modal analysis with one code.
#[test]
fn any_nonlinear_feature_refuses_the_modal_analysis() {
    let mut model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    model.members[0].behavior = MemberBehavior::TensionOnly;
    let result = analyse(&model);
    assert!(
        codes(&result).contains(&"modal_nonlinear_analysis_present".to_string()),
        "{:?}",
        codes(&result)
    );
    assert!(result.modal.as_ref().unwrap().modes.is_empty());
    let mut model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    model.supports[1].conditions[2] = SupportCondition::Unilateral {
        prevents_positive: false,
    };
    let result = analyse(&model);
    assert!(
        codes(&result).contains(&"modal_nonlinear_analysis_present".to_string()),
        "{:?}",
        codes(&result)
    );
    // Physical nonlinearity (PRU-027, `input.physical`), even with no law.
    let mut model = simply_supported(4, MassMatrixKind::Consistent, 8.33e-6);
    model.physical = Some(prumo_solver::nonlinear::PhysicalModel {
        laws: Vec::new(),
        sections: Vec::new(),
        members: Vec::new(),
        springs: Vec::new(),
        paths: Vec::new(),
        section_studies: Vec::new(),
        controls: Default::default(),
    });
    let result = analyse(&model);
    assert!(
        codes(&result).contains(&"modal_nonlinear_analysis_present".to_string()),
        "{:?}",
        codes(&result)
    );
    let modal = result.modal.as_ref().unwrap();
    assert!(modal.modes.is_empty() && modal.mass.is_none() && modal.sturm.is_none());
}
