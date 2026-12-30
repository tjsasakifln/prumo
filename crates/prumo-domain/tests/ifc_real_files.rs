//! PRU-018: arquivos reais de quatro exportadores, nos três schemas, conferidos
//! objeto a objeto com a leitura independente do IfcOpenShell. Origem e licença
//! em `fixtures/ifc/real/README.md`.
use prumo_domain::ifc_import::*;
use prumo_domain::model::*;
use prumo_domain::{ChangeRecord, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Arredondamento do JSON de referência (9 casas) mais a soma das cadeias.
const POSITION_TOLERANCE_M: f64 = 1e-8;
const WALL: &str = include_str!("../fixtures/ifc/real/rdf-ifc-engine-ifc4-wall.ifc");
const HVAC: &str = include_str!("../fixtures/ifc/real/sketchup-ifc-manager-ifc4x3-hvac.ifc");
const FILES: [(&str, &str); 5] = [
    ("rdf-ifc-engine-ifc4-wall.ifc", WALL),
    ("sketchup-ifc-manager-ifc4x3-hvac.ifc", HVAC),
    (
        "sketchup-ifc-manager-ifc2x3-structural.ifc",
        include_str!("../fixtures/ifc/real/sketchup-ifc-manager-ifc2x3-structural.ifc"),
    ),
    (
        "constructivity-ifc4-column.ifc",
        include_str!("../fixtures/ifc/real/constructivity-ifc4-column.ifc"),
    ),
    (
        "geometry-gym-ifc4-basin.ifc",
        include_str!("../fixtures/ifc/real/geometry-gym-ifc4-basin.ifc"),
    ),
];

fn reference() -> Value {
    serde_json::from_str(include_str!("../fixtures/ifc/real/ifcopenshell.json")).unwrap()
}

fn project() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Arquivos reais".into(),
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

fn apply(project: &mut Project, edit: ModelEdit) {
    apply_model_edit(project, edit, "ensaio").unwrap();
    project.revision += 1;
    project.history.push(ChangeRecord {
        revision: project.revision,
        actor: "ensaio".into(),
        operation: "edit_model".into(),
        timestamp_unix_ms: project.revision,
    });
    project.validate().unwrap();
}

#[test]
fn every_object_agrees_with_ifcopenshell() {
    let reference = reference();
    let mut exporters = BTreeSet::new();
    let mut schemas = BTreeSet::new();
    let mut compared = 0;
    for (name, content) in FILES {
        let file = parse_source(content).unwrap_or_else(|e| panic!("{name}: {e}"));
        let expected = &reference[name];
        assert_eq!(expected["sha256"], file.content_sha256.as_str(), "{name}");
        exporters.insert(file.header.preprocessor_version.clone());
        schemas.insert(file.schema);
        let scale = expected["metres_per_unit"].as_f64().unwrap();
        assert!((file.length_unit.metres_per_unit - scale).abs() < 1e-15);
        let objects = expected["objects"].as_object().unwrap();
        let ours: BTreeSet<&str> = file.elements.iter().map(|e| e.guid.as_str()).collect();
        let theirs: BTreeSet<&str> = objects.keys().map(String::as_str).collect();
        assert_eq!(ours, theirs, "{name}: conjunto de identidades");
        for element in &file.elements {
            let object = &objects[element.guid.as_str()];
            let place = format!("{name} {} {}", element.ifc_type, element.guid.as_str());
            assert_eq!(object["type"], element.ifc_type.as_str(), "{place}");
            match (&element.placement_m, object["position_m"].as_array()) {
                (Some(actual), Some(position)) => {
                    for (a, e) in actual.as_array().iter().zip(position) {
                        let e = e.as_f64().unwrap();
                        assert!((a - e).abs() <= POSITION_TOLERANCE_M, "{place}: {a} {e}");
                    }
                }
                (None, None) => {}
                other => panic!("{place}: {other:?}"),
            }
            if object["is_element"].as_bool().unwrap() {
                assert_eq!(
                    element.storey_guid.as_ref().map(|g| g.as_str()),
                    object["storey"].as_str(),
                    "{place}: pavimento"
                );
            }
            // Nada some em silêncio: sem geometria, o motivo é declarado.
            assert!(
                element.geometry.is_some()
                    || element.category == ElementCategory::Spatial
                    || element.placement_m.is_none()
                    || !element.missing.is_empty(),
                "{place}: geometria ausente sem motivo"
            );
            compared += 1;
        }
    }
    assert_eq!(exporters.len(), 4, "{exporters:?}");
    assert_eq!(schemas.len(), 3);
    assert!(compared > 35, "{compared}");
}

/// Um elemento de arquivo real vira objeto editável, guardado com o GUID.
#[test]
fn real_wall_is_promoted_saved_and_reopened_with_its_guid() {
    let mut project = project();
    apply(
        &mut project,
        serde_json::from_value(json!({"edit":"add_material","material":{
            "name":"Alvenaria","family":"concrete","elastic_modulus":{"value":5,"unit":"gigapascal"},
            "density":{"value":1800,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}))
        .unwrap(),
    );
    let material_id = project.model.materials[0].id;
    let source_id = Uuid::new_v4();
    apply(
        &mut project,
        ModelEdit::EditIfc {
            command: IfcEdit::Import {
                source_id,
                name: "Parede RDF".into(),
                content: WALL.into(),
            },
        },
    );
    assert!(project.objects.is_empty(), "importar não cria peças");
    let guid = parse_source(WALL)
        .unwrap()
        .elements
        .into_iter()
        .find(|e| e.ifc_type == "IFCWALL")
        .unwrap()
        .guid;
    apply(
        &mut project,
        ModelEdit::EditIfc {
            command: IfcEdit::Promote {
                source_id,
                items: vec![PromotionItem {
                    guid: guid.clone(),
                    target: PromotionTarget::Surface {
                        material_id,
                        role: PhysicalRole::AnalyticalSource,
                    },
                }],
                connection: None,
            },
        },
    );
    let id = state(&project).unwrap().sources[0].promotions[0].object_id;
    // #73 e #71 do arquivo: 3000 × 300 mm em planta, 2000 mm de altura.
    let wall = prumo_domain::surfaces::inspect(&project, id).unwrap();
    assert!((wall.surface.thickness_m - 0.3).abs() < 1e-9);
    let (mut x, mut y) = (vec![], vec![]);
    for p in &wall.surface.outline {
        x.push(p.x_m);
        y.push(p.y_m);
    }
    let span = |v: &[f64]| {
        v.iter().copied().fold(f64::MIN, f64::max) - v.iter().copied().fold(f64::MAX, f64::min)
    };
    let mut sides = [span(&x), span(&y)];
    sides.sort_by(f64::total_cmp);
    assert!((sides[0] - 2.0).abs() < 1e-9 && (sides[1] - 3.0).abs() < 1e-9);
    let reopened: Project =
        serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
    reopened.validate().unwrap();
    assert_eq!(
        reopened.model.identities[&id].ifc_guid.as_ref(),
        Some(&guid)
    );
}

/// Regressão: nomes com 22 caracteres não são GlobalId. O arquivo real de HVAC
/// traz o material 'metal_steel-galvanized' e era recusado inteiro.
#[test]
fn texts_with_twenty_two_characters_are_not_global_ids() {
    assert!(HVAC.contains("'metal_steel-galvanized'"));
    let count = parse_source(WALL).unwrap().elements.len();
    let id = 900_000;
    for extra in [
        "IFCMATERIAL('metal_steel-galvanized',$,$)",
        "IFCPROPERTYSINGLEVALUE('Resistencia ao fogo ok',$,IFCLABEL('x'),$)",
        "IFCPROJECTEDCRS('SIRGAS 2000 / UTM 22 S',$,$,$,$,$,$)",
        "IFCPERSON('responsavel.tecnico.01',$,$,$,$,$,$,$)",
        "IFCQUANTITYLENGTH('Comprimento_nominal_xy',$,$,1.,$)",
    ] {
        let text = extra.split('\'').nth(1).unwrap();
        assert_eq!(text.len(), 22, "{text}");
        let content = insert(WALL, &format!("#{id} = {extra};"));
        let file = parse_source(&content).unwrap_or_else(|e| panic!("{extra}: {e}"));
        assert_eq!(file.elements.len(), count, "{extra} não é elemento");
    }
}

/// Regressão: elemento com GlobalId malformado era descartado sem aviso.
#[test]
fn element_with_malformed_global_id_is_refused_not_dropped() {
    for guid in ["curto", "3ZYW59sxj8lei475l7EhLUx", "!ZYW59sxj8lei475l7EhLU"] {
        let content = WALL.replace("3ZYW59sxj8lei475l7EhLU", guid);
        let error = parse_source(&content).unwrap_err().to_string();
        assert!(error.contains("IFCWALL"), "{guid}: {error}");
    }
}

fn insert(content: &str, line: &str) -> String {
    let end = content.rfind("ENDSEC;").unwrap();
    format!("{}{line}\n{}", &content[..end], &content[end..])
}
