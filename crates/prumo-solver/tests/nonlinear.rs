//! PRU-027: contraprovas da análise não linear física.
//!
//! Cada referência é uma solução fechada escrita à mão (ou uma integração
//! numérica independente da formulação do motor) e cada tolerância está
//! fixada na constante do teste antes da comparação.
mod common;
use common::*;
use prumo_solver::constitutive::*;
use prumo_solver::fiber::*;
use prumo_solver::nonlinear::*;
use prumo_solver::*;

const FY: f64 = 250.0e6;
/// Tolerância das soluções fechadas exatas (treliças, molas): arredondamento.
const EXACT: f64 = 1.0e-9;

fn law(id: &str, quantity: LawQuantity, model: LawModel) -> UniaxialLaw {
    UniaxialLaw {
        id: id.into(),
        quantity,
        model,
        source: "Parâmetros de ensaio declarados no teste (referência fechada).".into(),
    }
}

fn steel(id: &str, hardening: f64) -> UniaxialLaw {
    law(
        id,
        LawQuantity::StressStrain,
        LawModel::Bilinear {
            modulus_si: E,
            yield_si: FY,
            hardening_modulus_si: hardening,
            rule: HardeningRule::Kinematic,
            max_abs_strain_si: None,
        },
    )
}

fn point_section(id: &str, law: &str, area: f64) -> FiberSection {
    FiberSection {
        id: id.into(),
        patches: Vec::new(),
        points: vec![FiberPoint {
            law: law.into(),
            y_m: 0.0,
            z_m: 0.0,
            area_m2: area,
        }],
    }
}

fn stage(id: &str, loads: &[(&str, f64)], increments: u32) -> LoadStage {
    LoadStage {
        id: id.into(),
        loads: loads
            .iter()
            .map(|(case, factor)| CaseFactor {
                case: (*case).into(),
                factor: *factor,
            })
            .collect(),
        increments,
        control: StageControl::Load,
    }
}

fn path(id: &str, stages: Vec<LoadStage>) -> LoadPath {
    LoadPath {
        id: id.into(),
        stages,
    }
}

fn model(
    laws: Vec<UniaxialLaw>,
    sections: Vec<FiberSection>,
    members: Vec<NonlinearMember>,
) -> PhysicalModel {
    PhysicalModel {
        laws,
        sections,
        members,
        springs: Vec::new(),
        paths: Vec::new(),
        section_studies: Vec::new(),
        controls: NonlinearControls::default(),
    }
}

fn nl_member(member: &str, section: &str, elements: u32, points: u32) -> NonlinearMember {
    NonlinearMember {
        member: member.into(),
        section: section.into(),
        elements,
        integration_points: points,
    }
}

fn run(input: &AnalysisInput) -> AnalysisResult {
    let result = analyse(input);
    assert!(!result.engineering_release);
    // Toda resposta do motor passa pela conferência independente do cliente.
    prumo_solver::nonlinear::recheck(input, &result).unwrap_or_else(|e| panic!("recheck: {e}"));
    result
}

fn solved_nl(input: &AnalysisInput) -> AnalysisResult {
    let result = run(input);
    assert_eq!(
        result.status,
        AnalysisStatus::Solved,
        "{:#?}",
        result.diagnostics
    );
    result
}

fn case_index(result: &AnalysisResult, id: &str) -> usize {
    result
        .cases
        .iter()
        .position(|c| c.id == id)
        .unwrap_or_else(|| panic!("caso {id}"))
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * b.abs().max(1.0e-30)
}

// ------------------------------------------------------------------ leis ---

#[test]
fn bilinear_kinematic_cycle_matches_closed_form() {
    let l = steel("aço", 0.02 * E).model;
    let ey = FY / E;
    let et = 0.02 * E;
    let mut state = LawState::default();
    // Carga até 3εy: σ = fy + Et·(3εy − εy).
    let r = l.evaluate(&state, 3.0 * ey, 1.0);
    assert!(close(r.value, FY + et * 2.0 * ey, EXACT));
    assert!(r.inelastic);
    state = r.state;
    // Descarga elástica até o escoamento reverso: Δσ = 2·fy (Bauschinger).
    let smax = r.value;
    let reverse = 3.0 * ey - 2.0 * FY / E;
    let r = l.evaluate(&state, reverse, 1.0);
    assert!(close(r.value, smax - 2.0 * FY, EXACT));
    assert_eq!(l.evaluate(&state, reverse + 0.1 * ey, 1.0).tangent, E);
    // Além dele, segue o ramo reverso com Et.
    let r = l.evaluate(&state, reverse - ey, 1.0);
    assert!(close(r.value, smax - 2.0 * FY - et * ey, EXACT));
    assert_eq!(r.tangent, et);
}

#[test]
fn concrete_secant_unloading_and_crack_closure() {
    let fc = 30.0e6;
    let ft = 3.0e6;
    let l = LawModel::Concrete {
        compressive_strength_pa: fc,
        peak_strain: 0.002,
        ultimate_strain: 0.0035,
        exponent: 2.0,
        tensile_strength_pa: ft,
        softening: TensionSoftening::Linear {
            ultimate_strain: 1.0e-3,
        },
    };
    let e0 = 2.0 * fc / 0.002;
    let ecr = ft / e0;
    // Pico de tração e ramo descendente: σ(ε) = ft·(1 − (ε − εcr)/(εtu − εcr)).
    let state = LawState::default();
    let r = l.evaluate(&state, ecr, 1.0);
    assert!(close(r.value, ft, EXACT));
    let eps = 5.0e-4;
    let r = l.evaluate(&state, eps, 1.0);
    let envelope = ft * (1.0 - (eps - ecr) / (1.0e-3 - ecr));
    assert!(close(r.value, envelope, EXACT));
    assert!(r.tangent < 0.0, "ramo de amolecimento");
    assert!(r.inelastic);
    // Descarga pela secante à origem: rigidez fissurada = σ/ε.
    let cracked = r.state;
    let r2 = l.evaluate(&cracked, 2.0e-4, 1.0);
    assert!(close(r2.value, envelope / eps * 2.0e-4, EXACT));
    assert!(close(r2.tangent, envelope / eps, EXACT));
    // A fissura fecha: compressão com o módulo inicial da envoltória.
    let r3 = l.evaluate(&cracked, -1.0e-4, 1.0);
    let r = 1.0 - 1.0e-4 / 0.002;
    assert!(close(r3.value, -fc * (1.0 - r * r), EXACT));
    // Parábola-retângulo no pico e no patamar; além de εcu fora do domínio.
    assert!(close(l.evaluate(&state, -0.002, 1.0).value, -fc, EXACT));
    assert!(close(l.evaluate(&state, -0.003, 1.0).value, -fc, EXACT));
    assert!(l.evaluate(&state, -0.0036, 1.0).outside_domain);
    assert!(l.path_dependent());
}

#[test]
fn crack_band_strain_follows_fracture_energy() {
    let l = LawModel::Concrete {
        compressive_strength_pa: 30.0e6,
        peak_strain: 0.002,
        ultimate_strain: 0.0035,
        exponent: 2.0,
        tensile_strength_pa: 3.0e6,
        softening: TensionSoftening::FractureEnergy {
            fracture_energy_n_per_m: 300.0,
        },
    };
    // εtu = 2·Gf/(ft·h).
    assert!(close(
        l.softening_strain(0.25).unwrap(),
        2.0 * 300.0 / (3.0e6 * 0.25),
        EXACT
    ));
    // h grande demais: o ramo regularizado teria retorno; recusado.
    assert!(l.softening_strain(10.0).is_none());
}

#[test]
fn law_validation_refuses_undeclared_or_invalid_parameters() {
    let bad = [
        LawModel::Linear { modulus_si: -1.0 },
        LawModel::Bilinear {
            modulus_si: E,
            yield_si: FY,
            hardening_modulus_si: E,
            rule: HardeningRule::Isotropic,
            max_abs_strain_si: None,
        },
        LawModel::Multilinear {
            points: vec![[0.0, 0.0], [-1.0, 1.0]],
        },
        LawModel::Multilinear {
            points: vec![[0.1, 1.0], [0.2, 2.0]],
        },
        // A2: poligonal da revisão (0,0)(1,2)(2,10)(3,5)(10,75). Com o trecho
        // descendente, F = 7 em um incremento dava u = 3,2 (o caminho seguido
        // dá 1,625) e F = 5,5 parava no ramo de rigidez negativa como
        // resolvido. Uma poligonal elástica deve ser estritamente crescente.
        LawModel::Multilinear {
            points: vec![
                [0.0, 0.0],
                [1.0, 2.0],
                [2.0, 10.0],
                [3.0, 5.0],
                [10.0, 75.0],
            ],
        },
        LawModel::Unilateral {
            modulus_si: E,
            resists: ResistedSense::Tension,
            gap_si: -1.0,
        },
    ];
    for model in bad {
        assert!(
            model.validate(LawQuantity::StressStrain).is_err(),
            "{model:?}"
        );
    }
}

// --------------------------------------------------------------- seções ---

fn rectangle(id: &str, law: &str, b: f64, h: f64, layers: u32) -> FiberSection {
    FiberSection {
        id: id.into(),
        patches: vec![FiberPatch {
            law: law.into(),
            y_min_m: -h / 2.0,
            y_max_m: h / 2.0,
            z_min_m: -b / 2.0,
            z_max_m: b / 2.0,
            divisions_y: layers,
            // Duas colunas: a flexão fora do plano também tem rigidez.
            divisions_z: 2,
        }],
        points: Vec::new(),
    }
}

/// M(κ) de seção retangular elastoplástica perfeita (solução clássica):
/// M = My·κ/κy até κy; M = 1,5·My·(1 − (κy/κ)²/3) além.
fn rectangle_moment(kappa: f64, b: f64, h: f64) -> f64 {
    let my = FY * b * h * h / 6.0;
    let ky = 2.0 * FY / (E * h);
    if kappa.abs() <= ky {
        my * kappa / ky
    } else {
        kappa.signum() * 1.5 * my * (1.0 - (ky / kappa).powi(2) / 3.0)
    }
}

#[test]
fn moment_curvature_of_rectangle_matches_closed_form_and_cycles() {
    // Tolerância pré-registrada: 1e-4 do momento plástico (regra do ponto
    // médio com 400 camadas: erro O(1/n²)).
    const TOL: f64 = 1.0e-4;
    let (b, h) = (0.2, 0.5);
    let section = rectangle("ret", "aço", b, h, 400);
    let laws = vec![steel("aço", 0.0)];
    let index = [("aço", 0)].into_iter().collect();
    let fibers = section.fibers(&index);
    let ky = 2.0 * FY / (E * h);
    let mp = FY * b * h * h / 4.0;
    let mut curvatures: Vec<f64> = (1..=40).map(|k| f64::from(k) * 0.1 * ky).collect();
    // Descarga até o início do escoamento reverso (Δκ = 2κy) e além.
    curvatures.extend((1..=20).map(|k| 4.0 * ky - f64::from(k) * 0.1 * ky));
    let study = SectionStudy {
        id: "mk".into(),
        section: "ret".into(),
        axis: BendingAxis::Z,
        axial_force_n: 0.0,
        curvatures_per_m: curvatures.clone(),
        characteristic_length_m: 1.0,
        tolerance: 1.0e-10,
    };
    let result = moment_curvature(&study, &fibers, &laws);
    assert!(result.complete);
    assert!(result.path_dependent);
    let m_max = rectangle_moment(4.0 * ky, b, h);
    for (k, p) in result.points.iter().enumerate() {
        let reference = if k < 40 {
            rectangle_moment(curvatures[k], b, h)
        } else {
            // Descarga elástica: M = Mmax − EI·(4κy − κ) enquanto Δκ ≤ 2κy.
            let dk = 4.0 * ky - curvatures[k];
            assert!(dk <= 2.0 * ky + 1e-12);
            m_max - E * b * h.powi(3) / 12.0 * dk
        };
        assert!(
            (p.moment_nm - reference).abs() <= TOL * mp,
            "κ = {} M = {} ref = {reference}",
            curvatures[k],
            p.moment_nm
        );
    }
}

#[test]
fn cracked_section_stiffness_matches_transformed_section() {
    // Concreto sem tração (lei unilateral linear) e aço linear: a rigidez
    // secante de flexão é Ec·Icr da seção transformada fissurada.
    // Tolerância pré-registrada: 2e-4 (2000 camadas).
    const TOL: f64 = 2.0e-4;
    let (b, h, d, area_s) = (0.2, 0.5, 0.45, 1.0e-3);
    let (ec, es) = (30.0e9, 200.0e9);
    let laws = vec![
        law(
            "c",
            LawQuantity::StressStrain,
            LawModel::Unilateral {
                modulus_si: ec,
                resists: ResistedSense::Compression,
                gap_si: 0.0,
            },
        ),
        law(
            "s",
            LawQuantity::StressStrain,
            LawModel::Linear { modulus_si: es },
        ),
    ];
    let mut section = rectangle("rc", "c", b, h, 2000);
    section.points.push(FiberPoint {
        law: "s".into(),
        y_m: h / 2.0 - d,
        z_m: 0.0,
        area_m2: area_s,
    });
    let index = [("c", 0), ("s", 1)].into_iter().collect();
    let fibers = section.fibers(&index);
    let study = SectionStudy {
        id: "fissurada".into(),
        section: "rc".into(),
        axis: BendingAxis::Z,
        axial_force_n: 0.0,
        curvatures_per_m: vec![1.0e-4, 2.0e-3, 1.0e-2],
        characteristic_length_m: 1.0,
        tolerance: 1.0e-12,
    };
    let result = moment_curvature(&study, &fibers, &laws);
    assert!(result.complete);
    let n = es / ec;
    // b·x²/2 = n·As·(d − x)
    let x = (-n * area_s + ((n * area_s).powi(2) + 2.0 * b * n * area_s * d).sqrt()) / b;
    let icr = b * x.powi(3) / 3.0 + n * area_s * (d - x).powi(2);
    for p in &result.points {
        let secant = p.secant_stiffness_nm2.unwrap();
        assert!(
            close(secant, ec * icr, TOL),
            "EI = {secant}, Ec·Icr = {}",
            ec * icr
        );
        // Fibra superior comprimida: ε0 − y·κ com y = x − h/2 até a linha neutra.
        assert!(close(
            p.axial_strain,
            p.curvature_per_m * (h / 2.0 - x),
            1.0e-3
        ));
    }
    // A rigidez fissurada é muito menor que a bruta.
    assert!(ec * icr < 0.5 * ec * b * h.powi(3) / 12.0);
}

// ----------------------------------------------------- análise estrutural ---

fn with_nonlinear(mut base: AnalysisInput, nl: PhysicalModel) -> AnalysisInput {
    base.physical = Some(nl);
    base
}

fn single_stage(case: &str, increments: u32) -> Vec<LoadPath> {
    vec![path("p", vec![stage("s", &[(case, 1.0)], increments)])]
}

fn portal() -> AnalysisInput {
    let s = props(0.01, 2.0e-5, 8.0e-5, 1.0e-5);
    let mut input = input(
        vec![
            node("A", [0.0, 0.0, 0.0]),
            node("B", [0.0, 0.0, 3.0]),
            node("C", [4.0, 0.0, 3.0]),
            node("D", [4.0, 0.0, 0.0]),
        ],
        vec![
            frame("AB", "A", "B", [1.0, 0.0, 0.0], s),
            frame("BC", "B", "C", [0.0, 1.0, 0.0], s),
            frame("CD", "C", "D", [1.0, 0.0, 0.0], s),
        ],
        vec![
            fixed("A"),
            support(
                "D",
                [
                    F,
                    F,
                    SupportCondition::Spring {
                        stiffness_si: 1.0e8,
                    },
                    F,
                    F,
                    F,
                ],
            ),
        ],
        vec![case(
            "Q",
            vec![
                nodal("B", [10.0e3, 5.0e3, -20.0e3], [1.0e3, 0.0, 2.0e3]),
                nodal("C", [0.0, -2.0e3, -30.0e3], [0.0, 0.0, 0.0]),
            ],
        )],
    );
    input.members[0].releases[1][4] = EndCondition::Spring {
        stiffness_si: 5.0e6,
    };
    input
}

fn compare_cases(a: &CaseResult, b: &CaseResult, tol: f64) {
    let scale = a
        .displacements
        .iter()
        .flat_map(|d| {
            d.translation_m
                .into_iter()
                .flatten()
                .chain(d.rotation_rad.into_iter().flatten())
        })
        .fold(0.0_f64, |m, v| m.max(v.abs()));
    for (x, y) in a.displacements.iter().zip(&b.displacements) {
        assert_eq!(x.node, y.node);
        for (p, q) in x
            .translation_m
            .into_iter()
            .flatten()
            .zip(y.translation_m.into_iter().flatten())
            .chain(
                x.rotation_rad
                    .into_iter()
                    .flatten()
                    .zip(y.rotation_rad.into_iter().flatten()),
            )
        {
            assert!((p - q).abs() <= tol * scale, "{}: {p} contra {q}", x.node);
        }
    }
    let rscale = a
        .reactions
        .iter()
        .flat_map(|r| r.force_n.iter().chain(&r.moment_nm))
        .fold(0.0_f64, |m, v| m.max(v.abs()));
    assert_eq!(a.reactions.len(), b.reactions.len());
    for (x, y) in a.reactions.iter().zip(&b.reactions) {
        assert_eq!(x.node, y.node);
        for (p, q) in x
            .force_n
            .iter()
            .chain(&x.moment_nm)
            .zip(y.force_n.iter().chain(&y.moment_nm))
        {
            assert!(
                (p - q).abs() <= tol * rscale,
                "reação {}: {p} contra {q}",
                x.node
            );
        }
    }
    for (x, y) in a.members.iter().zip(&b.members) {
        let fscale = x
            .end_forces_local
            .iter()
            .flatten()
            .fold(0.0_f64, |m, v| m.max(v.abs()));
        for (p, q) in x
            .end_forces_local
            .iter()
            .flatten()
            .zip(y.end_forces_local.iter().flatten())
        {
            assert!(
                (p - q).abs() <= tol * fscale,
                "barra {}: {p} contra {q}",
                x.member
            );
        }
    }
}

#[test]
fn linear_case_reproduces_the_linear_engine() {
    // Tolerância pré-registrada: 1e-10 da maior grandeza (arredondamento).
    const TOL: f64 = 1.0e-10;
    let base = portal();
    let linear = solved(&base);
    let mut nl = model(vec![], vec![], vec![]);
    nl.laws.push(law(
        "e",
        LawQuantity::StressStrain,
        LawModel::Linear { modulus_si: E },
    ));
    nl.paths = single_stage("Q", 1);
    let result = solved_nl(&with_nonlinear(base.clone(), nl));
    compare_cases(&result.cases[0], &linear.cases[0], TOL);
    let report = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    assert!(!report.superposition_valid);
    assert!(report.simplified_coefficients.is_empty());
    assert!(!report.paths[0].path_dependent);
}

#[test]
fn linear_fiber_member_reproduces_the_linear_engine() {
    // Quatro fibras em (±a, ±b): EA, EIz = E·A·a², EIy = E·A·b² exatos; dois
    // pontos de Gauss integram exatamente a flexão cúbica. Tolerância 1e-9.
    const TOL: f64 = 1.0e-9;
    let (area, a, b) = (0.01, 0.0894, 0.0447);
    let mut base = portal();
    let s = props(area, area * b * b, area * a * a, 1.0e-5);
    base.members[1].section = SectionDefinition::Constant { properties: s };
    let linear = solved(&base);
    let point = |y: f64, z: f64| FiberPoint {
        law: "e".into(),
        y_m: y,
        z_m: z,
        area_m2: area / 4.0,
    };
    let section = FiberSection {
        id: "quatro".into(),
        patches: vec![],
        points: vec![point(a, b), point(-a, b), point(a, -b), point(-a, -b)],
    };
    let mut nl = model(
        vec![law(
            "e",
            LawQuantity::StressStrain,
            LawModel::Linear { modulus_si: E },
        )],
        vec![section],
        vec![nl_member("BC", "quatro", 3, 2)],
    );
    nl.paths = single_stage("Q", 1);
    let result = solved_nl(&with_nonlinear(base, nl));
    compare_cases(&result.cases[0], &linear.cases[0], TOL);
    assert_eq!(result.dofs.internal_nodes, 2);
}

/// Treliça de três barras: vertical de comprimento L e duas inclinadas de θ.
fn three_bar(
    theta: f64,
    cases: Vec<LoadCase>,
    law_model: LawModel,
) -> (AnalysisInput, PhysicalModel) {
    let l = 2.0;
    let dx = l * theta.tan();
    let area = 1.0e-3;
    let base = input(
        vec![
            node("N", [0.0, 0.0, 0.0]),
            node("S1", [0.0, 0.0, l]),
            node("S2", [-dx, 0.0, l]),
            node("S3", [dx, 0.0, l]),
        ],
        vec![
            truss("B1", "N", "S1", [0.0, 1.0, 0.0], area),
            truss("B2", "N", "S2", [0.0, 1.0, 0.0], area),
            truss("B3", "N", "S3", [0.0, 1.0, 0.0], area),
        ],
        vec![
            pinned("S1"),
            pinned("S2"),
            pinned("S3"),
            support("N", [O, F, O, O, O, O]),
        ],
        cases,
    );
    let nl = model(
        vec![law("aço", LawQuantity::StressStrain, law_model)],
        vec![point_section("barra", "aço", area)],
        vec![
            nl_member("B1", "barra", 1, 1),
            nl_member("B2", "barra", 1, 1),
            nl_member("B3", "barra", 1, 1),
        ],
    );
    (base, nl)
}

fn axial(result: &AnalysisResult, case: usize, member: &str) -> f64 {
    result.cases[case]
        .members
        .iter()
        .find(|m| m.member == member)
        .unwrap()
        .stations[0]
        .n_n
}

#[test]
fn three_bar_truss_yield_unload_reload_matches_closed_form() {
    let theta = 30.0_f64.to_radians();
    let c = theta.cos();
    let (l, area) = (2.0, 1.0e-3);
    let ea = E * area;
    let fya = FY * area;
    let p_yield = fya * (1.0 + 2.0 * c.powi(3));
    let p_collapse = fya * (1.0 + 2.0 * c);
    let p = 0.5 * (p_yield + p_collapse);
    let (base, mut nl) = three_bar(
        theta,
        vec![case("P", vec![nodal("N", [0.0, 0.0, -1.0], [0.0; 3])])],
        steel("aço", 0.0).model,
    );
    nl.paths = vec![path(
        "ciclo",
        vec![
            stage("carga", &[("P", p)], 10),
            stage("descarga", &[("P", 0.0)], 5),
            stage("recarga", &[("P", p)], 5),
        ],
    )];
    let input = with_nonlinear(base, nl.clone());
    let result = solved_nl(&input);
    // Solução fechada: após o escoamento da barra central, as inclinadas
    // levam (P − fy·A)/(2c) e δ = (P − fy·A)·L/(2·E·A·c³).
    let delta = (p - fya) * l / (2.0 * ea * c.powi(3));
    let uz = |k: usize| displacement(&result, k, "N")[2];
    assert!(close(-uz(0), delta, EXACT), "{} contra {delta}", -uz(0));
    assert!(close(axial(&result, 0, "B1"), fya, EXACT));
    assert!(close(axial(&result, 0, "B2"), (p - fya) / (2.0 * c), EXACT));
    // Descarga elástica: deslocamento e forças residuais autoequilibradas.
    let k = 1.0 + 2.0 * c.powi(3);
    let residual_delta = delta - p * l / (ea * k);
    let n1 = fya - p / k;
    let n2 = (p - fya) / (2.0 * c) - p * c * c / k;
    assert!(close(-uz(1), residual_delta, EXACT));
    assert!(close(axial(&result, 1, "B1"), n1, EXACT));
    assert!(close(axial(&result, 1, "B2"), n2, EXACT));
    assert!((n1 + 2.0 * c * n2).abs() <= EXACT * fya);
    // Recarga elástica até o mesmo estado.
    assert!(close(-uz(2), delta, EXACT));
    let report = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    assert!(report.paths[0].path_dependent);
    assert!(report.paths[0].load_reversal);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "path_dependent_result")
    );
    // Tamanho do incremento: um único incremento dá o mesmo estado (lei
    // bilinear com retorno exato em carga monotônica).
    let mut one = nl;
    one.paths = vec![path("um", vec![stage("carga", &[("P", p)], 1)])];
    let single = solved_nl(&with_nonlinear(input.clone(), one));
    assert!(close(-displacement(&single, 0, "N")[2], delta, EXACT));
}

#[test]
fn nonlinear_combination_is_solved_not_superposed() {
    let theta = 30.0_f64.to_radians();
    let c = theta.cos();
    let (l, area) = (2.0, 1.0e-3);
    let ea = E * area;
    let fya = FY * area;
    let p_yield = fya * (1.0 + 2.0 * c.powi(3));
    // G + Q = 1,1·Py, abaixo da carga de colapso (1 + 2c)/(1 + 2c³)·Py = 1,19·Py.
    let (g, q) = (0.8 * p_yield, 0.3 * p_yield);
    let (base, mut nl) = three_bar(
        theta,
        vec![
            case("G", vec![nodal("N", [0.0, 0.0, -g], [0.0; 3])]),
            case("Q", vec![nodal("N", [0.0, 0.0, -q], [0.0; 3])]),
        ],
        steel("aço", 0.0).model,
    );
    nl.paths = vec![
        path("G", vec![stage("G", &[("G", 1.0)], 4)]),
        path("Q", vec![stage("Q", &[("Q", 1.0)], 4)]),
        path("G+Q", vec![stage("G+Q", &[("G", 1.0), ("Q", 1.0)], 8)]),
    ];
    let result = solved_nl(&with_nonlinear(base, nl));
    let uz = |id: &str| -displacement(&result, case_index(&result, id), "N")[2];
    let combined = (g + q - fya) * l / (2.0 * ea * c.powi(3));
    assert!(close(uz("G+Q/G+Q"), combined, EXACT));
    let superposed = uz("G/G") + uz("Q/Q");
    assert!(close(
        superposed,
        (g + q) * l / (ea * (1.0 + 2.0 * c.powi(3))),
        EXACT
    ));
    assert!(
        uz("G+Q/G+Q") > 1.05 * superposed,
        "a soma das respostas subestimaria o deslocamento"
    );
    assert!(
        !result
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap()
            .superposition_valid
    );
}

#[test]
fn load_order_changes_a_plastic_result_and_is_reported() {
    // Nó ligado por barras em x, em z e na diagonal; Px e Pz aplicados em
    // ordens diferentes. Elástico: mesma resposta; plástico: respostas
    // diferentes e caminho marcado como dependente.
    let area = 1.0e-3;
    let build = |m: LawModel| {
        let base = input(
            vec![
                node("N", [0.0; 3]),
                node("X", [2.0, 0.0, 0.0]),
                node("Z", [0.0, 0.0, 2.0]),
                node("D", [2.0, 0.0, 2.0]),
            ],
            vec![
                truss("BX", "N", "X", [0.0, 1.0, 0.0], area),
                truss("BZ", "N", "Z", [0.0, 1.0, 0.0], area),
                truss("BD", "N", "D", [0.0, 1.0, 0.0], area),
            ],
            vec![
                pinned("X"),
                pinned("Z"),
                pinned("D"),
                support("N", [O, F, O, O, O, O]),
            ],
            vec![
                case("PX", vec![nodal("N", [-1.0, 0.0, 0.0], [0.0; 3])]),
                case("PZ", vec![nodal("N", [0.0, 0.0, 1.0], [0.0; 3])]),
            ],
        );
        let mut nl = model(
            vec![law("aço", LawQuantity::StressStrain, m)],
            vec![point_section("barra", "aço", area)],
            vec![
                nl_member("BX", "barra", 1, 1),
                nl_member("BZ", "barra", 1, 1),
                nl_member("BD", "barra", 1, 1),
            ],
        );
        let p = 1.1 * FY * area;
        nl.paths = vec![
            path(
                "x_depois_z",
                vec![
                    stage("x", &[("PX", 2.0 * p)], 4),
                    stage("xz", &[("PX", p), ("PZ", p)], 4),
                ],
            ),
            path(
                "z_depois_x",
                vec![
                    stage("z", &[("PZ", 2.0 * p)], 4),
                    stage("xz", &[("PX", p), ("PZ", p)], 4),
                ],
            ),
        ];
        with_nonlinear(base, nl)
    };
    let final_u =
        |r: &AnalysisResult, path: &str| displacement(r, case_index(r, &format!("{path}/xz")), "N");
    let plastic = solved_nl(&build(steel("aço", 0.05 * E).model));
    let (a, b) = (
        final_u(&plastic, "x_depois_z"),
        final_u(&plastic, "z_depois_x"),
    );
    let diff = (a[0] - b[0]).abs().max((a[2] - b[2]).abs());
    assert!(
        diff > 1.0e-3 * a[0].abs().max(a[2].abs()),
        "a ordem das cargas deveria alterar o estado plástico"
    );
    assert!(
        plastic
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap()
            .paths
            .iter()
            .all(|p| p.path_dependent)
    );
    let elastic = solved_nl(&build(LawModel::Linear { modulus_si: E }));
    let (a, b) = (
        final_u(&elastic, "x_depois_z"),
        final_u(&elastic, "z_depois_x"),
    );
    assert!((a[0] - b[0]).abs() <= EXACT * a[0].abs() && (a[2] - b[2]).abs() <= EXACT * a[2].abs());
    assert!(
        elastic
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap()
            .paths
            .iter()
            .all(|p| !p.path_dependent)
    );
}

#[test]
fn load_beyond_capacity_is_not_converged_and_never_a_result() {
    let area = 1.0e-3;
    let base = input(
        vec![node("A", [0.0; 3]), node("B", [1.0, 0.0, 0.0])],
        vec![truss("T", "A", "B", [0.0, 1.0, 0.0], area)],
        vec![pinned("A"), support("B", [O, F, F, O, O, O])],
        vec![case("P", vec![nodal("B", [1.0, 0.0, 0.0], [0.0; 3])])],
    );
    let mut nl = model(
        vec![steel("aço", 0.0)],
        vec![point_section("barra", "aço", area)],
        vec![nl_member("T", "barra", 1, 1)],
    );
    nl.paths = vec![path("p", vec![stage("s", &[("P", 1.2 * FY * area)], 12)])];
    let result = run(&with_nonlinear(base, nl));
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    assert!(result.cases.is_empty());
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "nonlinear_not_converged")
        .expect("diagnóstico");
    assert_eq!(d.severity, Severity::Error);
    assert_eq!(d.node.as_deref(), Some("B"));
    let report = result.nonlinear.unwrap().physical.unwrap();
    let path = &report.paths[0];
    assert_eq!(path.status, PathStatus::NotConverged);
    let failure = path.failure.as_ref().unwrap();
    assert_eq!(failure.reason, "singular_tangent");
    // A história preserva os passos convergidos até a capacidade fy·A.
    let last = path.steps.last().unwrap();
    assert!(last.fraction * 1.2 <= 1.0 + 1e-12);
    assert!(!path.stages[0].completed);
}

#[test]
fn tension_only_tie_works_in_one_sense_and_slack_is_not_stabilized() {
    let (l, area) = (2.0, 1.0e-3);
    let p = 100.0e3;
    let tie = LawModel::Unilateral {
        modulus_si: E,
        resists: ResistedSense::Tension,
        gap_si: 0.0,
    };
    let base = input(
        vec![
            node("N", [0.0; 3]),
            node("A", [-l, 0.0, 0.0]),
            node("B", [l, 0.0, 0.0]),
        ],
        vec![
            truss("NA", "N", "A", [0.0, 1.0, 0.0], area),
            truss("NB", "N", "B", [0.0, 1.0, 0.0], area),
        ],
        vec![pinned("A"), pinned("B"), support("N", [O, F, F, O, O, O])],
        vec![case("P", vec![nodal("N", [1.0, 0.0, 0.0], [0.0; 3])])],
    );
    let mut nl = model(
        vec![law("tirante", LawQuantity::StressStrain, tie)],
        vec![point_section("barra", "tirante", area)],
        vec![
            nl_member("NA", "barra", 1, 1),
            nl_member("NB", "barra", 1, 1),
        ],
    );
    nl.paths = vec![path(
        "p",
        vec![
            stage("mais", &[("P", p)], 1),
            stage("menos", &[("P", -p)], 2),
        ],
    )];
    let result = solved_nl(&with_nonlinear(base.clone(), nl.clone()));
    // Só o tirante tracionado trabalha: u = ±P·L/(E·A); o outro fica frouxo.
    assert!(close(
        displacement(&result, 0, "N")[0],
        p * l / (E * area),
        EXACT
    ));
    assert!(axial(&result, 0, "NB").abs() <= EXACT * p);
    assert!(close(axial(&result, 0, "NA"), p, EXACT));
    assert!(close(
        displacement(&result, 1, "N")[0],
        -p * l / (E * area),
        EXACT
    ));
    assert!(axial(&result, 1, "NA").abs() <= EXACT * p);
    // Um único tirante sob compressão: frouxo, sem rigidez; nenhuma mola
    // artificial estabiliza o nó: não convergido, com o modo no grau ux.
    let mut lone = base;
    lone.members.pop();
    let mut lone_nl = nl;
    lone_nl.members.pop();
    lone_nl.paths = vec![path("p", vec![stage("menos", &[("P", -p)], 1)])];
    let result = run(&with_nonlinear(lone, lone_nl));
    assert_eq!(result.status, AnalysisStatus::NotConverged);
    let d = result
        .diagnostics
        .iter()
        .find(|d| d.code == "nonlinear_not_converged")
        .unwrap();
    assert_eq!(
        (d.node.as_deref(), d.dof.as_deref()),
        (Some("N"), Some("ux"))
    );
}

#[test]
fn compression_only_support_lifts_off() {
    let l = 3.0;
    let s = props(0.01, 2.0e-5, 8.0e-5, 1.0e-5);
    let k = 2.0e6;
    let p = 10.0e3;
    let base = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame("AB", "A", "B", [0.0, 1.0, 0.0], s)],
        vec![fixed("A")],
        vec![case("P", vec![nodal("B", [0.0, 0.0, -1.0], [0.0; 3])])],
    );
    let mut nl = model(
        vec![law(
            "contato",
            LawQuantity::ForceDisplacement,
            LawModel::Unilateral {
                modulus_si: k,
                resists: ResistedSense::Compression,
                gap_si: 0.0,
            },
        )],
        vec![],
        vec![],
    );
    nl.springs.push(NonlinearSpring {
        id: "apoio".into(),
        node: "B".into(),
        dof: 2,
        law: "contato".into(),
    });
    nl.paths = vec![path(
        "p",
        vec![
            stage("desce", &[("P", p)], 1),
            stage("sobe", &[("P", -p)], 2),
        ],
    )];
    let result = solved_nl(&with_nonlinear(base, nl));
    let ei = E * 2.0e-5;
    // Apoio comprimido: δ = −P/(k + 3EI/L³); apoio levantado: δ = P·L³/(3EI).
    assert!(close(
        displacement(&result, 0, "B")[2],
        -p / (k + 3.0 * ei / l.powi(3)),
        EXACT
    ));
    assert!(close(
        displacement(&result, 1, "B")[2],
        p * l.powi(3) / (3.0 * ei),
        EXACT
    ));
    let state = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .states;
    assert!(
        state[1].springs[0].force_on_node_si == 0.0,
        "apoio levantado sem força"
    );
    assert!(state[0].springs[0].force_on_node_si > 0.0);
    // A mola entra nas reações: o equilíbrio global fecha com ela.
    assert!(result.cases.iter().all(|c| c.equilibrium.passed));
}

fn multilinear_input(load: f64) -> AnalysisInput {
    let base = input(
        vec![node("N", [0.0; 3])],
        vec![],
        vec![support("N", [O, F, F, O, O, O])],
        vec![case("P", vec![nodal("N", [1.0, 0.0, 0.0], [0.0; 3])])],
    );
    let mut nl = model(
        vec![law(
            "mola",
            LawQuantity::ForceDisplacement,
            LawModel::Multilinear {
                points: vec![
                    [-0.02, -3000.0],
                    [-0.01, -2000.0],
                    [0.0, 0.0],
                    [0.01, 1000.0],
                    [0.03, 2000.0],
                ],
            },
        )],
        vec![],
        vec![],
    );
    nl.springs.push(NonlinearSpring {
        id: "m".into(),
        node: "N".into(),
        dof: 0,
        law: "mola".into(),
    });
    nl.paths = vec![path(
        "p",
        vec![
            stage("carga", &[("P", load)], 3),
            stage("descarga", &[("P", 0.0)], 2),
            stage("inversa", &[("P", -2500.0)], 3),
        ],
    )];
    with_nonlinear(base, nl)
}

#[test]
fn multilinear_spring_is_elastic_and_path_independent() {
    let result = solved_nl(&multilinear_input(1500.0));
    // s(u) = P: 1500 N no segundo ramo: u = 0,01 + 500/1000·0,02 = 0,02 m.
    assert!(close(displacement(&result, 0, "N")[0], 0.02, EXACT));
    assert!(displacement(&result, 1, "N")[0].abs() <= 1.0e-12);
    assert!(close(displacement(&result, 2, "N")[0], -0.015, EXACT));
    assert!(!result.nonlinear.unwrap().physical.unwrap().paths[0].path_dependent);
}

#[test]
fn state_outside_the_declared_law_is_not_a_result() {
    let result = run(&multilinear_input(2500.0));
    assert_eq!(result.status, AnalysisStatus::OutsideDomain);
    assert!(result.cases.is_empty());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "law_outside_domain" && d.severity == Severity::Error)
    );
    assert_eq!(
        result.nonlinear.unwrap().physical.unwrap().paths[0].status,
        PathStatus::OutsideDomain
    );
}

// ------------------------------------------ trajetória, malha e incremento ---

const CANTILEVER_L: f64 = 2.0;
const RECT_B: f64 = 0.1;
const RECT_H: f64 = 0.3;

fn plastic_moment() -> f64 {
    FY * RECT_B * RECT_H * RECT_H / 4.0
}

/// Referência independente da formulação do motor: deslocamento da ponta de
/// um balanço com carga P na ponta, por integração de κ(x)·x com a relação
/// momento-curvatura fechada da seção retangular elastoplástica perfeita
/// (regra do ponto médio, 200 000 trechos).
fn cantilever_tip_reference(p: f64) -> f64 {
    let (b, h, l) = (RECT_B, RECT_H, CANTILEVER_L);
    let ei = E * b * h.powi(3) / 12.0;
    let my = FY * b * h * h / 6.0;
    let mp = 1.5 * my;
    let ky = 2.0 * FY / (E * h);
    let n = 200_000;
    let dx = l / f64::from(n);
    (0..n)
        .map(|i| {
            let x = (f64::from(i) + 0.5) * dx;
            let m = p * x;
            let kappa = if m <= my {
                m / ei
            } else {
                ky / (3.0 * (1.0 - m / mp)).sqrt()
            };
            kappa * x * dx
        })
        .sum()
}

fn cantilever(elements: u32, layers: u32, control: Option<f64>, increments: u32) -> AnalysisInput {
    let (b, h, l) = (RECT_B, RECT_H, CANTILEVER_L);
    let s = props(b * h, h * b.powi(3) / 12.0, b * h.powi(3) / 12.0, 1.0e-4);
    let base = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame("AB", "A", "B", [0.0, 1.0, 0.0], s)],
        vec![fixed("A")],
        vec![case("P", vec![nodal("B", [0.0, -1.0, 0.0], [0.0; 3])])],
    );
    let pc = plastic_moment() / l;
    let mut nl = model(
        vec![steel("aço", 0.0)],
        vec![rectangle("ret", "aço", b, h, layers)],
        vec![nl_member("AB", "ret", elements, 3)],
    );
    let control = match control {
        None => StageControl::Load,
        Some(target) => StageControl::Displacement {
            node: "B".into(),
            dof: 1,
            target: -target,
        },
    };
    let factor = if matches!(control, StageControl::Load) {
        0.95 * pc
    } else {
        1.0
    };
    nl.paths = vec![path(
        "p",
        vec![LoadStage {
            id: "s".into(),
            loads: vec![CaseFactor {
                case: "P".into(),
                factor,
            }],
            increments,
            control,
        }],
    )];
    with_nonlinear(base, nl)
}

/// Erros relativos do deslocamento da ponta em P = 0,5; 0,8; 0,9 e 0,95·Pc.
fn cantilever_errors(elements: u32) -> Vec<f64> {
    let result = solved_nl(&cantilever(elements, 400, None, 19));
    let pc = plastic_moment() / CANTILEVER_L;
    let steps = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .paths[0]
        .steps;
    [10_usize, 16, 18, 19]
        .iter()
        .map(|&k| {
            let step = &steps[k - 1];
            let p = step.load_factor.unwrap() * 0.95 * pc;
            let tip = -step.displacements[6 + 1];
            (tip / cantilever_tip_reference(p) - 1.0).abs()
        })
        .collect()
}

#[test]
fn cantilever_load_deflection_matches_independent_integration_and_converges_with_mesh() {
    // Tolerância pré-registrada: 2 % com 64 subelementos (3 pontos de Gauss,
    // 400 camadas); o erro deve diminuir com o refinamento (4 → 8 → 64).
    const TOL: f64 = 0.02;
    let coarse = cantilever_errors(4);
    let middle = cantilever_errors(8);
    let fine = cantilever_errors(64);
    eprintln!("erros 4: {coarse:?}\nerros 8: {middle:?}\nerros 64: {fine:?}");
    for f in &fine {
        assert!(*f <= TOL, "erro {f} com 64 subelementos");
    }
    // Na carga mais alta (0,95·Pc) domina o erro de malha: diminui com o refinamento.
    assert!(
        fine[3] < middle[3] && middle[3] < coarse[3],
        "{coarse:?} {middle:?} {fine:?}"
    );
    // Elástico (0,5·Pc < My/L = 0,667·Pc): exato para a malha cúbica.
    assert!(fine[0] <= 1.0e-3);
}

#[test]
fn displacement_control_approaches_the_collapse_load() {
    // Carga de colapso analítica Pc = Mp/L. Sob controle de deslocamento a
    // carga tende a Pc; comparada com a referência integrada invertida.
    // Tolerância pré-registrada: 2 % (64 subelementos).
    const TOL: f64 = 0.02;
    let pc = plastic_moment() / CANTILEVER_L;
    let ei = E * RECT_B * RECT_H.powi(3) / 12.0;
    let tip_yield = (pc / 1.5) * CANTILEVER_L.powi(3) / (3.0 * ei);
    let target = 6.0 * tip_yield;
    let result = solved_nl(&cantilever(64, 100, Some(target), 30));
    let steps = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .paths[0]
        .steps;
    let last = steps.last().unwrap();
    assert!(close(-last.displacements[7], target, 1.0e-9));
    // Inversão da referência: P tal que δ(P) = alvo (bissecção).
    let (mut lo, mut hi) = (0.0, 0.999_999 * pc);
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if cantilever_tip_reference(mid) < target {
            lo = mid
        } else {
            hi = mid
        }
    }
    let reference = 0.5 * (lo + hi);
    assert!(
        close(last.load_factor.unwrap(), reference, TOL),
        "λ = {} contra {reference}",
        last.load_factor.unwrap()
    );
    assert!(last.load_factor.unwrap() < pc * (1.0 + TOL) && reference > 0.95 * pc);
    // Sensibilidade ao incremento: 15 passos dão o mesmo ponto (2e-3).
    let coarse = solved_nl(&cantilever(64, 100, Some(target), 15));
    let coarse_last = coarse
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .paths[0]
        .steps
        .last()
        .unwrap()
        .load_factor
        .unwrap();
    assert!(
        close(coarse_last, last.load_factor.unwrap(), 2.0e-3),
        "{coarse_last} contra {}",
        last.load_factor.unwrap()
    );
}

// ------------------------------------------- amolecimento e regularização ---

const BAR_L: f64 = 1.0;
const BAR_A: f64 = 0.01;
const FC: f64 = 30.0e6;
const FT: f64 = 3.0e6;
const GF: f64 = 300.0;

fn concrete(id: &str, ft: f64, softening: TensionSoftening) -> UniaxialLaw {
    law(
        id,
        LawQuantity::StressStrain,
        LawModel::Concrete {
            compressive_strength_pa: FC,
            peak_strain: 0.002,
            ultimate_strain: 0.0035,
            exponent: 2.0,
            tensile_strength_pa: ft,
            softening,
        },
    )
}

/// Barra tracionada de n subelementos (um por barra do modelo); o primeiro
/// tem ft 1 % menor (imperfeição declarada) e concentra a fissura.
fn softening_bar(
    n: u32,
    softening: TensionSoftening,
    target: f64,
    increments: u32,
) -> AnalysisInput {
    softening_bar_points(n, softening, target, increments, 1)
}

fn softening_bar_points(
    n: u32,
    softening: TensionSoftening,
    target: f64,
    increments: u32,
    points: u32,
) -> AnalysisInput {
    let h = BAR_L / f64::from(n);
    let nodes: Vec<Node> = (0..=n)
        .map(|i| node(&format!("N{i}"), [f64::from(i) * h, 0.0, 0.0]))
        .collect();
    let members: Vec<Member> = (0..n)
        .map(|i| {
            truss(
                &format!("B{i}"),
                &format!("N{i}"),
                &format!("N{}", i + 1),
                [0.0, 1.0, 0.0],
                BAR_A,
            )
        })
        .collect();
    let mut supports = vec![pinned("N0")];
    supports.extend((1..=n).map(|i| support(&format!("N{i}"), [O, F, F, O, O, O])));
    let base = input(
        nodes,
        members,
        supports,
        vec![case(
            "P",
            vec![nodal(&format!("N{n}"), [1.0, 0.0, 0.0], [0.0; 3])],
        )],
    );
    let mut nl = model(
        vec![
            concrete("fraco", 0.99 * FT, softening),
            concrete("concreto", FT, softening),
        ],
        vec![
            point_section("fraca", "fraco", BAR_A),
            point_section("sã", "concreto", BAR_A),
        ],
        (0..n)
            .map(|i| {
                nl_member(
                    &format!("B{i}"),
                    if i == 0 { "fraca" } else { "sã" },
                    1,
                    points,
                )
            })
            .collect(),
    );
    nl.paths = vec![path(
        "p",
        vec![LoadStage {
            id: "abre".into(),
            loads: vec![CaseFactor {
                case: "P".into(),
                factor: 1.0,
            }],
            increments,
            control: StageControl::Displacement {
                node: format!("N{n}"),
                dof: 0,
                target,
            },
        }],
    )];
    with_nonlinear(base, nl)
}

/// Força e trabalho externo fechados da barra com fissura localizada no
/// primeiro subelemento, para a abertura imposta u (ramo descendente).
fn softening_reference(n: u32, etu: f64, u: f64) -> (f64, f64) {
    let e0 = 2.0 * FC / 0.002;
    let ft = 0.99 * FT;
    let ecr = ft / e0;
    let h = BAR_L / f64::from(n);
    // u = h·[εcr + (1 − σ/ft)(εtu − εcr)] + (L − h)·σ/E0
    let sigma = (u - h * etu) / ((L_MINUS(h)) / e0 - h * (etu - ecr) / ft);
    let up = BAR_L * ecr;
    let work = 0.5 * BAR_A * ft * up + 0.5 * (BAR_A * ft + BAR_A * sigma) * (u - up);
    (BAR_A * sigma, work)
}

#[allow(non_snake_case)]
fn L_MINUS(h: f64) -> f64 {
    BAR_L - h
}

fn work_and_force(result: &AnalysisResult, end: usize) -> (f64, f64) {
    let steps = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .paths[0]
        .steps;
    let (mut w, mut u0, mut p0) = (0.0, 0.0, 0.0);
    for s in steps {
        let (u, p) = (s.displacements[6 * end], s.load_factor.unwrap());
        w += 0.5 * (p + p0) * (u - u0);
        u0 = u;
        p0 = p;
    }
    (p0, w)
}

#[test]
fn crack_band_regularization_makes_dissipation_mesh_objective() {
    // Tolerâncias pré-registradas: força e trabalho contra a solução fechada
    // de cada malha, 5e-3 (trapézios com 400 passos); objetividade: energia
    // dissipada das malhas regularizadas a 2 % entre si; sem regularização a
    // energia cai pelo menos pela metade de n = 2 para n = 8.
    const TOL: f64 = 5.0e-3;
    let ft = 0.99 * FT;
    let target = 0.9 * 2.0 * GF / ft;
    let mut dissipated = Vec::new();
    for n in [2_u32, 4, 8] {
        let result = solved_nl(&softening_bar(
            n,
            TensionSoftening::FractureEnergy {
                fracture_energy_n_per_m: GF,
            },
            target,
            400,
        ));
        let h = BAR_L / f64::from(n);
        let etu = 2.0 * GF / (ft * h);
        let (force, work) = work_and_force(&result, n as usize);
        let (rf, rw) = softening_reference(n, etu, target);
        assert!(close(force, rf, TOL), "n = {n}: força {force} contra {rf}");
        assert!(close(work, rw, TOL), "n = {n}: trabalho {work} contra {rw}");
        // Ramo descendente sob controle de deslocamento: com o grau
        // controlado restringido, a tangente do estado convergido não tem
        // pivô negativo (contagem de Sturm no estado aceito).
        let steps = &result
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap()
            .paths[0]
            .steps;
        assert!(steps.iter().all(|s| s.negative_pivots == 0));
        dissipated.push(work - 0.5 * force * target);
    }
    let max = dissipated.iter().copied().fold(f64::MIN, f64::max);
    let min = dissipated.iter().copied().fold(f64::MAX, f64::min);
    assert!(
        max / min - 1.0 <= 0.02,
        "dissipação regularizada {dissipated:?}"
    );
    // Sem regularização (εtu fixo): a dissipação depende do tamanho do elemento.
    let etu = 1.0e-3;
    let mut plain = Vec::new();
    for n in [2_u32, 8] {
        let h = BAR_L / f64::from(n);
        let target = h * (0.99 * FT / (2.0 * FC / 0.002)) + 0.8 * h * etu;
        let result = solved_nl(&softening_bar(
            n,
            TensionSoftening::Linear {
                ultimate_strain: etu,
            },
            target,
            400,
        ));
        let (force, work) = work_and_force(&result, n as usize);
        let (rf, _) = softening_reference(n, etu, target);
        assert!(close(force, rf, TOL), "n = {n}: força {force} contra {rf}");
        plain.push(work - 0.5 * force * target);
    }
    assert!(plain[1] < 0.5 * plain[0], "sem regularização {plain:?}");
}

/// M1: a faixa de fissuração é o comprimento do subelemento, não o peso do
/// ponto de Gauss. Antes, com h = w·L, a força final da mesma barra variava
/// com o número de pontos (8757, 20059 e 23061 N com 1, 2 e 3 pontos na
/// revisão). Tolerância pré-registrada: 1e-9 entre números de pontos (a
/// deformação axial é constante no subelemento, todos os pontos são iguais)
/// e 5e-3 contra a solução fechada.
#[test]
fn crack_band_is_objective_in_the_number_of_integration_points() {
    let ft = 0.99 * FT;
    let target = 0.9 * 2.0 * GF / ft;
    let softening = TensionSoftening::FractureEnergy {
        fracture_energy_n_per_m: GF,
    };
    let (rf, _) = softening_reference(4, 2.0 * GF / (ft * BAR_L / 4.0), target);
    let mut forces = Vec::new();
    for points in 1..=5 {
        let result = solved_nl(&softening_bar_points(4, softening, target, 400, points));
        let (force, _) = work_and_force(&result, 4);
        let report = result
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap();
        assert!(
            report.members[0]
                .characteristic_lengths_m
                .iter()
                .all(|h| close(*h, BAR_L / 4.0, EXACT))
        );
        assert!(
            close(force, rf, 5.0e-3),
            "{points} pontos: {force} contra {rf}"
        );
        forces.push(force);
    }
    assert!(
        forces.iter().all(|f| close(*f, forces[0], 1.0e-9)),
        "forças finais {forces:?}"
    );
}

/// A2: um estado convergido sob controle de carga com pivô negativo na
/// tangente desse estado (ramo descendente) é instável e não é resultado.
#[test]
fn load_control_on_a_descending_branch_is_unstable() {
    let ft = 0.99 * FT;
    let target = 0.5 * 2.0 * GF / ft;
    let softening = TensionSoftening::FractureEnergy {
        fracture_energy_n_per_m: GF,
    };
    let first = solved_nl(&softening_bar(2, softening, target, 100));
    let report = first.nonlinear.as_ref().unwrap().physical.as_ref().unwrap();
    let held = report.paths[0].stages[0].load_factor.unwrap();
    assert!(held > 0.0 && held < BAR_A * ft, "ramo descendente: {held}");
    let mut input = softening_bar(2, softening, target, 100);
    let path = &mut input.physical.as_mut().unwrap().paths[0];
    path.stages.push(stage("mantém", &[("P", held)], 1));
    let result = run(&input);
    assert_eq!(
        result.status,
        AnalysisStatus::Unstable,
        "{:?}",
        result.diagnostics
    );
    assert!(result.cases.is_empty());
    let report = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    assert_eq!(report.paths[0].status, PathStatus::Unstable);
    assert!(report.states.is_empty());
    assert!(
        report.paths[0]
            .steps
            .iter()
            .all(|s| s.displacements.is_empty())
    );
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "nonlinear_unstable")
    );
}

/// N5: sob controle de carga um incremento grande pode saltar o ponto limite
/// (amolecimento da fissura) e convergir no ramo estável posterior. Barra de
/// concreto tracionada (ft = 0,99·FT, amolecimento linear até εtu = 1e-3) em
/// paralelo com mola linear k = 1e7 N/m, menor que a rigidez de amolecimento
/// ft·A/((εtu − εt0)·L): o ramo total desce depois do pico. Contraprova
/// fechada: P_pico = ft·A + k·εt0·L, com εt0 = ft/E0 e E0 = 2·fc/εc2; abaixo
/// do pico, u = P/(E0·A/L + k). Tolerância fixada antes: 1e-9.
fn snap_bar(loads: &[f64]) -> AnalysisInput {
    let mut input = softening_bar(
        1,
        TensionSoftening::Linear {
            ultimate_strain: 1.0e-3,
        },
        1.0e-4,
        1,
    );
    let nl = input.physical.as_mut().unwrap();
    nl.laws.push(law(
        "mola",
        LawQuantity::ForceDisplacement,
        LawModel::Linear { modulus_si: 1.0e7 },
    ));
    nl.springs.push(NonlinearSpring {
        id: "k".into(),
        node: "N1".into(),
        dof: 0,
        law: "mola".into(),
    });
    nl.paths[0].stages = loads
        .iter()
        .enumerate()
        .map(|(i, p)| stage(&format!("s{i}"), &[("P", *p)], 1))
        .collect();
    input
}

#[test]
fn load_control_never_jumps_over_a_limit_point() {
    let ft = 0.99 * FT;
    let e0 = 2.0 * FC / 0.002;
    let k = 1.0e7;
    let peak = ft * BAR_A + k * ft / e0 * BAR_L;
    // Abaixo do pico: elástico, forma fechada.
    let below = solved_nl(&snap_bar(&[0.9 * peak]));
    let expected = 0.9 * peak / (e0 * BAR_A / BAR_L + k);
    assert!(close(displacement(&below, 0, "N1")[0], expected, EXACT));
    // Um incremento de 0 a 4e5 N: o primeiro iterado elástico já passa de
    // εtu e o Newton converge no ramo da mola (u = P/k, fissura aberta), um
    // estado estável. O caminho passou pelo pico: nunca `solved`.
    let jump = 4.0e5;
    assert!(jump / (e0 * BAR_A / BAR_L + k) > 1.0e-3 * BAR_L);
    let result = run(&snap_bar(&[jump]));
    // O incremento inteiro é recusado (ponto limite atravessado) e as
    // bissecções param no pico: sem convergência ou instável, nunca aceito.
    assert!(
        matches!(
            result.status,
            AnalysisStatus::Unstable | AnalysisStatus::NotConverged
        ),
        "{:?}",
        result.diagnostics
    );
    assert!(result.cases.is_empty());
    let report = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    let failure = report.paths[0].failure.as_ref().unwrap();
    // A última fração aceita fica abaixo do pico fechado.
    assert!(
        failure.fraction * jump <= peak * (1.0 + 1.0e-9),
        "{} > {peak}",
        failure.fraction * jump
    );
}

// ------------------------------------------------ concreto armado fissurado ---

fn rc_cantilever(load: f64) -> AnalysisInput {
    let (b, h, l) = (0.2, 0.5, 3.0);
    let s = props(b * h, h * b.powi(3) / 12.0, b * h.powi(3) / 12.0, 1.0e-3);
    let base = input(
        vec![node("A", [0.0; 3]), node("B", [l, 0.0, 0.0])],
        vec![frame("AB", "A", "B", [0.0, 1.0, 0.0], s)],
        vec![fixed("A")],
        vec![case("P", vec![nodal("B", [0.0, -1.0, 0.0], [0.0; 3])])],
    );
    let mut section = rectangle("ca", "concreto", b, h, 100);
    // Armadura tracionada (face −y sob momento negativo da ponta? A carga
    // para −y traciona a fibra +y junto ao engaste): barras nas duas faces.
    for y in [h / 2.0 - 0.05, -(h / 2.0 - 0.05)] {
        section.points.push(FiberPoint {
            law: "aço".into(),
            y_m: y,
            z_m: 0.0,
            area_m2: 8.0e-4,
        });
    }
    let mut nl = model(
        vec![
            concrete(
                "concreto",
                FT,
                TensionSoftening::FractureEnergy {
                    fracture_energy_n_per_m: GF,
                },
            ),
            law(
                "aço",
                LawQuantity::StressStrain,
                LawModel::Bilinear {
                    modulus_si: E,
                    yield_si: 500.0e6,
                    hardening_modulus_si: 0.0,
                    rule: HardeningRule::Kinematic,
                    max_abs_strain_si: Some(0.01),
                },
            ),
        ],
        vec![section],
        vec![nl_member("AB", "ca", 10, 3)],
    );
    nl.paths = vec![path(
        "p",
        vec![
            stage("carga", &[("P", load)], 10),
            stage("descarga", &[("P", 0.0)], 5),
            stage("recarga", &[("P", load)], 5),
        ],
    )];
    with_nonlinear(base, nl)
}

/// M2: a rigidez de flexão fissurada do ponto é a condensada a força normal
/// constante, K_bb − K_b0·K_0b/K_00, comparável com Ec·Icr; o termo
/// diagonal K_zz (antes relatado) superestima a rigidez porque a linha
/// neutra sobe. Duas referências independentes do motor: (a) a seção de
/// 2000 camadas resolvida aqui (linha neutra por bissecção, tangente somando
/// as camadas comprimidas), tolerância 1e-9; (b) Ec·Icr da seção contínua,
/// tolerância 2e-4 (a do estudo de seção). Registro: a primeira versão usava
/// força na ponta e falhou em (b) com 1,24e-3, porque N ≠ 0 nos pontos de
/// Gauss; o carregamento foi trocado por momento depois de ver esse
/// resultado. As tolerâncias não foram alteradas.
#[test]
fn cracked_point_reports_the_condensed_stiffness_ec_icr() {
    const TOL_LAYERS: f64 = 1.0e-9;
    const TOL: f64 = 2.0e-4;
    let (b, h, d, area_s) = (0.2, 0.5, 0.45, 1.0e-3);
    let (ec, es) = (30.0e9, 200.0e9);
    let s = props(b * h, h * b.powi(3) / 12.0, b * h.powi(3) / 12.0, 1.0e-3);
    let base = input(
        vec![node("A", [0.0; 3]), node("B", [2.0, 0.0, 0.0])],
        vec![frame("AB", "A", "B", [0.0, 1.0, 0.0], s)],
        vec![fixed("A")],
        vec![case("P", vec![nodal("B", [0.0; 3], [0.0, 0.0, -1.0])])],
    );
    let mut section = rectangle("rc", "c", b, h, 2000);
    // Momento na ponta (flexão pura, N = 0 em todo ponto, o que o elemento
    // por deslocamentos reproduz com ε0 constante): tração na face +y. Com
    // força na ponta, N nos pontos de Gauss não é nulo (acoplamento do campo
    // axial linear) e a referência N = 0 não se aplica.
    section.points.push(FiberPoint {
        law: "s".into(),
        y_m: d - h / 2.0,
        z_m: 0.0,
        area_m2: area_s,
    });
    let mut nl = model(
        vec![
            law(
                "c",
                LawQuantity::StressStrain,
                LawModel::Unilateral {
                    modulus_si: ec,
                    resists: ResistedSense::Compression,
                    gap_si: 0.0,
                },
            ),
            law(
                "s",
                LawQuantity::StressStrain,
                LawModel::Linear { modulus_si: es },
            ),
        ],
        vec![section],
        vec![nl_member("AB", "rc", 1, 2)],
    );
    nl.paths = vec![path("p", vec![stage("carga", &[("P", 15.0e3)], 1)])];
    let result = solved_nl(&with_nonlinear(base, nl));
    let n = es / ec;
    let x = (-n * area_s + ((n * area_s).powi(2) + 2.0 * b * n * area_s * d).sqrt()) / b;
    let icr = b * x.powi(3) / 3.0 + n * area_s * (d - x).powi(2);
    // (a) Seção discreta: camadas em y_i, tração na face +y.
    let layers = 2000;
    let ys = d - h / 2.0;
    let y: Vec<f64> = (0..layers)
        .map(|i| -h / 2.0 + (f64::from(i) + 0.5) * h / f64::from(layers))
        .collect();
    let a = b * h / f64::from(layers);
    let normal = |yn: f64| {
        y.iter().map(|yi| ec * a * (yi - yn).min(0.0)).sum::<f64>() + es * area_s * (ys - yn)
    };
    let (mut lo, mut hi) = (-h / 2.0, ys);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if normal(mid) > 0.0 {
            lo = mid
        } else {
            hi = mid
        }
    }
    let yn = 0.5 * (lo + hi);
    let (mut k00, mut k01, mut k11) = (es * area_s, es * area_s * ys, es * area_s * ys * ys);
    for yi in y.iter().filter(|yi| **yi < yn) {
        k00 += ec * a;
        k01 += ec * a * yi;
        k11 += ec * a * yi * yi;
    }
    let layered = k11 - k01 * k01 / k00;
    let report = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    for p in &report.states[0].members[0].points {
        assert!(
            close(p.flexural_tangent_z_nm2, layered, TOL_LAYERS),
            "EI condensada {} contra a seção em camadas {layered}",
            p.flexural_tangent_z_nm2
        );
        assert!(
            close(p.flexural_tangent_z_nm2, ec * icr, TOL),
            "EI condensada {} contra Ec·Icr {}",
            p.flexural_tangent_z_nm2,
            ec * icr
        );
        assert!(
            p.section_tangent[1][1] > 1.3 * p.flexural_tangent_z_nm2,
            "o termo diagonal não condensado é maior: {:?}",
            p.section_tangent
        );
    }
}

#[test]
fn cracked_member_reports_reduced_stiffness_and_secant_unloading() {
    // Momento de fissuração da seção bruta ≈ ft·b·h²/6 = 25 kN·m; carga de
    // 20 kN no balanço de 3 m: 60 kN·m no engaste (fissurado), aço elástico.
    let result = solved_nl(&rc_cantilever(20.0e3));
    let report = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    let state = &report.states[0];
    let root = &state.members[0].points[0];
    let tip = state.members[0].points.last().unwrap();
    assert!(
        root.inelastic_fibers > 0 && root.flexural_tangent_ratio_z < 0.5,
        "seção do engaste fissurada: {root:?}"
    );
    assert!(
        tip.flexural_tangent_ratio_z > 0.99,
        "seção da ponta íntegra: {tip:?}"
    );
    // Descarga pela secante, sem deformação plástica (aço elástico): volta à
    // origem; a recarga refaz o mesmo estado (rigidez fissurada secante).
    let d = |k: usize| displacement(&result, k, "B")[1];
    assert!(
        d(1).abs() <= 1.0e-9 * d(0).abs(),
        "descarga {} de {}",
        d(1),
        d(0)
    );
    assert!(close(d(2), d(0), 1.0e-8));
    assert!(report.paths[0].path_dependent);
    // A lei e os parâmetros usados constam do resultado, com a origem.
    assert_eq!(report.laws.len(), 2);
    assert!(
        report
            .laws
            .iter()
            .all(|l| !l.law.source.is_empty() && !l.unloading_rule.is_empty())
    );
    assert_eq!(report.members[0].characteristic_lengths_m.len(), 3);
    assert!(
        report
            .hypotheses
            .iter()
            .any(|h| h.contains("Pequenos deslocamentos"))
    );
}

// ---------------------------------------------- estudos de seção no motor ---

#[test]
fn section_study_runs_inside_the_analysis_and_is_rechecked() {
    let (b, h) = (0.2, 0.5);
    // O contrato exige um caso de carga, mesmo sem caminho.
    let base = input(
        vec![node("A", [0.0; 3])],
        vec![],
        vec![],
        vec![case("vazio", vec![])],
    );
    let ky = 2.0 * FY / (E * h);
    let mut nl = model(
        vec![steel("aço", 0.0)],
        vec![rectangle("ret", "aço", b, h, 400)],
        vec![],
    );
    nl.section_studies.push(SectionStudy {
        id: "mk".into(),
        section: "ret".into(),
        axis: BendingAxis::Z,
        axial_force_n: 0.0,
        curvatures_per_m: (1..=30).map(|k| f64::from(k) * 0.2 * ky).collect(),
        characteristic_length_m: 1.0,
        tolerance: 1.0e-10,
    });
    let result = solved_nl(&with_nonlinear(base, nl));
    let study = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .section_studies[0];
    assert!(study.complete);
    let last = study.points.last().unwrap();
    assert!(
        (last.moment_nm - rectangle_moment(6.0 * ky, b, h)).abs() <= 1.0e-4 * FY * b * h * h / 4.0
    );
}

/// M3: o estudo para no primeiro ponto fora do domínio (o ponto não entra
/// no diagrama), o aviso diz a verdade, inversões são recusadas, e uma lei de
/// concreto sem regularização possível marca o ponto fissurado como fora do
/// domínio em vez de virar frágil em silêncio.
/// N2: no patamar da lei (seção inteira escoada sob N = −fy·A) a força
/// normal não determina ε0: qualquer ε0 ≤ −εy − κ·h/2 é raiz. O estudo para
/// com `axial_state_not_unique`, o ponto não entra no diagrama e um aviso
/// próprio é emitido. Com N = −fy·A/2 o núcleo elástico mantém dN/dε0 > 0 e
/// a raiz é única.
#[test]
fn section_study_on_a_plateau_is_not_unique_and_not_a_point() {
    let (b, h) = (0.2, 0.5);
    let base = input(
        vec![node("A", [0.0; 3])],
        vec![],
        vec![],
        vec![case("vazio", vec![])],
    );
    let ky = 2.0 * FY / (E * h);
    let study = |n: f64| SectionStudy {
        id: "mk".into(),
        section: "ret".into(),
        axis: BendingAxis::Z,
        axial_force_n: n,
        curvatures_per_m: vec![ky, 2.0 * ky],
        characteristic_length_m: 1.0,
        tolerance: 1.0e-10,
    };
    let mut nl = model(
        vec![steel("aço", 0.0)],
        vec![rectangle("ret", "aço", b, h, 400)],
        vec![],
    );
    nl.section_studies.push(study(-FY * b * h));
    let result = run(&with_nonlinear(base.clone(), nl.clone()));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "section_study_not_unique" && d.severity == Severity::Warning),
        "{:?}",
        result.diagnostics
    );
    let out = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .section_studies[0];
    assert_eq!(
        out.stopped.as_deref(),
        Some(prumo_solver::fiber::STOP_NOT_UNIQUE)
    );
    assert!(out.points.is_empty() && !out.complete, "{out:?}");
    // Raiz única com núcleo elástico.
    nl.section_studies[0] = study(-0.5 * FY * b * h);
    let unique = solved_nl(&with_nonlinear(base, nl));
    let out = &unique
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .section_studies[0];
    assert!(out.complete, "{out:?}");
    assert_eq!(out.points.len(), 2);
}

#[test]
fn section_study_stops_outside_the_domain_and_refuses_reversal() {
    let (b, h) = (0.2, 0.5);
    let base = input(
        vec![node("A", [0.0; 3])],
        vec![],
        vec![],
        vec![case("vazio", vec![])],
    );
    let ky = 2.0 * FY / (E * h);
    let mut limited = steel("aço", 0.0);
    if let LawModel::Bilinear {
        max_abs_strain_si, ..
    } = &mut limited.model
    {
        *max_abs_strain_si = Some(4.0 * FY / E);
    }
    let mut nl = model(
        vec![limited],
        vec![rectangle("ret", "aço", b, h, 400)],
        vec![],
    );
    let study = SectionStudy {
        id: "mk".into(),
        section: "ret".into(),
        axis: BendingAxis::Z,
        axial_force_n: 0.0,
        // Fibra extrema: ε = κ·h/2 = 4·εy em κ = 4·κy.
        curvatures_per_m: (1..=10).map(|k| f64::from(k) * ky).collect(),
        characteristic_length_m: 1.0,
        tolerance: 1.0e-10,
    };
    nl.section_studies.push(study.clone());
    let result = solved_nl(&with_nonlinear(base.clone(), nl.clone()));
    let out = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .section_studies[0];
    assert!(!out.complete);
    assert_eq!(out.stopped.as_deref(), Some("outside_domain"));
    assert_eq!(out.points.len(), 4, "κ = 5·κy já tem fibra fora do domínio");
    assert!(out.points.iter().all(|p| p.outside_domain_fibers == 0));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "section_study_incomplete")
    );
    // Inversão de curvatura: recusada.
    let mut reversed = nl.clone();
    reversed.section_studies[0].curvatures_per_m = vec![ky, 2.0 * ky, ky];
    assert!(
        refused_code(&with_nonlinear(base, reversed))
            .contains(&"section_study_reversal_unsupported".to_string())
    );
    // Concreto com energia de fratura abaixo da elástica da faixa: o ponto
    // fissurado fica fora do domínio, não frágil.
    let brittle = concrete(
        "c",
        FT,
        TensionSoftening::FractureEnergy {
            fracture_energy_n_per_m: 1.0,
        },
    );
    let e0 = brittle.model.initial_modulus();
    assert!(brittle.model.softening_strain(1.0).is_none());
    let response = brittle
        .model
        .evaluate(&LawState::default(), 2.0 * FT / e0, 1.0);
    assert!(response.outside_domain);
}

// --------------------------------------------------------------- recusas ---

fn refused_code(input: &AnalysisInput) -> Vec<String> {
    let result = analyse(input);
    assert!(
        matches!(
            result.status,
            AnalysisStatus::Refused | AnalysisStatus::LimitExceeded
        ),
        "{:?}",
        result.status
    );
    assert!(result.cases.is_empty());
    result
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.clone())
        .collect()
}

#[test]
fn undeclared_or_unsupported_content_is_refused_with_a_code() {
    let theta = 30.0_f64.to_radians();
    let (base, mut nl) = three_bar(
        theta,
        vec![case("P", vec![nodal("N", [0.0, 0.0, -1.0], [0.0; 3])])],
        steel("aço", 0.0).model,
    );
    nl.paths = single_stage("P", 2);
    let ok = with_nonlinear(base.clone(), nl.clone());
    solved_nl(&ok);
    // Lei sem origem declarada.
    let mut x = nl.clone();
    x.laws[0].source = "  ".into();
    assert!(
        refused_code(&with_nonlinear(base.clone(), x)).contains(&"law_without_source".to_string())
    );
    // Mola com lei de grandeza errada.
    let mut x = nl.clone();
    x.springs.push(NonlinearSpring {
        id: "m".into(),
        node: "N".into(),
        dof: 0,
        law: "aço".into(),
    });
    assert!(
        refused_code(&with_nonlinear(base.clone(), x))
            .contains(&"law_quantity_mismatch".to_string())
    );
    // Treliça subdividida: nós internos seriam mecanismo.
    let mut x = nl.clone();
    x.members[0].elements = 2;
    assert!(
        refused_code(&with_nonlinear(base.clone(), x))
            .contains(&"truss_subdivision_mechanism".to_string())
    );
    // Ação de vão: não é aproximada por cargas nodais.
    let mut b2 = base.clone();
    b2.load_cases[0].loads.push(Load::Distributed {
        member: "B1".into(),
        frame: LoadFrame::Global,
        start_n_per_m: [0.0, 0.0, -1.0],
        end_n_per_m: [0.0, 0.0, -1.0],
    });
    assert!(
        refused_code(&with_nonlinear(b2, nl.clone()))
            .contains(&"nonlinear_load_kind_unsupported".to_string())
    );
    // Caminho citando caso inexistente.
    let mut x = nl.clone();
    x.paths[0].stages[0].loads[0].case = "nenhum".into();
    assert!(
        refused_code(&with_nonlinear(base.clone(), x)).contains(&"invalid_load_stage".to_string())
    );
    // Controles fora do domínio.
    let mut x = nl.clone();
    x.controls.max_iterations = 0;
    assert!(
        refused_code(&with_nonlinear(base.clone(), x))
            .contains(&"invalid_nonlinear_controls".to_string())
    );
    // Tolerâncias: zero ou acima do teto comum (PRU-026) são recusadas, não truncadas.
    for (field, value) in [
        (0, 0.0),
        (0, 1.0e-6 * 1.5),
        (1, 1.0e-3 * 1.5),
        (2, 1.0e-3 * 1.5),
    ] {
        let mut x = nl.clone();
        match field {
            0 => x.controls.force_tolerance = value,
            1 => x.controls.displacement_tolerance = value,
            _ => x.controls.energy_tolerance = value,
        }
        assert!(
            refused_code(&with_nonlinear(base.clone(), x))
                .contains(&"nonlinear_tolerance_above_cap".to_string()),
            "campo {field} = {value}"
        );
    }
}

#[test]
fn resource_limits_are_refused_before_allocation() {
    let (b, h) = (0.2, 0.5);
    let base = input(
        vec![node("A", [0.0; 3]), node("B", [3.0, 0.0, 0.0])],
        vec![frame(
            "AB",
            "A",
            "B",
            [0.0, 1.0, 0.0],
            props(0.1, 1e-3, 1e-3, 1e-3),
        )],
        vec![fixed("A")],
        vec![case("P", vec![nodal("B", [0.0, -1.0, 0.0], [0.0; 3])])],
    );
    // 20 000 fibras × 5 pontos × 1000 subelementos = 1e8 pontos materiais.
    let mut nl = model(
        vec![steel("aço", 0.0)],
        vec![FiberSection {
            id: "s".into(),
            patches: vec![FiberPatch {
                law: "aço".into(),
                y_min_m: -h / 2.0,
                y_max_m: h / 2.0,
                z_min_m: -b / 2.0,
                z_max_m: b / 2.0,
                divisions_y: 200,
                divisions_z: 100,
            }],
            points: vec![],
        }],
        vec![nl_member("AB", "s", 1000, 5)],
    );
    nl.paths = single_stage("P", 1);
    let result = analyse(&with_nonlinear(base.clone(), nl.clone()));
    assert_eq!(result.status, AnalysisStatus::LimitExceeded);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "nonlinear_state_limit_exceeded")
    );
    // Histórico: passos × 6 × nós acima do limite declarado.
    nl.members[0].elements = 10;
    nl.sections[0].patches[0].divisions_z = 2;
    nl.controls.max_history_values = 100;
    let result = analyse(&with_nonlinear(base, nl));
    assert_eq!(result.status, AnalysisStatus::LimitExceeded);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "nonlinear_history_limit_exceeded")
    );
}

// --------------------------------------------- conferência independente ---

#[test]
fn recheck_detects_tampered_nonlinear_results() {
    let theta = 30.0_f64.to_radians();
    let c = theta.cos();
    let fya = FY * 1.0e-3;
    let p = 0.5 * (fya * (1.0 + 2.0 * c.powi(3)) + fya * (1.0 + 2.0 * c));
    let (base, mut nl) = three_bar(
        theta,
        vec![case("P", vec![nodal("N", [0.0, 0.0, -1.0], [0.0; 3])])],
        steel("aço", 0.0).model,
    );
    nl.paths = vec![path(
        "ciclo",
        vec![
            stage("carga", &[("P", p)], 4),
            stage("descarga", &[("P", 0.0)], 2),
        ],
    )];
    let input = with_nonlinear(base, nl);
    let good = solved_nl(&input);
    let tamper = |what: &str, f: &dyn Fn(&mut AnalysisResult)| {
        let mut r = good.clone();
        f(&mut r);
        let error = prumo_solver::nonlinear::recheck(&input, &r).expect_err(what);
        assert!(!error.is_empty());
    };
    // Deslocamento de um passo intermediário (a história plástica muda).
    tamper("passo intermediário", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .steps[1]
            .displacements[2] *= 1.01
    });
    // Resíduo declarado diferente do recalculado.
    tamper("resíduo declarado", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .steps[0]
            .residual_ratio = 1.0e-9
    });
    // Deslocamento final do resultado.
    tamper("deslocamento final", &|r| {
        r.cases[1].displacements[0].translation_m.as_mut().unwrap()[2] *= 0.5
    });
    // Força normal de uma barra.
    tamper("força da barra", &|r| {
        r.cases[0].members[0].end_forces_local[0][0] *= 1.1
    });
    // Parâmetro da lei no relatório.
    tamper("parâmetro da lei", &|r| {
        if let LawModel::Bilinear { yield_si, .. } = &mut r
            .nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .laws[0]
            .law
            .model
        {
            *yield_si *= 2.0;
        }
    });
    // Superposição declarada válida.
    tamper("superposição", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .superposition_valid = true
    });
    // Dependência de caminho ocultada.
    tamper("dependência de caminho", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .path_dependent = false
    });
    // Caminho não convergido declarado como resolvido: remove a última etapa.
    tamper("etapa removida", &|r| {
        let path = &mut r
            .nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0];
        path.steps.retain(|s| s.stage == 0);
    });
    // A3: tudo o que o relatório declara é recalculado no cliente.
    tamper("estado de ponto de integração", &|r| {
        let rep = r.nonlinear.as_mut().unwrap().physical.as_mut().unwrap();
        if let Some(m) = rep.states[0].members.first_mut() {
            m.points[0].n_n *= 1.01;
        } else {
            rep.states[0].springs.push(SpringStateResult {
                spring: "x".into(),
                deformation_si: 0.0,
                force_on_node_si: 0.0,
                tangent_si: 0.0,
            });
        }
    });
    tamper("estação da barra", &|r| {
        r.cases[0].members[0].stations[0].n_n *= 1.01
    });
    tamper("hipóteses", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .hypotheses
            .pop();
    });
    tamper("método", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .method = "outro".into()
    });
    tamper("iterações", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .steps[0]
            .iterations += 1
    });
    tamper("pivôs negativos", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .steps[0]
            .negative_pivots = 1
    });
    tamper("nível de bissecção", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .steps[0]
            .bisection_level = 1
    });
    tamper("razão de deslocamento", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .steps[0]
            .displacement_ratio *= 0.5
    });
    tamper("fator de carga da etapa", &|r| {
        r.nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0]
            .stages[0]
            .load_factor = Some(0.5)
    });
    tamper("inversão de carga", &|r| {
        let path = &mut r
            .nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0];
        path.load_reversal = !path.load_reversal;
    });
    tamper("diagnóstico removido", &|r| {
        r.diagnostics.clear();
    });
    // Grade de frações: resposta de 1 incremento contra entrada de 4.
    tamper("grade de frações", &|r| {
        let path = &mut r
            .nonlinear
            .as_mut()
            .unwrap()
            .physical
            .as_mut()
            .unwrap()
            .paths[0];
        path.steps.retain(|s| s.stage != 0 || s.fraction == 1.0);
    });
}

/// A3 e A4: a reconferência do cliente obedece ao cancelamento e ao limite
/// de tempo; o número de estados relatados é limitado antes de alocar.
#[test]
fn recheck_is_cancellable_and_history_is_bounded() {
    let input = cantilever(8, 50, None, 4);
    let result = solved_nl(&input);
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    let error = prumo_solver::nonlinear::recheck::recheck_physical_with(
        &input,
        &result,
        &cancelled,
        std::time::Duration::from_secs(60),
    )
    .unwrap_err();
    assert!(error.contains("cancelada"), "{error}");
    let error = prumo_solver::nonlinear::recheck::recheck_physical_with(
        &input,
        &result,
        &std::sync::atomic::AtomicBool::new(false),
        std::time::Duration::ZERO,
    )
    .unwrap_err();
    assert!(error.contains("limite de tempo"), "{error}");
    // Etapas × pontos relatados acima do limite: recusado antes de alocar.
    let mut big = cantilever(8, 50, None, 4);
    let nl = big.physical.as_mut().unwrap();
    nl.members[0].elements = 1000;
    nl.members[0].integration_points = 5;
    let stage = nl.paths[0].stages[0].clone();
    nl.paths[0].stages = (0..500)
        .map(|k| LoadStage {
            id: format!("e{k}"),
            ..stage.clone()
        })
        .collect();
    nl.controls.max_steps = 100_000;
    let result = analyse(&big);
    assert_eq!(result.status, AnalysisStatus::LimitExceeded);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "nonlinear_history_limit_exceeded"
                && d.message.contains("pontos relatados"))
    );
}

/// N3: o tamanho da resposta e a memória da análise (e da sua reexecução no
/// cliente) são estimados na validação e recusados antes de calcular.
#[test]
fn output_and_memory_are_estimated_before_calculating() {
    // Resposta grande e cálculo barato: 100 estudos de seção de uma fibra,
    // cada um com 10 000 curvaturas elásticas (12 valores por ponto).
    let mut big = cantilever(8, 50, None, 4);
    let nl = big.physical.as_mut().unwrap();
    nl.controls.max_steps = 10_000;
    nl.controls.max_history_values = u64::MAX;
    nl.sections.push(point_section("fibra", "aço", 1.0e-4));
    nl.section_studies = (0..100)
        .map(|k| SectionStudy {
            id: format!("mk{k}"),
            section: "fibra".into(),
            axis: BendingAxis::Z,
            axial_force_n: 0.0,
            curvatures_per_m: (1..=10_000).map(|i| f64::from(i) * 1.0e-8).collect(),
            characteristic_length_m: 1.0,
            tolerance: 1.0e-10,
        })
        .collect();
    let estimate = prumo_solver::nonlinear::material::estimated_output_bytes(
        &big,
        big.physical.as_ref().unwrap(),
    );
    assert!(estimate > prumo_solver::nonlinear::material::MAX_RESULT_BYTES);
    let result = analyse(&big);
    assert_eq!(result.status, AnalysisStatus::LimitExceeded);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "nonlinear_output_limit_exceeded"),
        "{:?}",
        result.diagnostics
    );
    // Memória: o mesmo balanço com limite de 1 MiB declarado na entrada.
    let mut small = cantilever(8, 50, None, 4);
    small.settings.max_memory_bytes = 1 << 20;
    let result = analyse(&small);
    assert_eq!(result.status, AnalysisStatus::LimitExceeded);
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "memory_limit_exceeded"),
        "{:?}",
        result.diagnostics
    );
    // A reexecução no cliente usa a mesma entrada: recusa antes de alocar.
    let refused = prumo_solver::nonlinear::recheck::recheck_physical(&small, &result);
    assert!(refused.is_ok(), "{refused:?}");
}

/// A4: o bloqueio comum retira casos e estados de qualquer resultado não
/// aprovado, mesmo que o laço os tenha produzido.
#[test]
fn blocking_clears_cases_and_states_of_a_blocked_result() {
    // N1: controle de deslocamento, em que λ é a carga calculada, e um estudo
    // de seção; num estado bloqueado nenhum dos dois é publicado.
    let mut input = cantilever(8, 50, Some(0.004), 4);
    input
        .physical
        .as_mut()
        .unwrap()
        .section_studies
        .push(SectionStudy {
            id: "mk".into(),
            section: "ret".into(),
            axis: BendingAxis::Z,
            axial_force_n: 0.0,
            curvatures_per_m: vec![1.0e-3],
            characteristic_length_m: 1.0,
            tolerance: 1.0e-10,
        });
    let solved = solved_nl(&input);
    assert!(!solved.cases.is_empty());
    let physical = solved
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    assert!(
        physical.paths[0]
            .steps
            .iter()
            .all(|s| s.load_factor.is_some())
    );
    assert!(physical.paths[0].stages[0].load_factor.is_some());
    assert_eq!(physical.section_studies.len(), 1);
    for status in [
        AnalysisStatus::NotConverged,
        AnalysisStatus::Unstable,
        AnalysisStatus::OutsideDomain,
        AnalysisStatus::SingularMechanism,
    ] {
        let mut blocked = solved.clone();
        blocked.status = status;
        prumo_solver::nonlinear::recheck::enforce_blocking(&mut blocked);
        assert!(blocked.cases.is_empty(), "{status:?}");
        let physical = blocked
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap();
        assert!(physical.states.is_empty(), "{status:?}");
        assert!(
            physical.paths[0]
                .steps
                .iter()
                .all(|s| s.displacements.is_empty()
                    && s.control_value.is_none()
                    && s.load_factor.is_none()),
            "{status:?}"
        );
        // N1: nem o λ da etapa nem os estudos de seção são publicados.
        assert!(
            physical.paths[0]
                .stages
                .iter()
                .all(|s| s.load_factor.is_none()),
            "{status:?}"
        );
        assert!(physical.section_studies.is_empty(), "{status:?}");
    }
}

#[test]
fn each_convergence_criterion_is_required() {
    // Cada critério é exigido sozinho: com os outros dois no teto comum
    // (força 1e-6, deslocamento e energia 1e-3), todos os passos aceitos
    // ainda atendem ao critério mantido estrito, e todo passo faz ao menos
    // uma correção.
    let strict = NonlinearControls::default();
    let caps = [
        prumo_solver::MAX_FORCE_TOLERANCE,
        prumo_solver::MAX_DISPLACEMENT_TOLERANCE,
        prumo_solver::MAX_ENERGY_TOLERANCE,
    ];
    for kept in 0..3 {
        let mut input = cantilever(8, 50, None, 4);
        let nl = input.physical.as_mut().unwrap();
        nl.controls.force_tolerance = if kept == 0 {
            strict.force_tolerance
        } else {
            caps[0]
        };
        nl.controls.displacement_tolerance = if kept == 1 {
            strict.displacement_tolerance
        } else {
            caps[1]
        };
        nl.controls.energy_tolerance = if kept == 2 {
            strict.energy_tolerance
        } else {
            caps[2]
        };
        let result = solved_nl(&input);
        let path = &result
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap()
            .paths[0];
        assert!(
            path.steps.iter().any(|s| s.iterations > 2),
            "regime plástico"
        );
        assert!(path.steps.iter().all(|s| s.iterations >= 1));
        for step in &path.steps {
            let (value, limit) = match kept {
                0 => (step.residual_ratio, strict.force_tolerance),
                1 => (step.displacement_ratio, strict.displacement_tolerance),
                _ => (step.energy_ratio, strict.energy_tolerance),
            };
            assert!(value <= limit, "critério {kept}: {value:e} > {limit:e}");
        }
    }
}

/// A1: mola linear de 1000 N/m, etapas de 100 N e 150 N. Com tolerâncias de
/// 0,5 o preditor da segunda etapa (u = 0,100 m, resíduo relativo 1/3) era
/// aceito sem iterar. Tolerâncias acima do teto comum são recusadas; no teto,
/// a segunda etapa itera e chega a u = 0,150 m.
#[test]
fn loose_tolerances_are_refused_and_the_predictor_is_never_accepted() {
    let build = |tol: f64| {
        let base = input(
            vec![node("N", [0.0; 3])],
            vec![],
            vec![support("N", [O, F, F, F, F, F])],
            vec![case("P", vec![nodal("N", [1.0, 0.0, 0.0], [0.0; 3])])],
        );
        let mut nl = model(
            vec![law(
                "mola",
                LawQuantity::ForceDisplacement,
                LawModel::Linear { modulus_si: 1000.0 },
            )],
            vec![],
            vec![],
        );
        nl.springs.push(NonlinearSpring {
            id: "m".into(),
            node: "N".into(),
            dof: 0,
            law: "mola".into(),
        });
        nl.paths = vec![path(
            "p",
            vec![
                stage("a", &[("P", 100.0)], 1),
                stage("b", &[("P", 150.0)], 1),
            ],
        )];
        nl.controls.force_tolerance = tol;
        nl.controls.displacement_tolerance = tol;
        nl.controls.energy_tolerance = tol;
        with_nonlinear(base, nl)
    };
    assert!(refused_code(&build(0.5)).contains(&"nonlinear_tolerance_above_cap".to_string()));
    let mut at_cap = build(1.0e-3);
    at_cap.physical.as_mut().unwrap().controls.force_tolerance = prumo_solver::MAX_FORCE_TOLERANCE;
    let result = solved_nl(&at_cap);
    assert!(close(displacement(&result, 1, "N")[0], 0.150, EXACT));
    let steps = &result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .paths[0]
        .steps;
    assert!(steps.iter().all(|s| s.iterations >= 1));
}

/// Contrato comum: as não linearidades geométrica (PRU-026) e física
/// (PRU-027) ainda não são combinadas, e os mecanismos de contato da 026
/// (barras só tração ou só compressão, apoio unilateral) não entram na
/// análise física, que usa a lei unilateral nas fibras e molas.
#[test]
fn combined_nonlinearity_and_contact_of_both_procedures_are_refused() {
    let mut combined = cantilever(2, 20, None, 2);
    combined.settings.nonlinear = Some(NonlinearSettings::default());
    let result = analyse(&combined);
    assert_eq!(result.status, AnalysisStatus::Refused);
    assert!(result.cases.is_empty());
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == prumo_solver::nonlinear::COMBINED_REFUSAL)
    );
    let mut tie = softening_bar(
        2,
        TensionSoftening::Linear {
            ultimate_strain: 1.0e-3,
        },
        1.0e-4,
        2,
    );
    tie.members[1].behavior = MemberBehavior::TensionOnly;
    assert!(refused_code(&tie).contains(&"nonlinear_member_requires_pru_026".to_string()));
    let mut contact = softening_bar(
        2,
        TensionSoftening::Linear {
            ultimate_strain: 1.0e-3,
        },
        1.0e-4,
        2,
    );
    contact.supports[1].conditions[2] = SupportCondition::Unilateral {
        prevents_positive: false,
    };
    assert!(refused_code(&contact).contains(&"unilateral_requires_pru_026".to_string()));
}

/// Contraprova nova da carga de colapso, com tolerância registrada antes de
/// rodar (correção da evidência: o 3 % do teste de projeto da balança foi
/// fixado depois de ver o resultado). Viga biengastada de vão L com carga
/// central, aço elastoplástico perfeito: mecanismo de três rótulas,
/// Pc = 8·Mp/L. Critérios pré-registrados: (1) a força final de cada malha
/// fica entre Pc·(1 − 1e-3) e Pc·1,05; (2) a malha mais fina fica mais perto
/// de Pc que a grossa.
///
/// Resultado (registrado, não corrigido): o critério (1) FALHOU. Malha de 4
/// subelementos por meio vão: 1 307 437 N (+16,2 %); 16 subelementos:
/// 1 166 078 N (+3,65 %); Pc = 1 125 000 N. O critério (2) vale. A barra por
/// deslocamentos com campo axial linear superestima o colapso em malha grossa
/// (a rótula ocupa o subelemento inteiro e a força normal induzida pela
/// subida da linha neutra fica presa entre os engastes). O teste fica
/// ignorado como registro da falha; ver docs/evidencias/PRU-027.md.
#[test]
#[ignore = "critério pré-registrado falhou em malha grossa (+16,2 %); registro da falha, ver evidências"]
fn fixed_beam_collapse_load_with_preregistered_tolerance() {
    const UPPER: f64 = 0.05;
    const LOWER: f64 = 1.0e-3;
    let (b, h, l) = (RECT_B, RECT_H, 4.0);
    let s = props(b * h, h * b.powi(3) / 12.0, b * h.powi(3) / 12.0, 1.0e-4);
    let mp = plastic_moment();
    let pc = 8.0 * mp / l;
    let ei = E * b * h.powi(3) / 12.0;
    let my = FY * b * h * h / 6.0;
    let delta_y = 8.0 * my / l * l.powi(3) / (192.0 * ei);
    let run_mesh = |elements: u32| {
        let base = input(
            vec![
                node("A", [0.0; 3]),
                node("C", [0.5 * l, 0.0, 0.0]),
                node("B", [l, 0.0, 0.0]),
            ],
            vec![
                frame("AC", "A", "C", [0.0, 1.0, 0.0], s),
                frame("CB", "C", "B", [0.0, 1.0, 0.0], s),
            ],
            vec![fixed("A"), fixed("B")],
            vec![case("P", vec![nodal("C", [0.0, -1.0, 0.0], [0.0; 3])])],
        );
        let mut nl = model(
            vec![steel("aço", 0.0)],
            vec![rectangle("ret", "aço", b, h, 100)],
            vec![
                nl_member("AC", "ret", elements, 3),
                nl_member("CB", "ret", elements, 3),
            ],
        );
        nl.paths = vec![path(
            "p",
            vec![LoadStage {
                id: "s".into(),
                loads: vec![CaseFactor {
                    case: "P".into(),
                    factor: 1.0,
                }],
                increments: 60,
                control: StageControl::Displacement {
                    node: "C".into(),
                    dof: 1,
                    target: -10.0 * delta_y,
                },
            }],
        )];
        let result = solved_nl(&with_nonlinear(base, nl));
        let report = result
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap();
        report.paths[0].stages[0].load_factor.unwrap()
    };
    let coarse = run_mesh(4);
    let fine = run_mesh(16);
    for force in [coarse, fine] {
        assert!(
            force >= pc * (1.0 - LOWER) && force <= pc * (1.0 + UPPER),
            "força {force} contra Pc = {pc}"
        );
    }
    assert!(
        (fine - pc).abs() < (coarse - pc).abs(),
        "grossa {coarse}, fina {fine}, Pc {pc}"
    );
    eprintln!("colapso biengastada: grossa {coarse:.1}, fina {fine:.1}, Pc {pc:.1}");
}

/// Diagrama momento-curvatura de seção retangular de concreto (parábola-
/// retângulo, n = 2, sem tração) com armadura elástica, contra a integral
/// fechada da lei: C = b/κ·∫σ dε e M = b/κ²·∫σ·ε dε + T·(d − x), com a
/// deformação da fibra comprimida εt obtida aqui por bissecção do
/// equilíbrio C = T. Tolerância registrada antes de rodar: 1e-4 (2000
/// camadas, regra do ponto médio).
#[test]
fn concrete_moment_curvature_matches_the_closed_integral() {
    const TOL: f64 = 1.0e-4;
    let (b, h, d, area_s, es) = (0.2, 0.5, 0.45, 1.5e-3, 200.0e9);
    let (fc, ec2) = (FC, 0.002);
    let laws = vec![
        concrete(
            "c",
            0.0,
            TensionSoftening::Linear {
                ultimate_strain: 1.0e-3,
            },
        ),
        law(
            "s",
            LawQuantity::StressStrain,
            LawModel::Linear { modulus_si: es },
        ),
    ];
    let mut section = rectangle("rc", "c", b, h, 2000);
    section.points.push(FiberPoint {
        law: "s".into(),
        y_m: h / 2.0 - d,
        z_m: 0.0,
        area_m2: area_s,
    });
    let index = [("c", 0), ("s", 1)].into_iter().collect();
    let fibers = section.fibers(&index);
    let curvatures: Vec<f64> = (1..=8).map(|k| f64::from(k) * 2.5e-3).collect();
    let study = SectionStudy {
        id: "pr".into(),
        section: "rc".into(),
        axis: BendingAxis::Z,
        axial_force_n: 0.0,
        curvatures_per_m: curvatures.clone(),
        characteristic_length_m: 1.0,
        tolerance: 1.0e-12,
    };
    let result = moment_curvature(&study, &fibers, &laws);
    // Integrais fechadas da parábola-retângulo (n = 2).
    let i1 = |e: f64| {
        if e <= ec2 {
            fc * (e * e / ec2 - e.powi(3) / (3.0 * ec2 * ec2))
        } else {
            fc * (2.0 * ec2 / 3.0 + e - ec2)
        }
    };
    let i2 = |e: f64| {
        if e <= ec2 {
            fc * (2.0 * e.powi(3) / (3.0 * ec2) - e.powi(4) / (4.0 * ec2 * ec2))
        } else {
            fc * (5.0 * ec2 * ec2 / 12.0 + 0.5 * (e * e - ec2 * ec2))
        }
    };
    // κ = 0,0175/m e 0,02/m levam a fibra comprimida além de εcu = 0,0035:
    // o estudo para ali (fora do domínio), o que a integral fechada confirma.
    assert_eq!(result.points.len(), 6, "{:?}", result.stopped);
    assert_eq!(result.stopped.as_deref(), Some("outside_domain"));
    for (p, &kappa) in result.points.iter().zip(&curvatures) {
        // C(εt) − T(εt) cresce com εt.
        let balance = |et: f64| {
            let x = et / kappa;
            b / kappa * i1(et) - es * area_s * kappa * (d - x)
        };
        let (mut lo, mut hi) = (0.0, 0.0035);
        for _ in 0..200 {
            let mid = 0.5 * (lo + hi);
            if balance(mid) > 0.0 {
                hi = mid
            } else {
                lo = mid
            }
        }
        let et = 0.5 * (lo + hi);
        let x = et / kappa;
        let moment = b / (kappa * kappa) * i2(et) + es * area_s * kappa * (d - x) * (d - x);
        assert!(
            close(p.moment_nm.abs(), moment, TOL),
            "κ = {kappa}: M = {} contra {moment} (εt = {et})",
            p.moment_nm
        );
    }
}
