//! PRU-018: leitura direta de IFC com três convenções de geradores.
//!
//! Os três arquivos foram escritos à mão seguindo convenções típicas de
//! exportadores (IFC2x3 em mm, IFC4 em m com edifício girado e IFC4.3 em pés
//! com grande afastamento). Não substituem exportações reais de três softwares;
//! essa contraprova continua pendente. Os valores esperados foram calculados à
//! mão a partir dos posicionamentos, sem usar o leitor.
use prumo_domain::ifc_reader::{
    AxisSource, IfcGeoreference, IfcReadError, MAX_IFC_BYTES, read_ifc,
};
use prumo_domain::model::{ModelEdit, apply_model_edit};
use prumo_domain::precalculation::{self, IfcChangeKind, IfcSchema, PrecalculationEdit};
use prumo_domain::{ChangeRecord, DomainError, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use uuid::Uuid;

const A: &str = include_str!("fixtures/pru018-gerador-a-ifc2x3-mm.ifc");
const B: &str = include_str!("fixtures/pru018-gerador-b-ifc4-m.ifc");
const C: &str = include_str!("fixtures/pru018-gerador-c-ifc4x3-ft.ifc");
const TOL: f64 = 1e-9;

fn close(actual: [f64; 3], expected: [f64; 3]) {
    for (a, b) in actual.into_iter().zip(expected) {
        assert!((a - b).abs() <= TOL, "{actual:?} != {expected:?}");
    }
}

fn candidate<'a>(
    reading: &'a prumo_domain::ifc_reader::IfcReading,
    guid: &str,
) -> &'a precalculation::IfcCandidate {
    reading
        .candidates
        .iter()
        .find(|c| c.guid == guid)
        .unwrap_or_else(|| panic!("candidato {guid} ausente"))
}

#[test]
fn gerador_a_ifc2x3_em_milimetros_com_cadeia_de_posicionamentos_e_escapes() {
    let r = read_ifc(A).unwrap();
    assert_eq!(r.schema, IfcSchema::Ifc2x3);
    assert_eq!(r.length_unit.declared, "MILLIMETRE");
    assert!((r.length_unit.metres_per_unit - 0.001).abs() < 1e-15);
    assert_eq!(
        r.generator.originating_system,
        "Gerador A (fixture manual do Prumo)"
    );
    assert_eq!(r.generator.authoring_tool_hint, "Gerador A 1.0");
    // 27°35'48" S? O arquivo declara latitude positiva e longitude negativa.
    match r.georeference.as_ref().unwrap() {
        IfcGeoreference::SiteLocation {
            latitude_degrees,
            longitude_degrees,
            elevation_m,
        } => {
            assert!((latitude_degrees - (27.0 + 35.0 / 60.0 + 48.0 / 3600.0)).abs() < 1e-12);
            assert!((longitude_degrees + (48.0 + 32.0 / 60.0 + 58.5 / 3600.0)).abs() < 1e-12);
            assert!((elevation_m - 12.0).abs() < 1e-12);
        }
        other => panic!("georreferência inesperada: {other:?}"),
    }
    assert_eq!(r.storeys.len(), 1);
    assert_eq!(r.storeys[0].elevation_m, Some(3.0));

    // Pilar: posicionamento do pavimento (z = 3 m) + (1; 2) m, extrusão de 2,8 m.
    let column = candidate(&r, "2LksdJw8RiYt1vaR9nAdlp");
    assert_eq!(column.entity_type, "IFCCOLUMN");
    assert_eq!(column.name, "P1 d'canto");
    close(column.start_m, [1.0, 2.0, 3.0]);
    close(column.end_m, [1.0, 2.0, 5.8]);
    // Viga V1: eixo local X girado para Y global, 4 m.
    let v1 = candidate(&r, "30WZZqTZ60ncnGRlPUdZUt");
    close(v1.start_m, [1.0, 2.0, 5.8]);
    close(v1.end_m, [1.0, 6.0, 5.8]);
    // Viga V2: corpo mapeado com recorte; a extrusão base vai de x = 1 a x = 5.
    let v2 = candidate(&r, "3rurvo9EBsoBzNkeJV3nq5");
    close(v2.start_m, [1.0, 6.0, 5.8]);
    close(v2.end_m, [5.0, 6.0, 5.8]);
    let detail = |guid: &str| r.details.iter().find(|d| d.guid == guid).unwrap();
    assert_eq!(detail(&column.guid).axis_source, AxisSource::ExtrudedSolid);
    assert_eq!(detail(&v1.guid).axis_source, AxisSource::AxisRepresentation);
    assert_eq!(detail(&v2.guid).axis_source, AxisSource::MappedExtrusion);
    assert_eq!(detail(&column.guid).materials, vec!["Concreto C30"]);
    assert_eq!(detail(&column.guid).storey.as_deref(), Some("Pavimento 1"));
    assert!(
        r.missing
            .iter()
            .any(|m| m.guid == v2.guid && m.field == "material")
    );
    // A parede é preservada como referência identificada, com nome decodificado.
    let wall = r
        .uninterpreted
        .iter()
        .find(|u| u.guid == "2mYlBsX9xDGy4AraioE8xJ")
        .unwrap();
    assert_eq!(wall.entity_type, "IFCWALLSTANDARDCASE");
    assert_eq!(wall.name, "Parede de vedação");
    assert_eq!(r.inventory["IFCBEAM"], 2);
}

#[test]
fn gerador_b_ifc4_em_metros_com_conversao_de_mapa_e_edificio_girado() {
    let r = read_ifc(B).unwrap();
    assert_eq!(r.schema, IfcSchema::Ifc4);
    assert_eq!(r.length_unit.metres_per_unit, 1.0);
    match r.georeference.as_ref().unwrap() {
        IfcGeoreference::MapConversion {
            crs_name,
            eastings_m,
            northings_m,
            orthogonal_height_m,
            rotation_radians,
            scale,
        } => {
            assert_eq!(crs_name, "EPSG:31982");
            assert_eq!(*eastings_m, 742000.5);
            assert_eq!(*northings_m, 6943000.25);
            assert_eq!(*orthogonal_height_m, 12.0);
            assert!((rotation_radians - std::f64::consts::FRAC_PI_6).abs() < 1e-12);
            assert_eq!(*scale, 1.0);
        }
        other => panic!("georreferência inesperada: {other:?}"),
    }
    assert_eq!(r.storeys[0].name, "Térreo");
    // Edifício em (10; 20) girado 90°: o ponto local (2,05; 0) vai a (10; 22,05).
    let column = candidate(&r, "1COreLlxihZYGvND2gfl4d");
    close(column.start_m, [10.0, 22.05, 0.0]);
    close(column.end_m, [10.0, 22.05, 3.0]);
    // Diagonal (3; 4; 0) girada vira (-4; 3; 0), a partir de (10; 20; 3).
    let member = candidate(&r, "1P45VzGMzDU4u4tN9LL0RM");
    assert_eq!(member.entity_type, "IFCMEMBER");
    close(member.start_m, [10.0, 20.0, 3.0]);
    close(member.end_m, [6.0, 23.0, 3.0]);
    let detail = |guid: &str| r.details.iter().find(|d| d.guid == guid).unwrap();
    assert_eq!(detail(&member.guid).materials, vec!["Aço MR250"]);
    assert_eq!(
        detail(&column.guid).properties["Pset_ColumnCommon.LoadBearing"],
        "T"
    );
    assert_eq!(
        detail(&column.guid).properties["Pset_ColumnCommon.Reference"],
        "PC-30"
    );
    // Instalações e laje permanecem referências, sem virar rede ou peça calculável.
    let types: Vec<_> = r
        .uninterpreted
        .iter()
        .map(|u| u.entity_type.as_str())
        .collect();
    assert!(types.contains(&"IFCPIPESEGMENT"));
    assert!(types.contains(&"IFCSLAB"));
    assert_eq!(
        r.uninterpreted
            .iter()
            .find(|u| u.entity_type == "IFCPIPESEGMENT")
            .unwrap()
            .name,
        "Tubo de água fria"
    );
}

#[test]
fn gerador_c_ifc4x3_em_pes_com_grande_afastamento() {
    let r = read_ifc(C).unwrap();
    assert_eq!(r.schema, IfcSchema::Ifc4x3);
    assert_eq!(r.schema_identifier, "IFC4X3_ADD2");
    assert_eq!(r.length_unit.declared, "FOOT");
    assert!((r.length_unit.metres_per_unit - 0.3048).abs() < 1e-15);
    match r.georeference.as_ref().unwrap() {
        IfcGeoreference::MapConversion {
            eastings_m,
            northings_m,
            scale,
            rotation_radians,
            ..
        } => {
            // A unidade de mapa do CRS é o metro, não o pé do projeto.
            assert_eq!(*eastings_m, 500000.0);
            assert_eq!(*northings_m, 7000000.0);
            assert_eq!(*scale, 1.0);
            assert_eq!(*rotation_radians, 0.0);
        }
        other => panic!("georreferência inesperada: {other:?}"),
    }
    assert!((r.storeys[0].elevation_m.unwrap() - 3.048).abs() < 1e-12);
    // Terreno em 1000 ft; pavimento 10 ft acima; extrusão de 20 ft ao longo de X.
    let beam = candidate(&r, "1Awyh00Z8OrX7a8rWdDzQP");
    close(beam.start_m, [304.8, 0.0, 3.048]);
    close(beam.end_m, [310.896, 0.0, 3.048]);
    assert_eq!(
        r.details
            .iter()
            .find(|d| d.guid == beam.guid)
            .unwrap()
            .materials,
        vec!["ASTM A992"]
    );
    // Pilar sem geometria: pendência explícita, nunca uma posição inventada.
    assert!(
        r.candidates
            .iter()
            .all(|c| c.guid != "1L8gbvOR3YOtDVviKwThdT")
    );
    assert!(
        r.missing
            .iter()
            .any(|m| m.guid == "1L8gbvOR3YOtDVviKwThdT" && m.field == "eixo")
    );
    assert!(
        r.uninterpreted
            .iter()
            .any(|u| u.guid == "1L8gbvOR3YOtDVviKwThdT")
    );
    assert!(
        r.uninterpreted
            .iter()
            .any(|u| u.entity_type == "IFCBUILDINGELEMENTPROXY")
    );
}

#[test]
fn arquivo_malformado_excessivo_ou_com_referencia_invalida_e_recusado() {
    let syntax = |text: &str| matches!(read_ifc(text), Err(IfcReadError::Syntax { .. }));
    assert!(syntax(&A[..A.len() / 2]));
    assert!(syntax(&A.replace("ENDSEC;\nEND-ISO", "END-ISO")));
    assert!(syntax(&format!("{A}#999=IFCWALL();")));
    assert!(syntax(&A.replace("'P1 d''canto'", "'P1 d'canto'")));
    assert!(syntax(&A.replace("\\X2\\00ED\\X0\\", "\\Q\\")));
    assert!(matches!(
        read_ifc(&A.replace("(#70,#95),#120)", "(#70,#999),#120)")),
        Err(IfcReadError::DanglingReference { reference: 999, .. })
    ));
    assert!(matches!(
        read_ifc(&A.replace("#21=IFCDIRECTION", "#20=IFCDIRECTION")),
        Err(IfcReadError::DuplicateEntity(20))
    ));
    let nested = format!("{}1{}", "(".repeat(40), ")".repeat(40));
    assert!(matches!(
        read_ifc(&A.replace("'Teste'", &nested)),
        Err(IfcReadError::ResourceLimit(_))
    ));
    let padding = " ".repeat(MAX_IFC_BYTES);
    assert!(matches!(
        read_ifc(&format!("{A}{padding}")),
        Err(IfcReadError::ResourceLimit(_))
    ));
    assert!(matches!(
        read_ifc(&A.replace("'IFC2X3'", "'IFC2X2_FINAL'")),
        Err(IfcReadError::UnsupportedSchema(_))
    ));
    // Sem unidade de comprimento declarada, o leitor não presume milímetro.
    assert!(matches!(
        read_ifc(&A.replace("((#10,#11))", "((#11))")),
        Err(IfcReadError::Unit(_))
    ));
    assert!(matches!(
        read_ifc(&A.replace("'3rurvo9EBsoBzNkeJV3nq5'", "'30WZZqTZ60ncnGRlPUdZUt'")),
        Err(IfcReadError::InvalidEntity { .. })
    ));
    // Posicionamento cíclico não trava a leitura: vira pendência localizada.
    let cyclic = read_ifc(&A.replace(
        "#62=IFCLOCALPLACEMENT(#52,#61)",
        "#62=IFCLOCALPLACEMENT(#62,#61)",
    ))
    .unwrap();
    assert!(
        cyclic
            .missing
            .iter()
            .any(|m| m.guid == "2LksdJw8RiYt1vaR9nAdlp" && m.message.contains("cíclica"))
    );
}

fn project() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Importação IFC direta".into(),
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

fn import(
    p: &mut Project,
    id: Uuid,
    text: &str,
    expected: Option<String>,
) -> Result<(), DomainError> {
    let mut candidate = p.clone();
    apply_model_edit(
        &mut candidate,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::ImportIfc {
                id,
                label: "Arquitetura".into(),
                source_text: text.into(),
                expected_sha256: expected,
            },
        },
        "revisor",
    )?;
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

#[test]
fn importacao_direta_nao_cria_pecas_e_reimportacao_compara_por_guid() {
    let mut p = project();
    let id = Uuid::new_v4();
    import(&mut p, id, A, None).unwrap();
    // Arquivo arquitetônico não vira modelo analítico.
    assert!(p.objects.is_empty());
    assert!(p.model.analytical_members.is_empty());
    let state = precalculation::state(&p).unwrap();
    assert_eq!(state.ifc[0].candidates.len(), 3);
    assert_eq!(state.ifc[0].unknown_entity_count, 1);
    let sha = state.ifc[0].sha256.clone();
    assert_eq!(state.ifc_readings[&id].length_unit.declared, "MILLIMETRE");

    // Reimportação sem a revisão esperada é recusada; com ela, há comparação por GUID.
    let moved = A.replace(
        "#60=IFCCARTESIANPOINT((1000.,2000.,0.))",
        "#60=IFCCARTESIANPOINT((1200.,2000.,0.))",
    );
    assert!(import(&mut p, id, &moved, None).is_err());
    import(&mut p, id, &moved, Some(sha.clone())).unwrap();
    let reviews = precalculation::ifc_reference_reviews(&p, &precalculation::state(&p).unwrap());
    let comparison = reviews[0].comparison.as_ref().unwrap();
    assert_eq!(comparison.previous_sha256, sha);
    assert_eq!(comparison.changed, 1);
    assert_eq!(comparison.unchanged, 2);
    assert_eq!(comparison.changes[0].guid, "2LksdJw8RiYt1vaR9nAdlp");
    assert_eq!(comparison.changes[0].kind, IfcChangeKind::Changed);
    let state = precalculation::state(&p).unwrap();
    assert_eq!(state.ifc.len(), 1, "reimportação não duplica a referência");
    assert_eq!(state.ifc_history.len(), 1);

    // O projeto salvo e reaberto preserva a leitura.
    let reopened: Project = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    reopened.validate().unwrap();
    assert_eq!(precalculation::state(&reopened).unwrap(), state);
}

#[test]
fn candidato_lido_do_arquivo_e_promovido_salvo_e_reaberto_com_guid() {
    use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
    use prumo_domain::model::{MaterialFamily, MaterialInput};
    use prumo_domain::units::{DensityInput, DensityUnit, PressureInput, PressureUnit};

    let mut p = project();
    let edit = |p: &mut Project, edit: ModelEdit| {
        let mut candidate = p.clone();
        apply_model_edit(&mut candidate, edit, "revisor").unwrap();
        candidate.revision += 1;
        candidate.history.push(ChangeRecord {
            revision: candidate.revision,
            actor: "revisor".into(),
            operation: "model.edit".into(),
            timestamp_unix_ms: candidate.revision,
        });
        candidate.validate().unwrap();
        *p = candidate;
    };
    edit(
        &mut p,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Concreto escolhido".into(),
                family: MaterialFamily::Concrete,
                elastic_modulus: PressureInput {
                    value: 30.,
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
    let section_id = Uuid::new_v4();
    edit(
        &mut p,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id: section_id,
                revision: 1,
                name: "20 x 40".into(),
                source: CatalogSource {
                    publisher: "Prumo test".into(),
                    reference: "Dimensões do arquivo".into(),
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
            },
        },
    );
    let id = Uuid::new_v4();
    import(&mut p, id, A, None).unwrap();
    let sha = precalculation::state(&p).unwrap().ifc[0].sha256.clone();
    let object_id = Uuid::new_v4();
    let guid = "2LksdJw8RiYt1vaR9nAdlp";
    let material_id = p.model.materials[0].id;
    edit(
        &mut p,
        ModelEdit::EditPrecalculation {
            command: PrecalculationEdit::PromoteIfcMember {
                reference_id: id,
                expected_sha256: sha,
                guid: guid.into(),
                object_id,
                material_id,
                section_id,
                confirm_hypotheses: true,
            },
        },
    );
    let reopened: Project = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
    reopened.validate().unwrap();
    let object = reopened.objects.iter().find(|o| o.id == object_id).unwrap();
    let record = prumo_domain::framing::metadata(object).unwrap().unwrap();
    assert_eq!(record.input.kind, prumo_domain::framing::MemberKind::Column);
    close(object.start_m.as_array(), [1.0, 2.0, 3.0]);
    close(object.end_m.as_array(), [1.0, 2.0, 5.8]);
    assert_eq!(
        reopened.model.identities[&object_id]
            .ifc_guid
            .as_ref()
            .unwrap()
            .as_str(),
        guid
    );
    // Somente o candidato escolhido virou peça; os demais seguem como referência.
    assert_eq!(reopened.objects.len(), 1);
}
