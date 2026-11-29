use prumo_domain::model::{
    ActionFrame, MaterialFamily, MaterialInput, ModelEdit, NodalActionInput, PhysicalRole,
    PointInput, apply_model_edit,
};
use prumo_domain::precalculation::{
    self, Freedom, MemberEnd, MemberRelease, NodeSupport, PrecalculationEdit, Review, RigidLink,
    Severity,
};
use prumo_domain::surfaces::{
    LocalPoint, SurfaceEdit, SurfaceFrame, SurfaceKind, SurfaceOpening, SurfaceSpec, SurfaceSupport,
};
use prumo_domain::units::{
    DensityInput, DensityUnit, ForceInput, ForceUnit, MomentInput, MomentUnit, PressureInput,
    PressureUnit,
};
use prumo_domain::{ChangeRecord, Discipline, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use uuid::Uuid;

fn project() -> Project {
    let mut project = Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Contraprovas de pré-cálculo".into(),
        revision: 1,
        units: LengthUnit::Metre,
        objects: vec![],
        environments: vec![],
        networks: vec![],
        ports: vec![],
        connections: vec![],
        history: vec![ChangeRecord {
            revision: 1,
            actor: "revisor".into(),
            operation: "create".into(),
            timestamp_unix_ms: 0,
        }],
        normative: Default::default(),
        model: Default::default(),
        dependencies: Default::default(),
        extensions: Default::default(),
    };
    edit(
        &mut project,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Material da fixture".into(),
                family: MaterialFamily::Concrete,
                elastic_modulus: PressureInput {
                    value: 25.0,
                    unit: PressureUnit::Gigapascal,
                },
                density: DensityInput {
                    value: 2400.0,
                    unit: DensityUnit::KilogramPerCubicMetre,
                },
                poisson_ratio: 0.2,
            },
        },
    );
    project
}

fn edit(project: &mut Project, edit: ModelEdit) {
    apply_model_edit(project, edit, "revisor").expect("contrato editável");
    project.revision += 1;
    project.history.push(ChangeRecord {
        revision: project.revision,
        actor: "revisor".into(),
        operation: "model.edit".into(),
        timestamp_unix_ms: project.revision,
    });
    project.validate().expect("projeto persistível");
}

fn stage(project: &mut Project, command: PrecalculationEdit) {
    edit(project, ModelEdit::EditPrecalculation { command });
}

fn point(values: [f64; 3]) -> PointInput {
    PointInput {
        values,
        unit: LengthUnit::Metre,
    }
}

fn node(project: &mut Project, name: &str, position: [f64; 3]) -> Uuid {
    edit(
        project,
        ModelEdit::AddAnalyticalNode {
            name: name.into(),
            position: point(position),
        },
    );
    project.model.analytical_nodes.last().unwrap().id
}

fn pillar(project: &mut Project, name: &str) -> (Uuid, Uuid, Uuid, Uuid) {
    let start = [1.0, 1.0, -3.0];
    let end = [1.0, 1.0, 0.0];
    let base = node(project, &format!("Base de {name}"), start);
    let top = node(project, &format!("Topo de {name}"), end);
    edit(
        project,
        ModelEdit::AddAnalyticalMember {
            name: name.into(),
            start_node_id: base,
            end_node_id: top,
            local_y: [0.0, 1.0, 0.0],
        },
    );
    let member = project.model.analytical_members.last().unwrap().id;
    edit(
        project,
        ModelEdit::AddPhysical {
            name: name.into(),
            discipline: Discipline::Structure,
            start: point(start),
            end: point(end),
            role: PhysicalRole::AnalyticalSource,
            material_id: Some(project.model.materials[0].id),
            environment_id: None,
        },
    );
    let physical = project.objects.last().unwrap().id;
    edit(
        project,
        ModelEdit::LinkPhysicalAnalytical {
            physical_id: physical,
            analytical_id: member,
        },
    );
    (physical, member, base, top)
}

fn support(project: &mut Project, node_id: Uuid, freedoms: [Freedom; 6]) {
    stage(
        project,
        PrecalculationEdit::PutSupport {
            support: NodeSupport {
                id: Uuid::new_v4(),
                node_id,
                rotation_to_engineering: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                freedoms,
                justification: "Hipótese da contraprova".into(),
            },
        },
    );
}

fn fixed(project: &mut Project, node_id: Uuid) {
    support(project, node_id, std::array::from_fn(|_| Freedom::Fixed {}));
}

fn action(project: &mut Project, node_id: Uuid, name: &str, value: f64, unit: ForceUnit) -> Uuid {
    edit(
        project,
        ModelEdit::AddNodalAction {
            action: NodalActionInput {
                name: name.into(),
                application_node_id: node_id,
                force: ForceInput {
                    values: [0.0, 0.0, value],
                    unit,
                },
                couple: MomentInput {
                    values: [0.0; 3],
                    unit: MomentUnit::NewtonMetre,
                },
                frame: ActionFrame::Engineering {},
            },
        },
    );
    project.model.actions.last().unwrap().id
}

fn review(project: &Project) -> Review {
    let before = serde_json::to_value(project).unwrap();
    let report = precalculation::review(project).expect("revisão do modelo válido");
    assert_eq!(report.project_id, project.id);
    assert_eq!(report.revision, project.revision);
    assert!(!report.calculation_approved);
    assert_eq!(serde_json::to_value(project).unwrap(), before);
    report
}

fn finds(report: &Review, code: &str, entity: Option<Uuid>) -> bool {
    report
        .findings
        .iter()
        .any(|f| f.code == code && f.entity_id == entity)
}

fn assert_blocker(report: &Review, code: &str, entity: Uuid) {
    assert!(
        report.findings.iter().any(|finding| {
            finding.code == code
                && finding.entity_id == Some(entity)
                && finding.severity == Severity::Blocker
                && !finding.explanation.is_empty()
                && !finding.consequence.is_empty()
                && !finding.suggested_action.is_empty()
        }),
        "esperava {code} em {entity}, obtidos {:?}",
        report.findings,
    );
    assert!(!report.ready_for_engineering_calculation);
}

#[test]
fn pilar_e_acao_coincidentes_com_trecho_apoiado_nao_herdam_vinculo() {
    let mut p = project();
    let (_, _, grounded_base, grounded_top) = pillar(&mut p, "Pilar apoiado");
    let (physical, _, loose_base, loose_top) = pillar(&mut p, "Pilar sem apoio");
    fixed(&mut p, grounded_base);
    let grounded_action = action(
        &mut p,
        grounded_top,
        "Ação apoiada",
        -1.0,
        ForceUnit::Kilonewton,
    );
    let loose_action = action(
        &mut p,
        loose_top,
        "Ação suspensa",
        -1.0,
        ForceUnit::Kilonewton,
    );
    let report = review(&p);
    assert_blocker(&report, "physical_load_path_missing", physical);
    assert_blocker(&report, "action_load_path_missing", loose_action);
    assert!(!finds(
        &report,
        "action_load_path_missing",
        Some(grounded_action)
    ));
    assert!(finds(&report, "coincident_nodes", Some(loose_base)));

    stage(
        &mut p,
        PrecalculationEdit::PutRigidLink {
            link: RigidLink {
                id: Uuid::new_v4(),
                independent_node_id: grounded_base,
                dependent_node_id: loose_base,
                justification: "Ligação rígida declarada na contraprova".into(),
            },
        },
    );
    let report = review(&p);
    assert!(!finds(
        &report,
        "action_load_path_missing",
        Some(loose_action)
    ));
    assert!(!finds(
        &report,
        "physical_load_path_missing",
        Some(physical)
    ));
    assert!(report.ready_for_engineering_calculation);
    assert!(finds(&report, "solver_unavailable", None));
}

#[test]
fn extremidade_sem_translacao_retida_nao_transfere_forca_ao_apoio() {
    let mut p = project();
    let (physical, member, base, top) = pillar(&mut p, "Pilar com extremidade liberada");
    fixed(&mut p, base);
    let action_id = action(&mut p, top, "Força vertical", -1.0, ForceUnit::Kilonewton);
    assert!(review(&p).ready_for_engineering_calculation);
    stage(
        &mut p,
        PrecalculationEdit::PutRelease {
            release: MemberRelease {
                id: Uuid::new_v4(),
                member_id: member,
                end: MemberEnd::Start,
                freedoms: std::array::from_fn(|i| {
                    if i < 3 {
                        Freedom::Free {}
                    } else {
                        Freedom::Fixed {}
                    }
                }),
                justification: "Sem graus translacionais retidos".into(),
            },
        },
    );
    let report = review(&p);
    assert_blocker(&report, "action_load_path_missing", action_id);
    assert_blocker(&report, "physical_load_path_missing", physical);
}

#[test]
fn caminho_que_depende_de_apoio_unilateral_permanece_condicional() {
    let mut p = project();
    let (physical, _, base, top) = pillar(&mut p, "Pilar com apoio unilateral");
    support(
        &mut p,
        base,
        std::array::from_fn(|i| {
            if i == 2 {
                Freedom::CompressionOnly {
                    stiffness_si: 1.0e6,
                }
            } else {
                Freedom::Free {}
            }
        }),
    );
    let action_id = action(&mut p, top, "Força vertical", -1.0, ForceUnit::Kilonewton);
    let report = review(&p);
    assert_blocker(&report, "conditional_action_load_path", action_id);
    assert_blocker(&report, "conditional_physical_load_path", physical);
    assert!(!finds(&report, "action_load_path_missing", Some(action_id)));
    assert!(finds(&report, "unilateral_support", Some(base)));
}

fn rectangle(min: f64, max: f64) -> Vec<LocalPoint> {
    vec![
        LocalPoint::new(min, min),
        LocalPoint::new(max, min),
        LocalPoint::new(max, max),
        LocalPoint::new(min, max),
    ]
}

#[test]
fn laje_sem_apoio_contato_candidato_e_apoio_em_abertura_sao_distintos() {
    let mut p = project();
    let (pillar, _, base, _) = pillar(&mut p, "Pilar de referência");
    fixed(&mut p, base);
    let mut slab = SurfaceSpec {
        name: "Laje sem caminho fechado".into(),
        role: PhysicalRole::AnalyticalSource,
        material_id: Some(p.model.materials[0].id),
        environment_id: None,
        frame: SurfaceFrame::default(),
        kind: SurfaceKind::SolidSlab {},
        outline: rectangle(0.0, 3.0),
        openings: vec![],
        thickness_m: 0.2,
        regions: vec![],
        supports: vec![],
        edge_conditions: vec![],
    };
    edit(
        &mut p,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Create {
                surface: slab.clone(),
            },
        },
    );
    let id = p.objects.last().unwrap().id;
    assert_blocker(&review(&p), "unsupported_surface", id);
    slab.supports.push(SurfaceSupport {
        object_id: pillar,
        point: LocalPoint::new(1.0, 1.0),
    });
    edit(
        &mut p,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Update {
                object_id: id,
                surface: slab.clone(),
            },
        },
    );
    let report = review(&p);
    assert_blocker(&report, "conditional_physical_load_path", id);
    assert!(!finds(&report, "unsupported_surface", Some(id)));
    slab.openings.push(SurfaceOpening {
        name: "Vazio sobre a posição declarada".into(),
        outline: rectangle(0.5, 1.5),
    });
    edit(
        &mut p,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Update {
                object_id: id,
                surface: slab,
            },
        },
    );
    let report = review(&p);
    assert_blocker(&report, "surface_support_on_void", id);
    assert_blocker(&report, "unsupported_surface", id);
    assert!(!finds(&report, "conditional_physical_load_path", Some(id)));
}

#[test]
fn material_ausente_e_carga_duplicada_em_unidades_distintas_bloqueiam() {
    let mut p = project();
    let (physical, _, base, top) = pillar(&mut p, "Pilar sem material");
    fixed(&mut p, base);
    edit(
        &mut p,
        ModelEdit::SetPhysicalMaterial {
            object_id: physical,
            material_id: None,
        },
    );
    action(&mut p, top, "Carga 1 em N", -1000.0, ForceUnit::Newton);
    let duplicate = action(&mut p, top, "Carga 2 em kN", -1.0, ForceUnit::Kilonewton);
    let report = review(&p);
    assert_blocker(&report, "missing_material", physical);
    assert_blocker(&report, "duplicate_action", duplicate);
    let priorities: Vec<_> = report
        .findings
        .iter()
        .map(|f| match f.severity {
            Severity::Blocker => 0,
            Severity::Warning => 1,
            Severity::Info => 2,
        })
        .collect();
    assert!(priorities.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn modelo_apenas_visual_nao_fica_pronto_para_calculo() {
    let mut p = project();
    edit(
        &mut p,
        ModelEdit::AddPhysical {
            name: "Referência de tubulação".into(),
            discipline: Discipline::WaterSanitation,
            start: point([0.0; 3]),
            end: point([2.0, 0.0, 0.0]),
            role: PhysicalRole::VisualOnly,
            material_id: None,
            environment_id: None,
        },
    );
    let report = review(&p);
    assert!(!report.ready_for_engineering_calculation);
    assert!(finds(&report, "empty_model", None));
}

#[test]
fn nenhuma_acao_declarada_nao_e_confundida_com_peso_proprio_automatico() {
    let mut p = project();
    let (_, _, base, top) = pillar(&mut p, "Pilar sem ações");
    fixed(&mut p, base);
    let report = review(&p);
    assert!(finds(&report, "no_declared_actions", None));
    assert!(!report.ready_for_engineering_calculation);
    action(&mut p, top, "Ação explicitada", -1.0, ForceUnit::Kilonewton);
    assert!(review(&p).ready_for_engineering_calculation);
}
