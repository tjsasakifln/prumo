//! Builders for hand-written reference models. Values are SI.
#![allow(dead_code)]
use prumo_solver::*;

pub const E: f64 = 200.0e9;
pub const G: f64 = 80.0e9;

pub fn props(area: f64, iy: f64, iz: f64, j: f64) -> SectionProperties {
    SectionProperties {
        area_m2: area,
        iy_m4: iy,
        iz_m4: iz,
        torsion_j_m4: j,
        shear_area_y_m2: None,
        shear_area_z_m2: None,
        depth_y_m: None,
        depth_z_m: None,
    }
}

pub fn material() -> MaterialProperties {
    MaterialProperties {
        elastic_modulus_pa: E,
        shear_modulus_pa: G,
        thermal_expansion_per_k: Some(1.2e-5),
    }
}

pub fn node(id: &str, p: [f64; 3]) -> Node {
    Node {
        id: id.into(),
        position_m: p,
    }
}

pub fn frame(id: &str, a: &str, b: &str, local_y: [f64; 3], section: SectionProperties) -> Member {
    Member {
        id: id.into(),
        start_node: a.into(),
        end_node: b.into(),
        local_y,
        behavior: MemberBehavior::Frame,
        formulation: Formulation::EulerBernoulli,
        formulation_justification: None,
        torsion: TorsionModel::SaintVenant,
        material: material(),
        section: SectionDefinition::Constant {
            properties: section,
        },
        releases: [[EndCondition::Continuous; 6]; 2],
        offsets_m: [[0.0; 3]; 2],
    }
}

pub fn truss(id: &str, a: &str, b: &str, local_y: [f64; 3], area: f64) -> Member {
    Member {
        behavior: MemberBehavior::Truss,
        ..frame(id, a, b, local_y, props(area, 1.0e-6, 1.0e-6, 1.0e-6))
    }
}

pub fn support(node: &str, conditions: [SupportCondition; 6]) -> Support {
    Support {
        node: node.into(),
        axes: None,
        conditions,
    }
}

pub const F: SupportCondition = SupportCondition::Fixed;
pub const O: SupportCondition = SupportCondition::Free;

pub fn fixed(node: &str) -> Support {
    support(node, [F; 6])
}
pub fn pinned(node: &str) -> Support {
    support(node, [F, F, F, O, O, O])
}

pub fn nodal(node: &str, force: [f64; 3], moment: [f64; 3]) -> Load {
    Load::Nodal {
        node: node.into(),
        force_n: force,
        moment_nm: moment,
    }
}

pub fn case(id: &str, loads: Vec<Load>) -> LoadCase {
    LoadCase {
        id: id.into(),
        loads,
    }
}

pub fn input(
    nodes: Vec<Node>,
    members: Vec<Member>,
    supports: Vec<Support>,
    load_cases: Vec<LoadCase>,
) -> AnalysisInput {
    AnalysisInput {
        nonlinear: None,
        schema_version: SCHEMA_VERSION,
        units: UNITS.into(),
        label: "referência".into(),
        nodes,
        members,
        supports,
        load_cases,
        settings: SolverSettings::default(),
        coupling: Default::default(),
        shells: Vec::new(),
    }
}

pub fn solved(input: &AnalysisInput) -> AnalysisResult {
    let result = analyse(input);
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    assert!(!result.engineering_release);
    result
}

pub fn displacement(result: &AnalysisResult, case: usize, node: &str) -> [f64; 6] {
    let d = result.cases[case]
        .displacements
        .iter()
        .find(|d| d.node == node)
        .unwrap();
    let t = d.translation_m.unwrap_or([f64::NAN; 3]);
    let r = d.rotation_rad.unwrap_or([f64::NAN; 3]);
    [t[0], t[1], t[2], r[0], r[1], r[2]]
}

pub fn reaction(result: &AnalysisResult, case: usize, node: &str) -> [f64; 6] {
    let r = result.cases[case]
        .reactions
        .iter()
        .find(|r| r.node == node)
        .unwrap();
    [
        r.force_n[0],
        r.force_n[1],
        r.force_n[2],
        r.moment_nm[0],
        r.moment_nm[1],
        r.moment_nm[2],
    ]
}

pub fn member<'a>(result: &'a AnalysisResult, case: usize, id: &str) -> &'a MemberResult {
    result.cases[case]
        .members
        .iter()
        .find(|m| m.member == id)
        .unwrap()
}

/// |a − b| ≤ abs + rel·|b|, tolerances fixed by the caller before the run.
#[track_caller]
pub fn close(actual: f64, expected: f64, relative: f64, absolute: f64) {
    assert!(
        (actual - expected).abs() <= absolute + relative * expected.abs(),
        "obtido {actual:e}, esperado {expected:e} (rel {relative:e}, abs {absolute:e})"
    );
}
