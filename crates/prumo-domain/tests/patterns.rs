//! PRU-019: copies, linked instances, exceptions, batch edits and starter models.
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::framing::{
    self, FramingEdit, FramingInput, MemberKind, MemberPath, SectionStation,
};
use prumo_domain::identity::SourceOrigin;
use prumo_domain::layout::{self, LayoutEdit, LayoutPoint};
use prumo_domain::mechanics::{
    self, HypothesisTemplate, MechanicsEdit, RestraintFrame, SupportCondition, SupportInput,
};
use prumo_domain::model::*;
use prumo_domain::patterns::{self, PatternEdit, StarterInput, StarterKind};
use prumo_domain::surfaces::{
    self, EdgeBehavior, EdgeCondition, LocalPoint, SurfaceEdit, SurfaceFrame, SurfaceKind,
    SurfaceOpening, SurfaceSpec, SurfaceSupport,
};
use prumo_domain::units::*;
use prumo_domain::{ChangeRecord, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use std::collections::{BTreeMap, BTreeSet};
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

fn try_pattern(project: &mut Project, command: PatternEdit) -> Result<ModelChange, String> {
    let before = project.clone();
    match apply_model_edit(project, ModelEdit::EditPatterns { command }, "ensaio") {
        Ok(change) => {
            project.revision += 1;
            project.history.push(ChangeRecord {
                revision: project.revision,
                actor: "ensaio".into(),
                operation: "edit_model".into(),
                timestamp_unix_ms: project.revision,
            });
            project.validate().unwrap();
            Ok(change)
        }
        Err(error) => {
            assert_eq!(*project, before);
            Err(error.to_string())
        }
    }
}

struct Base {
    project: Project,
    material: Uuid,
    material_b: Uuid,
    section: Uuid,
    section_b: Uuid,
    levels: [Uuid; 3],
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
    let material_b = material(&mut project, "Concreto B");
    let section_a = section(&mut project, "20x40", 0.2);
    let section_b = section(&mut project, "25x40", 0.25);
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
    Base {
        project,
        material: material_a,
        material_b,
        section: section_a,
        section_b,
        levels,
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

/// Storey N1: two columns N0→N1, a beam between their tops, a slab with an
/// opening supported by the beam, a load at a column top and a fixed support.
fn storey(base: &mut Base) -> (Vec<Uuid>, Uuid, Uuid) {
    let (c1, r1) = put(
        base,
        "P1",
        MemberKind::Column,
        [0., 0., 0.],
        [0., 0., 3.],
        [None, None],
    );
    let (c2, r2) = put(
        base,
        "P2",
        MemberKind::Column,
        [5., 0., 0.],
        [5., 0., 3.],
        [None, None],
    );
    let top1 = *r1.node_ids.last().unwrap();
    let top2 = *r2.node_ids.last().unwrap();
    let (beam, _) = put(
        base,
        "V1",
        MemberKind::Beam,
        [0., 0., 3.],
        [5., 0., 3.],
        [Some(top1), Some(top2)],
    );
    let before: BTreeSet<_> = base.project.objects.iter().map(|o| o.id).collect();
    let material = base.material;
    apply(
        &mut base.project,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Create {
                surface: SurfaceSpec {
                    name: "L1".into(),
                    role: PhysicalRole::AnalyticalSource,
                    material_id: Some(material),
                    environment_id: None,
                    frame: SurfaceFrame {
                        origin_m: Point3::try_from([0., 0., 3.]).unwrap(),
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
                    openings: vec![SurfaceOpening {
                        name: "Shaft".into(),
                        outline: vec![
                            LocalPoint { x_m: 2., y_m: 2. },
                            LocalPoint { x_m: 3., y_m: 2. },
                            LocalPoint { x_m: 3., y_m: 3. },
                            LocalPoint { x_m: 2., y_m: 3. },
                        ],
                    }],
                    thickness_m: 0.12,
                    regions: vec![],
                    supports: vec![SurfaceSupport {
                        object_id: beam,
                        point: LocalPoint { x_m: 2.5, y_m: 0. },
                    }],
                    edge_conditions: vec![EdgeCondition {
                        edge: 0,
                        behavior: EdgeBehavior::CandidateSupport { object_id: beam },
                    }],
                },
            },
        },
    );
    let slab = *base
        .project
        .objects
        .iter()
        .map(|o| o.id)
        .filter(|id| !before.contains(id))
        .collect::<Vec<_>>()
        .first()
        .unwrap();
    apply(
        &mut base.project,
        ModelEdit::AddNodalAction {
            action: NodalActionInput {
                name: "Carga de equipamento".into(),
                application_node_id: top1,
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
    let beam_member =
        framing::metadata(base.project.objects.iter().find(|o| o.id == beam).unwrap())
            .unwrap()
            .unwrap()
            .member_ids[0];
    apply(
        &mut base.project,
        ModelEdit::EditMechanics {
            command: MechanicsEdit::PutRelease {
                id: Uuid::new_v4(),
                release: mechanics::ReleaseInput {
                    member_id: beam_member,
                    end: mechanics::MemberEnd::Start,
                    conditions: [
                        mechanics::EndCondition::Continuous {},
                        mechanics::EndCondition::Continuous {},
                        mechanics::EndCondition::Continuous {},
                        mechanics::EndCondition::Continuous {},
                        mechanics::EndCondition::Released {},
                        mechanics::EndCondition::Continuous {},
                    ],
                    template: HypothesisTemplate::Hinge,
                    justification: "Ligação articulada da viga.".into(),
                },
            },
        },
    );
    let base_node = r1.node_ids[0];
    apply(
        &mut base.project,
        ModelEdit::EditMechanics {
            command: MechanicsEdit::PutSupport {
                id: Uuid::new_v4(),
                support: SupportInput {
                    name: "Base P1".into(),
                    node_id: base_node,
                    frame: RestraintFrame::Engineering {},
                    conditions: [SupportCondition::Fixed {}; 6],
                    template: HypothesisTemplate::Fixed,
                    justification: "Fundação.".into(),
                },
            },
        },
    );
    (vec![c1, c2, beam, slab], beam, slab)
}

#[test]
fn copying_a_storey_creates_new_identities_and_keeps_shared_entities_single() {
    let mut base = base();
    let (originals, beam, slab) = storey(&mut base);
    let found: BTreeSet<_> = patterns::objects_on_level(&base.project, base.levels[1])
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(
        found,
        originals.iter().copied().collect(),
        "pavimento = laje, viga e pilares que terminam no nível"
    );
    let counts = |p: &Project| {
        (
            p.model.materials.len(),
            prumo_domain::catalogue::project_catalogue(p)
                .unwrap()
                .entries
                .len(),
            layout::state(p).unwrap().levels.len(),
        )
    };
    let shared_before = counts(&base.project);
    let objects_before = base.project.objects.len();
    let actions_before = base.project.model.actions.len();
    let (group, instance) = (Uuid::new_v4(), Uuid::new_v4());
    try_pattern(
        &mut base.project,
        PatternEdit::CopyLevel {
            group_id: group,
            instance_id: instance,
            name: "Tipo 2".into(),
            from_level_id: base.levels[1],
            to_level_id: base.levels[2],
            linked: true,
            stack_on_source: true,
        },
    )
    .unwrap();
    let p = &base.project;
    assert_eq!(
        counts(p),
        shared_before,
        "materiais, seções e níveis não são duplicados"
    );
    assert_eq!(p.objects.len(), objects_before + 4);
    assert_eq!(
        p.model.actions.len(),
        actions_before + 1,
        "a carga acompanha o nó copiado"
    );
    let state = patterns::state(p).unwrap();
    let inst = &state.groups[0].instances[0];
    let map: BTreeMap<_, _> = inst
        .members
        .iter()
        .map(|m| (m.base_id, m.copy_id))
        .collect();
    for original in &originals {
        let copy = map[original];
        assert_ne!(copy, *original);
        match &p.model.identities[&copy].origin {
            SourceOrigin::Derived { operation } => {
                assert!(
                    operation.contains(&original.to_string())
                        && operation.contains(&instance.to_string()),
                    "{operation}"
                )
            }
            other => panic!("origem não rastreada: {other:?}"),
        }
    }
    // The copied slab keeps its opening and is supported by the copied beam.
    let copied_slab = surfaces::inspect(p, map[&slab]).unwrap().surface;
    assert_eq!(copied_slab.openings.len(), 1);
    assert_eq!(copied_slab.supports[0].object_id, map[&beam]);
    assert_eq!(
        copied_slab.edge_conditions[0].behavior,
        EdgeBehavior::CandidateSupport {
            object_id: map[&beam]
        }
    );
    assert!((copied_slab.frame.origin_m.as_array()[2] - 6.0).abs() < 1e-12);
    // Columns now span N1→N2 and stand on the source column tops (explicit opt-in).
    let source_top = *framing::metadata(p.objects.iter().find(|o| o.id == originals[0]).unwrap())
        .unwrap()
        .unwrap()
        .node_ids
        .last()
        .unwrap();
    let copied_column = framing::metadata(
        p.objects
            .iter()
            .find(|o| o.id == map[&originals[0]])
            .unwrap(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(copied_column.node_ids[0], source_top);
    assert!(
        inst.notes.iter().any(|n| n.contains("empilhamento")),
        "{:?}",
        inst.notes
    );
    // The copied beam is connected to the copied column tops, not to the originals.
    let copied_beam = framing::metadata(p.objects.iter().find(|o| o.id == map[&beam]).unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        copied_beam.input.connections[0],
        Some(*copied_column.node_ids.last().unwrap())
    );
    // Mechanical hypotheses of copied members/nodes are copied, not shared.
    let hyp = mechanics::state(p).unwrap();
    assert_eq!(hyp.releases.len(), 2);
    assert_eq!(
        hyp.supports.len(),
        1,
        "o apoio da base de P1 não pertence ao nó copiado: com empilhamento, a base da cópia é o topo de P1"
    );
}

#[test]
fn linked_instances_follow_the_base_while_a_local_exception_stays_distinct() {
    let mut base = base();
    let (beam, _) = put(
        &mut base,
        "V base",
        MemberKind::Beam,
        [0., 0., 3.],
        [4., 0., 3.],
        [None, None],
    );
    let group = Uuid::new_v4();
    let instances = [Uuid::new_v4(), Uuid::new_v4()];
    for (k, instance) in instances.iter().enumerate() {
        try_pattern(
            &mut base.project,
            PatternEdit::CopySet {
                group_id: group,
                instance_id: *instance,
                name: format!("Cópia {}", k + 1),
                object_ids: if k == 0 { vec![beam] } else { vec![] },
                translation: PointInput {
                    values: [0., 5. * (k as f64 + 1.), 0.],
                    unit: LengthUnit::Metre,
                },
                linked: true,
            },
        )
        .unwrap();
    }
    let copies: Vec<Uuid> = patterns::state(&base.project).unwrap().groups[0]
        .instances
        .iter()
        .map(|i| i.members[0].copy_id)
        .collect();
    // Local change on the second copy: becomes an exception.
    let material_b = base.material_b;
    try_pattern(
        &mut base.project,
        PatternEdit::BatchAssign {
            object_ids: vec![copies[1]],
            material_id: Some(material_b),
            section_id: None,
            level_map: None,
        },
    )
    .unwrap();
    // Base changes its section.
    let section_b = base.section_b;
    try_pattern(
        &mut base.project,
        PatternEdit::BatchAssign {
            object_ids: vec![beam],
            material_id: None,
            section_id: Some(section_b),
            level_map: None,
        },
    )
    .unwrap();
    let plan = patterns::propagation_plan(&base.project, group).unwrap();
    let actions: Vec<_> = plan.iter().map(|e| e.action.as_str()).collect();
    assert_eq!(
        actions,
        vec![
            "atualizar pela base",
            "alterada localmente: mantida como exceção"
        ]
    );
    let change = try_pattern(
        &mut base.project,
        PatternEdit::Propagate { group_id: group },
    )
    .unwrap();
    assert!(
        change.changed_ids.contains(&copies[0]) && !change.changed_ids.contains(&copies[1]),
        "{change:?}"
    );
    let input = |id: Uuid| {
        framing::metadata(base.project.objects.iter().find(|o| o.id == id).unwrap())
            .unwrap()
            .unwrap()
            .input
    };
    assert_eq!(
        input(copies[0]).sections[0].section_id,
        section_b,
        "cópia vinculada seguiu a base"
    );
    assert_eq!(
        input(copies[1]).sections[0].section_id,
        base.section,
        "exceção preservada"
    );
    assert_eq!(input(copies[1]).material_id, material_b);
    // Position follows the instance placement, not the base.
    let y = |id: Uuid| {
        framing::metadata(base.project.objects.iter().find(|o| o.id == id).unwrap())
            .unwrap()
            .unwrap()
            .analytical_points_m[0]
            .as_array()[1]
    };
    assert_eq!((y(beam), y(copies[0]), y(copies[1])), (0.0, 5.0, 10.0));
    // Nothing left to propagate is reported instead of silently succeeding.
    assert!(
        try_pattern(
            &mut base.project,
            PatternEdit::Propagate { group_id: group }
        )
        .unwrap_err()
        .contains("Nenhuma")
    );
}

#[test]
fn batch_edit_of_hundreds_of_members_is_one_atomic_change() {
    let mut base = base();
    let mut ids = Vec::new();
    let mut members = Vec::new();
    for k in 0..300 {
        let x = k as f64;
        let id = Uuid::new_v4();
        members.push((
            id,
            FramingInput {
                name: format!("B{k}"),
                kind: MemberKind::Beam,
                path: MemberPath::Straight {
                    start: coords([x, 0., 3.]),
                    end: coords([x, 4., 3.]),
                },
                material_id: base.material,
                sections: vec![SectionStation {
                    fraction: 0.0,
                    section_id: base.section,
                }],
                variation: framing::SectionVariation::Constant,
                alignment: framing::SectionAlignment::Centroid,
                eccentricity: PointInput {
                    values: [0.0; 3],
                    unit: LengthUnit::Metre,
                },
                roll_degrees: 0.0,
                connections: [None, None],
            },
        ));
        ids.push(id);
    }
    let revision = base.project.revision + 1;
    framing::put_members(&mut base.project, members, "ensaio", revision).unwrap();
    base.project.revision = revision;
    base.project.history.push(ChangeRecord {
        revision,
        actor: "ensaio".into(),
        operation: "edit_model".into(),
        timestamp_unix_ms: 0,
    });
    base.project.validate().unwrap();
    let before = base.project.clone();
    let material_b = base.material_b;
    let change = try_pattern(
        &mut base.project,
        PatternEdit::BatchAssign {
            object_ids: ids.clone(),
            material_id: Some(material_b),
            section_id: None,
            level_map: Some([base.levels[1], base.levels[2]]),
        },
    )
    .unwrap();
    assert_eq!(change.created_ids.len(), 0);
    let changed: BTreeSet<_> = change.changed_ids.iter().copied().collect();
    assert!(ids.iter().all(|id| changed.contains(id)));
    for id in &ids {
        let record = framing::metadata(base.project.objects.iter().find(|o| o.id == *id).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(record.input.material_id, material_b);
        assert!((record.analytical_points_m[0].as_array()[2] - 6.0).abs() < 1e-12);
    }
    // One invalid object refuses the whole batch, leaving the project intact.
    let mut bad = ids.clone();
    bad.push(Uuid::new_v4());
    let snapshot = base.project.clone();
    assert!(
        try_pattern(
            &mut base.project,
            PatternEdit::BatchAssign {
                object_ids: bad,
                material_id: Some(base.material),
                section_id: None,
                level_map: None
            }
        )
        .is_err()
    );
    assert_eq!(base.project, snapshot);
    assert_ne!(before, snapshot);
}

#[test]
fn starter_models_identify_hypotheses_and_undefined_data() {
    for (kind, storeys, expected_columns, expected_slabs) in [
        (StarterKind::House, 1, 6, 2),
        (StarterKind::Building, 3, 18, 6),
        (StarterKind::Warehouse, 1, 6, 0),
    ] {
        let mut base = base();
        let id = Uuid::new_v4();
        let (material, section) = (base.material, base.section);
        try_pattern(
            &mut base.project,
            PatternEdit::CreateStarter {
                id,
                input: StarterInput {
                    name: format!("{kind:?}"),
                    kind,
                    bays_x: 2,
                    bays_y: 1,
                    span_x: "5 m".into(),
                    span_y: "450 cm".into(),
                    storey_height: "3 m".into(),
                    storeys,
                    material_id: material,
                    column_section_id: section,
                    beam_section_id: section,
                    slab_thickness: "12 cm".into(),
                    roof_rise: "1,5 m".into(),
                },
            },
        )
        .unwrap();
        let p = &base.project;
        let kinds: Vec<_> = p
            .objects
            .iter()
            .filter_map(|o| framing::metadata(o).unwrap())
            .map(|r| r.input.kind)
            .collect();
        assert_eq!(
            kinds.iter().filter(|k| **k == MemberKind::Column).count(),
            expected_columns,
            "{kind:?}"
        );
        let slabs = p
            .objects
            .iter()
            .filter(|o| surfaces::metadata(o).unwrap().is_some())
            .count();
        assert_eq!(slabs, expected_slabs, "{kind:?}");
        let record = patterns::state(p)
            .unwrap()
            .starters
            .into_iter()
            .find(|s| s.id == id)
            .unwrap();
        assert!(
            record
                .undefined
                .iter()
                .any(|u| u.contains("Apoios de fundação")),
            "{kind:?}"
        );
        assert!(record.undefined.iter().any(|u| u.contains("Ações")));
        assert!(!record.hypotheses.is_empty());
        assert_eq!(
            record.environment_ids.len(),
            usize::from(storeys),
            "um ambiente por pavimento para redes futuras"
        );
        assert!(
            mechanics::state(p).unwrap().supports.is_empty(),
            "nenhum apoio inventado"
        );
        assert!(p.model.actions.is_empty(), "nenhuma carga inventada");
        if kind == StarterKind::Warehouse {
            let ridge = p
                .objects
                .iter()
                .filter_map(|o| framing::metadata(o).unwrap())
                .flat_map(|r| r.analytical_points_m)
                .map(|q| q.as_array()[2])
                .fold(0.0, f64::max);
            assert!(
                (ridge - 4.5).abs() < 1e-12,
                "cumeeira a 3 m + 1,5 m: {ridge}"
            );
        }
    }
}

#[test]
fn copy_refuses_partial_assembly_children_and_unknown_objects_atomically() {
    let mut base = base();
    let error = try_pattern(
        &mut base.project,
        PatternEdit::CopySet {
            group_id: Uuid::new_v4(),
            instance_id: Uuid::new_v4(),
            name: "X".into(),
            object_ids: vec![Uuid::new_v4()],
            translation: PointInput {
                values: [1., 0., 0.],
                unit: LengthUnit::Metre,
            },
            linked: false,
        },
    )
    .unwrap_err();
    assert!(error.contains("inexistente"), "{error}");
}

#[test]
fn truss_is_copied_whole_with_its_own_shared_nodes_and_partial_selection_is_refused() {
    let mut base = base();
    let (material, section) = (base.material, base.section);
    let truss = Uuid::new_v4();
    apply(
        &mut base.project,
        ModelEdit::EditFraming {
            command: FramingEdit::CreateTruss {
                id: truss,
                name: "T1".into(),
                points: vec![
                    coords([0., 0., 3.]),
                    coords([4., 0., 3.]),
                    coords([2., 0., 4.]),
                ],
                edges: vec![[0, 1], [1, 2], [2, 0]],
                material_id: material,
                section_id: section,
            },
        },
    );
    let bars: Vec<(Uuid, framing::FramingRecord)> = base
        .project
        .objects
        .iter()
        .filter_map(|o| {
            framing::metadata(o)
                .unwrap()
                .filter(|r| r.truss_id == Some(truss))
                .map(|r| (o.id, r))
        })
        .collect();
    assert_eq!(bars.len(), 3);
    // PRU-022: a tie of the truss stays a tie in the copy.
    let behavior = mechanics::OneWayBehavior::Cable {
        pretension_n: 5.0e3,
    };
    apply(
        &mut base.project,
        ModelEdit::EditMechanics {
            command: MechanicsEdit::PutOneWayMember {
                id: Uuid::new_v4(),
                member: mechanics::OneWayMemberInput {
                    member_id: bars[0].1.member_ids[0],
                    behavior,
                    justification: "Cabo de contraventamento.".into(),
                },
            },
        },
    );
    let nodes_before = base.project.model.analytical_nodes.len();
    let error = try_pattern(
        &mut base.project,
        PatternEdit::CopySet {
            group_id: Uuid::new_v4(),
            instance_id: Uuid::new_v4(),
            name: "Parcial".into(),
            object_ids: vec![bars[0].0],
            translation: PointInput {
                values: [0., 6., 0.],
                unit: LengthUnit::Metre,
            },
            linked: false,
        },
    )
    .unwrap_err();
    assert!(
        error.contains("treliça") || error.contains("Treliça"),
        "{error}"
    );
    try_pattern(
        &mut base.project,
        PatternEdit::CopySet {
            group_id: Uuid::new_v4(),
            instance_id: Uuid::new_v4(),
            name: "T2".into(),
            object_ids: bars.iter().map(|(id, _)| *id).collect(),
            translation: PointInput {
                values: [0., 6., 0.],
                unit: LengthUnit::Metre,
            },
            linked: false,
        },
    )
    .unwrap();
    let p = &base.project;
    assert_eq!(
        p.model.analytical_nodes.len(),
        nodes_before + 3,
        "três nós novos, compartilhados pelas barras copiadas"
    );
    let original_nodes: BTreeSet<Uuid> =
        bars.iter().flat_map(|(_, r)| r.node_ids.clone()).collect();
    let copies: Vec<_> = p
        .objects
        .iter()
        .filter_map(|o| framing::metadata(o).unwrap())
        .filter(|r| r.truss_id.is_some() && r.truss_id != Some(truss))
        .collect();
    assert_eq!(copies.len(), 3);
    let copied_nodes: BTreeSet<Uuid> = copies.iter().flat_map(|r| r.node_ids.clone()).collect();
    assert_eq!(copied_nodes.len(), 3);
    assert!(copied_nodes.is_disjoint(&original_nodes));
    assert!(copies.iter().all(|r| {
        r.analytical_points_m
            .iter()
            .all(|q| (q.as_array()[1] - 6.0).abs() < 1e-12)
    }));
    let ties = mechanics::state(p).unwrap().one_way_members;
    assert_eq!(ties.len(), 2);
    assert_eq!(ties[1].spec.behavior, behavior);
    assert!(
        copies
            .iter()
            .any(|r| r.member_ids.contains(&ties[1].spec.member_id))
    );
}
