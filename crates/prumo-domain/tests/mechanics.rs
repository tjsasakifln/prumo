//! PRU-016: supports, releases, springs, links and their degree-of-freedom contract.
//! Expected counts below are written by hand from the frame definitions, without
//! calling the analysed report, and serve as the independent specification.
use prumo_domain::canonical::source_index_unchecked;
use prumo_domain::dependencies::SourceKind;
use prumo_domain::mechanics::*;
use prumo_domain::model::*;
use prumo_domain::units::PointInput;
use prumo_domain::{ChangeRecord, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use std::collections::BTreeMap;
use uuid::Uuid;

fn empty() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Pórtico de referência".into(),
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

fn try_mech(project: &mut Project, command: MechanicsEdit) -> Result<(), String> {
    let before = project.clone();
    match apply_model_edit(project, ModelEdit::EditMechanics { command }, "ensaio") {
        Ok(_) => {
            project.revision += 1;
            project.history.push(ChangeRecord {
                revision: project.revision,
                actor: "ensaio".into(),
                operation: "edit_model".into(),
                timestamp_unix_ms: project.revision,
            });
            project.validate().unwrap();
            Ok(())
        }
        Err(error) => {
            assert_eq!(*project, before, "a recusa não pode alterar o projeto");
            Err(error.to_string())
        }
    }
}

fn node(project: &mut Project, name: &str, at: [f64; 3]) -> Uuid {
    apply(
        project,
        ModelEdit::AddAnalyticalNode {
            name: name.into(),
            position: PointInput {
                values: at,
                unit: LengthUnit::Metre,
            },
        },
    )
    .created_ids[0]
}

fn member(project: &mut Project, name: &str, a: Uuid, b: Uuid) -> Uuid {
    apply(
        project,
        ModelEdit::AddAnalyticalMember {
            name: name.into(),
            start_node_id: a,
            end_node_id: b,
            local_y: [0.0, 1.0, 0.0],
        },
    )
    .created_ids[0]
}

struct Portal {
    project: Project,
    bases: [Uuid; 2],
    tops: [Uuid; 2],
    columns: [Uuid; 2],
    beam: Uuid,
}

/// Plane portal frame in XZ: span 6 m, height 3 m, every member a 3D frame member.
fn portal() -> Portal {
    let mut project = empty();
    let b1 = node(&mut project, "Base esquerda", [0.0, 0.0, 0.0]);
    let b2 = node(&mut project, "Base direita", [6.0, 0.0, 0.0]);
    let t1 = node(&mut project, "Topo esquerdo", [0.0, 0.0, 3.0]);
    let t2 = node(&mut project, "Topo direito", [6.0, 0.0, 3.0]);
    let c1 = member(&mut project, "Pilar esquerdo", b1, t1);
    let c2 = member(&mut project, "Pilar direito", b2, t2);
    let beam = member(&mut project, "Viga", t1, t2);
    Portal {
        project,
        bases: [b1, b2],
        tops: [t1, t2],
        columns: [c1, c2],
        beam,
    }
}

fn support(
    node_id: Uuid,
    name: &str,
    template: HypothesisTemplate,
    conditions: [SupportCondition; 6],
) -> MechanicsEdit {
    MechanicsEdit::PutSupport {
        id: Uuid::new_v4(),
        support: SupportInput {
            name: name.into(),
            node_id,
            frame: RestraintFrame::Engineering {},
            conditions,
            template,
            justification: "Hipótese do caso de referência.".into(),
        },
    }
}

const F: SupportCondition = SupportCondition::Fixed {};
const O: SupportCondition = SupportCondition::Free {};

fn rotational_spring(kn_m_per_rad: f64) -> SupportCondition {
    SupportCondition::Spring {
        stiffness: SpringStiffness {
            value: kn_m_per_rad,
            unit: SpringUnit::KilonewtonMetrePerRadian,
        },
    }
}

fn errors(report: &MechanicsReport) -> Vec<&MechanicsDiagnostic> {
    report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect()
}

#[test]
fn pinned_fixed_and_spring_portals_match_hand_counted_degrees_of_freedom() {
    // Independent specification: 4 frame nodes x 6 degrees = 24 active degrees.
    struct Case {
        name: &'static str,
        base: [SupportCondition; 6],
        restrained: usize,
        springs: usize,
        free: usize,
    }
    let cases = [
        Case {
            name: "engastado",
            base: [F; 6],
            restrained: 12,
            springs: 0,
            free: 12,
        },
        Case {
            name: "articulado",
            base: [F, F, F, O, O, O],
            restrained: 6,
            springs: 0,
            free: 18,
        },
        Case {
            name: "com mola",
            base: [F, F, F, F, rotational_spring(5.0e4), F],
            restrained: 10,
            springs: 2,
            free: 12,
        },
    ];
    for case in cases {
        let mut frame = portal();
        for (index, base) in frame.bases.into_iter().enumerate() {
            try_mech(
                &mut frame.project,
                support(
                    base,
                    &format!("Apoio {index}"),
                    HypothesisTemplate::Custom,
                    case.base,
                ),
            )
            .unwrap();
        }
        let report = analyse(&frame.project).unwrap();
        assert_eq!(report.counts.nodes, 4, "{}", case.name);
        assert_eq!(report.counts.active, 24, "{}", case.name);
        assert_eq!(report.counts.restrained, case.restrained, "{}", case.name);
        assert_eq!(report.counts.springs, case.springs, "{}", case.name);
        assert_eq!(report.counts.free, case.free, "{}", case.name);
        assert!(
            errors(&report).is_empty(),
            "{}: {:?}",
            case.name,
            report.diagnostics
        );
        assert!(!report.engineering_release);
        // Each base shows its restrained degrees and spring stiffness in SI.
        let base = report
            .nodes
            .iter()
            .find(|n| n.node_id == frame.bases[0])
            .unwrap();
        if case.springs > 0 {
            assert_eq!(
                base.dofs[Dof::Ry.index()].state,
                DofState::Spring {
                    stiffness_si: 5.0e7,
                    unit: "N·m/rad".into()
                }
            );
        }
        assert!(base.support_id.is_some());
    }
}

#[test]
fn duplicated_hinges_at_a_node_are_a_reported_mechanism_and_no_stiffness_is_added() {
    let mut frame = portal();
    for base in frame.bases {
        try_mech(
            &mut frame.project,
            support(base, "Engaste", HypothesisTemplate::Fixed, [F; 6]),
        )
        .unwrap();
    }
    let hinge = |member_id, end| MechanicsEdit::PutRelease {
        id: Uuid::new_v4(),
        release: ReleaseInput {
            member_id,
            end,
            conditions: [
                EndCondition::Continuous {},
                EndCondition::Continuous {},
                EndCondition::Continuous {},
                EndCondition::Continuous {},
                EndCondition::Released {},
                EndCondition::Continuous {},
            ],
            template: HypothesisTemplate::Hinge,
            justification: "Ligação sem transmissão de momento no plano.".into(),
        },
    };
    // One hinge at the top-left node is a valid hinged connection.
    try_mech(&mut frame.project, hinge(frame.beam, MemberEnd::Start)).unwrap();
    let single = analyse(&frame.project).unwrap();
    assert!(errors(&single).is_empty(), "{:?}", single.diagnostics);
    assert_eq!(single.counts.released_member_end_dofs, 1);
    // The column end is hinged too: the node rotation about Y has no connection.
    try_mech(&mut frame.project, hinge(frame.columns[0], MemberEnd::End)).unwrap();
    let before = frame.project.clone();
    let report = analyse(&frame.project).unwrap();
    assert_eq!(frame.project, before, "a análise não altera o modelo");
    let found: Vec<_> = errors(&report)
        .into_iter()
        .filter(|d| d.code == "duplicate_hinge_mechanism")
        .collect();
    assert_eq!(found.len(), 1, "{:?}", report.diagnostics);
    assert!(found[0].entity_ids.contains(&frame.tops[0]));
    assert!(found[0].message.contains("Topo esquerdo"));
    assert!(
        found[0].message.contains("(0.000; 1.000; 0.000)"),
        "{}",
        found[0].message
    );
    assert!(found[0].message.contains("'Viga'") && found[0].message.contains("'Pilar esquerdo'"));
    // No support or spring was created to hide it.
    let stored = state(&frame.project).unwrap();
    assert_eq!(stored.supports.len(), 2);
    assert!(
        stored
            .supports
            .iter()
            .all(|s| s.spec.template == HypothesisTemplate::Fixed)
    );
}

#[test]
fn member_released_in_translation_at_both_ends_is_a_reported_mechanism() {
    let mut frame = portal();
    for base in frame.bases {
        try_mech(
            &mut frame.project,
            support(base, "Engaste", HypothesisTemplate::Fixed, [F; 6]),
        )
        .unwrap();
    }
    let axial = |member_id, end| MechanicsEdit::PutRelease {
        id: Uuid::new_v4(),
        release: ReleaseInput {
            member_id,
            end,
            conditions: [
                EndCondition::Released {},
                EndCondition::Continuous {},
                EndCondition::Continuous {},
                EndCondition::Continuous {},
                EndCondition::Continuous {},
                EndCondition::Continuous {},
            ],
            template: HypothesisTemplate::Custom,
            justification: "Junta de dilatação.".into(),
        },
    };
    try_mech(&mut frame.project, axial(frame.beam, MemberEnd::Start)).unwrap();
    try_mech(&mut frame.project, axial(frame.beam, MemberEnd::End)).unwrap();
    let report = analyse(&frame.project).unwrap();
    assert!(errors(&report).iter().any(|d| d.code == "member_mechanism"
        && d.entity_ids == vec![frame.beam]
        && d.message.contains("ux")));
}

#[test]
fn contradictory_hypotheses_are_refused_atomically_with_a_located_message() {
    let mut frame = portal();
    let base = frame.bases[0];
    try_mech(
        &mut frame.project,
        support(base, "A1", HypothesisTemplate::Fixed, [F; 6]),
    )
    .unwrap();
    let duplicate = try_mech(
        &mut frame.project,
        support(base, "A2", HypothesisTemplate::Pinned, [F, F, F, O, O, O]),
    )
    .unwrap_err();
    assert!(
        duplicate.contains("'A2'") && duplicate.contains("Base esquerda"),
        "{duplicate}"
    );

    let wrong_unit = SupportCondition::Spring {
        stiffness: SpringStiffness {
            value: 10.0,
            unit: SpringUnit::KilonewtonPerMetre,
        },
    };
    let error = try_mech(
        &mut frame.project,
        support(
            frame.bases[1],
            "Mola errada",
            HypothesisTemplate::ElasticSpring,
            [F, F, F, O, wrong_unit, O],
        ),
    )
    .unwrap_err();
    assert!(
        error.contains("'Mola errada'") && error.contains("grau ry") && error.contains("N·m/rad"),
        "{error}"
    );

    let unilateral_rotation = SupportCondition::Unilateral {
        prevents: ContactSense::Negative,
        stiffness: None,
    };
    let error = try_mech(
        &mut frame.project,
        support(
            frame.bases[1],
            "Contato",
            HypothesisTemplate::Unilateral,
            [O, O, F, unilateral_rotation, O, O],
        ),
    )
    .unwrap_err();
    assert!(
        error.contains("grau rx") && error.contains("unilateral"),
        "{error}"
    );

    let zero = SupportCondition::Spring {
        stiffness: SpringStiffness {
            value: 0.0,
            unit: SpringUnit::KilonewtonPerMetre,
        },
    };
    assert!(
        try_mech(
            &mut frame.project,
            support(
                frame.bases[1],
                "Nula",
                HypothesisTemplate::ElasticSpring,
                [zero, F, F, O, O, O]
            )
        )
        .unwrap_err()
        .contains("positiva")
    );

    // A link slave cannot also be supported in a coupled direction.
    let link = |master, slave, coupled| MechanicsEdit::PutRigidLink {
        id: Uuid::new_v4(),
        link: RigidLinkInput {
            name: "Trecho rígido".into(),
            master_node_id: master,
            slave_node_id: slave,
            coupled,
            justification: "Bloco de fundação rígido.".into(),
        },
    };
    let error = try_mech(&mut frame.project, link(frame.tops[0], base, [true; 6])).unwrap_err();
    assert!(
        error.contains("'Trecho rígido'") && error.contains("'A1'"),
        "{error}"
    );
    let error = try_mech(&mut frame.project, link(base, base, [true; 6])).unwrap_err();
    assert!(error.contains("distintos"), "{error}");
    // Chained links are refused because the dependency is redundant/ambiguous.
    try_mech(
        &mut frame.project,
        link(
            frame.tops[0],
            frame.tops[1],
            [true, true, true, false, false, false],
        ),
    )
    .unwrap();
    let error = try_mech(
        &mut frame.project,
        link(frame.tops[1], frame.bases[1], [true; 6]),
    )
    .unwrap_err();
    assert!(error.contains("encadeados"), "{error}");

    // An empty release and a second release on the same end are refused.
    let empty_release = MechanicsEdit::PutRelease {
        id: Uuid::new_v4(),
        release: ReleaseInput {
            member_id: frame.beam,
            end: MemberEnd::End,
            conditions: [EndCondition::Continuous {}; 6],
            template: HypothesisTemplate::Hinge,
            justification: "x".into(),
        },
    };
    assert!(
        try_mech(&mut frame.project, empty_release)
            .unwrap_err()
            .contains("contínuos")
    );
    // Missing justification.
    let mut no_reason = support(
        frame.bases[1],
        "Sem justificativa",
        HypothesisTemplate::Pinned,
        [F, F, F, O, O, O],
    );
    if let MechanicsEdit::PutSupport { support, .. } = &mut no_reason {
        support.justification = "  ".into();
    }
    assert!(
        try_mech(&mut frame.project, no_reason)
            .unwrap_err()
            .contains("justificativa")
    );
}

#[test]
fn inclined_support_keeps_its_physical_direction_when_the_frame_or_model_rotates() {
    let mut frame = portal();
    let frame_30 = RestraintFrame::from_angles(30.0, 0.0).unwrap();
    let id = Uuid::new_v4();
    try_mech(
        &mut frame.project,
        MechanicsEdit::PutSupport {
            id,
            support: SupportInput {
                name: "Apoio móvel inclinado".into(),
                node_id: frame.bases[1],
                frame: frame_30,
                conditions: [F, O, F, O, O, O],
                template: HypothesisTemplate::Roller,
                justification: "Aparelho de neoprene com guia a 30°.".into(),
            },
        },
    )
    .unwrap();
    let direction = |project: &Project| {
        let support = state(project)
            .unwrap()
            .supports
            .into_iter()
            .find(|s| s.id == id)
            .unwrap();
        let local_x = support.spec.frame.rows()[0];
        // Engineering to world for physical comparison.
        let r = project.model.engineering_frame.rotation_to_world;
        [0, 1, 2].map(|i| (0..3).map(|j| r[i][j] * local_x[j]).sum::<f64>())
    };
    let expected = [30f64.to_radians().cos(), 30f64.to_radians().sin(), 0.0];
    let initial = direction(&frame.project);
    for i in 0..3 {
        assert!((initial[i] - expected[i]).abs() < 1e-14, "{initial:?}");
    }
    // Change the engineering frame by 90° about Z: world direction is preserved.
    let quarter = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    apply(
        &mut frame.project,
        ModelEdit::ChangeEngineeringFrame {
            frame: EngineeringFrame {
                origin_world_m: prumo_domain::units::Point3::try_from([10.0, 0.0, 0.0]).unwrap(),
                rotation_to_world: quarter,
            },
        },
    );
    let after = direction(&frame.project);
    for i in 0..3 {
        assert!(
            (after[i] - expected[i]).abs() < 1e-14,
            "{after:?} vs {expected:?}"
        );
    }
    // The report shows the same engineering axis used for the restraint.
    let report = analyse(&frame.project).unwrap();
    let node = report
        .nodes
        .iter()
        .find(|n| n.node_id == frame.bases[1])
        .unwrap();
    assert_eq!(node.dofs[0].state, DofState::Restrained {});
    assert_eq!(node.dofs[1].state, DofState::Free {});
}

#[test]
fn rigid_move_of_the_physical_model_rotates_the_restraint_with_it() {
    let mut project = empty();
    let physical = apply(
        &mut project,
        ModelEdit::AddPhysical {
            name: "Pilar".into(),
            discipline: prumo_domain::Discipline::Structure,
            start: PointInput {
                values: [0.0, 0.0, 0.0],
                unit: LengthUnit::Metre,
            },
            end: PointInput {
                values: [0.0, 0.0, 3.0],
                unit: LengthUnit::Metre,
            },
            role: PhysicalRole::AnalyticalSource,
            material_id: None,
            environment_id: None,
        },
    )
    .created_ids[0];
    let a = node(&mut project, "Base", [0.0, 0.0, 0.0]);
    let b = node(&mut project, "Topo", [0.0, 0.0, 3.0]);
    let m = member(&mut project, "Pilar analítico", a, b);
    apply(
        &mut project,
        ModelEdit::LinkPhysicalAnalytical {
            physical_id: physical,
            analytical_id: m,
        },
    );
    let id = Uuid::new_v4();
    try_mech(
        &mut project,
        MechanicsEdit::PutSupport {
            id,
            support: SupportInput {
                name: "Apoio em X".into(),
                node_id: a,
                frame: RestraintFrame::Engineering {},
                conditions: [F, O, O, O, O, O],
                template: HypothesisTemplate::Roller,
                justification: "Guia lateral.".into(),
            },
        },
    )
    .unwrap();
    let quarter = [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    apply(
        &mut project,
        ModelEdit::RigidMove {
            object_ids: vec![physical],
            rotation: quarter,
            translation: PointInput {
                values: [1.0, 2.0, 0.0],
                unit: LengthUnit::Metre,
            },
        },
    );
    let support = state(&project)
        .unwrap()
        .supports
        .into_iter()
        .find(|s| s.id == id)
        .unwrap();
    let rows = support.spec.frame.rows();
    // The restrained local x axis followed the 90° rotation: X becomes Y.
    assert!(
        (rows[0][0]).abs() < 1e-15 && (rows[0][1] - 1.0).abs() < 1e-15,
        "{rows:?}"
    );
}

#[test]
fn hypotheses_are_sources_that_invalidate_dependants_and_can_be_retired() {
    let mut frame = portal();
    let id = Uuid::new_v4();
    let edit = |conditions| MechanicsEdit::PutSupport {
        id,
        support: SupportInput {
            name: "Apoio".into(),
            node_id: frame.bases[0],
            frame: RestraintFrame::Engineering {},
            conditions,
            template: HypothesisTemplate::Custom,
            justification: "Ensaio.".into(),
        },
    };
    try_mech(&mut frame.project, edit([F; 6])).unwrap();
    let key = prumo_domain::dependencies::SourceKey {
        kind: SourceKind::MechanicalHypothesis,
        id,
    };
    let first = source_index_unchecked(&frame.project).unwrap()[&key].clone();
    try_mech(&mut frame.project, edit([F, F, F, O, O, O])).unwrap();
    let second = source_index_unchecked(&frame.project).unwrap()[&key].clone();
    assert_ne!(
        first, second,
        "mudar a hipótese muda a fonte das evidências dependentes"
    );
    try_mech(&mut frame.project, MechanicsEdit::Remove { id }).unwrap();
    assert!(
        !source_index_unchecked(&frame.project)
            .unwrap()
            .contains_key(&key)
    );
    let identity = &frame.project.model.identities[&id];
    assert!(identity.retired_revision.is_some());
    // A retired identity cannot be reused for another entity.
    assert!(
        try_mech(&mut frame.project, edit([F; 6]))
            .unwrap_err()
            .contains("retirada")
    );
    assert!(
        try_mech(
            &mut frame.project,
            MechanicsEdit::Remove { id: Uuid::new_v4() }
        )
        .is_err()
    );
}

#[test]
fn library_lists_every_template_with_justification_prompt() {
    let library = library();
    for template in [
        HypothesisTemplate::Fixed,
        HypothesisTemplate::Pinned,
        HypothesisTemplate::Roller,
        HypothesisTemplate::ElasticSpring,
        HypothesisTemplate::Unilateral,
        HypothesisTemplate::Hinge,
        HypothesisTemplate::SemiRigid,
        HypothesisTemplate::RigidLink,
        HypothesisTemplate::Custom,
    ] {
        let item = library.iter().find(|x| x.template == template).unwrap();
        assert!(!item.justification_prompt.is_empty() && !item.symbol.is_empty());
    }
    assert_eq!(
        support_template(HypothesisTemplate::Pinned).unwrap(),
        [F, F, F, O, O, O]
    );
    assert!(support_template(HypothesisTemplate::Hinge).is_none());
}

/// Review M1 of PRU-024: a rigid or semi-rigid diaphragm acts only in the
/// horizontal plane XY. Nodes of different levels or an inclined floor are
/// refused by the domain (the same service of UI, CLI and MCP), not only by
/// the interface; a flexible floor adds no constraint and is accepted.
#[test]
fn diaphragm_out_of_the_horizontal_plane_is_refused_by_the_domain() {
    let mut project = empty();
    let master = node(&mut project, "Mestre", [3.0, 2.0, 3.0]);
    let level = node(&mut project, "Mesmo nível", [6.0, 0.0, 3.0]);
    let upper = node(&mut project, "Pavimento acima", [0.0, 4.0, 6.0]);
    let inclined = node(&mut project, "Rampa", [0.0, 0.0, 3.05]);
    let put = |kind: DiaphragmKind, nodes: Vec<Uuid>| MechanicsEdit::PutDiaphragm {
        id: Uuid::new_v4(),
        diaphragm: DiaphragmInput {
            name: "Piso".into(),
            kind,
            master_node_id: master,
            node_ids: nodes,
            slab: None,
            mass_centre: None,
            justification: "Laje maciça contínua.".into(),
        },
    };
    for kind in [DiaphragmKind::Rigid, DiaphragmKind::SemiRigid] {
        for out_of_plane in [upper, inclined] {
            let error = try_mech(&mut project, put(kind, vec![level, out_of_plane])).unwrap_err();
            assert!(error.contains("plano horizontal XY"), "{error}");
        }
    }
    try_mech(
        &mut project,
        put(DiaphragmKind::Flexible, vec![level, upper]),
    )
    .unwrap();
    let mut flat = empty();
    let m = node(&mut flat, "Mestre", [3.0, 2.0, 3.0]);
    let n = node(&mut flat, "Canto", [6.0, 0.0, 3.0]);
    try_mech(
        &mut flat,
        MechanicsEdit::PutDiaphragm {
            id: Uuid::new_v4(),
            diaphragm: DiaphragmInput {
                name: "Piso".into(),
                kind: DiaphragmKind::Rigid,
                master_node_id: m,
                node_ids: vec![n],
                slab: None,
                mass_centre: None,
                justification: "Laje maciça contínua.".into(),
            },
        },
    )
    .unwrap();
}
