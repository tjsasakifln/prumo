//! PRU-030: etapas construtivas, fluência e retração contra soluções fechadas
//! escritas aqui. Tolerâncias fixadas antes da comparação.
mod common;
use common::{case, fixed, frame, input, nodal, node, props};
use prumo_solver::stages::*;
use prumo_solver::*;
use std::convert::Infallible;

const E: f64 = common::E;
const PHI: f64 = 2.0;
const TAU: f64 = 100.0;
const Q: f64 = 10_000.0;
const SPAN: f64 = 8.0;

fn origin() -> ValueOrigin {
    ValueOrigin {
        source: "Ensaio".into(),
        justification: "Valor do teste.".into(),
    }
}

/// Sólido linear padrão: relaxação fechada E/(1+φ)·(1 + φ·e^(−(1+φ)t/τ)).
fn law(phi: f64, shrinkage: Option<f64>) -> TimeDependentLaw {
    TimeDependentLaw {
        id: "lei".into(),
        modulus: vec![[0.0, E]],
        creep: Some(CreepLaw {
            reference_modulus_pa: E,
            final_coefficient: phi,
            age_factor: vec![[0.0, 1.0]],
            development: Development::Exponential {
                time_constant_days: TAU,
            },
        }),
        shrinkage: shrinkage.map(|final_strain| ShrinkageLaw {
            final_strain,
            start_age_days: 0.0,
            development: Development::Exponential {
                time_constant_days: TAU,
            },
        }),
        origin: origin(),
    }
}

fn relaxation(t: f64) -> f64 {
    (1.0 + PHI * (-(1.0 + PHI) * t / TAU).exp()) / (1.0 + PHI)
}

fn on(member: &str) -> MemberActivation {
    MemberActivation {
        member: member.into(),
        age_days: 0.0,
        law: Some("lei".into()),
    }
}

fn stage(id: &str, time: f64, steps: u32) -> Stage {
    Stage {
        id: id.into(),
        time_days: time,
        activate_members: vec![],
        remove_members: vec![],
        activate_supports: vec![],
        remove_supports: vec![],
        loads: vec![],
        steps_after: steps,
    }
}

fn load(case: &str, factor: f64) -> StageLoad {
    StageLoad {
        case: case.into(),
        factor,
    }
}

fn pinned(node: &str) -> Support {
    use SupportCondition::{Fixed, Free};
    Support {
        node: node.into(),
        axes: None,
        conditions: [Fixed, Fixed, Fixed, Fixed, Free, Free],
    }
}

fn roller(node: &str) -> Support {
    use SupportCondition::{Fixed, Free};
    Support {
        node: node.into(),
        axes: None,
        conditions: [Free, Fixed, Fixed, Free, Free, Free],
    }
}

fn uniform(member: &str, q: f64) -> Load {
    Load::Distributed {
        member: member.into(),
        frame: LoadFrame::Global,
        start_n_per_m: [0.0, 0.0, -q],
        end_n_per_m: [0.0, 0.0, -q],
    }
}

/// Viga de dois trechos com nó central, sem lei dependente do tempo no motor.
fn beam() -> AnalysisInput {
    let section = || props(0.1, 1.0e-3, 2.0e-3, 1.0e-3);
    input(
        vec![
            node("a", [0.0; 3]),
            node("m", [SPAN / 2.0, 0.0, 0.0]),
            node("b", [SPAN, 0.0, 0.0]),
        ],
        vec![
            frame("1", "a", "m", [0.0, 1.0, 0.0], section()),
            frame("2", "m", "b", [0.0, 1.0, 0.0], section()),
        ],
        vec![pinned("a"), roller("b"), roller("m")],
        vec![case("g", vec![uniform("1", Q), uniform("2", Q)])],
    )
}

fn staged(
    model: AnalysisInput,
    laws: Vec<TimeDependentLaw>,
    stages: Vec<Stage>,
    end: f64,
) -> StagedInput {
    StagedInput {
        model,
        laws,
        stages,
        end_time_days: end,
        step_grading: 1.0,
    }
}

fn run(input: &StagedInput) -> StagedResult {
    run_stages(input, |i| Ok::<_, Infallible>(analyse(i))).unwrap()
}

fn code(input: &StagedInput) -> &'static str {
    match run_stages(input, |i| Ok::<_, Infallible>(analyse(i))) {
        Err(StageError::Refused(r)) => r.code,
        other => panic!("{other:?}"),
    }
}

/// Momento da barra 1 na seção central (N·m, tração embaixo positiva).
fn middle_moment(state: &StageState) -> f64 {
    -state
        .members
        .iter()
        .find(|m| m.member == "1")
        .unwrap()
        .stations
        .last()
        .unwrap()
        .my_nm
}

fn deflection(state: &StageState, node: &str) -> f64 {
    state
        .displacements
        .iter()
        .find(|d| d.node == node)
        .unwrap()
        .translation_m
        .unwrap()[2]
}

fn reaction(state: &StageState, node: &str) -> f64 {
    state
        .reactions
        .iter()
        .find(|r| r.node == node)
        .map_or(0.0, |r| r.force_n[2])
}

fn close(a: f64, b: f64, tolerance: f64) {
    assert!(
        (a - b).abs() <= tolerance * b.abs().max(1e-300),
        "{a} != {b}"
    );
}

fn no_law(member: &str) -> MemberActivation {
    MemberActivation {
        law: None,
        ..on(member)
    }
}

/// Viga carregada sobre escora e desescorada: dois vãos de L/2 (−qL²/32) e
/// depois vão único (+qL²/8). Em regime elástico a ordem não muda o fim.
#[test]
fn propped_beam_loaded_then_unpropped() {
    let first = Stage {
        activate_members: vec![no_law("1"), no_law("2")],
        activate_supports: vec!["a".into(), "b".into(), "m".into()],
        loads: vec![load("g", 1.0)],
        ..stage("concretagem", 0.0, 0)
    };
    let second = Stage {
        remove_supports: vec!["m".into()],
        ..stage("desescora", 28.0, 0)
    };
    let mut data = staged(beam(), vec![], vec![first, second], 28.0);
    data.stages[0].steps_after = 1;
    let r = run(&data);
    assert_eq!(r.status, AnalysisStatus::Solved);
    let ql2 = Q * SPAN * SPAN;
    close(middle_moment(&r.states[0]), -ql2 / 32.0, 1e-9);
    close(reaction(&r.states[0], "m"), 5.0 * Q * SPAN / 8.0, 1e-9);
    let last = r.states.last().unwrap();
    close(middle_moment(last), ql2 / 8.0, 1e-9);
    close(
        deflection(last, "m"),
        -5.0 * ql2 * SPAN * SPAN / (384.0 * E * 1.0e-3),
        1e-9,
    );
    let instant = r.instant.unwrap();
    assert!(instant.largest_moment_difference_nm < 1e-6 * ql2);
    assert!(instant.reasons.iter().any(|t| t.contains("devolveram")));
    assert!(!r.engineering_release);
}

/// Ação aplicada antes e depois do apoio central: a ordem das mesmas etapas
/// muda o resultado, e a retirada não apaga a parcela anterior.
#[test]
fn order_of_stages_changes_the_result() {
    let build = |support_first: bool| {
        let start = Stage {
            activate_members: vec![no_law("1"), no_law("2")],
            activate_supports: vec!["a".into(), "b".into()],
            ..stage("montagem", 0.0, 0)
        };
        let act = Stage {
            loads: vec![load("g", 1.0)],
            ..stage("carga", 1.0, 0)
        };
        let prop = Stage {
            activate_supports: vec!["m".into()],
            ..stage("apoio", 1.0, 0)
        };
        let again = Stage {
            loads: vec![load("g", 1.0)],
            ..stage("carga-2", 1.0, 0)
        };
        let mut stages = if support_first {
            vec![start, prop, act, again]
        } else {
            vec![start, act, prop, again]
        };
        stages[0].steps_after = 1;
        staged(beam(), vec![], stages, 1.0)
    };
    let ql2 = Q * SPAN * SPAN;
    let (first, after) = (build(true), build(false));
    let (a, b) = (run(&first), run(&after));
    close(
        middle_moment(a.states.last().unwrap()),
        -2.0 * ql2 / 32.0,
        1e-9,
    );
    close(
        middle_moment(b.states.last().unwrap()),
        ql2 / 8.0 - ql2 / 32.0,
        1e-9,
    );
    assert_ne!(a.input_sha256, b.input_sha256);
    // O apoio novo não levanta a flecha já existente.
    let before = deflection(&b.states[2], "m");
    close(deflection(b.states.last().unwrap(), "m"), before, 1e-9);
    assert!(before < 0.0);
    close(
        b.instant.unwrap().largest_moment_difference_nm,
        ql2 / 8.0 + ql2 / 32.0,
        1e-9,
    );
}

fn closure(steps: u32) -> StagedInput {
    let start = Stage {
        activate_members: vec![on("1"), on("2")],
        activate_supports: vec!["a".into(), "b".into()],
        loads: vec![load("g", 1.0)],
        ..stage("vao-unico", 0.0, 0)
    };
    let close = Stage {
        activate_supports: vec!["m".into()],
        ..stage("continuidade", 0.0, steps)
    };
    staged(beam(), vec![law(PHI, None)], vec![start, close], 150.0)
}

/// Mudança de sistema: a reação do apoio posto logo após a carga cresce como
/// R_el·(1 − relaxação(t)/E), solução exata da equação de Volterra.
#[test]
fn creep_redistribution_after_a_system_change_matches_the_closed_form() {
    let elastic = 5.0 * Q * SPAN / 8.0;
    let exact = elastic * (1.0 - relaxation(150.0));
    let error = |n: u32| {
        let r = run(&closure(n));
        (reaction(r.states.last().unwrap(), "m") / exact - 1.0).abs()
    };
    let (coarse, medium, fine) = (error(10), error(20), error(40));
    assert!(fine < 1e-3, "{fine}");
    // Regra trapezoidal: o erro cai com o quadrado do passo.
    for ratio in [coarse / medium, medium / fine] {
        assert!((3.5..4.5).contains(&ratio), "{ratio}");
    }
}

/// Limites do tempo: intervalo muito curto não muda nada e intervalo muito
/// longo tende à relaxação final 1/(1+φ).
#[test]
fn time_limits_are_the_elastic_and_the_long_term_values() {
    let elastic = 5.0 * Q * SPAN / 8.0;
    let mut short = closure(1);
    short.end_time_days = 1e-6;
    let r = run(&short);
    assert!(reaction(r.states.last().unwrap(), "m").abs() < 1e-7 * elastic);
    let mut long = closure(200);
    long.end_time_days = 20.0 * TAU;
    long.step_grading = 2.0;
    let r = run(&long);
    close(
        reaction(r.states.last().unwrap(), "m"),
        elastic * PHI / (1.0 + PHI),
        1e-3,
    );
}

/// Barra impedida com retração e fluência de mesma lei no tempo:
/// N = −E·A·ε∞·(1 − e^(−(1+φ)t/τ))/(1+φ).
#[test]
fn restrained_shrinkage_relaxed_by_creep_matches_the_closed_form() {
    const STRAIN: f64 = -4.0e-4;
    let area = 0.1;
    let mut model = beam();
    model.supports = vec![fixed("a"), fixed("b")];
    model.load_cases.clear();
    let start = Stage {
        activate_members: vec![on("1"), on("2")],
        activate_supports: vec!["a".into(), "b".into()],
        ..stage("inicio", 0.0, 60)
    };
    let r = run(&staged(
        model.clone(),
        vec![law(PHI, Some(STRAIN))],
        vec![start.clone()],
        80.0,
    ));
    let exact = -E * area * STRAIN * (1.0 - (-(1.0 + PHI) * 80.0 / TAU).exp()) / (1.0 + PHI);
    let last = r.states.last().unwrap();
    for station in &last.members[0].stations {
        close(station.n_n, exact, 1e-3);
        assert!(station.my_nm.abs() < 1e-3);
    }
    // Livre para encurtar: sem esforço e com deslocamento ε·L.
    model.supports = vec![fixed("a")];
    let mut free = start;
    free.activate_supports = vec!["a".into()];
    let r = run(&staged(
        model,
        vec![law(PHI, Some(STRAIN))],
        vec![free],
        80.0,
    ));
    let last = r.states.last().unwrap();
    assert!(last.members[1].stations[0].n_n.abs() < 1e-9 * exact.abs());
    let tip = last
        .displacements
        .iter()
        .find(|d| d.node == "b")
        .unwrap()
        .translation_m
        .unwrap();
    close(
        tip[0],
        STRAIN * (1.0 - (-80.0_f64 / TAU).exp()) * SPAN,
        1e-9,
    );
}

/// Pórtico espacial com excentricidades, rótula, barra de treliça, Timoshenko
/// e carga de vão. Com a mesma fluência em toda a estrutura e apoios rígidos
/// os esforços não mudam e os deslocamentos crescem (1 + φ·g).
#[test]
fn homogeneous_creep_keeps_forces_and_scales_displacements() {
    let section = || SectionProperties {
        shear_area_y_m2: Some(0.05),
        shear_area_z_m2: Some(0.04),
        ..props(0.09, 5.0e-4, 8.0e-4, 6.0e-4)
    };
    let mut beam = frame("viga", "p", "q", [0.0, 1.0, 0.0], section());
    beam.formulation = Formulation::Timoshenko;
    beam.offsets_m = [[0.2, 0.0, 0.1], [-0.2, 0.0, 0.1]];
    beam.releases[1][4] = EndCondition::Released;
    let mut brace = frame("diagonal", "a", "q", [0.0, 1.0, 0.0], section());
    brace.behavior = MemberBehavior::Truss;
    let model = input(
        vec![
            node("a", [0.0; 3]),
            node("b", [5.0, 0.5, 0.0]),
            node("p", [0.0, 0.0, 3.0]),
            node("q", [5.0, 0.0, 3.0]),
        ],
        vec![
            frame("p1", "a", "p", [0.0, 1.0, 0.0], section()),
            frame("p2", "b", "q", [1.0, 0.0, 0.0], section()),
            beam,
            brace,
        ],
        vec![fixed("a"), fixed("b")],
        vec![case(
            "g",
            vec![
                uniform("viga", Q),
                Load::Point {
                    member: "viga".into(),
                    frame: LoadFrame::Local,
                    fraction: 0.3,
                    force_n: [2_000.0, 3_000.0, -9_000.0],
                    moment_nm: [500.0, 0.0, 0.0],
                },
                nodal("p", [7_000.0, 4_000.0, 0.0], [0.0; 3]),
            ],
        )],
    );
    let start = Stage {
        activate_members: ["p1", "p2", "viga", "diagonal"].map(on).to_vec(),
        activate_supports: vec!["a".into(), "b".into()],
        loads: vec![load("g", 1.0)],
        ..stage("tudo", 0.0, 7)
    };
    let r = run(&staged(model, vec![law(PHI, None)], vec![start], 120.0));
    assert_eq!(r.status, AnalysisStatus::Solved, "{:?}", r.failure);
    let (first, last) = (&r.states[0], &r.states[1]);
    let growth = 1.0 + PHI * (1.0 - (-120.0_f64 / TAU).exp());
    for (a, b) in first.displacements.iter().zip(&last.displacements) {
        for (x, y) in a
            .translation_m
            .unwrap()
            .iter()
            .zip(b.translation_m.unwrap())
        {
            assert!((x * growth - y).abs() < 1e-9 * 0.01, "{x} {y}");
        }
    }
    for (a, b) in first.members.iter().zip(&last.members) {
        for (x, y) in a
            .end_forces_local
            .iter()
            .flatten()
            .zip(b.end_forces_local.iter().flatten())
        {
            assert!((x - y).abs() < 1e-8 * Q * 5.0, "{}: {x} {y}", a.member);
        }
        for (x, y) in a.stations.iter().zip(&b.stations) {
            for (p, q) in [
                (x.n_n, y.n_n),
                (x.vz_n, y.vz_n),
                (x.my_nm, y.my_nm),
                (x.mz_nm, y.mz_nm),
            ] {
                assert!((p - q).abs() < 1e-8 * Q * 5.0, "{}: {p} {q}", a.member);
            }
        }
    }
}

/// Módulo que cresce com a idade: a mesma carga dá flecha diferente conforme
/// a data, e idade anterior ao primeiro ensaio é recusada.
#[test]
fn modulus_follows_the_age_of_each_member() {
    let ageing = TimeDependentLaw {
        modulus: vec![[3.0, 0.5 * E], [28.0, E]],
        creep: None,
        ..law(0.0, None)
    };
    let build = |age: f64| {
        let start = Stage {
            activate_members: vec![
                MemberActivation {
                    age_days: age,
                    ..on("1")
                },
                MemberActivation {
                    age_days: age,
                    ..on("2")
                },
            ],
            activate_supports: vec!["a".into(), "b".into()],
            loads: vec![load("g", 1.0)],
            ..stage("carga", 40.0, 0)
        };
        let mut model = beam();
        model.supports.pop();
        staged(model, vec![ageing.clone()], vec![start], 40.0)
    };
    let young = deflection(&run(&build(3.0)).states[0], "m");
    let middle = deflection(&run(&build(15.5)).states[0], "m");
    let old = deflection(&run(&build(90.0)).states[0], "m");
    close(young, 2.0 * old, 1e-9);
    close(middle, old / 0.75, 1e-9);
    assert_eq!(code(&build(2.0)), "stage_age");
}

/// Escora modelada como barra: comprimida na primeira etapa, some na segunda
/// e o nó da base deixa de reagir.
#[test]
fn shore_member_removal_returns_its_force() {
    let mut model = beam();
    model.supports = vec![pinned("a"), roller("b"), fixed("base")];
    model.nodes.push(node("base", [SPAN / 2.0, 0.0, -3.0]));
    model.members.push(frame(
        "escora",
        "base",
        "m",
        [0.0, 1.0, 0.0],
        props(1.0e-2, 1.0e-6, 1.0e-6, 1.0e-6),
    ));
    let first = Stage {
        activate_members: vec![no_law("1"), no_law("2"), no_law("escora")],
        activate_supports: vec!["a".into(), "b".into(), "base".into()],
        loads: vec![load("g", 1.0)],
        ..stage("escorada", 0.0, 1)
    };
    let second = Stage {
        remove_members: vec!["escora".into()],
        ..stage("sem escora", 7.0, 0)
    };
    let r = run(&staged(model, vec![], vec![first, second], 7.0));
    let shore = &r.states[0]
        .members
        .iter()
        .find(|m| m.member == "escora")
        .unwrap();
    assert!(shore.stations[0].n_n < -0.5 * Q * SPAN);
    let last = r.states.last().unwrap();
    assert!(last.members.iter().all(|m| m.member != "escora"));
    close(middle_moment(last), Q * SPAN * SPAN / 8.0, 1e-9);
    assert_eq!(reaction(last, "base"), 0.0);
    close(reaction(last, "a") + reaction(last, "b"), Q * SPAN, 1e-9);
}

/// Mecanismo durante a execução: sem resultado parcial, com a etapa indicada.
#[test]
fn mechanism_during_construction_gives_no_state() {
    let first = Stage {
        activate_members: vec![no_law("1"), no_law("2")],
        activate_supports: vec!["a".into(), "b".into(), "m".into()],
        loads: vec![load("g", 1.0)],
        ..stage("completa", 0.0, 1)
    };
    let second = Stage {
        remove_supports: vec!["b".into(), "m".into()],
        ..stage("retirada indevida", 1.0, 0)
    };
    let r = run(&staged(beam(), vec![], vec![first, second], 1.0));
    assert_ne!(r.status, AnalysisStatus::Solved);
    assert!(r.states.is_empty() && r.instant.is_none());
    assert_eq!(r.failure.unwrap().stage, "retirada indevida");
}

#[test]
fn inconsistent_histories_are_refused_with_a_code() {
    let good = || closure(4);
    let check = |expected: &str, change: &dyn Fn(&mut StagedInput)| {
        let mut data = good();
        change(&mut data);
        assert_eq!(code(&data), expected);
    };
    check("stage_time_order", &|d| d.stages[0].time_days = 5.0);
    check("stage_steps", &|d| d.stages[1].steps_after = 0);
    check("stage_member_order", &|d| {
        d.stages[1].activate_members = vec![on("1")]
    });
    check("stage_member_order", &|d| {
        d.stages[0].activate_members.pop();
        d.stages[0].loads.clear();
        d.stages[1].remove_members = vec!["2".into()];
    });
    check("stage_support_order", &|d| {
        d.stages[1].remove_supports = vec!["m".into(), "m".into()]
    });
    check("stage_load_on_inactive_member", &|d| {
        d.stages[0].activate_members.pop();
    });
    check("stage_unknown_law", &|d| d.laws.clear());
    check("stage_law_invalid", &|d| d.laws[0].origin.source.clear());
    check("stage_law_invalid", &|d| {
        d.laws[0].creep.as_mut().unwrap().final_coefficient = -1.0
    });
    check("stage_unknown_case", &|d| {
        d.stages[0].loads[0].case = "x".into()
    });
    check("stage_load_factor", &|d| d.stages[0].loads[0].factor = 0.0);
    check("stage_increments", &|d| d.stages[1].steps_after = 5_000);
    check("stage_member_never_active", &|d| {
        d.stages[0].activate_members.pop();
        d.stages[0].loads.clear();
    });
    check("stage_strain_with_law", &|d| {
        d.model.load_cases[0].loads.push(Load::Thermal {
            member: "1".into(),
            uniform_k: 10.0,
            gradient_y_k_per_m: 0.0,
            gradient_z_k_per_m: 0.0,
        });
    });
    check("stage_state_dependent_member", &|d| {
        d.model.members[0].behavior = MemberBehavior::TensionOnly;
    });
}
