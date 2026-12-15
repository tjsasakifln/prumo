//! Integração do produto: projeto real -> tradução -> worker -> registro no grafo.
//! A contraprova do balanço é analítica (P·L³/3EI), independente do motor.
use prumo_app::{AccessScope, AppError, LinearAnalysisOptions, ProjectGrant, ProjectService};
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::dependencies::{InspectionPayload, ResultState};
use prumo_domain::framing::{
    FramingEdit, FramingInput, MemberKind, MemberPath, SectionAlignment, SectionStation,
    SectionVariation,
};
use prumo_domain::layout::LayoutPoint;
use prumo_domain::mechanics::{
    ContactSense, HypothesisTemplate, MechanicsEdit, RestraintFrame, SupportCondition, SupportInput,
};
use prumo_domain::model::{
    ActionFrame, MaterialFamily, MaterialInput, ModelEdit, NodalActionInput,
};
use prumo_domain::units::{
    DensityInput, DensityUnit, ForceInput, ForceUnit, MomentInput, MomentUnit, PointInput,
    PressureInput, PressureUnit,
};
use prumo_domain::{LengthUnit, Project};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

const WIDTH: f64 = 0.2;
const HEIGHT: f64 = 0.4;
const LENGTH: f64 = 4.0;
const LOAD_KN: f64 = 10.0;

fn service(directory: &tempfile::TempDir, scopes: Vec<AccessScope>) -> ProjectService {
    ProjectService::open_scoped(
        directory.path().join("analise.prumo"),
        ProjectGrant {
            project_id: None,
            scopes,
            disciplines: None,
        },
        "teste",
    )
    .unwrap()
    .with_solver_worker(env!("CARGO_BIN_EXE_prumo-solver-worker"))
}

fn all_scopes() -> Vec<AccessScope> {
    vec![
        AccessScope::Read,
        AccessScope::Model,
        AccessScope::Calculation,
    ]
}

fn material(modulus_gpa: f64) -> MaterialInput {
    MaterialInput {
        name: "Aço de ensaio".into(),
        family: MaterialFamily::Steel,
        elastic_modulus: PressureInput {
            value: modulus_gpa,
            unit: PressureUnit::Gigapascal,
        },
        density: DensityInput {
            value: 7850.0,
            unit: DensityUnit::KilogramPerCubicMetre,
        },
        poisson_ratio: 0.3,
    }
}

fn point(values: [f64; 3]) -> LayoutPoint {
    LayoutPoint::Coordinates {
        position: PointInput {
            values,
            unit: LengthUnit::Metre,
        },
    }
}

fn support(node_id: Uuid, conditions: [SupportCondition; 6]) -> SupportInput {
    SupportInput {
        name: "Engaste".into(),
        node_id,
        frame: RestraintFrame::Engineering {},
        conditions,
        template: HypothesisTemplate::Custom,
        justification: "Base engastada no bloco de ensaio.".into(),
    }
}

fn action(node_id: Uuid, fz_kn: f64) -> NodalActionInput {
    NodalActionInput {
        name: "Carga na ponta".into(),
        application_node_id: node_id,
        force: ForceInput {
            values: [0.0, 0.0, fz_kn],
            unit: ForceUnit::Kilonewton,
        },
        couple: MomentInput {
            values: [0.0; 3],
            unit: MomentUnit::NewtonMetre,
        },
        frame: ActionFrame::Engineering {},
    }
}

struct Cantilever {
    material_id: Uuid,
    support_id: Uuid,
    action_id: Uuid,
    start: Uuid,
    end: Uuid,
}

fn build(service: &ProjectService) -> (Project, Cantilever) {
    let project = service.create("Balanço", LengthUnit::Metre).unwrap();
    let project = service
        .edit_model(
            project.revision,
            ModelEdit::AddMaterial {
                material: material(200.0),
            },
        )
        .unwrap();
    let material_id = project.model.materials[0].id;
    let section_id = Uuid::new_v4();
    let project = service
        .edit_model(
            project.revision,
            ModelEdit::PutCatalogEntry {
                entry: CatalogEntry {
                    id: section_id,
                    revision: 1,
                    name: "Retângulo 20x40".into(),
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
                            width_m: WIDTH,
                            height_m: HEIGHT,
                        },
                    },
                },
            },
        )
        .unwrap();
    let object_id = Uuid::new_v4();
    let project = service
        .edit_model(
            project.revision,
            ModelEdit::EditFraming {
                command: FramingEdit::PutMember {
                    id: object_id,
                    input: Box::new(FramingInput {
                        name: "Viga em balanço".into(),
                        kind: MemberKind::Beam,
                        path: MemberPath::Straight {
                            start: point([0.0; 3]),
                            end: point([LENGTH, 0.0, 0.0]),
                        },
                        material_id,
                        sections: vec![SectionStation {
                            fraction: 0.0,
                            section_id,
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
        )
        .unwrap();
    let member = &project.model.analytical_members[0];
    let (start, end) = (member.start_node_id, member.end_node_id);
    let support_id = Uuid::new_v4();
    let project = service
        .edit_model(
            project.revision,
            ModelEdit::EditMechanics {
                command: MechanicsEdit::PutSupport {
                    id: support_id,
                    support: support(start, [SupportCondition::Fixed {}; 6]),
                },
            },
        )
        .unwrap();
    let project = service
        .edit_model(
            project.revision,
            ModelEdit::AddNodalAction {
                action: action(end, -LOAD_KN),
            },
        )
        .unwrap();
    let action_id = project.model.actions[0].id;
    (
        project,
        Cantilever {
            material_id,
            support_id,
            action_id,
            start,
            end,
        },
    )
}

fn run(service: &ProjectService, revision: u64) -> prumo_app::LinearAnalysisReport {
    service
        .run_linear_analysis(
            revision,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
}

fn record_state(service: &ProjectService, id: Uuid) -> ResultState {
    service
        .read()
        .unwrap()
        .dependencies
        .results
        .iter()
        .find(|trace| trace.id == id)
        .unwrap()
        .state
}

#[test]
fn cantilever_from_project_matches_closed_form_and_is_recorded() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory, all_scopes());
    let (project, ids) = build(&service);
    let member = &project.model.analytical_members[0];
    let y = member.local_y;
    let x = [1.0, 0.0, 0.0];
    let z = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    // Seção: x_s ao longo do y local (largura), y_s ao longo do z local (altura).
    let inertia = if z[2].abs() > 0.999_999 {
        WIDTH * HEIGHT.powi(3) / 12.0
    } else if y[2].abs() > 0.999_999 {
        HEIGHT * WIDTH.powi(3) / 12.0
    } else {
        panic!("eixo local inesperado {y:?}");
    };
    let expected = -LOAD_KN * 1.0e3 * LENGTH.powi(3) / (3.0 * 200.0e9 * inertia);

    let report = run(&service, project.revision);
    assert_eq!(report.status, "solved", "{report:#?}");
    assert!(report.translation_issues.is_empty());
    assert!(!report.engineering_release);
    let result = report.result.as_ref().unwrap();
    assert!(!result.engineering_release);
    let case = &result.cases[0];
    let tip = case
        .displacements
        .iter()
        .find(|d| d.node == ids.end.to_string())
        .unwrap()
        .translation_m
        .unwrap();
    assert!(
        (tip[2] - expected).abs() <= 1.0e-9 * expected.abs(),
        "{} != {expected}",
        tip[2]
    );
    assert!(tip[0].abs() < 1.0e-15 && tip[1].abs() < 1.0e-15);
    let base = case
        .reactions
        .iter()
        .find(|r| r.node == ids.start.to_string())
        .unwrap();
    assert!((base.force_n[2] - LOAD_KN * 1.0e3).abs() <= 1.0e-6);
    // Momento de engastamento: My = -P·L em torno de Y global (carga -Z na ponta).
    assert!((base.moment_nm[1] + LOAD_KN * 1.0e3 * LENGTH).abs() <= 1.0e-6);
    assert!(case.equilibrium.passed);

    let record_id = report.record_id.unwrap();
    let stored = service.read().unwrap();
    assert_eq!(stored.revision, project.revision + 1);
    assert_eq!(report.recorded_revision, Some(stored.revision));
    // A análise não altera o modelo: o snapshot é o mesmo do cálculo.
    assert_eq!(
        service.model_snapshot().unwrap().sha256,
        report.snapshot_sha256
    );
    let trace = stored
        .dependencies
        .results
        .iter()
        .find(|trace| trace.id == record_id)
        .unwrap();
    assert_eq!(trace.state, ResultState::Current);
    assert!(!trace.engineering_release);
    let InspectionPayload::LinearAnalysis {
        status,
        result_sha256,
        input_sha256,
        ..
    } = &trace.payload
    else {
        panic!("payload inesperado");
    };
    assert_eq!(status, "solved");
    assert_eq!(Some(result_sha256), report.result_sha256.as_ref());
    assert_eq!(input_sha256, &result.input_sha256);
    let last = service.last_linear_analysis().unwrap().unwrap();
    assert!(last.current);
    // Registro derivado não é edição desfazível.
    let history = service.transaction_history().unwrap();
    assert_ne!(
        history.undo_command_id,
        history.receipts.last().map(|r| r.command_id)
    );
}

#[test]
fn changing_material_support_or_action_invalidates_the_recorded_result() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory, all_scopes());
    let (project, ids) = build(&service);

    let first = run(&service, project.revision);
    let record = first.record_id.unwrap();
    let revision = service.read().unwrap().revision;
    service
        .edit_model(
            revision,
            ModelEdit::SetMaterial {
                material_id: ids.material_id,
                material: material(210.0),
            },
        )
        .unwrap();
    assert_eq!(record_state(&service, record), ResultState::Stale);
    assert!(!service.last_linear_analysis().unwrap().unwrap().current);

    let second = run(&service, service.read().unwrap().revision);
    let record = second.record_id.unwrap();
    assert!(service.last_linear_analysis().unwrap().unwrap().current);
    let mut pinned = [SupportCondition::Fixed {}; 6];
    pinned[3] = SupportCondition::Free {};
    service
        .edit_model(
            service.read().unwrap().revision,
            ModelEdit::EditMechanics {
                command: MechanicsEdit::PutSupport {
                    id: ids.support_id,
                    support: support(ids.start, pinned),
                },
            },
        )
        .unwrap();
    assert_eq!(record_state(&service, record), ResultState::Stale);

    let third = run(&service, service.read().unwrap().revision);
    let record = third.record_id.unwrap();
    service
        .edit_model(
            service.read().unwrap().revision,
            ModelEdit::SetNodalAction {
                action_id: ids.action_id,
                action: action(ids.end, -2.0 * LOAD_KN),
            },
        )
        .unwrap();
    assert_eq!(record_state(&service, record), ResultState::Stale);
    assert!(!service.last_linear_analysis().unwrap().unwrap().current);
}

#[test]
fn refusals_conflicts_scopes_and_cancellation_leave_the_project_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory, all_scopes());
    let (project, ids) = build(&service);

    // Revisão desatualizada.
    let error = service
        .run_linear_analysis(
            project.revision - 1,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.code(), "revision_conflict");

    // Cancelamento antes de iniciar o processo.
    let error = service
        .run_linear_analysis(
            project.revision,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(true),
        )
        .unwrap_err();
    assert_eq!(error.code(), "analysis_cancelled");
    assert_eq!(service.read().unwrap().revision, project.revision);

    // Sem escopo de cálculo.
    let reader = self::service(&directory, vec![AccessScope::Read, AccessScope::Model]);
    assert!(matches!(
        reader.run_linear_analysis(
            project.revision,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(false)
        ),
        Err(AppError::PermissionDenied)
    ));

    // Cálculo sem escopo de modelo: resultado devolvido, nada gravado.
    let calculator = self::service(
        &directory,
        vec![AccessScope::Read, AccessScope::Calculation],
    );
    let report = calculator
        .run_linear_analysis(
            project.revision,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(report.status, "solved");
    assert!(report.record_id.is_none() && report.record_note.is_some());
    let report_fixed = report.clone();
    assert_eq!(service.read().unwrap().revision, project.revision);
    assert!(calculator.last_linear_analysis().unwrap().unwrap().current);

    // Apoio unilateral: recusa localizada antes do cálculo, sem registro.
    let mut contact = [SupportCondition::Fixed {}; 6];
    contact[2] = SupportCondition::Unilateral {
        prevents: ContactSense::Negative,
        stiffness: None,
    };
    let project = service
        .edit_model(
            project.revision,
            ModelEdit::EditMechanics {
                command: MechanicsEdit::PutSupport {
                    id: ids.support_id,
                    support: support(ids.start, contact),
                },
            },
        )
        .unwrap();
    let report = run(&service, project.revision);
    assert_eq!(report.status, "refused_by_translation");
    assert!(report.result.is_none() && report.record_id.is_none());
    let refusal = report
        .translation_issues
        .iter()
        .find(|issue| issue.code == "unilateral_requires_pru_026")
        .unwrap();
    assert_eq!(refusal.entity_ids, vec![ids.support_id]);
    assert_eq!(service.read().unwrap().revision, project.revision);
    assert!(!service.last_linear_analysis().unwrap().unwrap().current);

    // PRU-026: com a opção de segunda ordem (primeira ordem com conjunto
    // ativo) o mesmo apoio é calculado. A ponta carregada para baixo empurra
    // o engaste contra o contato: o contato fica ativo e a resposta é a do
    // engaste completo calculada acima.
    let options = LinearAnalysisOptions {
        second_order: Some(prumo_solver::NonlinearSettings {
            formulation: prumo_solver::GeometricFormulation::FirstOrder,
            ..Default::default()
        }),
        ..LinearAnalysisOptions::default()
    };
    let contact_report = service
        .run_linear_analysis(project.revision, options, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        contact_report.status,
        "solved",
        "{:?}",
        contact_report.result.as_ref().map(|r| &r.diagnostics)
    );
    let result = contact_report.result.as_ref().unwrap();
    let support_state = &result.nonlinear.as_ref().unwrap().cases[0].supports[0];
    assert!(support_state.engaged);
    let linear = report_fixed.result.as_ref().unwrap();
    // Same field to round-off (the nonlinear path subdivides the bar).
    for (a, b) in result.cases[0]
        .displacements
        .iter()
        .zip(&linear.cases[0].displacements)
    {
        assert_eq!(a.node, b.node);
        let (ta, tb) = (a.translation_m.unwrap(), b.translation_m.unwrap());
        for k in 0..3 {
            assert!((ta[k] - tb[k]).abs() <= 1.0e-9 * 1.0e-3, "{ta:?} {tb:?}");
        }
    }
    assert!(contact_report.record_id.is_some());
}

#[test]
fn unsupported_worker_path_is_reported_without_touching_the_project() {
    let directory = tempfile::tempdir().unwrap();
    let service = service(&directory, all_scopes());
    let (project, _) = build(&service);
    let missing = service.with_solver_worker(directory.path().join("inexistente"));
    let error = missing
        .run_linear_analysis(
            project.revision,
            LinearAnalysisOptions::default(),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error.code(), "analysis_engine_unavailable");
    assert_eq!(service.read().unwrap().revision, project.revision);
}
