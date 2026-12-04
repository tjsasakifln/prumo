use prumo_domain::model::{
    EngineeringFrame, ModelEdit, PhysicalRole, Point3, PointInput, apply_model_edit,
};
use prumo_domain::precalculation::{self, Freedom, NodeSupport, PrecalculationEdit, RigidLink};
use prumo_domain::{ChangeRecord, Discipline, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use uuid::Uuid;

fn project() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Contraprovas de modelagem".into(),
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
    }
}

fn point(values: [f64; 3]) -> PointInput {
    PointInput {
        values,
        unit: LengthUnit::Metre,
    }
}

fn execute(p: &mut Project, edit: ModelEdit) -> Result<(), prumo_domain::DomainError> {
    apply_model_edit(p, edit, "revisor")?;
    p.revision += 1;
    p.history.push(ChangeRecord {
        revision: p.revision,
        actor: "revisor".into(),
        operation: "model".into(),
        timestamp_unix_ms: 0,
    });
    p.validate()
}
fn stage(p: &mut Project, command: PrecalculationEdit) -> Result<(), prumo_domain::DomainError> {
    execute(p, ModelEdit::EditPrecalculation { command })
}
fn add_node(p: &mut Project, name: &str, xyz: [f64; 3]) -> Uuid {
    execute(
        p,
        ModelEdit::AddAnalyticalNode {
            name: name.into(),
            position: point(xyz),
        },
    )
    .unwrap();
    p.model.analytical_nodes.last().unwrap().id
}
fn support(node_id: Uuid) -> NodeSupport {
    NodeSupport {
        id: Uuid::new_v4(),
        node_id,
        rotation_to_engineering: [[1., 0., 0.], [0., 0., -1.], [0., 1., 0.]],
        freedoms: [
            Freedom::Fixed {},
            Freedom::Spring { stiffness_si: 12.5 },
            Freedom::Free {},
            Freedom::Free {},
            Freedom::Free {},
            Freedom::Free {},
        ],
        justification: "Apoio inclinado".into(),
    }
}

#[test]
fn rigid_link_contract_uses_real_excentricity_and_rejects_contradictions_atomically() {
    let mut p = project();
    let a = add_node(&mut p, "Independente", [1., 1., 1.]);
    let b = add_node(&mut p, "Dependente", [3., 4., 5.]);
    let c = add_node(&mut p, "Terceiro", [0., 0., 0.]);
    let link = RigidLink {
        id: Uuid::new_v4(),
        independent_node_id: a,
        dependent_node_id: b,
        justification: "Eixo deslocado".into(),
    };
    stage(
        &mut p,
        PrecalculationEdit::PutRigidLink { link: link.clone() },
    )
    .unwrap();
    assert_eq!(link.eccentricity_m(&p).unwrap(), [2., 3., 4.]);
    let rotate_local_z = [0.2, 0.4, 0.5, 0., 0., 0.1];
    let mapped = link.small_rotation_map(&p).unwrap().map(|row| {
        row.into_iter()
            .zip(rotate_local_z)
            .map(|(x, y)| x * y)
            .sum::<f64>()
    });
    // For theta=(0,0,0.1), theta cross (2,3,4) = (-0.3, 0.2, 0).
    for (found, expected) in mapped.into_iter().zip([-0.1, 0.6, 0.5, 0., 0., 0.1]) {
        assert!((found - expected).abs() < 1e-14);
    }
    let snapshot = p.clone();
    for (independent, dependent) in [(b, a), (c, b), (c, c)] {
        let conflict = RigidLink {
            id: Uuid::new_v4(),
            independent_node_id: independent,
            dependent_node_id: dependent,
            justification: "Inconsistência intencional".into(),
        };
        let error = stage(&mut p, PrecalculationEdit::PutRigidLink { link: conflict }).unwrap_err();
        assert!(
            error.to_string().contains(&dependent.to_string())
                || error.to_string().contains("Ciclo")
        );
        assert_eq!(p, snapshot);
    }
    let error = stage(
        &mut p,
        PrecalculationEdit::PutSupport {
            support: support(b),
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains(&b.to_string()));
    assert_eq!(p, snapshot);
    assert!(p.model.analytical_members.is_empty());
}

#[test]
fn changing_engineering_frame_preserves_world_support_direction_and_stiffness() {
    let mut p = project();
    let node = add_node(&mut p, "Nó", [1., 2., 3.]);
    let original = support(node);
    stage(
        &mut p,
        PrecalculationEdit::PutSupport {
            support: original.clone(),
        },
    )
    .unwrap();
    let frame = EngineeringFrame {
        origin_world_m: Point3::try_from([2.0, 3.0, 4.0]).unwrap(),
        rotation_to_world: [[0., 0., 1.], [0., 1., 0.], [-1., 0., 0.]],
    };
    execute(&mut p, ModelEdit::ChangeEngineeringFrame { frame }).unwrap();
    let s = precalculation::state(&p).unwrap();
    let rotated = &s.supports[0];
    assert_eq!(rotated.id, original.id);
    assert_eq!(rotated.freedoms, original.freedoms);
    assert_eq!(
        rotated.rotation_to_engineering,
        [[0., -1., 0.], [0., 0., -1.], [1., 0., 0.]]
    );
    execute(
        &mut p,
        ModelEdit::ChangeEngineeringFrame {
            frame: EngineeringFrame::default(),
        },
    )
    .unwrap();
    assert_eq!(precalculation::state(&p).unwrap().supports, vec![original]);
}

#[test]
fn refreshing_a_changed_source_preserves_a_locally_edited_instance_and_stable_ids() {
    let mut p = project();
    execute(
        &mut p,
        ModelEdit::AddPhysical {
            name: "Peça de origem".into(),
            discipline: Discipline::Structure,
            start: point([0., 0., 0.]),
            end: point([1., 0., 0.]),
            role: PhysicalRole::VisualOnly,
            material_id: None,
            environment_id: None,
        },
    )
    .unwrap();
    let source = p.objects[0].id;
    for delta in [3.0, 6.0] {
        stage(
            &mut p,
            PrecalculationEdit::CopyBatch {
                object_ids: vec![source],
                translation: point([0., 0., delta]),
                linked: true,
            },
        )
        .unwrap();
    }
    let one = p.objects[1].id;
    let two = p.objects[2].id;
    let change_end = |id, length, z| ModelEdit::SetPhysicalGeometry {
        object_id: id,
        start: point([0., 0., z]),
        end: point([length, 0., z]),
    };
    execute(&mut p, change_end(one, 4., 3.)).unwrap();
    execute(&mut p, change_end(source, 2., 0.)).unwrap();
    let before = p.clone();
    let missing = Uuid::new_v4();
    assert!(
        stage(
            &mut p,
            PrecalculationEdit::RefreshLinkedCopies {
                source_ids: vec![source, missing]
            }
        )
        .is_err()
    );
    assert_eq!(p, before);
    stage(
        &mut p,
        PrecalculationEdit::RefreshLinkedCopies {
            source_ids: vec![source],
        },
    )
    .unwrap();
    assert_eq!(p.objects[1].id, one);
    assert_eq!(p.objects[1].end_m.as_array(), [4., 0., 3.]);
    assert_eq!(p.objects[2].id, two);
    assert_eq!(p.objects[2].end_m.as_array(), [2., 0., 6.]);
    let saved = precalculation::state(&p).unwrap();
    assert!(saved.instances[0].overridden);
    assert!(!saved.instances[1].overridden);
}
