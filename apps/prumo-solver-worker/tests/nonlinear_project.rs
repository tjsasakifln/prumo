//! PRU-027 no produto: projeto real -> hipóteses não lineares no domínio ->
//! tradução -> worker -> conferência do cliente -> registro e invalidação.
//! As contraprovas são fórmulas fechadas escritas à mão, independentes do motor.
use prumo_app::{
    AccessScope, ActionFactor, LinearAnalysisOptions, NonlinearAnalysisOptions, PathRequest,
    ProjectGrant, ProjectService, SectionStudyRequest, StageControlRequest, StageRequest,
};
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::dependencies::ResultState;
use prumo_domain::framing::{
    FramingEdit, FramingInput, MemberKind, MemberPath, SectionAlignment, SectionStation,
    SectionVariation,
};
use prumo_domain::layout::LayoutPoint;
use prumo_domain::mechanics::{
    Dof, HypothesisTemplate, MechanicsEdit, RestraintFrame, SupportCondition, SupportInput,
};
use prumo_domain::model::{
    ActionFrame, MaterialFamily, MaterialInput, ModelEdit, NodalActionInput,
};
use prumo_domain::nonlinear::{
    ConstitutiveLawInput, FiberPatch, FiberSectionInput, HardeningRule, LawModel, LawQuantity,
    NonlinearMemberInput, NonlinearSpringInput,
};
use prumo_domain::units::{
    DensityInput, DensityUnit, ForceInput, ForceUnit, MomentInput, MomentUnit, PointInput,
    PressureInput, PressureUnit,
};
use prumo_domain::{LengthUnit, Project};
use prumo_solver::fiber::BendingAxis;
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

// Tolerâncias fixadas antes da comparação.
/// Elemento de Hermite exato para momento linear; resta o arredondamento.
const ELASTIC_TOL: f64 = 1.0e-6;
/// Momento plástico da seção por camadas: erro da regra do ponto médio
/// (camada que contém a linha neutra) abaixo de 1/n² com n = 40.
const PLASTIC_TOL: f64 = 1.0e-3;

/// Carga de colapso com 16 elementos (malha do estudo), fixada antes da
/// comparação a partir do comprimento do elemento junto ao engaste.
const MESH_TOL: f64 = 0.03;

const SIDE: f64 = 0.3;
const LENGTH: f64 = 4.0;
const E: f64 = 200.0e9;
const FY: f64 = 250.0e6;
const LAYERS: u32 = 40;
const ACTION_KN: f64 = 100.0;

fn service(directory: &tempfile::TempDir) -> ProjectService {
    ProjectService::open_scoped(
        directory.path().join("nao-linear.prumo"),
        ProjectGrant {
            project_id: None,
            scopes: vec![
                AccessScope::Read,
                AccessScope::Model,
                AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "teste",
    )
    .unwrap()
    .with_solver_worker(env!("CARGO_BIN_EXE_prumo-solver-worker"))
}

fn point(values: [f64; 3]) -> LayoutPoint {
    LayoutPoint::Coordinates {
        position: PointInput {
            values,
            unit: LengthUnit::Metre,
        },
    }
}

fn edit(service: &ProjectService, command: ModelEdit) -> Project {
    let revision = service.read().unwrap().revision;
    service.edit_model(revision, command).unwrap()
}

fn mechanics(
    service: &ProjectService,
    command: MechanicsEdit,
) -> Result<Project, prumo_app::AppError> {
    let revision = service.read().unwrap().revision;
    service.edit_model(revision, ModelEdit::EditMechanics { command })
}

fn steel(yield_pa: f64) -> ConstitutiveLawInput {
    ConstitutiveLawInput {
        name: "Aço elastoplástico de ensaio".into(),
        quantity: LawQuantity::StressStrain,
        model: LawModel::Bilinear {
            modulus_si: E,
            yield_si: yield_pa,
            hardening_modulus_si: 0.0,
            rule: HardeningRule::Kinematic,
            max_abs_strain_si: None,
        },
        source: "Parâmetros de ensaio fictício declarados no teste (não normativos).".into(),
    }
}

struct Ids {
    law: Uuid,
    section: Uuid,
    support: Uuid,
    action: Uuid,
    member: Uuid,
    assignment: Uuid,
    start: Uuid,
    end: Uuid,
}

/// Balanço de 4 m engastado com seção quadrada de fibras e ação de 100 kN
/// na ponta (−Z).
fn build(service: &ProjectService) -> Ids {
    service
        .create("Balanço não linear", LengthUnit::Metre)
        .unwrap();
    let project = edit(
        service,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Aço".into(),
                family: MaterialFamily::Steel,
                elastic_modulus: PressureInput {
                    value: E / 1.0e9,
                    unit: PressureUnit::Gigapascal,
                },
                density: DensityInput {
                    value: 7850.0,
                    unit: DensityUnit::KilogramPerCubicMetre,
                },
                poisson_ratio: 0.3,
            },
        },
    );
    let material_id = project.model.materials[0].id;
    let catalog_section = Uuid::new_v4();
    edit(
        service,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id: catalog_section,
                revision: 1,
                name: "Quadrado 30x30".into(),
                source: CatalogSource {
                    publisher: "Prumo ensaio".into(),
                    reference: "Dimensões independentes".into(),
                    edition: "1".into(),
                    revision: "1".into(),
                    data_license: "Dado original de ensaio".into(),
                    original_record: None,
                },
                applicability: vec![],
                customization: None,
                payload: CatalogPayload::Section {
                    shape: SectionShape::Rectangle {
                        width_m: SIDE,
                        height_m: SIDE,
                    },
                },
            },
        },
    );
    let project = edit(
        service,
        ModelEdit::EditFraming {
            command: FramingEdit::PutMember {
                id: Uuid::new_v4(),
                input: Box::new(FramingInput {
                    name: "Viga".into(),
                    kind: MemberKind::Beam,
                    path: MemberPath::Straight {
                        start: point([0.0; 3]),
                        end: point([LENGTH, 0.0, 0.0]),
                    },
                    material_id,
                    sections: vec![SectionStation {
                        fraction: 0.0,
                        section_id: catalog_section,
                    }],
                    variation: SectionVariation::Constant,
                    alignment: SectionAlignment::Centroid,
                    eccentricity: PointInput {
                        values: [0.0; 3],
                        unit: LengthUnit::Metre,
                    },
                    roll_degrees: 0.0,
                    connections: [None, None],
                }),
            },
        },
    );
    let member = project.model.analytical_members[0].clone();
    let support = Uuid::new_v4();
    mechanics(
        service,
        MechanicsEdit::PutSupport {
            id: support,
            support: SupportInput {
                name: "Engaste".into(),
                node_id: member.start_node_id,
                frame: RestraintFrame::Engineering {},
                conditions: [SupportCondition::Fixed {}; 6],
                template: HypothesisTemplate::Fixed,
                justification: "Base engastada do ensaio.".into(),
            },
        },
    )
    .unwrap();
    let project = edit(
        service,
        ModelEdit::AddNodalAction {
            action: NodalActionInput {
                name: "Carga na ponta".into(),
                application_node_id: member.end_node_id,
                force: ForceInput {
                    values: [0.0, 0.0, -ACTION_KN],
                    unit: ForceUnit::Kilonewton,
                },
                couple: MomentInput {
                    values: [0.0; 3],
                    unit: MomentUnit::NewtonMetre,
                },
                frame: ActionFrame::Engineering {},
            },
        },
    );
    let action = project.model.actions[0].id;
    let law = Uuid::new_v4();
    mechanics(
        service,
        MechanicsEdit::PutConstitutiveLaw {
            id: law,
            law: steel(FY),
        },
    )
    .unwrap();
    let section = Uuid::new_v4();
    mechanics(
        service,
        MechanicsEdit::PutFiberSection {
            id: section,
            section: FiberSectionInput {
                name: "Quadrado por fibras".into(),
                patches: vec![FiberPatch {
                    law: law.to_string(),
                    y_min_m: -SIDE / 2.0,
                    y_max_m: SIDE / 2.0,
                    z_min_m: -SIDE / 2.0,
                    z_max_m: SIDE / 2.0,
                    divisions_y: LAYERS,
                    divisions_z: LAYERS,
                }],
                points: vec![],
            },
        },
    )
    .unwrap();
    let assignment = Uuid::new_v4();
    set_elements(service, assignment, member.id, section, 4);
    Ids {
        law,
        section,
        support,
        action,
        member: member.id,
        assignment,
        start: member.start_node_id,
        end: member.end_node_id,
    }
}

fn set_elements(service: &ProjectService, id: Uuid, member: Uuid, section: Uuid, elements: u32) {
    mechanics(
        service,
        MechanicsEdit::PutNonlinearMember {
            id,
            member: NonlinearMemberInput {
                member_id: member,
                section_id: section,
                elements,
                integration_points: 3,
                justification: "Barra inteira por fibras para o ensaio.".into(),
            },
        },
    )
    .unwrap();
}

/// Momento plástico de b×h: fy·b·h²/4.
fn plastic_moment(fy: f64) -> f64 {
    fy * SIDE * SIDE * SIDE / 4.0
}

/// Inércia da seção por n camadas iguais (regra do ponto médio):
/// b·h³/12·(1 − 1/n²), escrita à mão.
fn layered_inertia() -> f64 {
    let n = f64::from(LAYERS);
    SIDE.powi(4) / 12.0 * (1.0 - 1.0 / (n * n))
}

fn path(id: &str, factor: f64) -> PathRequest {
    PathRequest {
        id: id.into(),
        stages: vec![StageRequest {
            id: "carga".into(),
            loads: vec![ActionFactor {
                action_id: None,
                factor,
            }],
            increments: 10,
            control: StageControlRequest::Load {},
        }],
    }
}

fn options(paths: Vec<PathRequest>) -> NonlinearAnalysisOptions {
    NonlinearAnalysisOptions {
        base: LinearAnalysisOptions::default(),
        paths,
        section_studies: vec![],
        controls: Default::default(),
    }
}

fn run(
    service: &ProjectService,
    options: NonlinearAnalysisOptions,
) -> prumo_app::NonlinearAnalysisReport {
    let revision = service.read().unwrap().revision;
    service
        .run_nonlinear_analysis(revision, options, &AtomicBool::new(false))
        .unwrap()
}

fn tip_z(report: &prumo_app::NonlinearAnalysisReport, case: &str, node: Uuid) -> f64 {
    let result = report.result.as_ref().unwrap();
    let case = result.cases.iter().find(|c| c.id == case).unwrap();
    case.displacements
        .iter()
        .find(|d| d.node == node.to_string())
        .unwrap()
        .translation_m
        .unwrap()[2]
}

fn record_state(service: &ProjectService, id: Uuid) -> ResultState {
    service
        .read()
        .unwrap()
        .dependencies
        .results
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .state
}

#[test]
fn elastic_range_matches_the_closed_form_and_collapse_is_not_converged() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory);
    let ids = build(&service);
    let collapse_kn = plastic_moment(FY) / LENGTH / 1.0e3;
    // 0,5·Mp = 0,75·My: regime elástico.
    let elastic = 0.5 * collapse_kn / ACTION_KN;
    let beyond = 1.2 * collapse_kn / ACTION_KN;
    let report = run(
        &service,
        options(vec![path("elastico", elastic), path("colapso", beyond)]),
    );
    assert!(report.translation_issues.is_empty(), "{report:#?}");
    assert!(!report.engineering_release);
    // Uma trajetória não convergida impede a aprovação do conjunto.
    assert_eq!(report.status, "not_converged", "{}", report.status);
    let result = report.result.as_ref().unwrap();
    let nl = result
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap();
    assert!(!nl.superposition_valid);
    assert!(nl.simplified_coefficients.is_empty());
    assert_eq!(nl.laws[0].law.source, steel(FY).source);
    let status = |id: &str| {
        serde_json::to_value(nl.paths.iter().find(|p| p.id == id).unwrap().status).unwrap()
    };
    assert_eq!(status("elastico"), "converged");
    assert_eq!(status("colapso"), "not_converged");
    assert!(
        result
            .diagnostics
            .iter()
            .any(|d| d.code == "nonlinear_not_converged")
    );

    // Qualquer trajetória não convergida retira todos os estados finais.
    assert!(result.cases.is_empty());

    let report = run(&service, options(vec![path("elastico", elastic)]));
    assert_eq!(report.status, "solved", "{}", report.status);
    let p = elastic * ACTION_KN * 1.0e3;
    let expected = -p * LENGTH.powi(3) / (3.0 * E * layered_inertia());
    let tip = tip_z(&report, "elastico/carga", ids.end);
    assert!(
        (tip - expected).abs() <= ELASTIC_TOL * expected.abs(),
        "{tip} != {expected}"
    );
    let _ = ids.start;
}

#[test]
fn displacement_control_reaches_the_plastic_collapse_load() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory);
    let ids = build(&service);
    let collapse_n = plastic_moment(FY) / LENGTH;
    let control = |elements: u32| {
        set_elements(&service, ids.assignment, ids.member, ids.section, elements);
        let report = run(
            &service,
            options(vec![PathRequest {
                id: "deslocamento".into(),
                stages: vec![StageRequest {
                    id: "ponta".into(),
                    loads: vec![ActionFactor {
                        action_id: Some(ids.action),
                        factor: 1.0,
                    }],
                    increments: 40,
                    control: StageControlRequest::Displacement {
                        node_id: ids.end,
                        dof: Dof::Uz,
                        target: -0.25,
                    },
                }],
            }]),
        );
        assert_eq!(report.status, "solved", "{report:#?}");
        let nl = report
            .result
            .as_ref()
            .unwrap()
            .nonlinear
            .as_ref()
            .unwrap()
            .physical
            .as_ref()
            .unwrap();
        let path = &nl.paths[0];
        assert!(path.path_dependent);
        path.steps.last().unwrap().load_factor.unwrap() * ACTION_KN * 1.0e3
    };
    // Elemento por deslocamentos: curvatura linear no elemento, a rótula se
    // espalha pelo primeiro elemento e a carga final fica acima de Mp/L,
    // decrescendo com o refinamento (estudo de malha, não ajuste).
    let coarse = control(4);
    let fine = control(16);
    eprintln!("carga final: 4 el {coarse}, 16 el {fine}, Mp/L {collapse_n}");
    assert!(coarse > fine && fine >= collapse_n * (1.0 - PLASTIC_TOL));
    assert!(
        fine - collapse_n <= MESH_TOL * collapse_n,
        "{fine} vs {collapse_n}"
    );
    // Estudo da seção dentro da mesma análise: momento-curvatura até Mp.
    let mut study = options(vec![]);
    study.section_studies.push(SectionStudyRequest {
        id: "mk".into(),
        section_id: ids.section,
        axis: BendingAxis::Z,
        axial_force_n: 0.0,
        curvatures_per_m: (1..=60).map(|i| f64::from(i) * 0.002).collect(),
        characteristic_length_m: 1.0,
        tolerance: 1.0e-10,
    });
    let report = run(&service, study);
    let studies = &report
        .result
        .as_ref()
        .unwrap()
        .nonlinear
        .as_ref()
        .unwrap()
        .physical
        .as_ref()
        .unwrap()
        .section_studies;
    let last = studies[0].points.last().unwrap();
    // κ = 0,12/m = 9,6·κy: M = Mp·(1 − (κy/κ)²/3).
    let ky = 2.0 * FY / E / SIDE;
    let expected = plastic_moment(FY) * (1.0 - (ky / 0.12).powi(2) / 3.0);
    assert!(
        (last.moment_nm.abs() - expected).abs() <= PLASTIC_TOL * expected,
        "{} vs {expected}",
        last.moment_nm
    );
}

#[test]
fn changing_the_law_invalidates_only_the_nonlinear_result() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory);
    let ids = build(&service);
    let unused = Uuid::new_v4();
    mechanics(
        &service,
        MechanicsEdit::PutConstitutiveLaw {
            id: unused,
            law: steel(400.0e6),
        },
    )
    .unwrap();
    let linear = service
        .run_linear_analysis(
            service.read().unwrap().revision,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(linear.status, "solved");
    let linear_record = linear.record_id.unwrap();
    let report = run(&service, options(vec![path("p", 1.0)]));
    assert_eq!(report.status, "solved", "{report:#?}");
    let record = report.record_id.unwrap();
    assert_eq!(record_state(&service, record), ResultState::Current);
    assert!(service.last_nonlinear_analysis().unwrap().unwrap().current);
    // M4: registro próprio, com método, tolerâncias e hash das hipóteses;
    // nunca um registro de análise linear.
    let project = service.read().unwrap();
    let recorded = project
        .dependencies
        .results
        .iter()
        .find(|t| t.id == record)
        .unwrap();
    match &recorded.payload {
        prumo_domain::dependencies::InspectionPayload::PhysicalNonlinearAnalysis(summary) => {
            assert_eq!(summary.status, "solved");
            assert_eq!(summary.method, prumo_solver::nonlinear::NONLINEAR_METHOD);
            assert_eq!(summary.paths, 1);
            assert_eq!(summary.hypotheses_sha256.len(), 64);
            assert!(summary.force_tolerance <= prumo_solver::MAX_FORCE_TOLERANCE);
        }
        other => panic!("registro inesperado: {other:?}"),
    }
    // Tolerâncias acima do teto comum são recusadas pelo serviço, antes do motor.
    let mut loose = options(vec![path("p", 1.0)]);
    loose.controls.force_tolerance = 0.5;
    let error = service
        .run_nonlinear_analysis(
            service.read().unwrap().revision,
            loose,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    assert!(format!("{error:?}").contains("teto comum"), "{error:?}");
    // N4: a tolerância do estudo de seção tem o mesmo teto, no serviço.
    let mut loose_study = options(vec![]);
    loose_study.section_studies = vec![prumo_app::nonlinear::SectionStudyRequest {
        id: "mk".into(),
        section_id: ids.section,
        axis: prumo_solver::fiber::BendingAxis::Z,
        axial_force_n: 0.0,
        curvatures_per_m: vec![1.0e-3],
        characteristic_length_m: 1.0,
        tolerance: 1.0e-3,
    }];
    let error = service
        .run_nonlinear_analysis(
            service.read().unwrap().revision,
            loose_study,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    assert!(format!("{error:?}").contains("teto comum"), "{error:?}");

    // B4: lei declarada e não usada fica fora do pedido e das fontes; mudá-la
    // não torna o resultado obsoleto. (Acrescentar ou retirar qualquer
    // hipótese muda a pertença do projeto e invalida todos os resultados; por
    // isso a lei foi criada antes dos cálculos.)
    let report = run(&service, options(vec![path("p", 1.0)]));
    assert_eq!(report.status, "solved", "{report:#?}");
    let record = report.record_id.unwrap();
    mechanics(
        &service,
        MechanicsEdit::PutConstitutiveLaw {
            id: unused,
            law: steel(450.0e6),
        },
    )
    .unwrap();
    assert_eq!(record_state(&service, record), ResultState::Current);
    assert!(service.last_nonlinear_analysis().unwrap().unwrap().current);

    mechanics(
        &service,
        MechanicsEdit::PutConstitutiveLaw {
            id: ids.law,
            law: steel(300.0e6),
        },
    )
    .unwrap();
    assert_eq!(record_state(&service, record), ResultState::Stale);
    assert!(!service.last_nonlinear_analysis().unwrap().unwrap().current);
    // A lei não entra na análise linear.
    assert_eq!(record_state(&service, linear_record), ResultState::Current);

    // O apoio usado pelas duas torna ambas obsoletas.
    let report = run(&service, options(vec![path("p", 1.0)]));
    let record = report.record_id.unwrap();
    mechanics(&service, MechanicsEdit::Remove { id: ids.support }).unwrap();
    assert_eq!(record_state(&service, record), ResultState::Stale);
    assert_eq!(record_state(&service, linear_record), ResultState::Stale);
}

#[test]
fn domain_refuses_incomplete_hypotheses_and_linear_refuses_nonlinear_springs() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory);
    let ids = build(&service);
    let revision = service.read().unwrap().revision;
    // Lei sem origem dos parâmetros.
    let mut law = steel(FY);
    law.source = " ".into();
    assert!(
        mechanics(
            &service,
            MechanicsEdit::PutConstitutiveLaw {
                id: Uuid::new_v4(),
                law
            }
        )
        .is_err()
    );
    // Lei inconsistente (escoamento negativo).
    assert!(
        mechanics(
            &service,
            MechanicsEdit::PutConstitutiveLaw {
                id: Uuid::new_v4(),
                law: steel(-1.0)
            }
        )
        .is_err()
    );
    // Seção citando lei inexistente.
    assert!(
        mechanics(
            &service,
            MechanicsEdit::PutFiberSection {
                id: Uuid::new_v4(),
                section: FiberSectionInput {
                    name: "Sem lei".into(),
                    patches: vec![FiberPatch {
                        law: Uuid::new_v4().to_string(),
                        y_min_m: -0.1,
                        y_max_m: 0.1,
                        z_min_m: -0.1,
                        z_max_m: 0.1,
                        divisions_y: 2,
                        divisions_z: 2,
                    }],
                    points: vec![],
                },
            },
        )
        .is_err()
    );
    // Mola com lei tensão-deformação.
    let spring = |law_id| MechanicsEdit::PutNonlinearSpring {
        id: Uuid::new_v4(),
        spring: NonlinearSpringInput {
            name: "Mola".into(),
            node_id: ids.end,
            dof: Dof::Uz,
            law_id,
            justification: "Apoio elástico-plástico de ensaio.".into(),
        },
    };
    assert!(mechanics(&service, spring(ids.law)).is_err());
    // Mola num grau restringido pelo apoio.
    let spring_law = Uuid::new_v4();
    mechanics(
        &service,
        MechanicsEdit::PutConstitutiveLaw {
            id: spring_law,
            law: ConstitutiveLawInput {
                name: "Mola".into(),
                quantity: LawQuantity::ForceDisplacement,
                model: LawModel::Linear { modulus_si: 1.0e6 },
                source: "Rigidez declarada no ensaio.".into(),
            },
        },
    )
    .unwrap();
    let restrained = MechanicsEdit::PutNonlinearSpring {
        id: Uuid::new_v4(),
        spring: NonlinearSpringInput {
            name: "Mola no engaste".into(),
            node_id: ids.start,
            dof: Dof::Uz,
            law_id: spring_law,
            justification: "Teste de recusa.".into(),
        },
    };
    assert!(mechanics(&service, restrained).is_err());
    // Barra de pórtico com um ponto de Gauss: mesma regra e código do motor.
    let one_point = mechanics(
        &service,
        MechanicsEdit::PutNonlinearMember {
            id: Uuid::new_v4(),
            member: NonlinearMemberInput {
                member_id: ids.member,
                section_id: ids.section,
                elements: 2,
                integration_points: 1,
                justification: "Teste de recusa.".into(),
            },
        },
    )
    .unwrap_err();
    assert!(
        format!("{one_point:?}").contains("invalid_nonlinear_discretization"),
        "{one_point:?}"
    );
    // Lei referenciada não pode ser retirada.
    assert!(mechanics(&service, MechanicsEdit::Remove { id: ids.law }).is_err());
    assert_eq!(service.read().unwrap().revision, revision + 1);

    // Mola válida na ponta: a análise linear recusa em vez de ignorá-la.
    mechanics(&service, spring(spring_law)).unwrap();
    let linear = service
        .run_linear_analysis(
            service.read().unwrap().revision,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(linear.status, "refused_by_translation");
    assert!(
        linear
            .translation_issues
            .iter()
            .any(|i| i.code == "nonlinear_spring_requires_nonlinear_analysis")
    );
    // A análise não linear usa a mola: P·L³/3EI em série com a mola.
    // O livro de balanço (PRU-025) não é produzido nem trocado por ela.
    let ledger_before = service.last_load_balance().unwrap().map(|l| l.ledger);
    let report = run(&service, options(vec![path("p", 0.5)]));
    assert!(
        serde_json::to_value(&report)
            .unwrap()
            .get("load_balance")
            .is_none()
    );
    assert_eq!(
        service.last_load_balance().unwrap().map(|l| l.ledger),
        ledger_before
    );
    assert_eq!(report.status, "solved", "{report:#?}");
    let p = 0.5 * ACTION_KN * 1.0e3;
    let k_beam = 3.0 * E * layered_inertia() / LENGTH.powi(3);
    let expected = -p / (k_beam + 1.0e6);
    let tip = tip_z(&report, "p/carga", ids.end);
    assert!(
        (tip - expected).abs() <= ELASTIC_TOL * expected.abs(),
        "{tip} != {expected}"
    );

    // Ações transferidas da PRU-025 recusadas com código, antes de traduzir.
    let mut transferred = options(vec![path("p", 1.0)]);
    transferred.base.loads.trace = vec![ids.action.to_string()];
    let error = service
        .run_nonlinear_analysis(
            service.read().unwrap().revision,
            transferred,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    assert!(
        format!("{error:?}").contains(prumo_app::nonlinear::NONLINEAR_LOAD_MODEL_REFUSAL),
        "{error:?}"
    );

    // Análise modal (PRU-028) junto da física: recusa genérica com código.
    let mut modal = options(vec![path("p", 1.0)]);
    modal.base.modal = Some(prumo_app::ModalOptions {
        modes: 1,
        mass_matrix: prumo_solver::MassMatrixKind::Consistent,
        segments_per_member: 4,
        max_iterations: 300,
        material_density: true,
        nodal_masses: Vec::new(),
        actions_as_mass: None,
        participation: prumo_solver::ParticipationCriterion {
            directions: vec![prumo_solver::Direction::Z],
            minimum_ratio: 0.5,
            origin: prumo_solver::ValueOrigin {
                source: "ensaio".into(),
                justification: "recusa da combinação".into(),
            },
        },
    });
    let error = service
        .run_nonlinear_analysis(
            service.read().unwrap().revision,
            modal,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    assert!(
        format!("{error:?}").contains("modal_nonlinear_analysis_present"),
        "{error:?}"
    );

    // Limites conferidos no servidor antes de traduzir.
    let many = options(
        (0..=prumo_app::nonlinear::MAX_PATHS)
            .map(|i| path(&format!("p{i}"), 1.0))
            .collect(),
    );
    let error = service
        .run_nonlinear_analysis(
            service.read().unwrap().revision,
            many,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.code(), "invalid_input");
    let mut huge = options(vec![path("p", 1.0)]);
    huge.paths[0].stages[0].increments = u32::MAX;
    assert!(
        service
            .run_nonlinear_analysis(
                service.read().unwrap().revision,
                huge,
                &AtomicBool::new(false)
            )
            .is_err()
    );
}
