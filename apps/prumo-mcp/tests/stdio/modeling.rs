//! Real MCP boundaries for geometry, verification evidence and catalogue data.
use super::access_tests::{sdk_options, wire};
use super::*;
use prumo_domain::canonical::{hash_bytes, model_snapshot};
use uuid::Uuid;

async fn wire_call(client: &mut WireClient, name: &str, arguments: Value) -> Value {
    let response = client
        .request("tools/call", json!({"name":name,"arguments":arguments}))
        .await;
    assert_eq!(response["result"]["isError"], false, "{response}");
    response["result"]["structuredContent"].clone()
}

async fn denied(client: &mut WireClient, name: &str, arguments: Value, code: &str) {
    let response = client
        .request("tools/call", json!({"name":name,"arguments":arguments}))
        .await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(
        response["result"]["structuredContent"]["code"], code,
        "{response}"
    );
}

fn close(actual: &Value, expected: f64, absolute_tolerance: f64) {
    let actual = actual.as_f64().unwrap();
    assert!(
        (actual - expected).abs() <= absolute_tolerance,
        "actual={actual:.16e}; expected={expected:.16e}; tolerance={absolute_tolerance:.3e}"
    );
}

fn hash(value: &Value) -> &str {
    let text = value.as_str().unwrap();
    assert_eq!(text.len(), 64);
    assert!(text.bytes().all(|byte| byte.is_ascii_hexdigit()));
    text
}

#[tokio::test]
async fn ifc_manifest_reimports_and_keeps_the_original_parameterized_piece_over_mcp() {
    use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
    use prumo_domain::identity::IfcGuid;
    use prumo_domain::model::{MaterialFamily, MaterialInput, ModelEdit};
    use prumo_domain::units::{DensityInput, DensityUnit, PressureInput, PressureUnit};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ifc-reimport.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let project = host
        .create("Modelo IFC de prova", LengthUnit::Metre)
        .unwrap();
    let project = host
        .edit_model(
            project.revision,
            ModelEdit::AddMaterial {
                material: MaterialInput {
                    name: "Aço de prova".into(),
                    family: MaterialFamily::Steel,
                    elastic_modulus: PressureInput {
                        value: 200.0,
                        unit: PressureUnit::Gigapascal,
                    },
                    density: DensityInput {
                        value: 7850.0,
                        unit: DensityUnit::KilogramPerCubicMetre,
                    },
                    poisson_ratio: 0.3,
                },
            },
        )
        .unwrap();
    let material_id = project.model.materials[0].id;
    let section_id = Uuid::new_v4();
    let project = host
        .edit_model(
            project.revision,
            ModelEdit::PutCatalogEntry {
                entry: CatalogEntry {
                    id: section_id,
                    revision: 1,
                    name: "Seção 20 x 40 cm de prova".into(),
                    source: CatalogSource {
                        publisher: "Prumo teste".into(),
                        reference: "Dimensões originais".into(),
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
    let reference_id = Uuid::new_v4();
    let object_id = Uuid::new_v4();
    let guid = IfcGuid::from_uuid(Uuid::new_v4()).as_str().to_owned();
    let prior = "a".repeat(64);
    let later = "b".repeat(64);
    let edit = |expected_revision, command| {
        json!({"expected_revision":expected_revision,
            "edit":{"edit":"edit_precalculation","command":command}})
    };
    let stage = |sha: &str, expected: Option<&str>, height: f64| {
        json!({
            "operation":"put_ifc","expected_sha256":expected,
            "reference":{"id":reference_id,"label":"Referência IFC declarada","sha256":sha,"schema":"ifc4",
                "candidates":[{"guid":guid,"name":"P01","entity_type":"IFCCOLUMN",
                    "start_m":[1e-7,0,0],"end_m":[1e-7,0,height]}],
                "unknown_entity_count":0}
        })
    };
    let promote = |sha: &str, id: Uuid| {
        json!({"operation":"promote_ifc_member",
        "reference_id":reference_id,"expected_sha256":sha,"guid":guid,"object_id":id,
        "material_id":material_id,"section_id":section_id,"confirm_hypotheses":true})
    };

    let mut client = wire(&path, &["--allow-write"]);
    let staged = wire_call(
        &mut client,
        "prumo.model.edit",
        edit(project.revision, stage(&prior, None, 3.0)),
    )
    .await;
    assert_eq!(staged["project"]["objects"], json!([]));
    let revision = staged["project"]["revision"].as_u64().unwrap();
    let promoted = wire_call(
        &mut client,
        "prumo.model.edit",
        edit(revision, promote(&prior, object_id)),
    )
    .await;
    let promoted_project: prumo_domain::Project =
        serde_json::from_value(promoted["project"].clone()).unwrap();
    let promoted_item = &promoted_project.objects[0];
    assert_eq!(promoted_item.id, object_id);
    let promoted_record = prumo_domain::framing::metadata(promoted_item)
        .unwrap()
        .unwrap();
    assert_eq!(
        promoted_record.input.kind,
        prumo_domain::framing::MemberKind::Column
    );
    assert_eq!(promoted_record.input.sections[0].section_id, section_id);
    assert_eq!(promoted_item.start_m.as_array(), [1e-7, 0.0, 0.0]);
    assert_eq!(promoted_item.end_m.as_array(), [1e-7, 0.0, 3.0]);

    let revised = wire_call(
        &mut client,
        "prumo.model.edit",
        edit(promoted_project.revision, stage(&later, Some(&prior), 3.4)),
    )
    .await;
    assert_eq!(
        revised["project"]["objects"],
        promoted["project"]["objects"]
    );
    let revision = revised["project"]["revision"].as_u64().unwrap();
    let saved_bytes = std::fs::read(&path).unwrap();
    let report = wire_call(&mut client, "prumo.precalculation.read", json!({})).await;
    assert_eq!(
        report["snapshot_sha256"],
        host.model_snapshot().unwrap().sha256
    );
    assert_eq!(report["revision"], revision);
    assert_eq!(report["state"]["ifc_history"][0]["sha256"], prior);
    assert_eq!(
        report["ifc_reviews"][0]["comparison"]["changes"][0]["kind"],
        "changed"
    );
    assert_eq!(
        report["ifc_reviews"][0]["comparison"]["changes"][0]["fields_changed"],
        json!(["geometry"])
    );
    assert_eq!(
        report["ifc_reviews"][0]["guid_owners"][0]["entity_id"],
        object_id.to_string()
    );
    assert_eq!(
        report["ifc_reviews"][0]["guid_owners"][0]["imported_from_sha256"],
        prior
    );

    let result = client
        .request(
            "tools/call",
            json!({"name":"prumo.model.edit",
        "arguments":edit(revision, promote(&later, Uuid::new_v4()))}),
        )
        .await;
    assert_eq!(result["result"]["isError"], true, "{result}");
    let error = &result["result"]["structuredContent"];
    assert_eq!(error["code"], "invalid_input");
    let detail = error["message"].as_str().unwrap();
    assert!(
        detail.contains(&guid)
            && detail.contains(&object_id.to_string())
            && detail.contains(&prior)
    );
    assert_eq!(std::fs::read(&path).unwrap(), saved_bytes);
    client.stop().await;
    let opened = Desktop::new(path).project.unwrap();
    assert_eq!(&opened.objects[0], promoted_item);
    let identity = &opened.model.identities[&object_id];
    assert_eq!(identity.ifc_guid.as_ref().unwrap().as_str(), guid);
    assert_eq!(serde_json::to_value(opened).unwrap(), revised["project"]);
}

#[tokio::test]
async fn geometry_queries_and_reviewed_repairs_preserve_units_and_explicit_topology() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("geometry-tools.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let project = host
        .create("Geometria em centímetros", LengthUnit::Centimetre)
        .unwrap();
    let project = host
        .add_member(project.revision, "A", [0.0; 3], [100.0, 0.0, 0.0])
        .unwrap();
    let a = project.objects[0].id;
    let project = host
        .add_member(
            project.revision,
            "B",
            [100.00005, 0.0, 0.0],
            [200.0, 0.0, 0.0],
        )
        .unwrap();
    let mut client = wire(&path, &["--allow-write"]);

    // Preserve real exponent tokens across JSON, the tagged command and storage.
    let mut arguments: Value = serde_json::from_str(r#"{"expected_revision":1,"edit":{"edit":"set_geometry_tolerances","tolerances":{"selection_m":1e-2,"topology_m":1e-6,"mesh_m":1e-4,"analysis_m":1e-8}}}"#).unwrap();
    arguments["expected_revision"] = json!(project.revision);
    assert!(arguments.to_string().contains("1e-6"));
    let changed = wire_call(&mut client, "prumo.model.edit", arguments).await;
    let revision = changed["project"]["revision"].as_u64().unwrap();
    assert_eq!(changed["project"]["units"], "centimetre");
    let basis = host.model_snapshot().unwrap();
    let before_bytes = std::fs::read(&path).unwrap();
    let audit = wire_call(
        &mut client,
        "prumo.geometry.audit",
        json!({"filter":{"discipline":"structure"}}),
    )
    .await;
    assert_eq!(audit["project_id"], project.id.to_string());
    assert_eq!(audit["revision"], revision);
    assert_eq!(audit["snapshot_sha256"], basis.sha256);
    close(&audit["tolerances"]["topology_m"], 1e-6, 1e-18);
    assert_eq!(audit["object_count"], 2);
    assert_eq!(audit["topology_is_explicit"], true);
    assert_eq!(audit["filter"]["discipline"], "structure");
    assert_eq!(audit["engineering_calculation_available"], false);
    assert!(
        audit["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| finding["kind"] == "near_contact"
                && finding["explicitly_connected"] == false)
    );

    let face = json!({"vertices_m":[[0,0,0],[2,0,0],[2,3,0],[0,3,0]],"expected_normal":[0,0,1]});
    let inspected = wire_call(&mut client, "prumo.geometry.face", json!({"face":face})).await;
    assert_eq!(inspected["project_id"], project.id.to_string());
    assert_eq!(inspected["revision"], revision);
    assert_eq!(inspected["snapshot_sha256"], basis.sha256);
    assert_eq!(inspected["tolerances"], audit["tolerances"]);
    let canonical_face = serde_json::to_value(
        serde_json::from_value::<prumo_domain::geometry::FaceInput>(face.clone()).unwrap(),
    )
    .unwrap();
    assert_eq!(inspected["face"], canonical_face);
    assert_eq!(inspected["valid"], true);
    assert_eq!(inspected["inverted"], false);
    close(&inspected["area_m2"], 6.0, 1e-12);
    let mut inverted = face;
    inverted["expected_normal"] = json!([0, 0, -1]);
    let inspected = wire_call(&mut client, "prumo.geometry.face", json!({"face":inverted})).await;
    assert_eq!(inspected["inverted"], true);
    assert_eq!(inspected["valid"], false);

    let repairs = json!([{"repair":"snap_endpoint","object_id":a,"endpoint":"end",
        "target_m":[1.0000005,0,0],"reason":"Contato conferido no ensaio"}]);
    let preview = wire_call(
        &mut client,
        "prumo.geometry.preview",
        json!({"repairs":repairs}),
    )
    .await;
    assert_eq!(preview["revision"], revision);
    assert_eq!(preview["snapshot_sha256"], basis.sha256);
    hash(&preview["plan_hash"]);
    assert_eq!(preview["explicit_connections_added"], 0);
    assert_eq!(preview["dimensions_changed"].as_array().unwrap().len(), 1);
    close(&preview["dimensions_changed"][0]["before_m"], 1.0, 1e-12);
    close(
        &preview["dimensions_changed"][0]["after_m"],
        1.0000005,
        1e-12,
    );
    assert_eq!(std::fs::read(&path).unwrap(), before_bytes);
    let applied = wire_call(&mut client, "prumo.model.edit", json!({"expected_revision":revision,
        "edit":{"edit":"apply_geometry_repair","plan_hash":preview["plan_hash"],"repairs":repairs}})).await;
    assert_eq!(applied["project"]["revision"], revision + 1);
    assert_eq!(applied["project"]["objects"][0]["id"], a.to_string());
    close(
        &applied["project"]["objects"][0]["end_m"][0],
        1.0000005,
        1e-12,
    );
    assert!(
        applied["project"]["connections"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        applied["project"]["history"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["actor"],
        "mcp-local"
    );
    let saved = std::fs::read(&path).unwrap();
    denied(&mut client, "prumo.model.edit", json!({"expected_revision":revision+1,
        "edit":{"edit":"apply_geometry_repair","plan_hash":preview["plan_hash"],"repairs":repairs}}), "invalid_input").await;
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    client.stop().await;
    assert_eq!(
        serde_json::to_value(Desktop::new(path).project.unwrap()).unwrap(),
        applied["project"]
    );
}

#[tokio::test]
async fn verification_checks_calculation_scope_and_reports_the_real_binary_and_basis() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("verification-tools.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let project = host.create("Base da evidência", LengthUnit::Metre).unwrap();
    let before = std::fs::read(&path).unwrap();
    let basis = model_snapshot(&project).unwrap();
    let mut readonly = wire(&path, &[]);
    let protocols = wire_call(&mut readonly, "prumo.verification.protocols", json!({})).await;
    assert_eq!(protocols.as_array().unwrap().len(), 4);
    for protocol in protocols.as_array().unwrap() {
        hash(&protocol["protocol_sha256"]);
        assert_eq!(protocol["review"]["kind"], "software");
    }
    denied(
        &mut readonly,
        "prumo.verification.run",
        json!({}),
        "permission_denied",
    )
    .await;
    denied(
        &mut readonly,
        "prumo.geometry.preview",
        json!({"repairs":[]}),
        "permission_denied",
    )
    .await;
    denied(
        &mut readonly,
        "prumo.catalogue.section",
        json!({"entry_id":Uuid::new_v4()}),
        "permission_denied",
    )
    .await;
    readonly.stop().await;

    let mut partial = wire(
        &path,
        &[
            "--scopes",
            "read,model,calculation",
            "--disciplines",
            "structure",
        ],
    );
    for (name, arguments) in [
        (
            "prumo.geometry.audit",
            json!({"filter":{"discipline":"structure"}}),
        ),
        ("prumo.verification.run", json!({})),
        ("prumo.catalogue.read", json!({})),
    ] {
        denied(&mut partial, name, arguments, "permission_denied").await;
    }
    partial.stop().await;
    let client = sdk_options(&path, &["--scopes", "read,calculation"], false).await;
    let report = call(&client, "prumo.verification.run", json!({})).await;
    hash(&report["evidence_sha256"]);
    let evidence = &report["evidence"];
    assert_eq!(evidence["verification_passed"], true);
    assert_eq!(evidence["engineering_release"], false);
    assert_eq!(
        evidence["context"]["basis"]["project_id"],
        project.id.to_string()
    );
    assert_eq!(evidence["context"]["basis"]["revision"], project.revision);
    assert_eq!(evidence["context"]["basis"]["content_sha256"], basis.sha256);
    let binary = std::fs::read(BINARY).unwrap();
    assert_eq!(
        evidence["context"]["build"]["prumo_artifact_sha256"],
        hash_bytes(&binary)
    );
    assert_eq!(evidence["context"]["build"]["artifact_bytes"], binary.len());
    hash(&evidence["context"]["build"]["dependencies_sha256"]);
    assert_eq!(evidence["cases"].as_array().unwrap().len(), 4);
    for case in evidence["cases"].as_array().unwrap() {
        assert_eq!(case["decision"], "passed");
        assert!(
            protocols
                .as_array()
                .unwrap()
                .iter()
                .any(|protocol| protocol["protocol_sha256"] == case["prepared"]["protocol_sha256"])
        );
        for metric in case["metrics"].as_array().unwrap() {
            assert_eq!(metric["passed"], true);
            assert_eq!(metric["actual"]["unit"], metric["expected"]["unit"]);
            assert!(
                metric["absolute_error"].as_f64().unwrap()
                    <= metric["accepted_error"].as_f64().unwrap()
            );
        }
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
    client.cancel().await.unwrap();
}

fn source() -> Value {
    json!({"publisher":"Prumo synthetic fixture","reference":"Independent JSON input",
        "edition":"1","revision":"1","data_license":"Original test fixture",
        "original_record":"Decimal input supplied by this integration test"})
}

fn physical_value(quantity: &str, decimal: &str, unit: &str, basis: &str) -> Value {
    json!({"quantity":quantity,"decimal":decimal,"unit":unit,"basis":basis,"design_basis":null})
}

fn temperature(decimal: &str, unit: &str) -> Value {
    physical_value("absolute_temperature", decimal, unit, "nominal")
}

fn material(id: Uuid) -> Value {
    let range = json!({"quantity":"absolute_temperature",
        "minimum":temperature("273.15","kelvin"),"maximum":temperature("323.15","kelvin")});
    let mut design = physical_value(
        "strength",
        "20.083333333333333333333",
        "megapascal",
        "design",
    );
    design["design_basis"] = json!("Synthetic documented ratio, not a normative design value");
    json!({"id":id,"revision":1,"name":"Material de ensaio","source":source(),
        "applicability":[range],"customization":null,"payload":{"kind":"material","material":{
            "class":"Elastic fixture","states":[{"name":"Estado de referência","conditions":[range],
                "elastic":{"kind":"isotropic","young_modulus":physical_value("elastic_modulus","200.000000000000000001","gigapascal","nominal"),"poisson_ratio":0.3},
                "density":physical_value("density","7850","kilogram_per_cubic_metre","nominal"),
                "properties":{"characteristic_strength":physical_value("strength","30.125","megapascal","characteristic"),"design_strength":design}}]}}})
}

#[tokio::test]
async fn catalogue_roundtrip_preserves_decimal_sources_versions_assignments_and_section_units() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("catalogue-tools.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let project = host.create("Catálogo MCP", LengthUnit::Metre).unwrap();
    let project = host
        .add_member(project.revision, "Elemento", [0.0; 3], [1.0, 0.0, 0.0])
        .unwrap();
    let object = project.objects[0].id;
    let mut revision = project.revision;
    let section_id = Uuid::new_v4();
    let material_id = Uuid::new_v4();
    let mut section = json!({"id":section_id,"revision":1,"name":"Seção sintética","source":source(),
        "applicability":[],"customization":null,"payload":{"kind":"section","shape":
            serde_json::from_str::<Value>(r#"{"kind":"rectangle","width_m":2e-1,"height_m":4e-1}"#).unwrap()}});
    assert!(section.to_string().contains("2e-1"));
    let material = material(material_id);
    let mut client = wire(&path, &["--scopes", "read,model,calculation"]);
    for entry in [&section, &material] {
        let saved = wire_call(
            &mut client,
            "prumo.model.edit",
            json!({"expected_revision":revision,
            "edit":{"edit":"put_catalog_entry","entry":entry}}),
        )
        .await;
        revision = saved["project"]["revision"].as_u64().unwrap();
    }
    let view = wire_call(&mut client, "prumo.catalogue.read", json!({})).await;
    assert_eq!(view["revision"], revision);
    assert_eq!(
        view["snapshot_sha256"],
        host.model_snapshot().unwrap().sha256
    );
    let section_key = section_id.to_string();
    let material_key = material_id.to_string();
    assert_eq!(
        view["catalogue"]["entries"][&material_key][0]["entry"],
        material
    );
    assert_eq!(
        view["catalogue"]["entries"][&section_key][0]["actor"],
        "mcp-local"
    );
    let before_queries = std::fs::read(&path).unwrap();
    let report = wire_call(
        &mut client,
        "prumo.catalogue.section",
        json!({"entry_id":section_id}),
    )
    .await;
    assert_eq!(report["snapshot_sha256"], view["snapshot_sha256"]);
    assert_eq!(
        report["entry_sha256"],
        view["catalogue"]["entries"][&section_key][0]["entry_sha256"]
    );
    close(&report["analysis"]["geometry"]["area_m2"], 0.08, 1e-14);
    close(&report["analysis"]["geometry"]["centroid_m"][0], 0.1, 1e-14);
    close(&report["analysis"]["geometry"]["centroid_m"][1], 0.2, 1e-14);
    close(
        &report["analysis"]["geometry"]["ixx_m4"],
        0.2 * 0.4_f64.powi(3) / 12.0,
        1e-14,
    );
    close(
        &report["analysis"]["geometry"]["iyy_m4"],
        0.4 * 0.2_f64.powi(3) / 12.0,
        1e-14,
    );
    assert_eq!(report["analysis"]["torsion"]["state"], "analytical");
    assert!(report["analysis"]["torsion"]["j_m4"].as_f64().unwrap() > 0.0);
    assert_eq!(report["analysis"]["engineering_release"], false);
    let selected = wire_call(&mut client,"prumo.catalogue.material",json!({"entry_id":material_id,
        "conditions":{"absolute_temperature":temperature("20.00000000000000000001","degree_celsius")}})).await;
    assert_eq!(selected["revision"], revision);
    assert_eq!(selected["snapshot_sha256"], view["snapshot_sha256"]);
    hash(&selected["entry_sha256"]);
    assert_eq!(selected["engineering_release"], false);
    assert_eq!(
        selected["state"]["elastic"]["young_modulus"]["decimal"],
        "200.000000000000000001"
    );
    assert_eq!(
        selected["state"]["elastic"]["young_modulus"]["unit"],
        "gigapascal"
    );
    assert_eq!(
        selected["state"]["properties"]["characteristic_strength"]["basis"],
        "characteristic"
    );
    assert_eq!(
        selected["state"]["properties"]["design_strength"]["basis"],
        "design"
    );
    assert_eq!(
        selected["conditions"]["absolute_temperature"]["decimal"],
        "20.00000000000000000001"
    );
    for conditions in [
        json!({}),
        json!({"absolute_temperature":temperature("100","degree_celsius")}),
        json!({"absolute_temperature":temperature("20","watt")}),
    ] {
        denied(
            &mut client,
            "prumo.catalogue.material",
            json!({"entry_id":material_id,"conditions":conditions}),
            "invalid_input",
        )
        .await;
    }
    assert_eq!(std::fs::read(&path).unwrap(), before_queries);
    for entry_id in [section_id, material_id] {
        let saved = wire_call(
            &mut client,
            "prumo.model.edit",
            json!({"expected_revision":revision,
            "edit":{"edit":"assign_catalog_entry","object_id":object,"entry_id":entry_id}}),
        )
        .await;
        revision = saved["project"]["revision"].as_u64().unwrap();
    }
    let bound = host.read().unwrap();
    let assignments = prumo_domain::catalogue::assignments(&bound.objects[0]).unwrap();
    assert_eq!(
        assignments[&prumo_domain::catalogue::CatalogKind::Section],
        section_id
    );
    assert_eq!(
        assignments[&prumo_domain::catalogue::CatalogKind::Material],
        material_id
    );
    section["revision"] = json!(2);
    section["source"]["revision"] = json!("2");
    section["payload"]["shape"]["width_m"] = json!(0.25);
    let saved = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":revision,
        "edit":{"edit":"put_catalog_entry","entry":section}}),
    )
    .await;
    revision = saved["project"]["revision"].as_u64().unwrap();
    let updated = wire_call(&mut client, "prumo.catalogue.read", json!({})).await;
    assert_ne!(updated["snapshot_sha256"], view["snapshot_sha256"]);
    let versions = updated["catalogue"]["entries"][&section_key]
        .as_array()
        .unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0], view["catalogue"]["entries"][&section_key][0]);
    assert_eq!(versions[1]["entry"]["revision"], 2);
    let mut final_project = Value::Null;
    for kind in ["section", "material"] {
        let saved = wire_call(
            &mut client,
            "prumo.model.edit",
            json!({"expected_revision":revision,
            "edit":{"edit":"clear_catalog_assignment","object_id":object,"kind":kind}}),
        )
        .await;
        revision = saved["project"]["revision"].as_u64().unwrap();
        final_project = saved["project"].clone();
    }
    assert!(
        prumo_domain::catalogue::assignments(&host.read().unwrap().objects[0])
            .unwrap()
            .is_empty()
    );
    client.stop().await;
    let reopened = sdk(&path, false).await;
    assert_eq!(
        call(&reopened, "prumo.project.read", json!({})).await["project"],
        final_project
    );
    assert_eq!(
        call(&reopened, "prumo.catalogue.read", json!({})).await["catalogue"],
        updated["catalogue"]
    );
    reopened.cancel().await.unwrap();
    assert_eq!(
        serde_json::to_value(Desktop::new(path).project.unwrap()).unwrap(),
        final_project
    );
}

#[tokio::test]
async fn precalculation_imports_a_real_dxf_and_reviews_the_same_snapshot_without_approval() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("referencia.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let project = host
        .create("Referência rastreável", LengthUnit::Metre)
        .unwrap();
    let mut client = wire(&path, &["--allow-write"]);
    let id = Uuid::new_v4();
    // Minimal DXF generated by the test, not a supplied trace manifest.
    let raw = "0\nSECTION\n2\nENTITIES\n0\nLINE\n8\nEstrutura\n10\n0\n20\n0\n11\n4000\n21\n0\n0\nENDSEC\n0\nEOF\n";
    let payload = json!({"edit":"edit_precalculation","command":{
        "operation":"import_dxf","id":id,"label":"Teste DXF",
        "source_text":raw,"calibration":{"measured_a":4000,"actual_a_m":4,"measured_b":2000,"actual_b_m":2},
        "origin_m":[10,20,0]
    }});
    let result = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision,"edit":payload}),
    )
    .await;
    assert_eq!(result["project"]["revision"], project.revision + 1);
    assert_eq!(result["project"]["objects"].as_array().unwrap().len(), 0);
    drop(client);

    let mut reader = wire(&path, &[]);
    let observed = wire_call(&mut reader, "prumo.precalculation.read", json!({})).await;
    assert_eq!(
        observed["state"]["drawings"][0]["sha256"],
        hash_bytes(raw.as_bytes())
    );
    assert_eq!(
        observed["state"]["drawings"][0]["traces"][0]["b"][0].as_f64(),
        Some(4000.0)
    );
    assert_eq!(
        observed["state"]["dxf_records"][id.to_string()]["source_text"],
        raw
    );
    let check = wire_call(&mut reader, "prumo.precalculation.review", json!({})).await;
    assert_eq!(check["snapshot_sha256"], observed["snapshot_sha256"]);
    assert_eq!(check, host.precalculation_review().unwrap());
    assert_eq!(check["review"]["calculation_approved"], false);
    assert_eq!(check["review"]["ready_for_engineering_calculation"], false);
}

#[tokio::test]
async fn copy_level_over_mcp_creates_traced_copies_and_reopens() {
    use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
    use prumo_domain::framing::{
        FramingEdit, FramingInput, MemberKind, MemberPath, SectionAlignment, SectionStation,
        SectionVariation,
    };
    use prumo_domain::layout::{LayoutEdit, LayoutPoint};
    use prumo_domain::model::{MaterialFamily, MaterialInput, ModelEdit};
    use prumo_domain::units::{DensityInput, DensityUnit, PointInput, PressureInput, PressureUnit};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pavimentos.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let mut project = host.create("Pavimentos", LengthUnit::Metre).unwrap();
    project = host
        .edit_model(
            project.revision,
            ModelEdit::AddMaterial {
                material: MaterialInput {
                    name: "Concreto de prova".into(),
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
    let material_id = project.model.materials[0].id;
    let section_id = Uuid::new_v4();
    project = host
        .edit_model(
            project.revision,
            ModelEdit::PutCatalogEntry {
                entry: CatalogEntry {
                    id: section_id,
                    revision: 1,
                    name: "Seção 20 x 40 cm de prova".into(),
                    source: CatalogSource {
                        publisher: "Prumo teste".into(),
                        reference: "Dimensões originais".into(),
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
    let levels = [Uuid::new_v4(), Uuid::new_v4()];
    for (id, elevation) in levels.iter().zip(["3 m", "6 m"]) {
        project = host
            .edit_model(
                project.revision,
                ModelEdit::EditLayout {
                    command: LayoutEdit::PutLevel {
                        id: *id,
                        name: format!("Nível {elevation}"),
                        elevation: elevation.into(),
                    },
                },
            )
            .unwrap();
    }
    let at = |values| LayoutPoint::Coordinates {
        position: PointInput {
            values,
            unit: LengthUnit::Metre,
        },
    };
    let column = Uuid::new_v4();
    project = host
        .edit_model(
            project.revision,
            ModelEdit::EditFraming {
                command: FramingEdit::PutMember {
                    id: column,
                    input: Box::new(FramingInput {
                        name: "P1".into(),
                        kind: MemberKind::Column,
                        path: MemberPath::Straight {
                            start: at([0.0, 0.0, 0.0]),
                            end: at([0.0, 0.0, 3.0]),
                        },
                        material_id,
                        sections: vec![SectionStation {
                            fraction: 0.0,
                            section_id,
                        }],
                        variation: SectionVariation::Constant,
                        alignment: SectionAlignment::Centroid,
                        eccentricity: PointInput {
                            values: [0.0; 3],
                            unit: LengthUnit::Metre,
                        },
                        roll_degrees: 0.0,
                        connections: [None, None],
                    }),
                },
            },
        )
        .unwrap();

    let mut client = wire(&path, &["--allow-write"]);
    let command = json!({"operation":"copy_level","source_level_id":levels[0],
        "target_level_id":levels[1],"object_ids":[column]});
    let copied = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision,
            "edit":{"edit":"edit_precalculation","command":command}}),
    )
    .await;
    let copied: prumo_domain::Project = serde_json::from_value(copied["project"].clone()).unwrap();
    assert_eq!(copied.objects.len(), 2);
    assert_eq!(copied.model.materials.len(), 1);
    let copy = copied.objects.iter().find(|o| o.id != column).unwrap();
    assert_eq!(copy.start_m.as_array(), [0.0, 0.0, 3.0]);
    assert_eq!(copy.end_m.as_array(), [0.0, 0.0, 6.0]);
    drop(client);

    // Um leitor sem escrita reabre o pacote e vê a mesma origem rastreada.
    let mut reader = wire(&path, &[]);
    let observed = wire_call(&mut reader, "prumo.precalculation.read", json!({})).await;
    let instance = &observed["state"]["instances"][0];
    assert_eq!(instance["source_id"], json!(column));
    assert_eq!(instance["object_id"], json!(copy.id));
    assert_eq!(instance["linked"], false);
    assert_eq!(
        serde_json::to_value(Desktop::new(path.clone()).project.unwrap()).unwrap(),
        serde_json::to_value(&copied).unwrap()
    );
    drop(reader);

    // Cópia vinculada: a cópia acima sobe mais um pavimento com vínculo, a origem
    // muda de seção, a revisão aponta a cópia desatualizada e a atualização a acompanha.
    let mut client = wire(&path, &["--allow-write"]);
    let mut revision = copied.revision;
    let top = Uuid::new_v4();
    let wide = Uuid::new_v4();
    let wide_entry = CatalogEntry {
        id: wide,
        revision: 1,
        name: "Seção 20 x 50 cm de prova".into(),
        source: CatalogSource {
            publisher: "Prumo teste".into(),
            reference: "Dimensões originais".into(),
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
                height_m: 0.5,
            },
        },
    };
    let mut last = json!(null);
    for edit in [
        serde_json::to_value(ModelEdit::EditLayout {
            command: LayoutEdit::PutLevel {
                id: top,
                name: "Nível 9 m".into(),
                elevation: "9 m".into(),
            },
        })
        .unwrap(),
        json!({"edit":"edit_precalculation","command":{"operation":"copy_level",
            "source_level_id":levels[1],"target_level_id":top,"object_ids":[copy.id],"linked":true}}),
        serde_json::to_value(ModelEdit::PutCatalogEntry { entry: wide_entry }).unwrap(),
        json!({"edit":"edit_precalculation","command":{"operation":"set_framing_section_batch",
            "object_ids":[copy.id],"section_id":wide}}),
    ] {
        last = wire_call(
            &mut client,
            "prumo.model.edit",
            json!({"expected_revision":revision,"edit":edit}),
        )
        .await;
        revision = last["project"]["revision"].as_u64().unwrap();
    }
    let state = wire_call(&mut client, "prumo.precalculation.read", json!({})).await;
    let linked = state["state"]["instances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["linked"] == true)
        .unwrap()
        .clone();
    assert_eq!(linked["source_id"], json!(copy.id));
    assert_eq!(linked["storey"]["target_level_id"], json!(top));
    let linked_id: Uuid = serde_json::from_value(linked["object_id"].clone()).unwrap();
    let review = wire_call(&mut client, "prumo.precalculation.review", json!({})).await;
    assert!(
        review["review"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"] == "linked_copy_outdated" && f["entity_id"] == json!(linked_id)),
        "{review}"
    );
    let refreshed = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_precalculation",
            "command":{"operation":"refresh_linked_copies","source_ids":[copy.id]}}}),
    )
    .await;
    let refreshed: prumo_domain::Project =
        serde_json::from_value(refreshed["project"].clone()).unwrap();
    let object = refreshed
        .objects
        .iter()
        .find(|o| o.id == linked_id)
        .unwrap();
    let record = prumo_domain::framing::metadata(object).unwrap().unwrap();
    assert_eq!(record.input.sections[0].section_id, wide);
    assert_eq!(object.start_m.as_array(), [0.0, 0.0, 6.0]);
    assert_eq!(object.end_m.as_array(), [0.0, 0.0, 9.0]);

    // Hipótese nova na origem: a revisão aponta a diferença no nó da cópia
    // vinculada e a mesma atualização explícita cria o apoio correspondente.
    let revision = refreshed.revision;
    let node_of = |id: Uuid| {
        let object = refreshed.objects.iter().find(|o| o.id == id).unwrap();
        prumo_domain::framing::metadata(object)
            .unwrap()
            .unwrap()
            .node_ids[0]
    };
    let (source_node, linked_node) = (node_of(copy.id), node_of(linked_id));
    let support = Uuid::new_v4();
    let edited = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_precalculation",
            "command":{"operation":"put_support","support":{"id":support,"node_id":source_node,
                "rotation_to_engineering":[[1.0,0.0,0.0],[0.0,1.0,0.0],[0.0,0.0,1.0]],
                "freedoms":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},
                    {"kind":"free"},{"kind":"free"},{"kind":"free"}],
                "justification":"Articulação de prova"}}}}),
    )
    .await;
    let revision = edited["project"]["revision"].as_u64().unwrap();
    let review = wire_call(&mut client, "prumo.precalculation.review", json!({})).await;
    assert!(
        review["review"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| {
                f["code"] == "linked_copy_hypothesis_outdated"
                    && f["entity_id"] == json!(linked_node)
            }),
        "{review}"
    );
    wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":revision,"edit":{"edit":"edit_precalculation",
            "command":{"operation":"refresh_linked_copies","source_ids":[copy.id]}}}),
    )
    .await;
    let state = wire_call(&mut client, "prumo.precalculation.read", json!({})).await;
    let tracked = state["state"]["storey_hypotheses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["source_id"] == json!(support))
        .unwrap_or_else(|| panic!("{state}"))
        .clone();
    assert_eq!(tracked["kind"], "support");
    assert_eq!(tracked["overridden"], false);
    assert!(
        state["state"]["supports"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| {
                s["id"] == tracked["copy_id"]
                    && s["node_id"] == json!(linked_node)
                    && s["justification"] == "Articulação de prova"
            }),
        "{state}"
    );
    let review = wire_call(&mut client, "prumo.precalculation.review", json!({})).await;
    assert!(
        !review["review"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["code"].as_str().unwrap().starts_with("linked_copy")),
        "{review}"
    );
    assert_ne!(last, json!(null));
}

#[tokio::test]
async fn import_ifc_over_mcp_reads_the_file_without_creating_pieces() {
    let source =
        include_str!("../../../../crates/prumo-domain/tests/fixtures/pru018-gerador-b-ifc4-m.ifc");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ifc-direto.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let project = host.create("IFC direto", LengthUnit::Metre).unwrap();
    let mut client = wire(&path, &["--allow-write"]);
    let id = Uuid::new_v4();
    let result = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision,"edit":{"edit":"edit_precalculation",
            "command":{"operation":"import_ifc","id":id,"label":"Arquitetura B","source_text":source}}}),
    )
    .await;
    assert_eq!(result["project"]["objects"], json!([]));
    drop(client);

    let mut reader = wire(&path, &[]);
    let observed = wire_call(&mut reader, "prumo.precalculation.read", json!({})).await;
    let reading = &observed["state"]["ifc_readings"][id.to_string()];
    assert_eq!(reading["schema"], "ifc4");
    assert_eq!(reading["georeference"]["crs_name"], "EPSG:31982");
    assert_eq!(
        observed["state"]["ifc"][0]["sha256"],
        hash_bytes(source.as_bytes())
    );
    assert_eq!(
        observed["state"]["ifc"][0]["candidates"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Um arquivo malformado é recusado sem alterar o projeto.
    drop(reader);
    let mut client = wire(&path, &["--allow-write"]);
    let before = std::fs::read(&path).unwrap();
    let response = client
        .request(
            "tools/call",
            json!({"name":"prumo.model.edit","arguments":{"expected_revision":project.revision + 1,
                "edit":{"edit":"edit_precalculation","command":{"operation":"import_ifc",
                "id":Uuid::new_v4(),"label":"Truncado","source_text":&source[..source.len() / 2]}}}}),
        )
        .await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn import_drawing_file_over_mcp_records_raster_check_without_pieces() {
    // PNG 2 x 2 em tons de cinza, gerado e verificado independentemente pelo leitor PNG.
    let mut png = Vec::new();
    image::GrayImage::from_raw(2, 2, vec![0, 255, 255, 0])
        .unwrap()
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let encoded = prumo_ui_free_base64(&png);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("imagem.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "host").unwrap();
    let project = host.create("Imagem", LengthUnit::Metre).unwrap();
    let mut client = wire(&path, &["--allow-write"]);
    let id = Uuid::new_v4();
    let result = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision,"edit":{"edit":"edit_precalculation",
            "command":{"operation":"import_drawing_file","id":id,"label":"Croqui","format":"image",
            "source_base64":encoded,"calibration":{"measured_a":2,"actual_a_m":1,"measured_b":2,"actual_b_m":1.2},
            "origin_m":[0,0,0],
            "control_points":[{"drawing":[0,0],"known_m":[0,0]},{"drawing":[2,0],"known_m":[1,0]},{"drawing":[0,2],"known_m":[0,1.2]}],
            "residual_limit_m":0.001}}}),
    )
    .await;
    assert_eq!(result["project"]["objects"], json!([]));
    let observed = wire_call(&mut client, "prumo.precalculation.read", json!({})).await;
    let record = &observed["state"]["drawing_files"][id.to_string()];
    assert_eq!(record["raster_size_px"], json!([2, 2]));
    // Escalas 0,5 e 0,6 m/px: imagem esticada identificada pela conferência.
    assert_eq!(record["fit"]["deformed"], true);
    assert_eq!(observed["state"]["drawings"][0]["sha256"], hash_bytes(&png));

    // JPEG com traço inclinado: a proposta registra forma, confiança e diferença.
    let mut jpeg = Vec::new();
    image::GrayImage::from_fn(80, 60, |x, y| {
        let on_line = (f64::from(y) - (55.0 - 0.5 * f64::from(x))).abs() <= 1.0 && x > 5 && x < 75;
        image::Luma([if on_line { 0 } else { 255 }])
    })
    .write_to(
        &mut std::io::Cursor::new(&mut jpeg),
        image::ImageFormat::Jpeg,
    )
    .unwrap();
    let jpeg_id = Uuid::new_v4();
    let result = wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision + 1,"edit":{"edit":"edit_precalculation",
            "command":{"operation":"import_drawing_file","id":jpeg_id,"label":"Croqui JPEG","format":"image",
            "source_base64":prumo_ui_free_base64(&jpeg),
            "calibration":{"measured_a":2,"actual_a_m":1,"measured_b":2,"actual_b_m":1},
            "origin_m":[0,0,0],"vectorize":{"threshold":128,"min_length_px":12}}}}),
    )
    .await;
    assert_eq!(result["project"]["objects"], json!([]));
    let observed = wire_call(&mut client, "prumo.precalculation.read", json!({})).await;
    let proposals = observed["state"]["drawing_files"][jpeg_id.to_string()]["proposals"]
        .as_object()
        .unwrap();
    assert_eq!(proposals.len(), 1, "{proposals:?}");
    let proposal = proposals.values().next().unwrap();
    assert_eq!(proposal["shape"]["kind"], "inclined");
    // Inclinação de 1:2 no desenho: atan(0,5) = 26,57°.
    let angle = proposal["shape"]["angle_degrees"].as_f64().unwrap();
    assert!((angle - 26.565).abs() < 1.0, "{angle}");

    // Página escolhida de um PDF com duas páginas; página inexistente é recusada.
    let page = |content: &str| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {content} >>")
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
        page("5 0 R"),
        page("6 0 R").replace("/MediaBox", "/Rotate 90 /MediaBox"),
        "<< /Length 13 >>\nstream\n0 0 m 9 0 l S\nendstream".to_owned(),
        "<< /Length 14 >>\nstream\n0 0 m 50 0 l S\nendstream".to_owned(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    let pdf_id = Uuid::new_v4();
    let command = |page: u32, id: Uuid| {
        json!({"edit":"edit_precalculation",
        "command":{"operation":"import_drawing_file","id":id,"label":"Prancha","format":"pdf_vector",
        "source_base64":prumo_ui_free_base64(&pdf),
        "calibration":{"measured_a":50,"actual_a_m":5,"measured_b":50,"actual_b_m":5},
        "origin_m":[0,0,0],"page":page}})
    };
    wire_call(
        &mut client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision + 2,"edit":command(2, pdf_id)}),
    )
    .await;
    let observed = wire_call(&mut client, "prumo.precalculation.read", json!({})).await;
    let record = &observed["state"]["drawing_files"][pdf_id.to_string()];
    assert_eq!(
        record["pdf_page"],
        json!({"page":2,"page_count":2,"rotation_degrees":90})
    );
    assert_eq!(record["page_size"], json!([100.0, 200.0]));
    let traces = observed["state"]["drawings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == json!(pdf_id))
        .unwrap()["traces"]
        .clone();
    // Linha (0,0)-(50,0) da página girada 90°: exibida de (0,200) a (0,150).
    assert_eq!(traces[0]["a"], json!([0.0, 200.0, 0.0]));
    assert_eq!(traces[0]["b"], json!([0.0, 150.0, 0.0]));
    let before = std::fs::read(&path).unwrap();
    let response = client
        .request(
            "tools/call",
            json!({"name":"prumo.model.edit","arguments":{"expected_revision":project.revision + 3,
                "edit":command(3, Uuid::new_v4())}}),
        )
        .await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

fn prumo_ui_free_base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                A[((n >> (18 - 6 * i)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}
