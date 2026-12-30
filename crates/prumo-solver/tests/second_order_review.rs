//! Regression tests of the independent review of PRU-026: every attack and
//! every defect found by the reviewer is reproduced here with the corrected
//! behaviour asserted. Values are SI; Z is vertical (up), loads in N.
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
        source: "ensaio".into(),
        justification: "ensaio".into(),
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
fn column(base: [SupportCondition; 6], loads: Vec<Load>) -> AnalysisInput {
    input(
        vec![node("A", [0.0; 3]), node("B", [0.0, 0.0, L])],
        vec![frame("c", "A", "B", [0.0, 1.0, 0.0], props(AREA, I, I, J))],
        vec![support("A", base)],
        vec![case("P", loads)],
    )
}
fn euler(k: f64) -> f64 {
    PI * PI * E * I / (k * L).powi(2)
}

fn pdelta_cantilever() -> (AnalysisInput, AnalysisResult) {
    let pcr = euler(2.0);
    let mut s = settings(GeometricFormulation::PDelta, 8);
    s.buckling = Some(BucklingSettings::default());
    let model = with(
        column(
            [F; 6],
            vec![nodal("B", [1000.0, 0.0, -0.5 * pcr], [0.0; 3])],
        ),
        s,
    );
    let r = analyse(&model);
    assert_eq!(r.status, AnalysisStatus::Solved);
    nonlinear::recheck(&model, &r).unwrap();
    (model, r)
}

/// Two members A-B in parallel: a stiff fixed column and a slender pinned-pinned bar (1 segment).
fn parallel(p: f64, form: GeometricFormulation) -> AnalysisInput {
    let iw = 1.0e-8;
    let mut w = frame("w", "A", "B", [0.0, 1.0, 0.0], props(AREA, iw, iw, J));
    for end in 0..2 {
        w.releases[end][4] = EndCondition::Released;
        w.releases[end][5] = EndCondition::Released;
    }
    let model = input(
        vec![node("A", [0.0; 3]), node("B", [0.0, 0.0, L])],
        vec![
            frame(
                "c",
                "A",
                "B",
                [0.0, 1.0, 0.0],
                props(AREA, 1.0e-4, 1.0e-4, J),
            ),
            w,
        ],
        vec![support("A", [F; 6])],
        vec![case("P", vec![nodal("B", [0.0, 0.0, -p], [0.0; 3])])],
    );
    let mut s = settings(form, 1);
    s.buckling = Some(BucklingSettings::default());
    with(model, s)
}

fn codes(r: &AnalysisResult) -> Vec<String> {
    r.diagnostics.iter().map(|d| d.code.clone()).collect()
}

fn first_factor(r: &AnalysisResult) -> f64 {
    r.nonlinear.as_ref().unwrap().cases[0]
        .buckling
        .as_ref()
        .unwrap()
        .modes[0]
        .load_factor
}

// A3: forged results are refused by the client recheck.

#[test]
fn recheck_refuses_halved_member_forces() {
    let (model, r) = pdelta_cantilever();
    let mut t = r.clone();
    for m in &mut t.cases[0].members {
        for s in &mut m.stations {
            s.my_nm *= 0.5;
            s.mz_nm *= 0.5;
        }
        for e in &mut m.end_forces_local {
            for v in e.iter_mut() {
                *v *= 0.5;
            }
        }
    }
    let error = nonlinear::recheck(&model, &t).unwrap_err();
    assert!(error.contains("esforços da barra"), "{error}");
}

#[test]
fn recheck_refuses_scaled_displacements_with_patched_reaction() {
    let (model, r) = pdelta_cantilever();
    let mut t = r.clone();
    let f = 0.5;
    let nl = &mut t.nonlinear.as_mut().unwrap().cases[0];
    for n in &mut nl.nodes {
        for k in 0..3 {
            n.translation_m[k] *= f;
            n.rotation_rad[k] *= f;
        }
    }
    for s in &mut nl.segments {
        for k in 0..3 {
            s.chord_translation_m[k] *= f;
        }
    }
    let old = nl.second_order_moment_nm;
    let new = nonlinear::second_order_moment(&nl.segments);
    nl.second_order_moment_nm = new;
    nl.max_translation_m = nl.max_translation_m.map(|v| v * f);
    nl.amplification = nl.amplification.map(|v| v * f);
    for d in &mut t.cases[0].displacements {
        if let Some(tr) = d.translation_m.as_mut() {
            tr.iter_mut().for_each(|v| *v *= f);
        }
        if let Some(rr) = d.rotation_rad.as_mut() {
            rr.iter_mut().for_each(|v| *v *= f);
        }
    }
    let reaction = &mut t.cases[0].reactions[0];
    for k in 0..3 {
        reaction.moment_nm[k] += new[k] - old[k];
    }
    assert!(nonlinear::recheck(&model, &t).is_err());
}

#[test]
fn recheck_refuses_forged_critical_factor_and_amplification() {
    let (model, r) = pdelta_cantilever();
    // λ₁ alone, tripled.
    let mut t = r.clone();
    let nl = &mut t.nonlinear.as_mut().unwrap().cases[0];
    for m in &mut nl.buckling.as_mut().unwrap().modes {
        m.load_factor *= 3.0;
    }
    let error = nonlinear::recheck(&model, &t).unwrap_err();
    assert!(error.contains("Sturm"), "{error}");
    // First-order reference and amplification alone.
    let mut t = r.clone();
    let nl = &mut t.nonlinear.as_mut().unwrap().cases[0];
    nl.first_order_max_translation_m = nl.first_order_max_translation_m.map(|v| v * 2.0);
    nl.amplification = nl.amplification.map(|v| v / 2.0);
    assert!(nonlinear::recheck(&model, &t).is_err());
}

#[test]
fn recheck_refuses_a_load_moved_to_another_node() {
    let (model, r) = pdelta_cantilever();
    let mut t = r.clone();
    let nl = &mut t.nonlinear.as_mut().unwrap().cases[0];
    let ib = nl.nodes.iter().position(|n| n.node == "B").unwrap();
    let im = nl.nodes.iter().position(|n| n.node == "c#4").unwrap();
    let h = nl.nodes[ib].applied_force_n[0];
    nl.nodes[ib].applied_force_n[0] -= h;
    nl.nodes[im].applied_force_n[0] += h;
    let zb = nl.nodes[ib].initial_position_m[2];
    let zm = nl.nodes[im].initial_position_m[2];
    t.cases[0].reactions[0].moment_nm[1] += h * (zb - zm);
    let error = nonlinear::recheck(&model, &t).unwrap_err();
    assert!(error.contains("'B'"), "{error}");
}

// A1: compression hidden behind a closer tension factor.

#[test]
fn tension_member_does_not_hide_the_first_positive_factor() {
    let pcr = euler(2.0);
    for form in [
        GeometricFormulation::FirstOrder,
        GeometricFormulation::PDelta,
    ] {
        let model = input(
            vec![
                node("A", [0.0; 3]),
                node("B", [0.0, 0.0, L]),
                node("T", [10.0, 0.0, L]),
                node("U", [10.0, 0.0, 0.0]),
            ],
            vec![
                frame("c", "A", "B", [0.0, 1.0, 0.0], props(AREA, I, I, J)),
                frame(
                    "h",
                    "T",
                    "U",
                    [0.0, 1.0, 0.0],
                    props(AREA, 1.0e-9, 1.0e-9, J),
                ),
            ],
            vec![
                support("A", [F; 6]),
                support("T", [F; 6]),
                support("U", [F, F, O, F, O, O]),
            ],
            vec![case(
                "P",
                vec![
                    nodal("B", [0.0, 0.0, -1.11 * pcr], [0.0; 3]),
                    nodal("U", [0.0, 0.0, -1.0e6], [0.0; 3]),
                ],
            )],
        );
        let mut s = settings(form, 16);
        s.buckling = Some(BucklingSettings::default());
        let r = analyse(&with(model, s));
        assert_eq!(r.status, AnalysisStatus::Unstable, "{form:?}");
        assert!(codes(&r).contains(&"load_above_elastic_critical".to_string()));
        // λ₁ = Pcr / 1,11P with 16 segments.
        assert!((first_factor(&r) - 1.0 / 1.11).abs() < 1.0e-4, "{form:?}");
        let b = r.nonlinear.as_ref().unwrap().cases[0]
            .buckling
            .clone()
            .unwrap();
        assert!(b.sturm_check_passed);
    }
}

#[test]
fn first_order_without_buckling_request_is_checked_by_sturm_at_full_load() {
    // A linear solution exists above Pcr; only the Sturm count at λ = 1 sees it.
    let model = with(
        column(
            [F; 6],
            vec![nodal("B", [1000.0, 0.0, -1.2 * euler(2.0)], [0.0; 3])],
        ),
        settings(GeometricFormulation::FirstOrder, 8),
    );
    let r = analyse(&model);
    assert_eq!(r.status, AnalysisStatus::Unstable);
    assert!(codes(&r).contains(&"load_above_elastic_critical".to_string()));
    // Below Pcr the same model is solved.
    let model = with(
        column(
            [F; 6],
            vec![nodal("B", [1000.0, 0.0, -0.8 * euler(2.0)], [0.0; 3])],
        ),
        settings(GeometricFormulation::FirstOrder, 8),
    );
    assert_eq!(analyse(&model).status, AnalysisStatus::Solved);
}

// A2: tolerances.

#[test]
fn loose_tolerances_are_refused_and_the_cap_is_accepted() {
    for (tol, accepted) in [(0.5, false), (0.9, false), (1.0e-2, false), (1.0e-6, true)] {
        let mut s = settings(GeometricFormulation::Corotational, 8);
        s.load_steps = 10;
        s.force_tolerance = tol;
        s.displacement_tolerance = tol.min(MAX_DISPLACEMENT_TOLERANCE);
        s.energy_tolerance = tol.min(MAX_ENERGY_TOLERANCE);
        let m = with(
            column(
                [F; 6],
                vec![nodal("B", [1000.0, 0.0, -0.3 * euler(2.0)], [0.0; 3])],
            ),
            s,
        );
        let r = analyse(&m);
        if accepted {
            assert_eq!(r.status, AnalysisStatus::Solved, "{tol}");
            nonlinear::recheck(&m, &r).unwrap();
        } else {
            assert_eq!(r.status, AnalysisStatus::Refused, "{tol}");
        }
    }
}

// M1 / M3 / M5 / M6.

#[test]
fn notional_loads_ignore_thermal_actions() {
    let notional = |loads: Vec<Load>| {
        let mut s = settings(GeometricFormulation::PDelta, 4);
        s.imperfections = vec![Imperfection::NotionalLoads {
            direction: [1.0, 0.0, 0.0],
            ratio: 0.005,
            origin: origin(),
        }];
        let mut model = column([F; 6], loads);
        model.supports.push(support("B", [O, O, F, O, O, O]));
        let r = analyse(&with(model, s));
        assert_eq!(r.status, AnalysisStatus::Solved);
        let nl = r.nonlinear.unwrap();
        nl.cases[0]
            .nodes
            .iter()
            .find(|n| n.node == "B")
            .unwrap()
            .notional_force_n
    };
    let thermal = Load::Thermal {
        member: "c".into(),
        uniform_k: -30.0,
        gradient_y_k_per_m: 0.0,
        gradient_z_k_per_m: 0.0,
    };
    assert_eq!(notional(vec![thermal.clone()]), [0.0; 3]);
    let p = 10_000.0;
    let with_load = notional(vec![thermal, nodal("B", [0.0, 0.0, -p], [0.0; 3])]);
    assert!(
        (with_load[0] - 0.005 * p).abs() < 1.0e-9 * p,
        "{with_load:?}"
    );
}

#[test]
fn released_segment_overloaded_is_reported_unstable() {
    let iw = 1.0e-8;
    let euler_w = PI * PI * E * iw / (L * L);
    for segments in [1, 4] {
        for mult in [3.0, 60.0] {
            for form in [
                GeometricFormulation::FirstOrder,
                GeometricFormulation::PDelta,
            ] {
                let mut model = parallel(2.0 * mult * euler_w, form);
                model
                    .settings
                    .nonlinear
                    .as_mut()
                    .unwrap()
                    .segments_per_member = segments;
                let r = analyse(&model);
                assert_ne!(
                    r.status,
                    AnalysisStatus::Solved,
                    "{segments} {mult} {form:?}"
                );
                assert!(r.cases.is_empty());
            }
        }
    }
}

#[test]
fn released_segment_failure_is_located_without_buckling_request() {
    // P-Δ without a buckling request: only the condensation of the released
    // segment (N above its own Euler load) can see the instability.
    let iw = 1.0e-8;
    let euler_w = PI * PI * E * iw / (L * L);
    let mut model = parallel(2.0 * 3.0 * euler_w, GeometricFormulation::PDelta);
    model.settings.nonlinear.as_mut().unwrap().buckling = None;
    let r = analyse(&model);
    assert_ne!(r.status, AnalysisStatus::Solved);
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "released_segment_unstable")
        .unwrap_or_else(|| panic!("{:?}", codes(&r)));
    assert_eq!(d.member.as_deref(), Some("w"));
}

#[test]
fn reference_mechanism_keeps_its_located_diagnostic() {
    let mut model = column([F; 6], vec![nodal("B", [0.0, 0.0, -1000.0], [0.0; 3])]);
    model.members[0].releases[1][4] = EndCondition::Released;
    model.members[0].releases[1][5] = EndCondition::Released;
    let mut s = settings(GeometricFormulation::FirstOrder, 2);
    s.buckling = Some(BucklingSettings::default());
    let r = analyse(&with(model, s));
    assert_eq!(r.status, AnalysisStatus::SingularMechanism);
    // The mechanism of the reference is located at the free node B.
    let located = r
        .diagnostics
        .iter()
        .any(|d| d.code == "singular_mechanism" && d.node.as_deref() == Some("B"));
    assert!(located, "{:?}", r.diagnostics);
}

#[test]
fn axial_only_strut_above_its_euler_load_is_unstable() {
    let mut strut = truss("s", "C", "B", [0.0, 1.0, 0.0], AREA);
    strut.behavior = MemberBehavior::CompressionOnly;
    strut.section = SectionDefinition::Constant {
        properties: props(AREA, 1.0e-9, 1.0e-9, 1.0e-9),
    };
    let build = |h: f64| {
        let model = input(
            vec![
                node("A", [0.0; 3]),
                node("B", [0.0, 0.0, L]),
                node("C", [L, 0.0, 0.0]),
            ],
            vec![
                frame("c", "A", "B", [0.0, 1.0, 0.0], props(AREA, I, I, J)),
                strut.clone(),
            ],
            vec![support("A", [F; 6]), support("C", [F, F, F, O, O, O])],
            vec![case("H", vec![nodal("B", [h, 0.0, 0.0], [0.0; 3])])],
        );
        let mut s = settings(GeometricFormulation::PDelta, 4);
        s.buckling = Some(BucklingSettings::default());
        analyse(&with(model, s))
    };
    let r = build(100_000.0);
    assert_eq!(r.status, AnalysisStatus::Unstable);
    let d = r
        .diagnostics
        .iter()
        .find(|d| d.code == "axial_member_buckling")
        .expect("diagnóstico da barra só axial");
    assert_eq!(d.member.as_deref(), Some("s"));
    assert!(r.cases.is_empty());
    // Strut Euler load (pinned, L√2) ≈ 61.7 N: a small load is accepted.
    assert_eq!(build(1.0).status, AnalysisStatus::Solved);
}

#[test]
fn settlement_only_case_is_solved_and_rechecked() {
    for form in [
        GeometricFormulation::FirstOrder,
        GeometricFormulation::PDelta,
        GeometricFormulation::Corotational,
    ] {
        let corotational = form == GeometricFormulation::Corotational;
        let model = with(
            column(
                [F; 6],
                vec![Load::SupportDisplacement {
                    node: "A".into(),
                    dof: 4,
                    value: 1.0e-3,
                }],
            ),
            settings(form, 4),
        );
        let r = analyse(&model);
        if corotational {
            // Declared limit of the corotational formulation: explicit refusal.
            assert_eq!(r.status, AnalysisStatus::Refused);
            assert!(codes(&r).contains(&"corotational_support_displacement_not_supported".into()));
            continue;
        }
        assert_eq!(r.status, AnalysisStatus::Solved, "{form:?} {:?}", codes(&r));
        nonlinear::recheck(&model, &r).unwrap();
    }
}

#[test]
fn pretension_only_case_is_solved_and_rechecked() {
    let a = 2.0;
    let base = input(
        vec![
            node("A", [0.0; 3]),
            node("M", [a, 0.0, 0.0]),
            node("B", [2.0 * a, 0.0, 0.0]),
        ],
        vec![
            Member {
                behavior: MemberBehavior::Cable {
                    pretension_n: 50_000.0,
                },
                ..truss("AM", "A", "M", [0.0, 1.0, 0.0], 1.0e-4)
            },
            truss("MB", "M", "B", [0.0, 1.0, 0.0], 1.0e-4),
        ],
        vec![
            support("A", [F, F, F, O, O, O]),
            support("B", [F, F, F, O, O, O]),
        ],
        vec![case("P", vec![nodal("M", [0.0, 0.0, 0.0], [0.0; 3])])],
    );
    for form in [
        GeometricFormulation::PDelta,
        GeometricFormulation::Corotational,
    ] {
        let model = with(base.clone(), settings(form, 1));
        let r = analyse(&model);
        assert_eq!(r.status, AnalysisStatus::Solved, "{form:?} {:?}", codes(&r));
        nonlinear::recheck(&model, &r).unwrap();
    }
}

// M2: corotational with the loads on supported dofs only.

#[test]
fn mechanism_is_not_approved_when_the_free_load_is_null() {
    let base = input(
        vec![
            node("A", [0.0; 3]),
            node("M", [2.0, 0.0, 0.0]),
            node("B", [4.0, 0.0, 0.0]),
        ],
        vec![
            truss("AM", "A", "M", [0.0, 1.0, 0.0], 1.0e-4),
            truss("MB", "M", "B", [0.0, 1.0, 0.0], 1.0e-4),
        ],
        vec![
            support("A", [F, F, F, O, O, O]),
            support("B", [F, F, F, O, O, O]),
        ],
        vec![case("P", vec![nodal("A", [0.0, 0.0, -1000.0], [0.0; 3])])],
    );
    for form in [
        GeometricFormulation::PDelta,
        GeometricFormulation::Corotational,
    ] {
        let r = analyse(&with(base.clone(), settings(form, 1)));
        assert_eq!(r.status, AnalysisStatus::SingularMechanism, "{form:?}");
    }
}

// M4: a blocked analysis exposes no result.

#[test]
fn blocked_multicase_analysis_clears_every_case() {
    let pcr = euler(2.0);
    let mut model = column(
        [F; 6],
        vec![nodal("B", [1000.0, 0.0, -0.5 * pcr], [0.0; 3])],
    );
    model.load_cases.push(case(
        "Q",
        vec![nodal("B", [1000.0, 0.0, -1.5 * pcr], [0.0; 3])],
    ));
    let r = analyse(&with(model, settings(GeometricFormulation::PDelta, 8)));
    assert_ne!(r.status, AnalysisStatus::Solved);
    assert!(r.cases.is_empty());
    for c in &r.nonlinear.as_ref().unwrap().cases {
        assert!(c.nodes.is_empty() && c.segments.is_empty(), "{}", c.case);
        assert!(c.members.is_empty() && c.supports.is_empty());
        assert!(c.max_translation_m.is_none() && c.amplification.is_none());
        assert!(c.first_order_max_translation_m.is_none());
        assert_eq!(c.second_order_moment_nm, [0.0; 3]);
    }
}

// B1: corotational far from the origin.

#[test]
fn corotational_result_does_not_depend_on_the_origin() {
    let run = |offset: f64| {
        let mut s = settings(GeometricFormulation::Corotational, 8);
        s.load_steps = 5;
        s.force_tolerance = 1.0e-9;
        let mut model = column(
            [F; 6],
            vec![nodal("B", [5000.0, 0.0, -0.4 * euler(2.0)], [0.0; 3])],
        );
        for n in &mut model.nodes {
            n.position_m[0] += offset;
            n.position_m[1] += offset;
        }
        let model = with(model, s);
        let r = analyse(&model);
        assert_eq!(r.status, AnalysisStatus::Solved, "{offset}");
        nonlinear::recheck(&model, &r).unwrap();
        r.cases[0].displacements[1].translation_m.unwrap()[0]
    };
    let near = run(0.0);
    let far = run(1.0e6);
    assert!((far - near).abs() <= 1.0e-6 * near.abs(), "{near} {far}");
}

#[test]
fn recheck_refuses_a_solved_answer_for_settings_outside_the_domain() {
    // A stale or hostile worker that solved with a loose tolerance.
    let (model, r) = pdelta_cantilever();
    let mut loose = model.clone();
    loose.settings.nonlinear.as_mut().unwrap().force_tolerance = 0.5;
    let error = nonlinear::recheck(&loose, &r).unwrap_err();
    assert!(error.contains("domínio"), "{error}");
}
