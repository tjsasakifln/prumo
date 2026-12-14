//! PRU-021: análise linear por um processo MCP real e pelo mesmo serviço da interface.
use super::*;
use crate::access_tests::{sdk_options, wire};
use prumo_domain::model::ModelEdit;
use uuid::Uuid;

fn edit(host: &ProjectService, revision: u64, value: Value) -> prumo_domain::Project {
    let edit: ModelEdit = serde_json::from_value(value).unwrap();
    host.edit_model(revision, edit).unwrap()
}

fn material(modulus_gpa: f64) -> Value {
    json!({"name":"Aço","family":"steel","elastic_modulus":{"value":modulus_gpa,"unit":"gigapascal"},
        "density":{"value":7850,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.3})
}

/// Balanço de 4 m, seção 0,2 x 0,4 m, carga de 10 kN na ponta.
pub(crate) fn cantilever(path: &Path) -> (ProjectService, Uuid, Uuid) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Balanço MCP", LengthUnit::Metre).unwrap();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"add_material","material":material(200.0)}),
    );
    let material_id = project.model.materials[0].id;
    let section = Uuid::new_v4();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Retângulo",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1",
            "revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,
        "payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.2,"height_m":0.4}}}}),
    );
    let point =
        |x: f64| json!({"point":"coordinates","position":{"values":[x,0,0],"unit":"metre"}});
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
        "name":"Viga","kind":"beam","path":{"kind":"straight","start":point(0.0),"end":point(4.0)},
        "material_id":material_id,"sections":[{"fraction":0,"section_id":section}],
        "variation":"constant","alignment":"centroid",
        "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,
        "connections":[null,null]}}}),
    );
    let member = &project.model.analytical_members[0];
    let (start, end) = (member.start_node_id, member.end_node_id);
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
        "name":"Engaste","node_id":start,"frame":{"kind":"engineering"},
        "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
        "template":"fixed","justification":"Bloco de ensaio."}}}),
    );
    edit(
        &host,
        project.revision,
        json!({"edit":"add_nodal_action","action":{"name":"Ponta","application_node_id":end,
        "force":{"values":[0,0,-10],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    );
    (host, material_id, end)
}

#[tokio::test]
async fn analysis_tools_require_calculation_and_match_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("analysis.prumo");
    let (host, material_id, tip) = cantilever(&path);
    let revision = host.read().unwrap().revision;
    let before = std::fs::read(&path).unwrap();

    // Sem escopo de cálculo: ferramenta não anunciada e chamada negada.
    let mut writer = wire(&path, &["--allow-write"]);
    let tools = writer.request("tools/list", json!({})).await;
    assert!(
        !tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"]
                .as_str()
                .unwrap()
                .starts_with("prumo.analysis."))
    );
    let denied = writer
        .request(
            "tools/call",
            json!({"name":"prumo.analysis.run","arguments":{"expected_revision":revision}}),
        )
        .await;
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(
        denied["result"]["structuredContent"]["code"],
        "permission_denied"
    );
    // Caminhos e campos desconhecidos são rejeitados pelo esquema.
    let foreign = writer
        .request(
            "tools/call",
            json!({"name":"prumo.analysis.run","arguments":{"expected_revision":revision,"worker":"/bin/sh"}}),
        )
        .await;
    assert_eq!(
        foreign["error"]["data"]["code"], "invalid_input",
        "{foreign}"
    );
    assert!(foreign["result"].is_null());
    writer.stop().await;
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    let run_tool = listed
        .iter()
        .find(|tool| tool.name == "prumo.analysis.run")
        .unwrap();
    assert!(
        run_tool.input_schema["properties"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| key != "worker" && key != "path")
    );
    assert!(listed.iter().any(|tool| tool.name == "prumo.analysis.last"));
    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(report["engineering_release"], false);
    assert_eq!(report["result"]["engineering_release"], false);
    assert!(report["record_id"].is_string());
    let displacement = report["result"]["cases"][0]["displacements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["node"] == tip.to_string())
        .unwrap()["translation_m"][2]
        .as_f64()
        .unwrap();
    let expected = -10.0e3 * 64.0 / (3.0 * 200.0e9 * (0.2 * 0.4_f64.powi(3) / 12.0));
    assert!((displacement - expected).abs() <= 1.0e-9 * expected.abs());

    // O mesmo serviço, chamado diretamente, produz a mesma resposta.
    let direct = ProjectService::open_scoped(
        &path,
        prumo_app::ProjectGrant {
            project_id: None,
            scopes: vec![
                prumo_app::AccessScope::Read,
                prumo_app::AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "ui",
    )
    .unwrap()
    .run_linear_analysis(
        host.read().unwrap().revision,
        prumo_app::LinearAnalysisOptions::default(),
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    // O rótulo da entrada inclui a revisão (o registro criou uma nova), por isso
    // compara-se a resposta numérica, que deve ser idêntica bit a bit.
    assert_eq!(
        report["result"]["cases"],
        serde_json::to_value(&direct.result.as_ref().unwrap().cases).unwrap()
    );
    assert_eq!(report["status"], direct.status.as_str());

    let last = call(&client, "prumo.analysis.last", json!({})).await;
    assert_eq!(last["current"], true);
    edit(
        &host,
        host.read().unwrap().revision,
        json!({"edit":"set_material","material_id":material_id,"material":material(210.0)}),
    );
    let last = call(&client, "prumo.analysis.last", json!({})).await;
    assert_eq!(last["current"], false);
    client.cancel().await.unwrap();
}
