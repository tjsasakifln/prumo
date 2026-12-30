//! PRU-017 through a real MCP child process and the same service used by the UI.
//! The DXF below is a FIXTURE written by this test (plan in millimetres).
use super::*;
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::model::{MaterialFamily, MaterialInput, ModelEdit};
use prumo_domain::references::encode_base64;
use prumo_domain::units::{DensityInput, DensityUnit, PressureInput, PressureUnit};
use uuid::Uuid;

fn pair(out: &mut String, code: i32, value: impl std::fmt::Display) {
    out.push_str(&format!("{code}\n{value}\n"));
}

/// FIXTURE: one 200 × 400 mm column outline and a 5 m axis; units optional.
pub(super) fn plan_dxf(units: bool) -> String {
    let mut s = String::new();
    pair(&mut s, 0, "SECTION");
    pair(&mut s, 2, "HEADER");
    if units {
        pair(&mut s, 9, "$INSUNITS");
        pair(&mut s, 70, 4);
    }
    pair(&mut s, 0, "ENDSEC");
    pair(&mut s, 0, "SECTION");
    pair(&mut s, 2, "ENTITIES");
    pair(&mut s, 0, "LWPOLYLINE");
    pair(&mut s, 8, "PILARES");
    pair(&mut s, 90, 4);
    pair(&mut s, 70, 1);
    for [x, y] in [[0, 0], [200, 0], [200, 400], [0, 400]] {
        pair(&mut s, 10, x);
        pair(&mut s, 20, y);
    }
    pair(&mut s, 0, "LINE");
    pair(&mut s, 8, "EIXOS");
    for (code, value) in [(10, 0), (20, 1000), (11, 5000), (21, 1000)] {
        pair(&mut s, code, value);
    }
    pair(&mut s, 0, "ENDSEC");
    pair(&mut s, 0, "EOF");
    s
}

fn setup(path: &Path) -> (ProjectService, Uuid, Uuid) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Referências MCP", LengthUnit::Metre).unwrap();
    let project = host
        .edit_model(
            project.revision,
            ModelEdit::AddMaterial {
                material: MaterialInput {
                    name: "Concreto fixture".into(),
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
    host.edit_model(
        project.revision,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id: section,
                revision: 1,
                name: "Seção fixture 20x40".into(),
                source: CatalogSource {
                    publisher: "Prumo ensaio".into(),
                    reference: "Dimensões originais da fixture".into(),
                    edition: "1".into(),
                    revision: "1".into(),
                    data_license: "Fixture original".into(),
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
    (host, material, section)
}

fn import(id: Uuid, name: &str, content: &[u8]) -> Value {
    json!({"edit":"edit_references","command":{"operation":"import","id":id,"reference":{
        "name":name,"file_name":format!("{name}.dxf"),"content_base64":encode_base64(content),
        "unit":null,"paper_scale_denominator":null,"page":null,"placement":null}}})
}

#[tokio::test]
async fn mcp_imports_inspects_calibrates_and_converts_a_reference_like_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("references.prumo");
    let (host, material, section) = setup(&path);
    let client = sdk(&path, true).await;
    // No reference tool accepts a path: files arrive as bounded base64 text.
    let tools = serde_json::to_value(client.list_tools(None).await.unwrap()).unwrap();
    for tool in tools["tools"].as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        if name.starts_with("prumo.references") {
            let schema = tool["inputSchema"].to_string();
            assert!(
                !schema.contains("\"path\"") && !schema.contains("file_path"),
                "{name}"
            );
        }
    }
    let mut revision = host.read().unwrap().revision;
    let id = Uuid::new_v4();
    let result = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":import(id, "planta", plan_dxf(true).as_bytes())})).await;
    revision = result["project"]["revision"].as_u64().unwrap();
    // Malformed content is refused with a located message and no new revision.
    let broken = plan_dxf(true).replace("0\nEOF\n", "");
    let denied = client
        .call_tool(
            CallToolRequestParams::new("prumo.model.edit").with_arguments(
                json!({"expected_revision":revision,"edit":import(Uuid::new_v4(), "quebrado", broken.as_bytes())})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(denied.is_error, Some(true));
    let message = serde_json::to_string(&denied.structured_content).unwrap();
    assert!(
        message.contains("quebrado") && message.contains("EOF"),
        "{message}"
    );
    assert_eq!(host.read().unwrap().revision, revision, "recusa sem gravar");

    let list = call(
        &client,
        "prumo.references.inspect",
        json!({"reference_id":null}),
    )
    .await;
    assert_eq!(list["references"][0]["reference_id"], json!(id));
    assert_eq!(list["calculable"], false);
    let inspection = call(
        &client,
        "prumo.references.inspect",
        json!({"reference_id":id}),
    )
    .await;
    assert_eq!(inspection["status"], "reference");
    assert_eq!(inspection["scale"]["kind"], "declared_unit");
    assert_eq!(inspection["entities"].as_array().unwrap().len(), 2);
    assert!(
        host.read().unwrap().objects.is_empty(),
        "importar não cria peças"
    );

    // Calibration preview: the 5 m axis confirms 0,001 m per drawing unit.
    let calibration = call(
        &client,
        "prumo.references.calibrate_preview",
        json!({"reference_id":id,"calibration":{"mode":"uniform","distances":[
            {"kind":"points","a":[0,1000],"b":[5000,1000],"length":{"value":5,"unit":"metre"}}]}}),
    )
    .await;
    assert_eq!(calibration["report"]["scale_x_m_per_unit"], json!(0.001));

    let conversion = json!({"material_id":material,"accept_dimensional_differences":false,"items":[
        {"kind":"column","name":"P1","entity":0,"section_id":section,
         "base_offset":{"value":0,"unit":"metre"},"height":{"value":3,"unit":"metre"}}]});
    let preview = call(
        &client,
        "prumo.references.convert_preview",
        json!({"reference_id":id,"conversion":conversion}),
    )
    .await;
    assert_eq!(preview["resulting_state"], "modelled_not_calculated");
    assert_eq!(preview["divergent_checks"], 0);
    let ui_preview = host
        .reference_conversion_preview(id, &serde_json::from_value(conversion.clone()).unwrap())
        .unwrap();
    assert_eq!(ui_preview["preview_sha256"], preview["preview_sha256"]);
    let result = call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_references","command":{"operation":"convert",
            "id":Uuid::new_v4(),"reference_id":id,"conversion":conversion,"preview_sha256":preview["preview_sha256"]}}}),
    )
    .await;
    assert!(result["project"]["revision"].as_u64().unwrap() > revision);
    let project = host.read().unwrap();
    assert_eq!(project.objects.len(), 1);
    let origin =
        serde_json::to_value(&project.model.identities[&project.objects[0].id].origin).unwrap();
    assert_eq!(origin["kind"], "imported");
    assert_eq!(origin["external_id"], format!("{id}#e0"));
    // The UI calls the same service method and receives the same report.
    let mcp = call(
        &client,
        "prumo.references.inspect",
        json!({"reference_id":id}),
    )
    .await;
    let ui = host.references_report(Some(id)).unwrap();
    assert_eq!(ui["conversions"], mcp["conversions"]);
    assert_eq!(ui["snapshot_sha256"], mcp["snapshot_sha256"]);
    client.cancel().await.unwrap();
}

#[tokio::test]
async fn mcp_reference_without_units_blocks_measures_until_explicit_choice() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("units.prumo");
    let (host, _, _) = setup(&path);
    let client = sdk(&path, true).await;
    let revision = host.read().unwrap().revision;
    let id = Uuid::new_v4();
    let result = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":import(id, "sem-unidade", plan_dxf(false).as_bytes())})).await;
    let revision = result["project"]["revision"].as_u64().unwrap();
    let inspection = call(
        &client,
        "prumo.references.inspect",
        json!({"reference_id":id}),
    )
    .await;
    assert_eq!(inspection["scale"]["kind"], "unknown");
    assert!(inspection["entities"][0]["world_m"].is_null());
    call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_references","command":{"operation":"set_unit","reference_id":id,"unit":"millimetre"}}}),
    )
    .await;
    let inspection = call(
        &client,
        "prumo.references.inspect",
        json!({"reference_id":id}),
    )
    .await;
    assert_eq!(inspection["scale"]["kind"], "chosen_unit");
    assert_eq!(inspection["entities"][1]["world_m"][1][0], json!(5.0));
    client.cancel().await.unwrap();
}
