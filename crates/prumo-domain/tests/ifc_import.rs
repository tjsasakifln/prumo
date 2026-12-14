//! PRU-018: IFC import as identified reference, incremental reimport and
//! controlled promotion. Expected coordinates below were computed by hand from
//! the fixture text (placement chains and unit factors) before running the
//! reader; they are the independent reference. The three fixtures are Prumo's
//! own files imitating three exporters; real files from three generators remain
//! pending (see docs/evidencias/PRU-018.md).
use prumo_domain::identity::{IfcGuid, SourceOrigin};
use prumo_domain::ifc_import::step::StepLimits;
use prumo_domain::ifc_import::*;
use prumo_domain::model::*;
use prumo_domain::{ChangeRecord, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

const TOLERANCE_M: f64 = 1e-9;
const A: &str = include_str!("../fixtures/ifc/fixture-a-ifc2x3-mm.ifc");
const B: &str = include_str!("../fixtures/ifc/fixture-b-ifc4-m.ifc");
const C: &str = include_str!("../fixtures/ifc/fixture-c-ifc4x3-ft.ifc");

fn empty() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Importação IFC".into(),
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

fn try_edit(project: &mut Project, edit: ModelEdit) -> Result<ModelChange, String> {
    let before = project.clone();
    match apply_model_edit(project, edit, "ensaio") {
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
            assert_eq!(*project, before, "a recusa não pode alterar o projeto");
            Err(error.to_string())
        }
    }
}

fn edit(project: &mut Project, edit: ModelEdit) -> ModelChange {
    try_edit(project, edit).unwrap()
}

fn ifc(command: IfcEdit) -> ModelEdit {
    ModelEdit::EditIfc { command }
}

fn import(project: &mut Project, name: &str, content: &str) -> Uuid {
    let id = Uuid::new_v4();
    edit(
        project,
        ifc(IfcEdit::Import {
            source_id: id,
            name: name.into(),
            content: content.into(),
        }),
    );
    id
}

fn material(project: &mut Project, name: &str) -> Uuid {
    let edit_value: ModelEdit = serde_json::from_value(json!({"edit":"add_material","material":{
        "name":name,"family":"concrete","elastic_modulus":{"value":30,"unit":"gigapascal"},
        "density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}))
    .unwrap();
    edit(project, edit_value);
    project.model.materials.last().unwrap().id
}

fn gid(content: &str, name: &str) -> IfcGuid {
    element(&parse_source(content).unwrap(), name).guid.clone()
}

fn element<'a>(file: &'a InterpretedFile, name: &str) -> &'a ReferenceElement {
    file.elements
        .iter()
        .find(|e| e.name.as_deref() == Some(name))
        .unwrap_or_else(|| panic!("{name}"))
}

fn close(actual: [f64; 3], expected: [f64; 3]) {
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() <= TOLERANCE_M, "{actual:?} != {expected:?}");
    }
}

fn extrusion(e: &ReferenceElement) -> &ExtrusionGeometry {
    match &e.geometry {
        Some(IfcGeometry::Extrusion(g)) => g,
        other => panic!("{other:?}"),
    }
}

fn member(target_material: Uuid, section: SectionChoice) -> PromotionTarget {
    PromotionTarget::Member {
        member_kind: None,
        material_id: target_material,
        section,
    }
}

fn local_y(project: &Project, object: Uuid) -> [f64; 3] {
    let link = project
        .model
        .links
        .iter()
        .find(|l| l.physical_id == object)
        .unwrap();
    project
        .model
        .analytical_members
        .iter()
        .find(|m| m.id == link.analytical_id)
        .unwrap()
        .local_y
}

#[test]
fn three_exporter_profiles_are_read_with_units_coordinates_and_georeference() {
    let a = parse_source(A).unwrap();
    assert_eq!(a.schema, IfcSchema::Ifc2x3);
    assert_eq!(a.length_unit.metres_per_unit, 0.001);
    // Site at (1000, 2000, 0) mm, storey 1 at +3000 mm.
    close(
        extrusion(element(&a, "P1")).axis_start_m.as_array(),
        [1.0, 2.0, 0.0],
    );
    close(
        extrusion(element(&a, "P1")).axis_end_m.as_array(),
        [1.0, 2.0, 3.0],
    );
    close(
        extrusion(element(&a, "P2")).axis_start_m.as_array(),
        [7.0, 2.0, 0.0],
    );
    let beam = extrusion(element(&a, "V1"));
    close(beam.axis_start_m.as_array(), [1.0, 2.0, 3.0]);
    close(beam.axis_end_m.as_array(), [7.0, 2.0, 3.0]);
    close(beam.profile_x, [0.0, 1.0, 0.0]);
    assert!(
        matches!(beam.profile, IfcProfile::IShape { overall_depth_m, web_thickness_m, .. }
        if (overall_depth_m - 0.3).abs() < TOLERANCE_M && (web_thickness_m - 0.006).abs() < TOLERANCE_M)
    );
    // Slab polygon 6000×4000 mm: centroid at site + (3, 2) m, extruded 200 mm down.
    let slab = extrusion(element(&a, "L1"));
    close(slab.axis_start_m.as_array(), [4.0, 4.0, 3.0]);
    close(slab.axis_end_m.as_array(), [4.0, 4.0, 2.8]);
    let wall = extrusion(element(&a, "Parede W1"));
    close(wall.axis_start_m.as_array(), [4.0, 6.0, 0.0]);
    let site = a
        .georeference
        .iter()
        .find_map(|g| match g {
            IfcGeoreference::SiteReference {
                latitude_degrees,
                longitude_degrees,
                elevation_m,
                ..
            } => Some((*latitude_degrees, *longitude_degrees, *elevation_m)),
            _ => None,
        })
        .unwrap();
    let latitude = -(27.0 + 35.0 / 60.0 + 48.0 / 3600.0 + 0.12 / 3600.0);
    assert!((site.0.unwrap() - latitude).abs() < 1e-12);
    assert!((site.1.unwrap() + (48.0 + 32.0 / 60.0 + 57.0 / 3600.0)).abs() < 1e-12);
    assert_eq!(site.2, Some(3.5));
    let storeys: Vec<_> = a
        .storeys
        .iter()
        .map(|s| (s.name.as_str(), s.elevation_m))
        .collect();
    assert!(
        storeys.contains(&("Pavimento 1", Some(3.0))) && storeys.contains(&("Terreo", Some(0.0)))
    );
    let p1 = element(&a, "P1");
    assert_eq!(
        p1.properties["Pset_ColumnCommon"]["LoadBearing"].value,
        IfcValue::Boolean(true)
    );
    assert!(matches!(&p1.material, Some(IfcMaterial::Single { name }) if name == "Concreto C30"));
    assert!(
        matches!(&element(&a, "L1").material, Some(IfcMaterial::LayerSet { layers, .. })
        if (layers[0].thickness_m - 0.2).abs() < TOLERANCE_M)
    );

    let b = parse_source(B).unwrap();
    assert_eq!(b.schema, IfcSchema::Ifc4);
    assert_eq!(b.length_unit.metres_per_unit, 1.0);
    // Building at (100, 200) rotated 90°: local x maps to world y.
    let column = element(&b, "Pilar d'canto");
    close(
        extrusion(column).axis_start_m.as_array(),
        [100.0, 205.0, 0.0],
    );
    assert!(
        matches!(extrusion(column).profile, IfcProfile::Circle { radius_m } if radius_m == 0.25)
    );
    assert!(column.missing.iter().any(|m| m.contains("herdado do tipo")));
    assert!(
        column
            .properties
            .contains_key("Tipo: Pset_ColumnTypeCommon")
    );
    assert_eq!(
        column.properties["Pset_Prumo"]["Observacao"].value,
        IfcValue::Text("Pilar d'canto é circular".into())
    );
    // Profile position (0; -0.25) moves the beam centre 0.25 m below the axis placement.
    let vr = extrusion(element(&b, "Viga VR1"));
    close(vr.axis_start_m.as_array(), [100.0, 200.0, 3.25]);
    close(vr.axis_end_m.as_array(), [100.0, 205.0, 3.25]);
    assert!(vr.ignored_operations.iter().any(|o| o.contains("booleana")));
    let analytical = element(&b, "Barra analitica B1");
    assert_eq!(analytical.category, ElementCategory::StructuralCurveMember);
    assert!(
        matches!(analytical.geometry, Some(IfcGeometry::Edge { start_m, end_m })
        if start_m.as_array() == [100.0, 200.0, 0.0] && end_m.as_array() == [100.0, 200.0, 3.5])
    );
    assert!(b.georeference.iter().any(|g| matches!(g, IfcGeoreference::MapConversion {
        crs_name, eastings_m, northings_m, x_axis_ordinate, ..
    } if crs_name == "EPSG:31982" && *eastings_m == 742000.0 && *northings_m == 7495000.0 && *x_axis_ordinate == 0.5)));
    assert!(
        b.losses
            .iter()
            .any(|l| l.entity == "IFCRELCONNECTSSTRUCTURALMEMBER")
    );

    let c = parse_source(C).unwrap();
    assert_eq!(c.schema, IfcSchema::Ifc4x3);
    assert_eq!(c.header.declared_schema, "IFC4X3_ADD2");
    assert_eq!(c.length_unit.name, "foot");
    assert_eq!(c.length_unit.metres_per_unit, 0.3048);
    let ft = 0.3048;
    // Site (-50, 30) ft, storey +10 ft, column at (10, 10) ft rotated 45°.
    let pg = extrusion(element(&c, "Pilar girado"));
    close(
        pg.axis_start_m.as_array(),
        [-40.0 * ft, 40.0 * ft, 10.0 * ft],
    );
    close(pg.profile_x, [0.5f64.sqrt(), 0.5f64.sqrt(), 0.0]);
    // L-shaped slab 300 ft²; centroid (25/3, 25/3) ft from the storey origin.
    let laje = extrusion(element(&c, "Laje em L"));
    close(
        laje.axis_start_m.as_array(),
        [
            (-50.0 + 25.0 / 3.0) * ft,
            (30.0 + 25.0 / 3.0) * ft,
            10.0 * ft,
        ],
    );
    assert!(element(&c, "Viga Ç 'A'").name.is_some());
    assert_eq!(element(&c, "Parede 'norte'").ifc_type, "IFCWALL");
    assert_eq!(c.storeys[0].elevation_m, Some(10.0 * ft));
    assert!(c.losses.iter().any(|l| l.entity == "IFCFACETEDBREP"));
}

#[test]
fn unknown_and_installation_elements_stay_identified_references() {
    let mut project = empty();
    let source = import(&mut project, "Pórtico A", A);
    let state = state(&project).unwrap();
    let file = &state.sources[0].file;
    let unknown = element(file, "Elemento desconhecido");
    assert_eq!(unknown.category, ElementCategory::Unknown);
    assert!(!unknown.recognized);
    assert_eq!(unknown.ifc_type, "IFCFUTURESTRUCTUREWIDGET");
    assert!(unknown.missing.iter().any(|m| m.contains("desconhecido")));
    let pipe = element(file, "Tubo agua fria");
    assert_eq!(pipe.category, ElementCategory::Installation);
    assert!(project.networks.is_empty() && project.ports.is_empty());
    // Every rooted product of the file is present: nothing silently discarded.
    assert_eq!(file.elements.len(), 13);
    let concrete = material(&mut project, "Concreto");
    for name in ["Tubo agua fria", "Elemento desconhecido"] {
        let guid = gid(A, name);
        let error = try_edit(
            &mut project,
            ifc(IfcEdit::Promote {
                source_id: source,
                items: vec![PromotionItem {
                    guid: guid.clone(),
                    target: PromotionTarget::Surface {
                        material_id: concrete,
                        role: PhysicalRole::AnalyticalSource,
                    },
                }],
                connection: None,
            }),
        )
        .unwrap_err();
        assert!(error.contains(guid.as_str()), "{error}");
    }
    let report = inspect(&project, Some(source), None, 0, 100).unwrap();
    assert_eq!(report.sources[0].unrecognized, 1);
    assert_eq!(
        report.sources[0].by_category[&ElementCategory::Installation],
        1
    );
}

#[test]
fn architectural_reference_is_not_an_analytical_model() {
    let mut project = empty();
    let change = edit(
        &mut project,
        ifc(IfcEdit::Import {
            source_id: Uuid::new_v4(),
            name: "Estrutura B".into(),
            content: B.into(),
        }),
    );
    assert_eq!(
        change.created_ids.len(),
        1,
        "somente o conjunto de referência"
    );
    assert!(project.objects.is_empty());
    assert!(project.model.analytical_nodes.is_empty());
    assert!(project.model.analytical_members.is_empty());
    let state = state(&project).unwrap();
    let source = &state.sources[0];
    assert_eq!(
        source.analytical_status,
        AnalyticalStatus::ReferenceNotValidated
    );
    assert!(matches!(&project.model.identities[&source.id].origin,
        SourceOrigin::Imported { system, external_id, .. } if system == "IFC IFC4" && external_id == source.file.project_guid.as_str()));
    // The project georeference is not overwritten by the file.
    assert!(project.model.georeference.is_none());
    let index = prumo_domain::canonical::source_index_unchecked(&project).unwrap();
    assert!(
        index
            .keys()
            .any(|k| k.kind == prumo_domain::dependencies::SourceKind::IfcReference)
    );
}

fn refused(project: &mut Project, content: String) -> String {
    try_edit(
        project,
        ifc(IfcEdit::Import {
            source_id: Uuid::new_v4(),
            name: "Recusado".into(),
            content,
        }),
    )
    .unwrap_err()
}

#[test]
fn parser_refuses_malformed_excessive_and_invalid_references_without_changes() {
    let mut project = empty();
    let truncated = A[..A.len() / 2].to_owned();
    assert!(refused(&mut project, truncated).contains("Sintaxe"));
    assert!(refused(&mut project, format!("{A}lixo")).contains("após END-ISO"));
    let dangling = A.replace("(#66));\n#68", "(#9999));\n#68");
    let message = refused(&mut project, dangling);
    assert!(message.contains("#9999"), "{message}");
    let cycle = A.replace(
        "#45=IFCLOCALPLACEMENT(#43,#23);",
        "#45=IFCLOCALPLACEMENT(#49,#23);",
    );
    assert!(refused(&mut project, cycle).contains("Ciclo"));
    assert!(refused(&mut project, A.replace("'IFC2X3'", "'IFC2X2_FINAL'")).contains("Schema"));
    assert!(
        refused(
            &mut project,
            A.replace("FILE_SCHEMA(('IFC2X3'));", "FILE_SCHEMA(());")
        )
        .contains("Schema")
    );
    assert!(refused(&mut project, A.replace("(#10,#11)", "(#11)")).contains("Unidade"));
    let guid = parse_source(A).unwrap().elements[0].guid.clone();
    let duplicated = A.replace(
        "ENDSEC;\nEND-ISO",
        &format!(
            "#900=IFCBEAM('{}',#5,'Copia',$,$,$,$,$);\nENDSEC;\nEND-ISO",
            guid.as_str()
        ),
    );
    assert!(refused(&mut project, duplicated).contains("repetido"));
    // Excessive consumption: bytes, entities and reference depth.
    let large = A.replacen(
        "DATA;",
        &format!("DATA;\n/*{}*/", " ".repeat(MAX_SOURCE_BYTES)),
        1,
    );
    assert!(refused(&mut project, large).contains("limite de consumo"));
    let many: String = (0..=MAX_ENTITIES)
        .map(|i| format!("#{}=IFCX($);\n", 10_000 + i))
        .collect();
    let message = refused(
        &mut project,
        A.replacen("DATA;", &format!("DATA;\n{many}"), 1),
    );
    assert!(
        message.contains("limite de consumo") && message.contains("entidades"),
        "{message}"
    );
    let chain: String = (0..200)
        .map(|i| format!("#{}=IFCLOCALPLACEMENT(#{},#23);\n", 5000 + i, 5001 + i))
        .chain(["#5200=IFCLOCALPLACEMENT($,#23);\n".into()])
        .collect();
    let message = refused(
        &mut project,
        A.replacen("DATA;", &format!("DATA;\n{chain}"), 1),
    );
    assert!(message.contains("níveis"), "{message}");
    let deep = format!("#7000=IFCX({}{});", "(".repeat(80), ")".repeat(80));
    assert!(
        refused(
            &mut project,
            A.replacen("DATA;", &format!("DATA;\n{deep}"), 1)
        )
        .contains("aninhamento")
    );
    // Tight limits are configurable for the reader itself.
    let tight = StepLimits {
        max_entities: 10,
        ..StepLimits::default()
    };
    assert!(matches!(
        interpret(A, tight),
        Err(IfcError::ResourceLimit(_))
    ));
    assert_eq!(project.revision, 1);
    assert!(state(&project).unwrap().sources.is_empty());
}

#[test]
fn import_promotion_save_and_reopen_preserve_source_guid() {
    let mut project = empty();
    let source = import(&mut project, "Pórtico A", A);
    let concrete = material(&mut project, "Concreto C30 informado");
    let steel = material(&mut project, "Aço informado");
    let p1 = gid(A, "P1");
    let p2 = gid(A, "P2");
    let v1 = gid(A, "V1");
    let l1 = gid(A, "L1");
    let w1 = gid(A, "Parede W1");
    let storey = gid(A, "Pavimento 1");
    let section_column = Uuid::new_v4();
    let section_beam = Uuid::new_v4();
    let items = vec![
        PromotionItem {
            guid: storey.clone(),
            target: PromotionTarget::Level {},
        },
        PromotionItem {
            guid: p1.clone(),
            target: member(
                concrete,
                SectionChoice::FromProfile {
                    entry_id: section_column,
                    name: "Pilar 20x40 (IFC)".into(),
                },
            ),
        },
        PromotionItem {
            guid: p2.clone(),
            target: member(
                concrete,
                SectionChoice::Existing {
                    entry_id: section_column,
                },
            ),
        },
        PromotionItem {
            guid: v1.clone(),
            target: member(
                steel,
                SectionChoice::FromProfile {
                    entry_id: section_beam,
                    name: "I 300x150 (IFC)".into(),
                },
            ),
        },
        PromotionItem {
            guid: l1.clone(),
            target: PromotionTarget::Surface {
                material_id: concrete,
                role: PhysicalRole::AnalyticalSource,
            },
        },
        PromotionItem {
            guid: w1.clone(),
            target: PromotionTarget::Surface {
                material_id: concrete,
                role: PhysicalRole::AnalyticalSource,
            },
        },
    ];
    // P2 refers to a section that only exists after P1 creates it in the same command.
    let rule = ConnectionRule {
        tolerance_m: 0.001,
        justification: "Vigas apoiadas nos topos dos pilares, conforme projeto.".into(),
    };
    let preview = preview_promotion(&project, source, items.clone(), Some(rule.clone())).unwrap();
    assert_eq!(preview.records.len(), 6);
    assert_eq!(preview.created_catalogue_entries.len(), 2);
    assert_eq!(preview.created_levels.len(), 1);
    assert_eq!(preview.created_objects.len(), 5);
    assert_eq!(project.objects.len(), 0, "a prévia não altera o projeto");
    edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items,
            connection: Some(rule),
        }),
    );
    let state_now = state(&project).unwrap();
    let records = &state_now.sources[0].promotions;
    assert_eq!(records.len(), 6);
    for record in records {
        assert!(!record.hypotheses.is_empty());
        assert_eq!(
            project.model.identities[&record.object_id]
                .ifc_guid
                .as_ref(),
            Some(&record.guid)
        );
        assert!(
            matches!(&project.model.identities[&record.object_id].origin,
            SourceOrigin::Imported { external_id, .. } if external_id == record.guid.as_str())
        );
    }
    let object = |guid: &IfcGuid| records.iter().find(|r| &r.guid == guid).unwrap().object_id;
    // Beam ends attach to the column tops only through the explicit rule.
    let beam = prumo_domain::framing::metadata(
        project
            .objects
            .iter()
            .find(|o| o.id == object(&v1))
            .unwrap(),
    )
    .unwrap()
    .unwrap();
    assert!(beam.input.connections.iter().all(Option::is_some));
    let p1_record = prumo_domain::framing::metadata(
        project
            .objects
            .iter()
            .find(|o| o.id == object(&p1))
            .unwrap(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        beam.input.connections[0],
        Some(*p1_record.node_ids.last().unwrap())
    );
    close(local_y(&project, object(&p1)), [1.0, 0.0, 0.0]);
    close(local_y(&project, object(&v1)), [0.0, 1.0, 0.0]);
    let catalogue = prumo_domain::catalogue::project_catalogue(&project).unwrap();
    let column_section = catalogue.latest(section_column).unwrap();
    assert!(column_section.source.reference.contains(p1.as_str()));
    assert!(
        matches!(&column_section.payload, prumo_domain::catalogue::CatalogPayload::Section {
        shape: prumo_domain::catalogue::SectionShape::Rectangle { width_m, height_m }
    } if (*width_m - 0.2).abs() < TOLERANCE_M && (*height_m - 0.4).abs() < TOLERANCE_M)
    );
    // Surfaces: slab mid-plane at z = 2.9 m, wall 6 m × 3 m, 0.2 m thick.
    let slab = prumo_domain::surfaces::inspect(&project, object(&l1)).unwrap();
    close(slab.surface.frame.origin_m.as_array(), [4.0, 4.0, 2.9]);
    assert!((slab.surface.thickness_m - 0.2).abs() < TOLERANCE_M);
    let wall = prumo_domain::surfaces::inspect(&project, object(&w1)).unwrap();
    close(wall.surface.frame.origin_m.as_array(), [1.0, 6.0, 0.0]);
    assert!(
        wall.surface
            .outline
            .iter()
            .any(|p| (p.x_m - 6.0).abs() < TOLERANCE_M && (p.y_m - 3.0).abs() < TOLERANCE_M)
    );
    let levels = prumo_domain::layout::state(&project).unwrap().levels;
    assert_eq!(levels.len(), 1);
    assert_eq!(levels[0].elevation_m, 3.0);
    // Save and reopen through the persisted JSON form.
    let saved = serde_json::to_string(&project).unwrap();
    let reopened: Project = serde_json::from_str(&saved).unwrap();
    reopened.validate().unwrap();
    assert_eq!(reopened, project);
    assert_eq!(
        reopened.model.identities[&object(&v1)].ifc_guid.as_ref(),
        Some(&v1)
    );
    // Promoting the same GUID again is refused; reimport is the update path.
    let again = try_edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items: vec![PromotionItem {
                guid: p1.clone(),
                target: member(
                    concrete,
                    SectionChoice::Existing {
                        entry_id: section_column,
                    },
                ),
            }],
            connection: None,
        }),
    )
    .unwrap_err();
    assert!(again.contains("já foi promovido"), "{again}");
}

#[test]
fn coincidence_without_rule_does_not_connect_members() {
    let mut project = empty();
    let source = import(&mut project, "Pórtico A", A);
    let steel = material(&mut project, "Aço");
    let section = Uuid::new_v4();
    let beam_section = Uuid::new_v4();
    edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items: vec![
                PromotionItem {
                    guid: gid(A, "P1"),
                    target: member(
                        steel,
                        SectionChoice::FromProfile {
                            entry_id: section,
                            name: "P".into(),
                        },
                    ),
                },
                PromotionItem {
                    guid: gid(A, "V1"),
                    target: member(
                        steel,
                        SectionChoice::FromProfile {
                            entry_id: beam_section,
                            name: "V".into(),
                        },
                    ),
                },
            ],
            connection: None,
        }),
    );
    assert_eq!(
        project.model.analytical_nodes.len(),
        4,
        "nós coincidentes permanecem distintos"
    );
    let bad_rule = try_edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items: vec![PromotionItem {
                guid: gid(A, "P2"),
                target: member(steel, SectionChoice::Existing { entry_id: section }),
            }],
            connection: Some(ConnectionRule {
                tolerance_m: 1.0,
                justification: "ampla demais".into(),
            }),
        }),
    )
    .unwrap_err();
    assert!(bad_rule.contains("Tolerância"));
    let missing_material = try_edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items: vec![PromotionItem {
                guid: gid(A, "P2"),
                target: member(
                    Uuid::new_v4(),
                    SectionChoice::Existing { entry_id: section },
                ),
            }],
            connection: None,
        }),
    )
    .unwrap_err();
    assert!(
        missing_material.contains("material IFC não define"),
        "{missing_material}"
    );
}

#[test]
fn other_profiles_promote_with_explicit_roll_and_structural_axis() {
    let mut project = empty();
    let b = import(&mut project, "Estrutura B", B);
    let c = import(&mut project, "Galpão C", C);
    let concrete = material(&mut project, "Concreto C40");
    let timber = material(&mut project, "MLC");
    let existing = Uuid::new_v4();
    let entry: prumo_domain::catalogue::CatalogEntry = serde_json::from_value(json!({
        "id":existing,"revision":1,"name":"Barra 10x10","source":{"publisher":"Ensaio","reference":"manual",
        "edition":"1","revision":"1","data_license":"ensaio","original_record":null},
        "applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.1,"height_m":0.1}}})).unwrap();
    edit(&mut project, ModelEdit::PutCatalogEntry { entry });
    let circle = Uuid::new_v4();
    edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: b,
            items: vec![
                PromotionItem {
                    guid: gid(B, "Pilar d'canto"),
                    target: member(
                        concrete,
                        SectionChoice::FromProfile {
                            entry_id: circle,
                            name: "D50".into(),
                        },
                    ),
                },
                PromotionItem {
                    guid: gid(B, "Barra analitica B1"),
                    target: member(concrete, SectionChoice::Existing { entry_id: existing }),
                },
            ],
            connection: None,
        }),
    );
    let catalogue = prumo_domain::catalogue::project_catalogue(&project).unwrap();
    assert!(
        matches!(&catalogue.latest(circle).unwrap().payload, prumo_domain::catalogue::CatalogPayload::Section {
        shape: prumo_domain::catalogue::SectionShape::Circle { diameter_m }} if *diameter_m == 0.5)
    );
    let structural = state(&project).unwrap().sources[0]
        .promotions
        .iter()
        .find(|p| p.ifc_type == "IFCSTRUCTURALCURVEMEMBER")
        .unwrap()
        .clone();
    let object = project
        .objects
        .iter()
        .find(|o| o.id == structural.object_id)
        .unwrap();
    close(object.start_m.as_array(), [100.0, 200.0, 0.0]);
    close(object.end_m.as_array(), [100.0, 200.0, 3.5]);
    // The analytical edge has no profile: creating a section from it is refused.
    let refused = try_edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: b,
            items: vec![PromotionItem {
                guid: gid(B, "Viga VR1"),
                target: PromotionTarget::Surface {
                    material_id: concrete,
                    role: PhysicalRole::AnalyticalSource,
                },
            }],
            connection: None,
        }),
    )
    .unwrap_err();
    assert!(
        refused.contains("não é promovida a superfície"),
        "{refused}"
    );

    let column_section = Uuid::new_v4();
    let beam_section = Uuid::new_v4();
    edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: c,
            items: vec![
                PromotionItem {
                    guid: gid(C, "Pilar girado"),
                    target: member(
                        timber,
                        SectionChoice::FromProfile {
                            entry_id: column_section,
                            name: "1x2 ft".into(),
                        },
                    ),
                },
                PromotionItem {
                    guid: gid(C, "Viga Ç 'A'"),
                    target: member(
                        timber,
                        SectionChoice::FromProfile {
                            entry_id: beam_section,
                            name: "1x1.5 ft".into(),
                        },
                    ),
                },
                PromotionItem {
                    guid: gid(C, "Laje em L"),
                    target: PromotionTarget::Surface {
                        material_id: concrete,
                        role: PhysicalRole::AnalyticalSource,
                    },
                },
            ],
            connection: None,
        }),
    );
    let records = state(&project).unwrap().sources[1].promotions.clone();
    let id = |t: &str| records.iter().find(|r| r.ifc_type == t).unwrap().object_id;
    let h = 0.5f64.sqrt();
    // Vertical column: default local y is world x; the profile x at 45° gives roll 45°.
    close(local_y(&project, id("IFCCOLUMN")), [h, h, 0.0]);
    // Beam along +y: default local y is -x; the profile x is world z, roll 90°.
    close(local_y(&project, id("IFCBEAM")), [0.0, 0.0, 1.0]);
    let slab = prumo_domain::surfaces::inspect(&project, id("IFCSLAB")).unwrap();
    let area = slab.preview.net_area_m2;
    assert!((area - 300.0 * 0.3048f64.powi(2)).abs() < 1e-6, "{area}");
}

#[test]
fn reimport_maps_guids_avoids_duplicates_and_requires_conflict_decisions() {
    let mut project = empty();
    let source = import(&mut project, "Pórtico A", A);
    // Same IFC project as a new source would duplicate every element.
    let duplicate = refused(&mut project, A.into());
    assert!(duplicate.contains("reimportação"), "{duplicate}");
    let steel = material(&mut project, "Aço");
    let p1 = gid(A, "P1");
    let v1 = gid(A, "V1");
    let door = gid(A, "Porta 1");
    let section = Uuid::new_v4();
    let beam_section = Uuid::new_v4();
    edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items: vec![
                PromotionItem {
                    guid: p1.clone(),
                    target: member(
                        steel,
                        SectionChoice::FromProfile {
                            entry_id: section,
                            name: "P".into(),
                        },
                    ),
                },
                PromotionItem {
                    guid: v1.clone(),
                    target: member(
                        steel,
                        SectionChoice::FromProfile {
                            entry_id: beam_section,
                            name: "V".into(),
                        },
                    ),
                },
            ],
            connection: None,
        }),
    );
    let elements_before = state(&project).unwrap().sources[0].file.elements.len();
    // Identical content: every GUID maps to itself, nothing new or changed.
    let same = diff_text(&project, Some(source), A).unwrap();
    assert!(
        same.same_content
            && same.new.is_empty()
            && same.changed.is_empty()
            && same.removed.is_empty()
    );
    assert_eq!(same.unchanged, elements_before);
    // STEP instance numbers may change between exports; GUIDs drive the match.
    let renumbered = A.replace("#68=", "#9068=").replace("#68,", "#9068,");
    let report = diff_text(&project, Some(source), &renumbered).unwrap();
    assert!(report.changed.is_empty(), "{:?}", report.changed);
    edit(
        &mut project,
        ifc(IfcEdit::Reimport {
            source_id: source,
            content: renumbered,
            resolutions: vec![],
        }),
    );
    assert_eq!(
        state(&project).unwrap().sources[0].file.elements.len(),
        elements_before
    );
    assert_eq!(state(&project).unwrap().sources.len(), 1);

    // Revision 2 of the file: P1 grows to 250×400 mm, V1 deeper, door removed, P3 added.
    let p3 = IfcGuid::from_uuid(Uuid::new_v4());
    let revised = A
        .replace("'P 20x40',#62,200.,400.", "'P 25x40',#62,250.,400.")
        .replace("#151=IFCDOOR(", "#151=IFCWINDOW(")
        .replace(door.as_str(), p3.as_str())
        .replace("150.,300.,6.,10.,12.", "150.,350.,6.,10.,12.");
    // Local edit of the promoted beam: rename by the framing command.
    let beam_id = state(&project).unwrap().sources[0]
        .promotions
        .iter()
        .find(|p| p.guid == v1)
        .unwrap()
        .object_id;
    let mut input =
        prumo_domain::framing::metadata(project.objects.iter().find(|o| o.id == beam_id).unwrap())
            .unwrap()
            .unwrap()
            .input;
    input.name = "V1 renomeada no Prumo".into();
    edit(
        &mut project,
        ModelEdit::EditFraming {
            command: prumo_domain::framing::FramingEdit::PutMember {
                id: beam_id,
                input: Box::new(input),
            },
        },
    );
    let report = diff_text(&project, Some(source), &revised).unwrap();
    assert!(report.new.iter().any(|e| e.guid == p3));
    assert!(report.removed.iter().any(|e| e.guid == door));
    let changed: Vec<_> = report
        .changed
        .iter()
        .map(|c| c.element.guid.clone())
        .collect();
    assert!(changed.contains(&p1) && changed.contains(&v1));
    let conflict = |g: &IfcGuid| report.conflicts.iter().find(|c| &c.guid == g).unwrap();
    assert!(!conflict(&p1).local_edit);
    assert!(conflict(&v1).local_edit, "edição local detectada");
    assert!(conflict(&p1).fields.contains(&"geometry".to_owned()));
    // Without decisions the reimport is refused and names the GUIDs.
    let pending = try_edit(
        &mut project,
        ifc(IfcEdit::Reimport {
            source_id: source,
            content: revised.clone(),
            resolutions: vec![],
        }),
    )
    .unwrap_err();
    assert!(
        pending.contains(p1.as_str()) && pending.contains(v1.as_str()),
        "{pending}"
    );
    let p1_object = conflict(&p1).object_id;
    let beam_before = project
        .objects
        .iter()
        .find(|o| o.id == beam_id)
        .unwrap()
        .clone();
    edit(
        &mut project,
        ifc(IfcEdit::Reimport {
            source_id: source,
            content: revised.clone(),
            resolutions: vec![
                ConflictResolution {
                    guid: p1.clone(),
                    decision: Resolution::ApplyIncoming,
                },
                ConflictResolution {
                    guid: v1.clone(),
                    decision: Resolution::KeepLocal,
                },
            ],
        }),
    );
    let after = state(&project).unwrap();
    let source_state = &after.sources[0];
    assert_eq!(source_state.import_count, 3);
    assert_eq!(
        source_state.file.elements.len(),
        elements_before,
        "um removido e um novo"
    );
    assert_eq!(
        project.objects.iter().find(|o| o.id == beam_id).unwrap(),
        &beam_before,
        "edição local mantida"
    );
    assert!(
        source_state
            .promotions
            .iter()
            .find(|p| p.guid == v1)
            .unwrap()
            .diverged_since_revision
            .is_some()
    );
    let catalogue = prumo_domain::catalogue::project_catalogue(&project).unwrap();
    assert_eq!(
        catalogue.entries[&section].len(),
        2,
        "nova versão da seção de origem IFC"
    );
    assert!(
        matches!(&catalogue.latest(section).unwrap().payload, prumo_domain::catalogue::CatalogPayload::Section {
        shape: prumo_domain::catalogue::SectionShape::Rectangle { width_m, .. }} if (*width_m - 0.25).abs() < TOLERANCE_M)
    );
    assert_eq!(
        project.model.identities[&p1_object].ifc_guid.as_ref(),
        Some(&p1)
    );
    // Reimporting the same revision again is conflict-free.
    let stable = diff_text(&project, Some(source), &revised).unwrap();
    assert!(stable.conflicts.is_empty() && stable.changed.is_empty());
    // A different IFC project cannot be reimported over this source.
    let other = try_edit(
        &mut project,
        ifc(IfcEdit::Reimport {
            source_id: source,
            content: B.into(),
            resolutions: vec![],
        }),
    )
    .unwrap_err();
    assert!(other.contains("pertence ao projeto IFC"), "{other}");
}

#[test]
fn removed_promoted_element_only_allows_keeping_the_local_object() {
    let mut project = empty();
    let source = import(&mut project, "Pórtico A", A);
    let steel = material(&mut project, "Aço");
    let p2 = gid(A, "P2");
    edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items: vec![PromotionItem {
                guid: p2.clone(),
                target: member(
                    steel,
                    SectionChoice::FromProfile {
                        entry_id: Uuid::new_v4(),
                        name: "P".into(),
                    },
                ),
            }],
            connection: None,
        }),
    );
    let without = A
        .replace("#74=IFCCOLUMN(", "#74=IFCCOLUMNREMOVED(")
        .replace(&format!("'{}'", p2.as_str()), "'0000000000000000000001'");
    let report = diff_text(&project, Some(source), &without).unwrap();
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(
        report.conflicts[0].kind,
        ConflictKind::RemovedAfterPromotion
    );
    let error = try_edit(
        &mut project,
        ifc(IfcEdit::Reimport {
            source_id: source,
            content: without.clone(),
            resolutions: vec![ConflictResolution {
                guid: p2.clone(),
                decision: Resolution::ApplyIncoming,
            }],
        }),
    )
    .unwrap_err();
    assert!(error.contains("Decisão não permitida"), "{error}");
    edit(
        &mut project,
        ifc(IfcEdit::Reimport {
            source_id: source,
            content: without,
            resolutions: vec![ConflictResolution {
                guid: p2.clone(),
                decision: Resolution::KeepLocal,
            }],
        }),
    );
    assert_eq!(project.objects.len(), 1, "peça local preservada");
    // Retiring the reference keeps the promoted object and its GUID.
    let object = project.objects[0].id;
    edit(&mut project, ifc(IfcEdit::Retire { source_id: source }));
    assert!(state(&project).unwrap().sources.is_empty());
    assert_eq!(
        project.model.identities[&object].ifc_guid.as_ref(),
        Some(&p2)
    );
    assert!(project.model.identities[&source].retired_revision.is_some());
}

#[test]
fn reimport_refuses_moving_an_end_kept_on_a_shared_node() {
    let mut project = empty();
    let source = import(&mut project, "Pórtico A", A);
    let steel = material(&mut project, "Aço");
    let p1 = gid(A, "P1");
    let p2 = gid(A, "P2");
    let v1 = gid(A, "V1");
    let column = Uuid::new_v4();
    let beam = Uuid::new_v4();
    let profile = |entry_id, name: &str| SectionChoice::FromProfile {
        entry_id,
        name: name.into(),
    };
    edit(
        &mut project,
        ifc(IfcEdit::Promote {
            source_id: source,
            items: vec![
                PromotionItem {
                    guid: p1.clone(),
                    target: member(steel, profile(column, "P")),
                },
                PromotionItem {
                    guid: p2.clone(),
                    target: member(steel, SectionChoice::Existing { entry_id: column }),
                },
                PromotionItem {
                    guid: v1.clone(),
                    target: member(steel, profile(beam, "V")),
                },
            ],
            connection: Some(ConnectionRule {
                tolerance_m: 0.001,
                justification: "Viga apoiada nos topos dos pilares.".into(),
            }),
        }),
    );
    let beam_id = state(&project).unwrap().sources[0]
        .promotions
        .iter()
        .find(|p| p.guid == v1)
        .unwrap()
        .object_id;
    let beam_now = |project: &Project| {
        prumo_domain::framing::metadata(project.objects.iter().find(|o| o.id == beam_id).unwrap())
            .unwrap()
            .unwrap()
    };
    let connected = beam_now(&project).input.connections;
    assert!(connected.iter().all(Option::is_some));
    let apply = |content: String| {
        ifc(IfcEdit::Reimport {
            source_id: source,
            content,
            resolutions: vec![ConflictResolution {
                guid: v1.clone(),
                decision: Resolution::ApplyIncoming,
            }],
        })
    };
    // The beam grows 0.5 m in the IFC: its second end leaves the column top.
    let longer = A.replace(
        "#84=IFCEXTRUDEDAREASOLID(#83,#80,#21,6000.);",
        "#84=IFCEXTRUDEDAREASOLID(#83,#80,#21,6500.);",
    );
    assert_ne!(longer, A);
    let before = project.clone();
    let refused = try_edit(&mut project, apply(longer.clone())).unwrap_err();
    assert!(
        refused.contains("extremidade 2") && refused.contains("nó compartilhado"),
        "{refused}"
    );
    assert_eq!(project, before, "recusa sem alteração");
    // Keeping the local object stays available and marks the divergence.
    edit(
        &mut project,
        ifc(IfcEdit::Reimport {
            source_id: source,
            content: longer,
            resolutions: vec![ConflictResolution {
                guid: v1.clone(),
                decision: Resolution::KeepLocal,
            }],
        }),
    );
    assert_eq!(beam_now(&project).input.connections, connected);
    assert!(
        state(&project).unwrap().sources[0]
            .promotions
            .iter()
            .find(|p| p.guid == v1)
            .unwrap()
            .diverged_since_revision
            .is_some()
    );
    // A change that keeps both ends (deeper profile) still applies on the nodes.
    let mut fresh = before;
    let deeper = A.replace("150.,300.,6.,10.,12.", "150.,350.,6.,10.,12.");
    edit(&mut fresh, apply(deeper));
    let updated =
        prumo_domain::framing::metadata(fresh.objects.iter().find(|o| o.id == beam_id).unwrap())
            .unwrap()
            .unwrap();
    assert_eq!(updated.input.connections, connected);
}
