//! PRU-019: cópia de pavimento com abertura, apoio e carga sem duplicar entidades partilhadas.
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::framing::{
    self, FramingEdit, FramingInput, MemberKind, MemberPath, SectionAlignment, SectionStation,
    SectionVariation,
};
use prumo_domain::layout::{self, AxisInput, LayoutEdit, LayoutPoint};
use prumo_domain::model::{
    ActionFrame, MaterialFamily, MaterialInput, ModelEdit, NodalActionInput, PhysicalRole,
    SourceOrigin, apply_model_edit,
};
use prumo_domain::precalculation::{
    self, Freedom, MemberEnd, MemberRelease, NodeSupport, PrecalculationEdit, RigidLink,
};
use prumo_domain::surfaces::{
    self, LocalPoint, SurfaceEdit, SurfaceFrame, SurfaceKind, SurfaceOpening, SurfaceSpec,
    SurfaceSupport,
};
use prumo_domain::units::{
    DensityInput, DensityUnit, ForceInput, ForceUnit, MomentInput, MomentUnit, PointInput,
    PressureInput, PressureUnit,
};
use prumo_domain::{ChangeRecord, DomainError, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use uuid::Uuid;

const TOL: f64 = 1e-9;

fn empty() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Cópia de pavimento".into(),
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

fn try_edit(p: &mut Project, edit: ModelEdit) -> Result<(), DomainError> {
    let mut candidate = p.clone();
    apply_model_edit(&mut candidate, edit, "revisor")?;
    candidate.revision += 1;
    candidate.history.push(ChangeRecord {
        revision: candidate.revision,
        actor: "revisor".into(),
        operation: "model.edit".into(),
        timestamp_unix_ms: candidate.revision,
    });
    candidate.validate()?;
    *p = candidate;
    Ok(())
}

fn edit(p: &mut Project, edit: ModelEdit) {
    try_edit(p, edit).expect("edição válida");
}

fn m(values: [f64; 3]) -> PointInput {
    PointInput {
        values,
        unit: LengthUnit::Metre,
    }
}

fn at(values: [f64; 3]) -> LayoutPoint {
    LayoutPoint::Coordinates {
        position: m(values),
    }
}

struct Storey {
    p: Project,
    material: Uuid,
    section: Uuid,
    levels: [Uuid; 3],
    columns: [Uuid; 2],
    beam: Uuid,
    truss_bars: Vec<Uuid>,
    slab: Uuid,
}

fn section(id: Uuid) -> CatalogEntry {
    CatalogEntry {
        id,
        revision: 1,
        name: "Seção 20x40 da contraprova".into(),
        source: CatalogSource {
            publisher: "Prumo test".into(),
            reference: "Dimensões independentes".into(),
            edition: "1".into(),
            revision: "1".into(),
            data_license: "Original fixture".into(),
            original_record: None,
        },
        applicability: vec![],
        customization: None,
        payload: CatalogPayload::Section {
            shape: SectionShape::Rectangle {
                width_m: 0.2,
                height_m: 0.4,
            },
        },
    }
}

fn member(
    name: &str,
    kind: MemberKind,
    start: LayoutPoint,
    end: LayoutPoint,
    material_id: Uuid,
    section_id: Uuid,
    connections: [Option<Uuid>; 2],
) -> FramingInput {
    FramingInput {
        name: name.into(),
        kind,
        path: MemberPath::Straight { start, end },
        material_id,
        sections: vec![SectionStation {
            fraction: 0.,
            section_id,
        }],
        variation: SectionVariation::Constant,
        alignment: SectionAlignment::Centroid,
        eccentricity: m([0.; 3]),
        roll_degrees: 0.,
        connections,
    }
}

fn record(p: &Project, id: Uuid) -> framing::FramingRecord {
    let object = p.objects.iter().find(|o| o.id == id).unwrap();
    framing::metadata(object).unwrap().unwrap()
}

fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<LocalPoint> {
    vec![
        LocalPoint::new(x0, y0),
        LocalPoint::new(x1, y0),
        LocalPoint::new(x1, y1),
        LocalPoint::new(x0, y1),
    ]
}

/// Térreo em 0 m, pavimento tipo em 3 m e cobertura em 6 m. O pavimento tipo
/// contém dois pilares, uma viga ligada aos topos, uma treliça e uma laje com
/// abertura apoiada nos pilares, além de apoio, liberação e carga.
fn storey() -> Storey {
    let mut p = empty();
    edit(
        &mut p,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Concreto da contraprova".into(),
                family: MaterialFamily::Concrete,
                elastic_modulus: PressureInput {
                    value: 25.,
                    unit: PressureUnit::Gigapascal,
                },
                density: DensityInput {
                    value: 2500.,
                    unit: DensityUnit::KilogramPerCubicMetre,
                },
                poisson_ratio: 0.2,
            },
        },
    );
    let material = p.model.materials[0].id;
    let section_id = Uuid::new_v4();
    edit(
        &mut p,
        ModelEdit::PutCatalogEntry {
            entry: section(section_id),
        },
    );
    let levels = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for (id, (name, elevation)) in
        levels
            .iter()
            .zip([("Térreo", "0 m"), ("Tipo", "3 m"), ("Cobertura", "6 m")])
    {
        edit(
            &mut p,
            ModelEdit::EditLayout {
                command: LayoutEdit::PutLevel {
                    id: *id,
                    name: name.into(),
                    elevation: elevation.into(),
                },
            },
        );
    }
    let (ax, ay) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name, angle) in [(ax, "A", 90.), (ay, "1", 0.)] {
        edit(
            &mut p,
            ModelEdit::EditLayout {
                command: LayoutEdit::PutAxis {
                    id,
                    input: AxisInput {
                        name: name.into(),
                        origin: m([0.; 3]),
                        angle_degrees: angle,
                        offset: "0 m".into(),
                        extent: "10 m".into(),
                        frame_id: None,
                    },
                },
            },
        );
    }
    // P1 usa a interseção dos eixos no nível tipo; P2 usa coordenadas.
    let columns = [Uuid::new_v4(), Uuid::new_v4()];
    let tops = [
        LayoutPoint::GridIntersection {
            first_axis_id: ax,
            second_axis_id: ay,
            level_id: levels[1],
            offset: "0 m".into(),
        },
        at([4., 0., 3.]),
    ];
    for ((id, top), (name, base)) in columns
        .iter()
        .zip(tops)
        .zip([("P1", [0., 0., 0.]), ("P2", [4., 0., 0.])])
    {
        edit(
            &mut p,
            ModelEdit::EditFraming {
                command: FramingEdit::PutMember {
                    id: *id,
                    input: Box::new(member(
                        name,
                        MemberKind::Column,
                        at(base),
                        top,
                        material,
                        section_id,
                        [None, None],
                    )),
                },
            },
        );
    }
    let top = |p: &Project, id| *record(p, id).node_ids.last().unwrap();
    let base = |p: &Project, id| record(p, id).node_ids[0];
    let beam = Uuid::new_v4();
    let connections = [Some(top(&p, columns[0])), Some(top(&p, columns[1]))];
    edit(
        &mut p,
        ModelEdit::EditFraming {
            command: FramingEdit::PutMember {
                id: beam,
                input: Box::new(member(
                    "V1",
                    MemberKind::Beam,
                    at([0., 0., 3.]),
                    at([4., 0., 3.]),
                    material,
                    section_id,
                    connections,
                )),
            },
        },
    );
    let truss = Uuid::new_v4();
    edit(
        &mut p,
        ModelEdit::EditFraming {
            command: FramingEdit::CreateTruss {
                id: truss,
                name: "Treliça de platibanda".into(),
                points: vec![at([0., 5., 3.]), at([4., 5., 3.]), at([2., 5., 4.])],
                edges: vec![[0, 1], [0, 2], [2, 1]],
                material_id: material,
                section_id,
            },
        },
    );
    let truss_bars: Vec<_> = p
        .objects
        .iter()
        .filter(|o| {
            framing::metadata(o)
                .unwrap()
                .is_some_and(|r| r.truss_id == Some(truss))
        })
        .map(|o| o.id)
        .collect();
    assert_eq!(truss_bars.len(), 3);
    let slab_spec = SurfaceSpec {
        name: "L1".into(),
        role: PhysicalRole::AnalyticalSource,
        material_id: Some(material),
        environment_id: None,
        frame: SurfaceFrame {
            origin_m: prumo_domain::model::Point3::try_from([0., 0., 3.]).unwrap(),
            ..SurfaceFrame::default()
        },
        kind: SurfaceKind::SolidSlab {},
        outline: rectangle(0., 0., 4., 4.),
        openings: vec![SurfaceOpening {
            name: "Shaft".into(),
            outline: rectangle(1.5, 1.5, 2.5, 2.5),
        }],
        thickness_m: 0.12,
        regions: vec![],
        supports: vec![
            SurfaceSupport {
                object_id: columns[0],
                point: LocalPoint::new(0., 0.),
            },
            SurfaceSupport {
                object_id: columns[1],
                point: LocalPoint::new(4., 0.),
            },
        ],
        edge_conditions: vec![],
    };
    edit(
        &mut p,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Create { surface: slab_spec },
        },
    );
    let slab = p.objects.last().unwrap().id;
    edit(
        &mut p,
        ModelEdit::EditLayout {
            command: LayoutEdit::BindObject {
                object_id: slab,
                level_id: levels[1],
                offset: "0 m".into(),
            },
        },
    );
    let p1_base = base(&p, columns[0]);
    edit(
        &mut p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::PutSupport {
                support: NodeSupport {
                    id: Uuid::new_v4(),
                    node_id: p1_base,
                    rotation_to_engineering: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
                    freedoms: std::array::from_fn(|_| Freedom::Fixed {}),
                    justification: "Engaste na fundação".into(),
                },
            },
        },
    );
    let beam_member = record(&p, beam).member_ids[0];
    edit(
        &mut p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::PutRelease {
                release: MemberRelease {
                    id: Uuid::new_v4(),
                    member_id: beam_member,
                    end: MemberEnd::Start,
                    freedoms: [
                        Freedom::Fixed {},
                        Freedom::Fixed {},
                        Freedom::Fixed {},
                        Freedom::Fixed {},
                        Freedom::Free {},
                        Freedom::Fixed {},
                    ],
                    justification: "Rótula na ligação viga-pilar".into(),
                },
            },
        },
    );
    let p2_top = top(&p, columns[1]);
    edit(
        &mut p,
        ModelEdit::AddNodalAction {
            action: NodalActionInput {
                name: "Carga concentrada do pavimento".into(),
                application_node_id: p2_top,
                force: ForceInput {
                    values: [0., 0., -12.],
                    unit: ForceUnit::Kilonewton,
                },
                couple: MomentInput {
                    values: [0.; 3],
                    unit: MomentUnit::NewtonMetre,
                },
                frame: ActionFrame::MemberLocal {
                    member_id: beam_member,
                },
            },
        },
    );
    Storey {
        p,
        material,
        section: section_id,
        levels,
        columns,
        beam,
        truss_bars,
        slab,
    }
}

fn selection(s: &Storey) -> Vec<Uuid> {
    let mut ids = vec![s.columns[0], s.columns[1], s.beam];
    ids.extend(&s.truss_bars);
    ids.push(s.slab);
    ids
}

fn copy(s: &mut Storey, object_ids: Vec<Uuid>) -> Result<(), DomainError> {
    copy_with_link(s, object_ids, false)
}

fn copy_with_link(s: &mut Storey, object_ids: Vec<Uuid>, linked: bool) -> Result<(), DomainError> {
    try_edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::CopyLevel {
                source_level_id: s.levels[1],
                target_level_id: s.levels[2],
                object_ids,
                linked,
            },
        },
    )
}

fn copy_of(p: &Project, source: Uuid) -> Uuid {
    let instances: Vec<_> = precalculation::state(p)
        .unwrap()
        .instances
        .into_iter()
        .filter(|i| i.source_id == source)
        .collect();
    assert_eq!(instances.len(), 1, "uma cópia rastreada por origem");
    let instance = &instances[0];
    assert!(!instance.linked);
    let t = instance.translation_m.unwrap().as_array();
    assert!((t[0]).abs() < TOL && (t[1]).abs() < TOL && (t[2] - 3.).abs() < TOL);
    instance.object_id
}

fn node_z(p: &Project, id: Uuid) -> f64 {
    p.model
        .analytical_nodes
        .iter()
        .find(|n| n.id == id)
        .unwrap()
        .position_m
        .as_array()[2]
}

#[test]
fn copia_pavimento_com_abertura_apoio_e_carga_sem_duplicar_partilhados() {
    let mut s = storey();
    let before = s.p.clone();
    let catalogue_before = before
        .extensions
        .get(prumo_domain::catalogue::CATALOGUE_KEY)
        .cloned();
    let layout_before = layout::state(&before).unwrap();
    {
        let ids = selection(&s);
        copy(&mut s, ids)
    }
    .unwrap();
    let p = &s.p;

    // Entidades partilhadas permanecem únicas.
    assert_eq!(p.model.materials, before.model.materials);
    assert_eq!(
        p.extensions
            .get(prumo_domain::catalogue::CATALOGUE_KEY)
            .cloned(),
        catalogue_before
    );
    let layout_after = layout::state(p).unwrap();
    assert_eq!(layout_after.levels, layout_before.levels);
    assert_eq!(layout_after.axes, layout_before.axes);

    // Cada peça de topo ganha exatamente uma cópia, com identidade nova e origem rastreável.
    assert_eq!(p.objects.len(), before.objects.len() * 2);
    for source in selection(&s) {
        let copy = copy_of(p, source);
        assert_ne!(copy, source);
        assert!(!before.objects.iter().any(|o| o.id == copy));
        assert_eq!(
            p.model.identities[&copy].origin,
            SourceOrigin::Derived {
                operation: format!("copy_storey_from:{source}")
            }
        );
    }

    // Pilares: a interseção passa ao nível de cobertura e as coordenadas sobem 3 m.
    for column in s.columns {
        let original = record(p, column);
        let copied = record(p, copy_of(p, column));
        assert_eq!(copied.input.material_id, s.material);
        assert_eq!(copied.input.sections[0].section_id, s.section);
        assert!((node_z(p, copied.node_ids[0]) - 3.).abs() < TOL);
        assert!((node_z(p, *copied.node_ids.last().unwrap()) - 6.).abs() < TOL);
        assert!(
            original
                .node_ids
                .iter()
                .all(|n| !copied.node_ids.contains(n))
        );
    }
    let p1 = record(p, copy_of(p, s.columns[0]));
    match &p1.input.path {
        MemberPath::Straight {
            end: LayoutPoint::GridIntersection { level_id, .. },
            ..
        } => assert_eq!(*level_id, s.levels[2]),
        other => panic!("ponto inesperado: {other:?}"),
    }

    // A viga copiada liga-se aos topos dos pilares copiados, não aos originais.
    let beam = record(p, copy_of(p, s.beam));
    let tops = s
        .columns
        .map(|c| *record(p, copy_of(p, c)).node_ids.last().unwrap());
    assert_eq!(beam.input.connections, [Some(tops[0]), Some(tops[1])]);

    // A treliça é recriada inteira com nova identidade de grupo.
    let truss_ids: std::collections::BTreeSet<_> = s
        .truss_bars
        .iter()
        .map(|b| record(p, copy_of(p, *b)).truss_id.unwrap())
        .collect();
    assert_eq!(truss_ids.len(), 1);
    assert_ne!(
        truss_ids.into_iter().next(),
        record(p, s.truss_bars[0]).truss_id
    );

    // A laje preserva a abertura, sobe 3 m, apoia-se nos pilares copiados e segue o nível.
    let slab_copy = copy_of(p, s.slab);
    let slab = surfaces::metadata(p.objects.iter().find(|o| o.id == slab_copy).unwrap())
        .unwrap()
        .unwrap()
        .surface;
    assert_eq!(slab.openings.len(), 1);
    assert_eq!(slab.openings[0].outline, rectangle(1.5, 1.5, 2.5, 2.5));
    assert!((slab.frame.origin_m.as_array()[2] - 6.).abs() < TOL);
    let supports: Vec<_> = slab.supports.iter().map(|x| x.object_id).collect();
    assert_eq!(
        supports,
        vec![copy_of(p, s.columns[0]), copy_of(p, s.columns[1])]
    );
    assert!(
        layout_after
            .bindings
            .iter()
            .any(|b| b.object_id == slab_copy && b.level_id == s.levels[2])
    );

    // Apoio, liberação e carga seguem os nós e barras copiados.
    let state = precalculation::state(p).unwrap();
    assert_eq!(state.supports.len(), 2);
    assert!(
        state
            .supports
            .iter()
            .any(|x| x.node_id == record(p, copy_of(p, s.columns[0])).node_ids[0])
    );
    assert_eq!(state.releases.len(), 2);
    assert!(
        state
            .releases
            .iter()
            .any(|r| r.member_id == beam.member_ids[0])
    );
    assert_eq!(p.model.actions.len(), 2);
    let action = p.model.actions.last().unwrap();
    assert_eq!(action.application_node_id, tops[1]);
    assert_eq!(
        action.frame,
        ActionFrame::MemberLocal {
            member_id: beam.member_ids[0]
        }
    );

    // O modelo resultante continua revisável e o original não mudou.
    precalculation::review(p).unwrap();
    for object in &before.objects {
        assert_eq!(p.objects.iter().find(|o| o.id == object.id), Some(object));
    }
}

#[test]
fn selecao_incompleta_e_rejeitada_sem_alterar_o_projeto() {
    let mut s = storey();
    let snapshot = s.p.clone();
    // Viga sem os pilares que possuem seus nós.
    let error = {
        let ids = vec![s.beam];
        copy(&mut s, ids)
    }
    .unwrap_err()
    .to_string();
    assert!(error.contains(&s.beam.to_string()), "{error}");
    assert!(error.contains("fora da seleção"), "{error}");
    // Treliça parcial.
    let error = {
        let ids = vec![s.truss_bars[0]];
        copy(&mut s, ids)
    }
    .unwrap_err()
    .to_string();
    assert!(error.contains("Copie a treliça completa"), "{error}");
    // Laje apoiada em pilar não selecionado.
    let error = {
        let ids = vec![s.slab];
        copy(&mut s, ids)
    }
    .unwrap_err()
    .to_string();
    assert!(error.contains(&s.slab.to_string()), "{error}");
    // Mesmo nível e seleção repetida.
    let same = try_edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::CopyLevel {
                source_level_id: s.levels[1],
                target_level_id: s.levels[1],
                object_ids: vec![s.slab],
                linked: false,
            },
        },
    );
    assert!(same.is_err());
    let ids = vec![s.slab, s.slab];
    assert!(copy(&mut s, ids).is_err());
    assert_eq!(s.p, snapshot);
}

#[test]
fn ligacao_rigida_com_no_externo_e_localizada() {
    let mut s = storey();
    let outside = {
        edit(
            &mut s.p,
            ModelEdit::AddAnalyticalNode {
                name: "Nó externo".into(),
                position: m([9., 9., 3.]),
            },
        );
        s.p.model.analytical_nodes.last().unwrap().id
    };
    let link = Uuid::new_v4();
    let independent = record(&s.p, s.columns[1]).node_ids[1];
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::PutRigidLink {
                link: RigidLink {
                    id: link,
                    independent_node_id: independent,
                    dependent_node_id: outside,
                    justification: "Consolo externo".into(),
                },
            },
        },
    );
    let snapshot = s.p.clone();
    let error = {
        let ids = selection(&s);
        copy(&mut s, ids)
    }
    .unwrap_err()
    .to_string();
    assert!(error.contains(&link.to_string()), "{error}");
    assert_eq!(s.p, snapshot);
}

#[test]
fn nivel_intermediario_ausente_e_erro_explicito() {
    let mut s = storey();
    // Pilar entre os níveis térreo e tipo, ambos referenciados por interseção.
    let layout_state = layout::state(&s.p).unwrap();
    let (ax, ay) = (layout_state.axes[0].id, layout_state.axes[1].id);
    let grid = |level_id| LayoutPoint::GridIntersection {
        first_axis_id: ax,
        second_axis_id: ay,
        level_id,
        offset: "0 m".into(),
    };
    let column = Uuid::new_v4();
    edit(
        &mut s.p,
        ModelEdit::EditFraming {
            command: FramingEdit::PutMember {
                id: column,
                input: Box::new(member(
                    "P3",
                    MemberKind::Column,
                    grid(s.levels[0]),
                    grid(s.levels[1]),
                    s.material,
                    s.section,
                    [None, None],
                )),
            },
        },
    );
    let attic = Uuid::new_v4();
    edit(
        &mut s.p,
        ModelEdit::EditLayout {
            command: LayoutEdit::PutLevel {
                id: attic,
                name: "Ático".into(),
                elevation: "10 m".into(),
            },
        },
    );
    let snapshot = s.p.clone();
    let error = try_edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::CopyLevel {
                source_level_id: s.levels[1],
                target_level_id: attic,
                object_ids: vec![column],
                linked: false,
            },
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("Térreo"), "{error}");
    assert!(error.contains("7.000000 m"), "{error}");
    assert!(error.contains(&column.to_string()), "{error}");
    assert_eq!(s.p, snapshot);
}

fn linked_copy_of(p: &Project, source: Uuid) -> Uuid {
    let instance = precalculation::state(p)
        .unwrap()
        .instances
        .into_iter()
        .find(|i| i.source_id == source)
        .unwrap();
    assert!(instance.linked);
    assert!(instance.storey.is_some());
    instance.object_id
}

fn overridden(p: &Project, copy: Uuid) -> bool {
    precalculation::state(p)
        .unwrap()
        .instances
        .into_iter()
        .find(|i| i.object_id == copy)
        .unwrap()
        .overridden
}

fn second_section(s: &mut Storey) -> Uuid {
    let id = Uuid::new_v4();
    let mut entry = section(id);
    entry.name = "Seção 20x50 da contraprova".into();
    entry.payload = CatalogPayload::Section {
        shape: SectionShape::Rectangle {
            width_m: 0.2,
            height_m: 0.5,
        },
    };
    edit(&mut s.p, ModelEdit::PutCatalogEntry { entry });
    id
}

fn refresh(s: &mut Storey, source_ids: Vec<Uuid>) -> Result<(), DomainError> {
    try_edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::RefreshLinkedCopies { source_ids },
        },
    )
}

fn slab_of(p: &Project, id: Uuid) -> SurfaceSpec {
    surfaces::metadata(p.objects.iter().find(|o| o.id == id).unwrap())
        .unwrap()
        .unwrap()
        .surface
}

/// Cópia de pavimento com vínculo paramétrico: a atualização explícita leva as
/// mudanças da origem às cópias, preserva identidades, nós, apoios e cargas, e
/// mantém distinta a cópia modificada localmente.
#[test]
fn copia_vinculada_de_pavimento_acompanha_origem_e_preserva_excecao() {
    let mut s = storey();
    let ids = selection(&s);
    copy_with_link(&mut s, ids.clone(), true).unwrap();
    let copies: Vec<Uuid> = ids.iter().map(|id| linked_copy_of(&s.p, *id)).collect();
    let copy_beam = linked_copy_of(&s.p, s.beam);
    let copy_p2 = linked_copy_of(&s.p, s.columns[1]);
    let copy_slab = linked_copy_of(&s.p, s.slab);
    let beam_nodes = record(&s.p, copy_beam).node_ids;
    let state_before = precalculation::state(&s.p).unwrap();
    let actions_before = s.p.model.actions.len();

    // Exceção local: a seção da cópia de P2 muda só nela.
    let wide = second_section(&mut s);
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::SetFramingSectionBatch {
                object_ids: vec![copy_p2],
                section_id: wide,
            },
        },
    );
    assert!(overridden(&s.p, copy_p2));

    // Origem alterada: seção de V1 e de P2, espessura e abertura de L1.
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::SetFramingSectionBatch {
                object_ids: vec![s.beam],
                section_id: wide,
            },
        },
    );
    let mut slab = slab_of(&s.p, s.slab);
    slab.thickness_m = 0.15;
    slab.openings[0].outline = rectangle(1.0, 1.0, 2.0, 2.0);
    edit(
        &mut s.p,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Update {
                object_id: s.slab,
                surface: slab,
            },
        },
    );
    // A alteração da origem não toca as cópias antes da atualização explícita,
    // mas a revisão aponta cada cópia vinculada afetada.
    assert_eq!(
        record(&s.p, copy_beam).input.sections[0].section_id,
        s.section
    );
    let outdated: std::collections::BTreeSet<_> = precalculation::review(&s.p)
        .unwrap()
        .findings
        .into_iter()
        .filter(|f| f.code == "linked_copy_outdated")
        .filter_map(|f| f.entity_id)
        .collect();
    assert_eq!(outdated, [copy_beam, copy_slab].into_iter().collect());
    assert!(!overridden(&s.p, copy_beam));
    assert!(!overridden(&s.p, copy_slab));

    refresh(&mut s, ids.clone()).unwrap();
    let p = &s.p;
    let beam = record(p, copy_beam);
    assert_eq!(beam.input.sections[0].section_id, wide);
    assert_eq!(beam.node_ids, beam_nodes, "nós da cópia preservados");
    assert!(
        beam.node_ids
            .iter()
            .all(|n| (node_z(p, *n) - 6.).abs() < TOL)
    );
    let copied_slab = slab_of(p, copy_slab);
    assert!((copied_slab.thickness_m - 0.15).abs() < TOL);
    assert_eq!(
        copied_slab.openings[0].outline,
        rectangle(1.0, 1.0, 2.0, 2.0)
    );
    assert!((copied_slab.frame.origin_m.as_array()[2] - 6.).abs() < TOL);
    assert_eq!(
        copied_slab
            .supports
            .iter()
            .map(|x| x.object_id)
            .collect::<Vec<_>>(),
        vec![linked_copy_of(p, s.columns[0]), copy_p2]
    );
    // A exceção local da cópia de P2 permanece; P2 de origem não mudou de seção.
    assert_eq!(record(p, copy_p2).input.sections[0].section_id, wide);
    assert_eq!(
        record(p, s.columns[1]).input.sections[0].section_id,
        s.section
    );
    // Identidades, apoios, liberações e cargas da cópia não se duplicam.
    for (source, copy) in ids.iter().zip(&copies) {
        assert_eq!(linked_copy_of(p, *source), *copy);
    }
    let state = precalculation::state(p).unwrap();
    assert_eq!(state.supports, state_before.supports);
    assert_eq!(state.releases, state_before.releases);
    assert_eq!(p.model.actions.len(), actions_before);
    assert!(!overridden(p, copy_beam));
    assert!(
        !precalculation::review(p)
            .unwrap()
            .findings
            .iter()
            .any(|f| f.code.starts_with("linked_copy"))
    );
}

/// A atualização segue a geometria nova da origem e a cota atual do nível de destino.
#[test]
fn copia_vinculada_segue_geometria_da_origem_e_cota_do_destino() {
    let mut s = storey();
    let ids = selection(&s);
    copy_with_link(&mut s, ids.clone(), true).unwrap();
    // P2 da origem passa a ter base deslocada em planta.
    let mut input = record(&s.p, s.columns[1]).input;
    if let MemberPath::Straight { start, .. } = &mut input.path {
        *start = at([4., 0.5, 0.]);
    }
    edit(
        &mut s.p,
        ModelEdit::EditFraming {
            command: FramingEdit::PutMember {
                id: s.columns[1],
                input: Box::new(input),
            },
        },
    );
    let column = s.columns[1];
    refresh(&mut s, vec![column]).unwrap();
    let copy = record(&s.p, linked_copy_of(&s.p, s.columns[1]));
    let base =
        s.p.model
            .analytical_nodes
            .iter()
            .find(|n| n.id == copy.node_ids[0])
            .unwrap()
            .position_m
            .as_array();
    assert!(
        (base[0] - 4.).abs() < TOL && (base[1] - 0.5).abs() < TOL && (base[2] - 3.).abs() < TOL
    );
    // Só a origem selecionada é atualizada: a viga copiada não muda.
    let beam = record(&s.p, linked_copy_of(&s.p, s.beam));
    assert_eq!(beam.input.sections[0].section_id, s.section);
}

/// Cópia sem vínculo e cópia com exceção não mudam na atualização.
#[test]
fn copia_de_pavimento_sem_vinculo_nao_e_atualizada() {
    let mut s = storey();
    let ids = selection(&s);
    copy(&mut s, ids.clone()).unwrap();
    let wide = second_section(&mut s);
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::SetFramingSectionBatch {
                object_ids: vec![s.beam],
                section_id: wide,
            },
        },
    );
    let before = s.p.objects.clone();
    refresh(&mut s, ids).unwrap();
    assert_eq!(s.p.objects, before);
}

/// Apoio novo da origem fora do lote copiado é recusado com a cópia localizada.
#[test]
fn copia_vinculada_recusa_apoio_externo_com_localizacao() {
    let mut s = storey();
    let ids = selection(&s);
    copy_with_link(&mut s, ids.clone(), true).unwrap();
    let copy_slab = linked_copy_of(&s.p, s.slab);
    // P3 é criado depois da cópia e passa a apoiar L1 de origem.
    let p3 = Uuid::new_v4();
    edit(
        &mut s.p,
        ModelEdit::EditFraming {
            command: FramingEdit::PutMember {
                id: p3,
                input: Box::new(member(
                    "P3",
                    MemberKind::Column,
                    at([4., 4., 0.]),
                    at([4., 4., 3.]),
                    s.material,
                    s.section,
                    [None, None],
                )),
            },
        },
    );
    let mut slab = slab_of(&s.p, s.slab);
    slab.supports.push(SurfaceSupport {
        object_id: p3,
        point: LocalPoint::new(4., 4.),
    });
    edit(
        &mut s.p,
        ModelEdit::EditSurfaces {
            command: SurfaceEdit::Update {
                object_id: s.slab,
                surface: slab,
            },
        },
    );
    let snapshot = s.p.clone();
    let source = s.slab;
    let error = refresh(&mut s, vec![source]).unwrap_err().to_string();
    assert!(error.contains(&copy_slab.to_string()), "{error}");
    assert!(error.contains(&p3.to_string()), "{error}");
    assert_eq!(s.p, snapshot);
}

fn hypothesis_copy(p: &Project, source: Uuid) -> Uuid {
    let links: Vec<_> = precalculation::state(p)
        .unwrap()
        .storey_hypotheses
        .into_iter()
        .filter(|l| l.source_id == source)
        .collect();
    assert_eq!(links.len(), 1, "uma cópia rastreada por hipótese");
    links[0].copy_id
}

fn hypothesis_findings(p: &Project) -> Vec<Uuid> {
    precalculation::review(p)
        .unwrap()
        .findings
        .into_iter()
        .filter(|f| f.code == "linked_copy_hypothesis_outdated")
        .filter_map(|f| f.entity_id)
        .collect()
}

fn put_support(s: &mut Storey, support: NodeSupport) {
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::PutSupport { support },
        },
    );
}

fn lowest_node(p: &Project, object: Uuid) -> Uuid {
    record(p, object)
        .node_ids
        .into_iter()
        .min_by(|a, b| node_z(p, *a).total_cmp(&node_z(p, *b)))
        .unwrap()
}

/// Apoios, liberações e cargas da cópia vinculada seguem a origem na atualização
/// explícita: hipótese alterada, criada e removida. A hipótese editada na cópia
/// permanece distinta e a revisão aponta cada diferença antes da atualização.
#[test]
fn copia_vinculada_acompanha_apoios_liberacoes_e_cargas_e_preserva_excecao() {
    let mut s = storey();
    let ids = selection(&s);
    copy_with_link(&mut s, ids.clone(), true).unwrap();
    let before = precalculation::state(&s.p).unwrap();
    assert_eq!(before.storey_hypotheses.len(), 3, "apoio, liberação e ação");
    assert!(hypothesis_findings(&s.p).is_empty());

    let p1_base = lowest_node(&s.p, s.columns[0]);
    let source_support = before
        .supports
        .iter()
        .find(|x| x.node_id == p1_base)
        .unwrap()
        .clone();
    let copy_support = hypothesis_copy(&s.p, source_support.id);
    let copy_support_node = before
        .supports
        .iter()
        .find(|x| x.id == copy_support)
        .unwrap()
        .node_id;
    assert_eq!(
        copy_support_node,
        lowest_node(&s.p, linked_copy_of(&s.p, s.columns[0]))
    );
    let beam_member = record(&s.p, s.beam).member_ids[0];
    let source_release = before
        .releases
        .iter()
        .find(|x| x.member_id == beam_member)
        .unwrap()
        .clone();
    let copy_release = hypothesis_copy(&s.p, source_release.id);
    let source_action = s.p.model.actions[0].clone();
    let copy_action = hypothesis_copy(&s.p, source_action.id);

    // Origem: apoio passa a articulado, liberação muda, carga muda e P2 ganha apoio.
    let mut pinned = source_support.clone();
    for freedom in &mut pinned.freedoms[3..] {
        *freedom = Freedom::Free {};
    }
    pinned.justification = "Articulação na fundação".into();
    put_support(&mut s, pinned.clone());
    let mut release = source_release.clone();
    release.freedoms[3] = Freedom::Free {};
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::PutRelease { release },
        },
    );
    edit(
        &mut s.p,
        ModelEdit::SetNodalAction {
            action_id: source_action.id,
            action: NodalActionInput {
                name: source_action.name.clone(),
                application_node_id: source_action.application_node_id,
                force: ForceInput {
                    values: [0., 0., -20.],
                    unit: ForceUnit::Kilonewton,
                },
                couple: MomentInput {
                    values: [0.; 3],
                    unit: MomentUnit::NewtonMetre,
                },
                frame: source_action.frame.clone(),
            },
        },
    );
    let p2_base = lowest_node(&s.p, s.columns[1]);
    let new_support = NodeSupport {
        id: Uuid::new_v4(),
        node_id: p2_base,
        ..source_support.clone()
    };
    put_support(&mut s, new_support.clone());

    // Antes da atualização a cópia não muda, e a revisão localiza as quatro diferenças.
    let stale = precalculation::state(&s.p).unwrap();
    assert_eq!(
        stale.supports.iter().find(|x| x.id == copy_support),
        before.supports.iter().find(|x| x.id == copy_support)
    );
    let copy_p2_base = lowest_node(&s.p, linked_copy_of(&s.p, s.columns[1]));
    let mut found = hypothesis_findings(&s.p);
    found.sort();
    let mut expected = vec![copy_support, copy_release, copy_action, copy_p2_base];
    expected.sort();
    assert_eq!(found, expected);
    assert!(
        stale.storey_hypotheses.iter().all(|l| !l.overridden),
        "editar a origem não cria exceção na cópia"
    );

    refresh(&mut s, ids.clone()).unwrap();
    let synced = precalculation::state(&s.p).unwrap();
    let support = synced
        .supports
        .iter()
        .find(|x| x.id == copy_support)
        .unwrap();
    assert_eq!(support.node_id, copy_support_node);
    assert_eq!(support.freedoms, pinned.freedoms);
    assert_eq!(support.justification, pinned.justification);
    let release = synced
        .releases
        .iter()
        .find(|x| x.id == copy_release)
        .unwrap();
    assert_eq!(release.freedoms[3], Freedom::Free {});
    assert_ne!(release.member_id, beam_member);
    let source_now = s.p.model.actions.iter().find(|a| a.id == source_action.id);
    let action = s.p.model.actions.iter().find(|a| a.id == copy_action);
    assert_eq!(action.unwrap().force, source_now.unwrap().force);
    assert_ne!(action.unwrap().force, source_action.force);
    assert_ne!(
        action.unwrap().application_node_id,
        source_action.application_node_id
    );
    let created = hypothesis_copy(&s.p, new_support.id);
    let created = synced.supports.iter().find(|x| x.id == created).unwrap();
    assert_eq!(created.node_id, copy_p2_base);
    assert_eq!(created.freedoms, new_support.freedoms);
    assert_eq!(synced.supports.len(), before.supports.len() + 2);
    assert!(hypothesis_findings(&s.p).is_empty());

    // Atualizar de novo não altera nem duplica hipóteses.
    let actions = s.p.model.actions.clone();
    refresh(&mut s, ids.clone()).unwrap();
    assert_eq!(precalculation::state(&s.p).unwrap(), synced);
    assert_eq!(s.p.model.actions, actions);

    // Exceção local: o apoio da cópia é editado diretamente e deixa de seguir a origem.
    let mut local = support.clone();
    local.justification = "Decisão própria do pavimento superior".into();
    put_support(&mut s, local.clone());
    let link = |p: &Project, copy: Uuid| {
        precalculation::state(p)
            .unwrap()
            .storey_hypotheses
            .into_iter()
            .find(|l| l.copy_id == copy)
    };
    assert!(link(&s.p, copy_support).unwrap().overridden);
    assert!(!link(&s.p, copy_release).unwrap().overridden);
    put_support(&mut s, source_support.clone());
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::RemoveRelease {
                id: source_release.id,
            },
        },
    );
    assert_eq!(hypothesis_findings(&s.p), vec![copy_release]);
    refresh(&mut s, ids).unwrap();
    let last = precalculation::state(&s.p).unwrap();
    assert_eq!(
        last.supports.iter().find(|x| x.id == copy_support),
        Some(&local),
        "a exceção local não é sobrescrita"
    );
    assert!(last.releases.iter().all(|x| x.id != copy_release));
    assert!(link(&s.p, copy_release).is_none());
    assert!(hypothesis_findings(&s.p).is_empty());
}

/// Remover diretamente a hipótese da cópia é exceção local: ela não é recriada.
#[test]
fn hipotese_removida_na_copia_vinculada_nao_e_recriada() {
    let mut s = storey();
    let ids = selection(&s);
    copy_with_link(&mut s, ids.clone(), true).unwrap();
    let before = precalculation::state(&s.p).unwrap();
    let p1_base = lowest_node(&s.p, s.columns[0]);
    let source = before
        .supports
        .iter()
        .find(|x| x.node_id == p1_base)
        .unwrap();
    let copy = hypothesis_copy(&s.p, source.id);
    edit(
        &mut s.p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::RemoveSupport { id: copy },
        },
    );
    refresh(&mut s, ids).unwrap();
    let state = precalculation::state(&s.p).unwrap();
    assert_eq!(state.supports.len(), before.supports.len() - 1);
    assert!(hypothesis_findings(&s.p).is_empty());
}

/// A cópia sem vínculo não rastreia hipóteses nem é atualizada.
#[test]
fn copia_sem_vinculo_nao_rastreia_hipoteses() {
    let mut s = storey();
    let ids = selection(&s);
    copy(&mut s, ids).unwrap();
    assert!(
        precalculation::state(&s.p)
            .unwrap()
            .storey_hypotheses
            .is_empty()
    );
}
