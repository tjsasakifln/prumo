//! PRU-021: análise linear por um processo MCP real e pelo mesmo serviço da interface.
use super::*;
use crate::access_tests::{sdk_options, wire};
use prumo_domain::model::ModelEdit;
use uuid::Uuid;

pub(super) fn edit(host: &ProjectService, revision: u64, value: Value) -> prumo_domain::Project {
    let edit: ModelEdit = serde_json::from_value(value).unwrap();
    host.edit_model(revision, edit).unwrap()
}

fn material(modulus_gpa: f64) -> Value {
    json!({"name":"Aço","family":"steel","elastic_modulus":{"value":modulus_gpa,"unit":"gigapascal"},
        "density":{"value":7850,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.3})
}

/// Balanço de 4 m, seção 0,2 x 0,4 m, carga de 10 kN na ponta.
pub(crate) fn cantilever(path: &Path) -> (ProjectService, Uuid, Uuid) {
    built(path, false)
}

/// Pilar de 4 m engastado na base, com 10 kN horizontais e 100 kN de
/// compressão no topo (PRU-052).
pub(crate) fn upright(path: &Path) -> (ProjectService, Uuid, Uuid) {
    built(path, true)
}

fn built(path: &Path, vertical: bool) -> (ProjectService, Uuid, Uuid) {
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
    let point = |x: f64| {
        let values = if vertical {
            [0.0, 0.0, x]
        } else {
            [x, 0.0, 0.0]
        };
        json!({"point":"coordinates","position":{"values":values,"unit":"metre"}})
    };
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
        "name":"Viga","kind":if vertical { "column" } else { "beam" },"path":{"kind":"straight","start":point(0.0),"end":point(4.0)},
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
        "force":{"values":if vertical { [10, 0, -100] } else { [0, 0, -10] },"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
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

/// PRU-023: laje 4 x 4 m, 0,20 m, sobre quatro pilares 0,3 x 0,3 m de 3 m
/// engastados na base, com 10 kN verticais no topo do pilar da origem.
pub(crate) fn slab_on_columns(path: &Path) -> (ProjectService, Uuid) {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Laje MCP", LengthUnit::Metre).unwrap();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"add_material","material":{"name":"Concreto de ensaio","family":"concrete",
        "elastic_modulus":{"value":30,"unit":"gigapascal"},"density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let material_id = project.model.materials[0].id;
    let section = Uuid::new_v4();
    let mut project = edit(
        &host,
        project.revision,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Pilar 30x30",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1",
            "revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,
        "payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.3,"height_m":0.3}}}}),
    );
    let corners = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
    let point = |x: f64, y: f64, z: f64| json!({"point":"coordinates","position":{"values":[x,y,z],"unit":"metre"}});
    let mut columns = Vec::new();
    for (k, c) in corners.iter().enumerate() {
        let id = Uuid::new_v4();
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":format!("P{}", k + 1),"kind":"column",
            "path":{"kind":"straight","start":point(c[0],c[1],0.0),"end":point(c[0],c[1],3.0)},
            "material_id":material_id,"sections":[{"fraction":0,"section_id":section}],
            "variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,
            "connections":[null,null]}}}),
        );
        let base = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [c[0], c[1], 0.0])
            .unwrap()
            .id;
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":format!("Base P{}", k + 1),"node_id":base,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
            "template":"fixed","justification":"Bloco de ensaio."}}}),
        );
        columns.push(id);
    }
    project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":{
        "name":"Laje L1","role":"analytical_source","material_id":material_id,
        "frame":{"origin_m":[0.0,0.0,3.0],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":corners.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[],"thickness_m":0.2,"regions":[],
        "supports":columns.iter().zip(&corners).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]}}}),
    );
    let top = project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.position_m.as_array() == [0.0, 0.0, 3.0])
        .unwrap()
        .id;
    edit(
        &host,
        project.revision,
        json!({"edit":"add_nodal_action","action":{"name":"Carga","application_node_id":top,
        "force":{"values":[0,0,-10],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},
        "frame":{"kind":"engineering"}}}),
    );
    (host, material_id)
}

#[tokio::test]
async fn shell_analysis_and_mesh_study_run_through_mcp_like_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("laje.prumo");
    let (host, material_id) = slab_on_columns(&path);
    let revision = host.read().unwrap().revision;
    let surfaces = json!({"target_size_m":2.0,"local_refinement_factor":0.5});

    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let listed = client.list_all_tools().await.unwrap();
    for name in [
        "prumo.analysis.run",
        "prumo.analysis.mesh_study",
        "prumo.analysis.mesh_study_last",
    ] {
        let tool = listed.iter().find(|tool| tool.name == name).unwrap();
        let text = serde_json::to_string(&tool.input_schema).unwrap();
        assert!(
            !text.contains("\"path\"") && !text.contains("worker"),
            "{name}"
        );
    }

    // Opções de malha inválidas: recusa com código, nada é registrado.
    let refused = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"surfaces":{"refinement_level":9}}),
    )
    .await;
    assert_eq!(refused["status"], "refused_by_translation", "{refused}");
    assert!(
        refused["translation_issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["code"] == "invalid_mesh_options")
    );
    assert!(refused["record_id"].is_null());
    assert_eq!(host.read().unwrap().revision, revision);

    let report = call(
        &client,
        "prumo.analysis.run",
        json!({"expected_revision":revision,"surfaces":surfaces}),
    )
    .await;
    assert_eq!(report["status"], "solved", "{report}");
    assert_eq!(report["engineering_release"], false);
    let case = &report["result"]["cases"][0];
    let shells = case["shells"].as_array().unwrap().len();
    assert!(shells > 0);
    assert_eq!(report["surfaces"][0]["elements"], shells);
    assert_eq!(
        report["surfaces"][0]["shared_nodes"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(case["equilibrium"]["passed"], true);
    assert!(
        case["shell_regions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|region| region["peaks_usable_for_design"] == false)
    );
    // Reação vertical total = carga (estática independente da rigidez).
    let vertical: f64 = case["reactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["force_n"][2].as_f64().unwrap())
        .sum();
    assert!((vertical - 10.0e3).abs() <= 1e-6 * 10.0e3);

    // O mesmo serviço da interface produz a mesma resposta numérica.
    let options: prumo_app::LinearAnalysisOptions =
        serde_json::from_value(json!({"formulation":"euler_bernoulli","surfaces":surfaces}))
            .unwrap();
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
        options,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    // A estrutura (nós, cascas, regiões, chaves) é idêntica; os números são
    // comparados com tolerância registrada de 1e-9 do maior valor absoluto de
    // cada campo: o motor em processo e o binário do worker podem diferir na
    // ordem das operações de ponto flutuante.
    // Determinismo entre processos: a malha gerada no processo do servidor MCP
    // e a gerada neste processo de teste são idênticas (nós, quadriláteros,
    // qualidade e desenho).
    assert_eq!(
        report["surfaces"],
        serde_json::to_value(&direct.surfaces).unwrap()
    );
    let direct_cases = serde_json::to_value(&direct.result.as_ref().unwrap().cases).unwrap();
    let (mut mcp, mut ui) = (Vec::new(), Vec::new());
    flatten("", &report["result"]["cases"], &mut mcp);
    flatten("", &direct_cases, &mut ui);
    assert_eq!(mcp.len(), ui.len());
    let mut scale = std::collections::BTreeMap::<String, f64>::new();
    for (key, value) in &ui {
        if let Ok(v) = value {
            let entry = scale.entry(key.clone()).or_insert(0.0);
            *entry = entry.max(v.abs());
        }
    }
    for ((key_a, a), (key_b, b)) in mcp.iter().zip(&ui) {
        assert_eq!(key_a, key_b);
        match (a, b) {
            (Ok(x), Ok(y)) => assert!(
                (x - y).abs() <= 1e-9 * scale[key_a].max(f64::MIN_POSITIVE),
                "{key_a}: {x} vs {y}"
            ),
            (Err(x), Err(y)) => assert_eq!(x, y, "{key_a}"),
            _ => panic!("{key_a}"),
        }
    }
    // Três malhas completas em compilação de depuração: orçamento maior.
    let study = call_with_budget(
        &client,
        "prumo.analysis.mesh_study",
        json!({"expected_revision":host.read().unwrap().revision,"surfaces":surfaces}),
        std::time::Duration::from_secs(120),
    )
    .await;
    assert_eq!(study["levels"].as_array().unwrap().len(), 3, "{study}");
    assert_eq!(study["engineering_release"], false);
    assert!(
        ["converged", "not_converged"].contains(&study["status"].as_str().unwrap()),
        "{}",
        study["status"]
    );
    let quantities = study["quantities"].as_array().unwrap();
    assert!(quantities.iter().any(|q| q["quantity"] == "external_work"));
    // Pico em zona singular nunca sai como convergido.
    assert!(
        quantities
            .iter()
            .filter(|q| q["singular_region"] == true)
            .all(|q| q["assessment"]["status"] != "converged")
    );
    let last = call(&client, "prumo.analysis.mesh_study_last", json!({})).await;
    assert_eq!(last["current"], true);
    assert_eq!(last["study"]["record_id"], study["record_id"]);
    edit(
        &host,
        host.read().unwrap().revision,
        json!({"edit":"set_material","material_id":material_id,"material":{"name":"Concreto de ensaio","family":"concrete",
        "elastic_modulus":{"value":25,"unit":"gigapascal"},"density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let last = call(&client, "prumo.analysis.mesh_study_last", json!({})).await;
    assert_eq!(last["current"], false);
    client.cancel().await.unwrap();
}

/// Folhas do JSON com a chave de campo (sem índices): número ou texto.
pub(crate) fn flatten(key: &str, value: &Value, out: &mut Vec<(String, Result<f64, String>)>) {
    match value {
        Value::Object(map) => {
            for (name, item) in map {
                flatten(&format!("{key}.{name}"), item, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                flatten(key, item, out);
            }
        }
        Value::Number(n) => out.push((key.to_owned(), Ok(n.as_f64().unwrap()))),
        other => out.push((key.to_owned(), Err(other.to_string()))),
    }
}
