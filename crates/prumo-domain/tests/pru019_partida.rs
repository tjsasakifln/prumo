//! PRU-019: modelos de partida identificam hipóteses e dados ainda não definidos.
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::framing::{self, MemberKind};
use prumo_domain::layout;
use prumo_domain::model::{MaterialFamily, MaterialInput, ModelEdit, apply_model_edit};
use prumo_domain::precalculation::{self, PrecalculationEdit, Severity};
use prumo_domain::starter::{StarterInput, StarterKind, pending_items};
use prumo_domain::surfaces;
use prumo_domain::units::{DensityInput, DensityUnit, PressureInput, PressureUnit};
use prumo_domain::{ChangeRecord, DomainError, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use uuid::Uuid;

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

fn section(id: Uuid, width_m: f64, height_m: f64) -> CatalogEntry {
    CatalogEntry {
        id,
        revision: 1,
        name: format!("Seção {width_m} x {height_m}"),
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
            shape: SectionShape::Rectangle { width_m, height_m },
        },
    }
}

fn base() -> (Project, Uuid, Uuid, Uuid) {
    let mut p = Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Modelos de partida".into(),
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
    try_edit(
        &mut p,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Material escolhido pelo projetista".into(),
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
    )
    .unwrap();
    let (column, beam) = (Uuid::new_v4(), Uuid::new_v4());
    for entry in [section(column, 0.2, 0.3), section(beam, 0.15, 0.4)] {
        try_edit(&mut p, ModelEdit::PutCatalogEntry { entry }).unwrap();
    }
    let material = p.model.materials[0].id;
    (p, material, column, beam)
}

fn input(kind: StarterKind, material: Uuid, column: Uuid, beam: Uuid) -> StarterInput {
    StarterInput {
        kind,
        name: "Partida".into(),
        material_id: material,
        column_section_id: column,
        beam_section_id: beam,
        bays_x: vec!["4 m".into(), "350 cm".into()],
        bays_y: vec!["5 m".into()],
        storey_heights: vec!["3 m".into(), "2.8 m".into()],
        slab_thickness: Some("12 cm".into()),
        ridge_rise: None,
    }
}

fn apply(p: &mut Project, id: Uuid, input: StarterInput) -> Result<(), DomainError> {
    try_edit(
        p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::ApplyStarterTemplate { id, input },
        },
    )
}

fn members(p: &Project, kind: MemberKind) -> Vec<framing::FramingRecord> {
    p.objects
        .iter()
        .filter_map(|o| framing::metadata(o).unwrap())
        .filter(|r| r.input.kind == kind)
        .collect()
}

fn z(p: &Project, node: Uuid) -> f64 {
    p.model
        .analytical_nodes
        .iter()
        .find(|n| n.id == node)
        .unwrap()
        .position_m
        .as_array()[2]
}

#[test]
fn casa_de_dois_pavimentos_gera_grelha_conferivel_e_declara_pendencias() {
    let (mut p, material, column, beam) = base();
    let id = Uuid::new_v4();
    apply(
        &mut p,
        id,
        input(StarterKind::House, material, column, beam),
    )
    .unwrap();

    // 3 x 2 pilares por pavimento, 2 pavimentos.
    let columns = members(&p, MemberKind::Column);
    assert_eq!(columns.len(), 12);
    // Por pavimento: 2 vãos em X em 2 linhas + 1 vão em Y em 3 linhas = 7 vigas.
    let beams = members(&p, MemberKind::Beam);
    assert_eq!(beams.len(), 14);
    assert!(beams.iter().all(|b| b.input.sections[0].section_id == beam));
    assert!(columns.iter().all(|c| c.input.material_id == material));

    // Níveis em 0, 3 e 5,8 m; o pilar superior começa no topo do inferior.
    let levels: Vec<_> = layout::state(&p).unwrap().levels;
    let elevations: Vec<_> = levels.iter().map(|l| l.elevation_m).collect();
    assert_eq!(elevations.len(), 3);
    for (found, expected) in elevations.iter().zip([0.0, 3.0, 5.8]) {
        assert!((found - expected).abs() < 1e-12, "{found} != {expected}");
    }
    let upper: Vec<_> = columns
        .iter()
        .filter(|c| c.input.connections[0].is_some())
        .collect();
    assert_eq!(upper.len(), 6);
    for column in &upper {
        let base = column.input.connections[0].unwrap();
        assert!((z(&p, base) - 3.0).abs() < 1e-12);
        assert!((z(&p, *column.node_ids.last().unwrap()) - 5.8).abs() < 1e-12);
    }
    // A viga está ligada aos topos dos pilares, sem encaixe por coincidência.
    let tops: std::collections::BTreeSet<_> = columns
        .iter()
        .map(|c| *c.node_ids.last().unwrap())
        .collect();
    for beam in &beams {
        for node in beam.input.connections {
            assert!(tops.contains(&node.unwrap()));
        }
    }

    // Duas lajes de 7,5 m x 5 m, espessura 12 cm, apoiadas nos seis pilares do pavimento.
    let slabs: Vec<_> = p
        .objects
        .iter()
        .filter_map(|o| surfaces::metadata(o).unwrap().map(|r| (o.id, r.surface)))
        .collect();
    assert_eq!(slabs.len(), 2);
    for (_, slab) in &slabs {
        assert!((slab.thickness_m - 0.12).abs() < 1e-12);
        assert_eq!(slab.supports.len(), 6);
        let far = slab.outline[2];
        assert!((far.x_m - 7.5).abs() < 1e-12 && (far.y_m - 5.0).abs() < 1e-12);
    }

    // Pendências aparecem como impedimentos explicados e ligados ao modelo de partida.
    let review = precalculation::review(&p).unwrap();
    assert!(!review.ready_for_engineering_calculation);
    assert!(!review.calculation_approved);
    for item in pending_items(StarterKind::House) {
        let finding = review
            .findings
            .iter()
            .find(|f| f.code == format!("starter_pending:{}", item.code))
            .unwrap_or_else(|| panic!("pendência {} ausente", item.code));
        assert_eq!(finding.severity, Severity::Blocker);
        assert_eq!(finding.entity_id, Some(id));
        assert!(finding.explanation.contains(&item.description));
    }
    // A revisão continua apontando a falta de apoio e de ações por conta própria.
    assert!(
        review
            .findings
            .iter()
            .any(|f| f.severity == Severity::Blocker && !f.code.starts_with("starter_pending"))
    );
}

#[test]
fn decisao_registrada_remove_somente_a_pendencia_correspondente() {
    let (mut p, material, column, beam) = base();
    let id = Uuid::new_v4();
    apply(
        &mut p,
        id,
        input(StarterKind::House, material, column, beam),
    )
    .unwrap();
    let decide = |p: &mut Project, code: &str, justification: &str| {
        try_edit(
            p,
            ModelEdit::EditPrecalculation {
                command: PrecalculationEdit::DecideStarterPending {
                    starter_id: id,
                    code: code.into(),
                    justification: justification.into(),
                },
            },
        )
    };
    decide(
        &mut p,
        "material",
        "Classe confirmada com o projeto de arquitetura",
    )
    .unwrap();
    let review = precalculation::review(&p).unwrap();
    assert!(
        !review
            .findings
            .iter()
            .any(|f| f.code == "starter_pending:material")
    );
    assert!(
        review
            .findings
            .iter()
            .any(|f| f.code == "starter_pending:acoes")
    );
    let snapshot = p.clone();
    assert!(decide(&mut p, "material", "Repetida").is_err());
    assert!(decide(&mut p, "inexistente", "Sem pendência").is_err());
    assert!(decide(&mut p, "acoes", "").is_err());
    assert_eq!(p, snapshot);
    let state = precalculation::state(&p).unwrap();
    let decision = &state.starters[0].decisions[0];
    assert_eq!(decision.actor, "revisor");
    assert_eq!(decision.revision, p.revision);
}

#[test]
fn edificio_tem_pilares_continuos_e_pendencia_de_estabilidade() {
    let (mut p, material, column, beam) = base();
    let mut building = input(StarterKind::Building, material, column, beam);
    building.storey_heights = vec!["3 m".into(); 4];
    apply(&mut p, Uuid::new_v4(), building).unwrap();
    let columns = members(&p, MemberKind::Column);
    assert_eq!(columns.len(), 24);
    let highest = columns
        .iter()
        .map(|c| z(&p, *c.node_ids.last().unwrap()))
        .fold(f64::MIN, f64::max);
    assert!((highest - 12.0).abs() < 1e-12);
    let review = precalculation::review(&p).unwrap();
    assert!(
        review
            .findings
            .iter()
            .any(|f| f.code == "starter_pending:estabilidade_global")
    );
}

#[test]
fn galpao_gera_porticos_de_duas_aguas_com_cumeeira_informada() {
    let (mut p, material, column, beam) = base();
    let shed = StarterInput {
        kind: StarterKind::Shed,
        name: "Galpão".into(),
        material_id: material,
        column_section_id: column,
        beam_section_id: beam,
        bays_x: vec!["20 m".into()],
        bays_y: vec!["6 m".into(); 3],
        storey_heights: vec!["7 m".into()],
        slab_thickness: None,
        ridge_rise: Some("2 m".into()),
    };
    apply(&mut p, Uuid::new_v4(), shed).unwrap();
    // 4 pórticos: 8 pilares, 8 tesouras e 2 x 3 vigas de beiral.
    assert_eq!(members(&p, MemberKind::Column).len(), 8);
    let beams = members(&p, MemberKind::Beam);
    assert_eq!(beams.len(), 14);
    let ridge: Vec<_> = beams
        .iter()
        .flat_map(|b| b.node_ids.iter())
        .filter(|n| (z(&p, **n) - 9.0).abs() < 1e-12)
        .collect();
    // Cada cumeeira é um único nó partilhado pelas duas tesouras do pórtico.
    let unique: std::collections::BTreeSet<_> = ridge.iter().collect();
    assert_eq!(unique.len(), 4);
    assert_eq!(ridge.len(), 8);
    // Inclinação conferida: elevação 2 m em meio vão de 10 m.
    let rafter = beams
        .iter()
        .find(|b| b.input.name.contains("tesoura 1 esquerda"))
        .unwrap();
    let length = rafter.analytical_path_length_m;
    assert!((length - (10f64.powi(2) + 2f64.powi(2)).sqrt()).abs() < 1e-9);
    assert!(
        p.objects
            .iter()
            .all(|o| surfaces::metadata(o).unwrap().is_none()),
        "galpão não gera lajes"
    );
    let review = precalculation::review(&p).unwrap();
    assert!(
        review
            .findings
            .iter()
            .any(|f| f.code == "starter_pending:tercas_contraventamento")
    );
}

#[test]
fn dados_ausentes_ou_fora_do_dominio_nao_sao_presumidos() {
    let (mut p, material, column, beam) = base();
    let snapshot = p.clone();
    let mut no_slab = input(StarterKind::House, material, column, beam);
    no_slab.slab_thickness = None;
    assert!(
        apply(&mut p, Uuid::new_v4(), no_slab)
            .unwrap_err()
            .to_string()
            .contains("não presume")
    );
    let mut no_unit = input(StarterKind::House, material, column, beam);
    no_unit.bays_x = vec!["4".into()];
    assert!(apply(&mut p, Uuid::new_v4(), no_unit).is_err());
    let mut shed_without_ridge = input(StarterKind::Shed, material, column, beam);
    shed_without_ridge.slab_thickness = None;
    shed_without_ridge.bays_x = vec!["20 m".into()];
    shed_without_ridge.storey_heights = vec!["7 m".into()];
    assert!(apply(&mut p, Uuid::new_v4(), shed_without_ridge).is_err());
    let mut too_big = input(StarterKind::Building, material, column, beam);
    too_big.bays_x = vec!["4 m".into(); 12];
    too_big.bays_y = vec!["4 m".into(); 12];
    too_big.storey_heights = vec!["3 m".into(); 30];
    assert!(
        apply(&mut p, Uuid::new_v4(), too_big)
            .unwrap_err()
            .to_string()
            .contains("limite")
    );
    let unknown_material = input(StarterKind::House, Uuid::new_v4(), column, beam);
    assert!(apply(&mut p, Uuid::new_v4(), unknown_material).is_err());
    assert_eq!(p, snapshot);
}
