//! PRU-020: guided review before calculation. Each defect case is written by
//! hand and checked against the expected code, step, severity and location.
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::framing::{
    self, FramingEdit, FramingInput, MemberKind, MemberPath, SectionStation,
};
use prumo_domain::layout::{LayoutEdit, LayoutPoint};
use prumo_domain::mechanics::{
    HypothesisTemplate, MechanicsEdit, RestraintFrame, SupportCondition, SupportInput,
};
use prumo_domain::model::*;
use prumo_domain::registry::{NormativePackage, RegistryCatalog};
use prumo_domain::review::{self, ReviewEdit, Severity, Step, StepStatus};
use prumo_domain::surfaces::{
    EdgeBehavior, EdgeCondition, LocalPoint, SurfaceEdit, SurfaceFrame, SurfaceKind, SurfaceSpec,
};
use prumo_domain::units::*;
use prumo_domain::{ChangeRecord, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use std::collections::BTreeMap;
use uuid::Uuid;

fn empty() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Conjuntos".into(),
        revision: 1,
        units: LengthUnit::Metre,
        objects: vec![],
        environments: vec![],
        networks: vec![],
        ports: vec![],
        connections: vec![],
        history: vec![ChangeRecord {
            revision: 1,
            actor: "ensaio".into(),
            operation: "create".into(),
            timestamp_unix_ms: 0,
        }],
        normative: Default::default(),
        model: Default::default(),
        dependencies: Default::default(),
        extensions: BTreeMap::new(),
    }
}

fn apply(project: &mut Project, edit: ModelEdit) -> ModelChange {
    let change = apply_model_edit(project, edit, "ensaio").unwrap();
    project.revision += 1;
    project.history.push(ChangeRecord {
        revision: project.revision,
        actor: "ensaio".into(),
        operation: "edit_model".into(),
        timestamp_unix_ms: project.revision,
    });
    project.validate().unwrap();
    change
}

/// Same as `apply` without the full-project validation: used to build large
/// fixtures quickly. Every pattern edit below is still validated.
fn apply_fast(project: &mut Project, edit: ModelEdit) {
    apply_model_edit(project, edit, "ensaio").unwrap();
    project.revision += 1;
    project.history.push(ChangeRecord {
        revision: project.revision,
        actor: "ensaio".into(),
        operation: "edit_model".into(),
        timestamp_unix_ms: project.revision,
    });
}

struct Base {
    project: Project,
    material: Uuid,
    section: Uuid,
}

fn section(project: &mut Project, name: &str, width: f64) -> Uuid {
    let id = Uuid::new_v4();
    apply(
        project,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id,
                revision: 1,
                name: name.into(),
                source: CatalogSource {
                    publisher: "Fixture própria".into(),
                    reference: "Dimensões".into(),
                    edition: "1".into(),
                    revision: "1".into(),
                    data_license: "Fixture própria".into(),
                    original_record: None,
                },
                applicability: vec![],
                customization: None,
                payload: CatalogPayload::Section {
                    shape: SectionShape::Rectangle {
                        width_m: width,
                        height_m: 0.4,
                    },
                },
            },
        },
    );
    id
}

fn material(project: &mut Project, name: &str) -> Uuid {
    apply(
        project,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: name.into(),
                family: MaterialFamily::Concrete,
                elastic_modulus: PressureInput {
                    value: 25.0,
                    unit: PressureUnit::Gigapascal,
                },
                density: DensityInput {
                    value: 2500.0,
                    unit: DensityUnit::KilogramPerCubicMetre,
                },
                poisson_ratio: 0.2,
            },
        },
    )
    .created_ids[0]
}

fn base() -> Base {
    let mut project = empty();
    let material_a = material(&mut project, "Concreto A");
    let section_a = section(&mut project, "20x40", 0.2);
    let mut levels = [Uuid::nil(); 3];
    for (k, level) in levels.iter_mut().enumerate() {
        *level = Uuid::new_v4();
        apply(
            &mut project,
            ModelEdit::EditLayout {
                command: LayoutEdit::PutLevel {
                    id: *level,
                    name: format!("N{k}"),
                    elevation: format!("{} m", 3 * k),
                },
            },
        );
    }
    let _ = levels;
    Base {
        project,
        material: material_a,
        section: section_a,
    }
}

fn coords(values: [f64; 3]) -> LayoutPoint {
    LayoutPoint::Coordinates {
        position: PointInput {
            values,
            unit: LengthUnit::Metre,
        },
    }
}

fn put(
    base: &mut Base,
    name: &str,
    kind: MemberKind,
    a: [f64; 3],
    b: [f64; 3],
    connections: [Option<Uuid>; 2],
) -> (Uuid, framing::FramingRecord) {
    let id = Uuid::new_v4();
    let (material, section) = (base.material, base.section);
    apply_fast(
        &mut base.project,
        ModelEdit::EditFraming {
            command: FramingEdit::PutMember {
                id,
                input: Box::new(FramingInput {
                    name: name.into(),
                    kind,
                    path: MemberPath::Straight {
                        start: coords(a),
                        end: coords(b),
                    },
                    material_id: material,
                    sections: vec![SectionStation {
                        fraction: 0.0,
                        section_id: section,
                    }],
                    variation: framing::SectionVariation::Constant,
                    alignment: framing::SectionAlignment::Centroid,
                    eccentricity: PointInput {
                        values: [0.0; 3],
                        unit: LengthUnit::Metre,
                    },
                    roll_degrees: 0.0,
                    connections,
                }),
            },
        },
    );
    let record = framing::metadata(base.project.objects.iter().find(|o| o.id == id).unwrap())
        .unwrap()
        .unwrap();
    (id, record)
}

fn slab(base: &mut Base, name: &str, z: f64, material: Option<Uuid>, beam: Option<Uuid>) -> Uuid {
    let before: std::collections::BTreeSet<_> = base.project.objects.iter().map(|o| o.id).collect();
    apply(
        &mut base.project,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Create {
                surface: SurfaceSpec {
                    name: name.into(),
                    role: PhysicalRole::AnalyticalSource,
                    material_id: material,
                    environment_id: None,
                    frame: SurfaceFrame {
                        origin_m: Point3::try_from([0., 0., z]).unwrap(),
                        u: [1., 0., 0.],
                        v: [0., 1., 0.],
                    },
                    kind: SurfaceKind::SolidSlab {},
                    outline: vec![
                        LocalPoint { x_m: 0., y_m: 0. },
                        LocalPoint { x_m: 5., y_m: 0. },
                        LocalPoint { x_m: 5., y_m: 4. },
                        LocalPoint { x_m: 0., y_m: 4. },
                    ],
                    openings: vec![],
                    thickness_m: 0.12,
                    regions: vec![],
                    supports: vec![],
                    edge_conditions: beam
                        .map(|b| {
                            vec![EdgeCondition {
                                edge: 0,
                                behavior: EdgeBehavior::CandidateSupport { object_id: b },
                            }]
                        })
                        .unwrap_or_default(),
                },
            },
        },
    );
    *base
        .project
        .objects
        .iter()
        .map(|o| o.id)
        .filter(|id| !before.contains(id))
        .collect::<Vec<_>>()
        .first()
        .unwrap()
}

fn load(base: &mut Base, name: &str, node: Uuid) {
    apply(
        &mut base.project,
        ModelEdit::AddNodalAction {
            action: NodalActionInput {
                name: name.into(),
                application_node_id: node,
                force: ForceInput {
                    values: [0., 0., -10.],
                    unit: ForceUnit::Kilonewton,
                },
                couple: MomentInput {
                    values: [0., 0., 0.],
                    unit: MomentUnit::KilonewtonMetre,
                },
                frame: ActionFrame::Engineering {},
            },
        },
    );
}

/// A correct portal: two fixed columns, a beam on their tops, a slab on the
/// beam, one load and an active normative package.
fn portal() -> (Base, Uuid) {
    let mut base = base();
    let catalog: RegistryCatalog =
        serde_json::from_str(include_str!("../../prumo-registry/data/catalogue.json")).unwrap();
    base.project.normative.active = Some(NormativePackage::from_catalog(&catalog).unwrap());
    base.project.normative.catalog = Some(catalog);
    let (_, p1) = put(
        &mut base,
        "P1",
        MemberKind::Column,
        [0., 0., 0.],
        [0., 0., 3.],
        [None, None],
    );
    let (_, p2) = put(
        &mut base,
        "P2",
        MemberKind::Column,
        [5., 0., 0.],
        [5., 0., 3.],
        [None, None],
    );
    let (beam, _) = put(
        &mut base,
        "V1",
        MemberKind::Beam,
        [0., 0., 3.],
        [5., 0., 3.],
        [p1.node_ids.last().copied(), p2.node_ids.last().copied()],
    );
    let material = base.material;
    slab(&mut base, "L1", 3.0, Some(material), Some(beam));
    for (name, record) in [("Base P1", &p1), ("Base P2", &p2)] {
        apply(
            &mut base.project,
            ModelEdit::EditMechanics {
                command: MechanicsEdit::PutSupport {
                    id: Uuid::new_v4(),
                    support: SupportInput {
                        name: name.into(),
                        node_id: record.node_ids[0],
                        frame: RestraintFrame::Engineering {},
                        conditions: [SupportCondition::Fixed {}; 6],
                        template: HypothesisTemplate::Fixed,
                        justification: "Bloco de fundação.".into(),
                    },
                },
            },
        );
    }
    let top = *p1.node_ids.last().unwrap();
    load(&mut base, "Equipamento", top);
    (base, top)
}

fn codes(report: &review::ReviewReport) -> Vec<(String, Severity, Step)> {
    report
        .findings
        .iter()
        .map(|f| (f.code.clone(), f.severity, f.step))
        .collect()
}

fn readable(report: &review::ReviewReport) {
    for f in &report.findings {
        for text in [&f.title, &f.cause, &f.impact] {
            assert!(!text.is_empty(), "{f:?}");
            assert!(
                !text.contains("::") && !text.contains('{') && !text.contains("Error"),
                "mensagem técnica: {text}"
            );
        }
        assert!(!f.alternatives.is_empty(), "{}", f.code);
        assert_eq!(f.fingerprint.len(), 64);
    }
}

#[test]
fn a_complete_model_is_only_waiting_for_the_calculation_which_is_never_approved() {
    let (base, _) = portal();
    let report = review::report(&base.project).unwrap();
    readable(&report);
    assert_eq!(
        codes(&report),
        vec![(
            "calculation_unavailable".into(),
            Severity::Blocker,
            Step::Review
        )],
        "{:#?}",
        report.findings
    );
    assert!(report.ready_for_calculation);
    assert!(!report.validated_emission_allowed && !report.calculation_available);
    assert_eq!(report.current_step, Step::Review);
    assert!(
        report.steps[..5]
            .iter()
            .all(|s| s.status == StepStatus::Complete)
    );
    assert_eq!(report.steps[5].status, StepStatus::Blocked);
    // The missing calculation cannot be acknowledged away.
    let fingerprint = report.findings[0].fingerprint.clone();
    let mut project = base.project.clone();
    let error = apply_model_edit(
        &mut project,
        ModelEdit::EditReview {
            command: ReviewEdit::Acknowledge {
                id: Uuid::new_v4(),
                fingerprint,
                justification: "Quero emitir assim mesmo.".into(),
            },
        },
        "ensaio",
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("impedimento"), "{error}");
}

#[test]
fn disconnected_column_is_a_located_geometry_blocker() {
    let (mut base, _) = portal();
    let (p3, _) = put(
        &mut base,
        "P3",
        MemberKind::Column,
        [10., 0., 0.],
        [10., 0., 3.],
        [None, None],
    );
    let report = review::report(&base.project).unwrap();
    readable(&report);
    let finding = report
        .findings
        .iter()
        .find(|f| f.code == "disconnected_column")
        .expect("pilar desconectado");
    assert_eq!(
        (finding.severity, finding.step),
        (Severity::Blocker, Step::Geometry)
    );
    assert_eq!(finding.locations[0].id, p3);
    assert!(finding.title.contains("P3"));
    // Reported once: the column's own component is not repeated as an unsupported set.
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.code == "unsupported_structure")
    );
    assert!(!report.ready_for_calculation);
    assert_eq!(report.current_step, Step::Geometry);
}

#[test]
fn slab_without_support_and_bar_without_material_block_their_steps() {
    let (mut base, _) = portal();
    let material = base.material;
    let beam = base
        .project
        .objects
        .iter()
        .find(|o| o.name == "V1")
        .unwrap()
        .id;
    let loose = slab(&mut base, "L2 solta", 6.0, Some(material), None);
    let _ = beam;
    // The structural surface itself refuses a missing material at entry.
    let mut refused = base.project.clone();
    let spec: SurfaceSpec = serde_json::from_value({
        let mut v = serde_json::to_value(
            prumo_domain::surfaces::metadata(
                base.project.objects.iter().find(|o| o.id == loose).unwrap(),
            )
            .unwrap()
            .unwrap()
            .surface,
        )
        .unwrap();
        v["material_id"] = serde_json::Value::Null;
        v
    })
    .unwrap();
    assert!(
        apply_model_edit(
            &mut refused,
            ModelEdit::EditSurfaces {
                command: SurfaceEdit::Create {
                    surface: spec.clone()
                }
            },
            "ensaio"
        )
        .is_err()
    );
    // A visual-only surface carries no load: neither support nor material is required.
    let mut visual = spec;
    visual.role = PhysicalRole::VisualOnly;
    visual.name = "Forro visual".into();
    apply(
        &mut base.project,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Create { surface: visual },
        },
    );
    let report = review::report(&base.project).unwrap();
    readable(&report);
    let find = |code: &str, id: Uuid| {
        report
            .findings
            .iter()
            .find(|f| f.code == code && f.locations.iter().any(|l| l.id == id))
    };
    let f = find("slab_without_support", loose).expect("laje sem apoio");
    assert_eq!((f.severity, f.step), (Severity::Blocker, Step::Restraints));
    assert!(f.title.contains("L2 solta"));
    assert!(
        !report
            .findings
            .iter()
            .any(|f| f.locations.iter().any(|l| l.name == "Forro visual"))
    );
    // Raw analytical bar without physical piece: missing material and no support.
    let mut project = base.project.clone();
    for (name, at) in [("A", [20., 0., 0.]), ("B", [24., 0., 0.])] {
        let edit: ModelEdit = serde_json::from_value(serde_json::json!({"edit":"add_analytical_node","name":name,"position":{"values":at,"unit":"metre"}})).unwrap();
        apply_model_edit(&mut project, edit, "ensaio").unwrap();
    }
    let nodes: Vec<_> = project
        .model
        .analytical_nodes
        .iter()
        .rev()
        .take(2)
        .map(|n| n.id)
        .collect();
    let edit: ModelEdit = serde_json::from_value(serde_json::json!({"edit":"add_analytical_member","name":"Barra solta","start_node_id":nodes[1],"end_node_id":nodes[0],"local_y":[0,1,0]})).unwrap();
    apply_model_edit(&mut project, edit, "ensaio").unwrap();
    let report = review::report(&project).unwrap();
    let raw: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.locations.iter().any(|l| l.name == "Barra solta"))
        .map(|f| f.code.as_str())
        .collect();
    assert!(
        raw.contains(&"missing_material") && raw.contains(&"unsupported_structure"),
        "{raw:?}"
    );
    let f = report
        .findings
        .iter()
        .find(|f| f.code == "missing_material")
        .unwrap();
    assert_eq!((f.severity, f.step), (Severity::Blocker, Step::Materials));
    assert!(f.title.contains("Barra solta"));
    // Order: blockers first, then confirmations, then information.
    let severities: Vec<_> = report.findings.iter().map(|f| f.severity).collect();
    let mut sorted = severities.clone();
    sorted.sort();
    assert_eq!(severities, sorted);
}

#[test]
fn duplicated_load_needs_a_justified_confirmation_that_is_traceable() {
    let (mut base, top) = portal();
    load(&mut base, "Equipamento repetido", top);
    let report = review::report(&base.project).unwrap();
    readable(&report);
    let finding = report
        .findings
        .iter()
        .find(|f| f.code == "duplicate_action")
        .expect("carga duplicada")
        .clone();
    assert_eq!(
        (finding.severity, finding.step),
        (Severity::Confirm, Step::Actions)
    );
    assert_eq!(finding.locations.len(), 3, "as duas ações e o nó");
    assert!(!report.ready_for_calculation);
    assert_eq!(report.steps[4].status, StepStatus::AwaitingConfirmation);
    // A short justification is refused; a proper one is recorded as a source.
    let short = apply_model_edit(
        &mut base.project.clone(),
        ModelEdit::EditReview {
            command: ReviewEdit::Acknowledge {
                id: Uuid::new_v4(),
                fingerprint: finding.fingerprint.clone(),
                justification: "ok".into(),
            },
        },
        "ensaio",
    );
    assert!(short.is_err());
    let ack = Uuid::new_v4();
    apply(
        &mut base.project,
        ModelEdit::EditReview {
            command: ReviewEdit::Acknowledge {
                id: ack,
                fingerprint: finding.fingerprint.clone(),
                justification: "Dois compressores idênticos no mesmo nó.".into(),
            },
        },
    );
    let index = prumo_domain::canonical::source_index_unchecked(&base.project).unwrap();
    assert!(
        index.keys().any(|k| k.id == ack
            && k.kind == prumo_domain::dependencies::SourceKind::ReviewAcknowledgement)
    );
    let report = review::report(&base.project).unwrap();
    assert!(report.ready_for_calculation);
    assert_eq!(report.steps[4].status, StepStatus::Complete);
    let confirmed = report
        .findings
        .iter()
        .find(|f| f.code == "duplicate_action")
        .unwrap();
    assert_eq!(confirmed.acknowledgement.as_ref().unwrap().actor, "ensaio");
    // A third identical load is a new situation: the old confirmation is obsolete.
    load(&mut base, "Terceira", top);
    let report = review::report(&base.project).unwrap();
    assert!(!report.ready_for_calculation);
    assert_eq!(report.obsolete_acknowledgements.len(), 1);
    // Withdrawing retires the identity.
    apply(
        &mut base.project,
        ModelEdit::EditReview {
            command: ReviewEdit::Withdraw { id: ack },
        },
    );
    assert!(
        base.project.model.identities[&ack]
            .retired_revision
            .is_some()
    );
}

#[test]
fn validated_emission_gate_lists_every_blocker_and_refuses_even_a_complete_model() {
    let (base, _) = portal();
    let error = review::emission_gate(&base.project)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Revisão: Cálculo ainda não disponível"),
        "{error}"
    );
    let mut broken = base;
    put(
        &mut broken,
        "P9",
        MemberKind::Column,
        [30., 0., 0.],
        [30., 0., 3.],
        [None, None],
    );
    let error = review::emission_gate(&broken.project)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Geometria: Pilar 'P9' desconectado"),
        "{error}"
    );
}
