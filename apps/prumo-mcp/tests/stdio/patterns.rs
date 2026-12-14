//! PRU-019 through a real MCP child process and the same service used by the UI.
use super::*;
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::layout::LayoutEdit;
use prumo_domain::model::*;
use prumo_domain::units::*;
use uuid::Uuid;

#[tokio::test]
async fn mcp_creates_a_starter_copies_a_storey_and_reports_exceptions_like_the_ui() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("patterns.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "ui").unwrap();
    let mut project = host.create("Casa MCP", LengthUnit::Metre).unwrap();
    project = host
        .edit_model(
            project.revision,
            ModelEdit::AddMaterial {
                material: MaterialInput {
                    name: "C25".into(),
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
        .unwrap();
    let material = project.model.materials[0].id;
    let section = Uuid::new_v4();
    project = host
        .edit_model(
            project.revision,
            ModelEdit::PutCatalogEntry {
                entry: CatalogEntry {
                    id: section,
                    revision: 1,
                    name: "15x40".into(),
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
                            width_m: 0.15,
                            height_m: 0.4,
                        },
                    },
                },
            },
        )
        .unwrap();
    let section_b = Uuid::new_v4();
    project = host
        .edit_model(
            project.revision,
            ModelEdit::PutCatalogEntry {
                entry: CatalogEntry {
                    id: section_b,
                    revision: 1,
                    name: "20x40".into(),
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
                            width_m: 0.2,
                            height_m: 0.4,
                        },
                    },
                },
            },
        )
        .unwrap();
    let client = sdk(&path, true).await;
    let starter = Uuid::new_v4();
    let result = call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision,"edit":{
        "edit":"edit_patterns","command":{"operation":"create_starter","id":starter,"input":{
            "name":"Casa","kind":"house","bays_x":1,"bays_y":1,"span_x":"4 m","span_y":"350 cm",
            "storey_height":"2,8 m","storeys":1,"material_id":material,"column_section_id":section,
            "beam_section_id":section,"slab_thickness":"10 cm","roof_rise":""}}}}),
    )
    .await;
    let mut revision = result["project"]["revision"].as_u64().unwrap();
    let report = call(&client, "prumo.patterns.inspect", json!({})).await;
    let record = &report["starters"][0];
    assert_eq!(record["kind"], "house");
    assert_eq!(report["calculation_available"], false);
    assert!(
        record["undefined"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u.as_str().unwrap().contains("Apoios de fundação"))
    );
    // A second storey level, then a linked copy of the storey through MCP.
    let levels = prumo_domain::layout::state(&host.read().unwrap())
        .unwrap()
        .levels;
    let n1 = levels[1].id;
    let n2 = Uuid::new_v4();
    let project = host
        .edit_model(
            revision,
            ModelEdit::EditLayout {
                command: LayoutEdit::PutLevel {
                    id: n2,
                    name: "Cobertura".into(),
                    elevation: "5,6 m".into(),
                },
            },
        )
        .unwrap();
    revision = project.revision;
    let objects_before = project.objects.len();
    let group = Uuid::new_v4();
    let result = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{
        "edit":"edit_patterns","command":{"operation":"copy_level","group_id":group,"instance_id":Uuid::new_v4(),
            "name":"Superior","from_level_id":n1,"to_level_id":n2,"linked":true,"stack_on_source":true}}})).await;
    revision = result["project"]["revision"].as_u64().unwrap();
    let project = host.read().unwrap();
    assert_eq!(
        project.objects.len(),
        objects_before + 9,
        "4 pilares, 4 vigas e 1 laje copiados"
    );
    // Local change on one copy through MCP batch edit; the plan keeps it as an exception.
    let report = call(&client, "prumo.patterns.inspect", json!({})).await;
    let plan = report["groups"][0]["plan"].as_array().unwrap();
    assert_eq!(plan.len(), 9);
    assert!(plan.iter().all(|e| e["action"] == "atualizar pela base"));
    let copy = plan[0]["copy_id"].clone();
    let result = call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{
        "edit":"edit_patterns","command":{"operation":"batch_assign","object_ids":[copy],
            "material_id":null,"section_id":section_b,"level_map":null}}}),
    )
    .await;
    let _ = result["project"]["revision"].as_u64().unwrap();
    let report = call(&client, "prumo.patterns.inspect", json!({})).await;
    let kept: Vec<_> = report["groups"][0]["plan"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "alterada localmente: mantida como exceção")
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0]["copy_id"], copy);
    // The UI reads the same report from the same service.
    assert_eq!(host.patterns_report().unwrap()["groups"], report["groups"]);
    client.cancel().await.unwrap();
}
