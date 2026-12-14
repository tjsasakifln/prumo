//! PRU-020 through a real MCP child process: same impediments as the UI service.
use super::*;
use prumo_domain::model::ModelEdit;
use uuid::Uuid;

#[tokio::test]
async fn mcp_review_matches_the_ui_and_only_confirmations_can_be_acknowledged() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("review.prumo");
    let host = ProjectService::open(&path, AccessMode::ReadWrite, "ui").unwrap();
    let mut project = host.create("Revisão MCP", LengthUnit::Metre).unwrap();
    let mut nodes = Vec::new();
    for (name, at) in [("B1", [0., 0., 0.]), ("T1", [0., 0., 3.])] {
        let edit: ModelEdit =
            serde_json::from_value(json!({"edit":"add_analytical_node","name":name,
            "position":{"values":at,"unit":"metre"}}))
            .unwrap();
        project = host.edit_model(project.revision, edit).unwrap();
        nodes.push(project.model.analytical_nodes.last().unwrap().id);
    }
    let edit: ModelEdit =
        serde_json::from_value(json!({"edit":"add_analytical_member","name":"Pilar solto",
        "start_node_id":nodes[0],"end_node_id":nodes[1],"local_y":[0,1,0]}))
        .unwrap();
    project = host.edit_model(project.revision, edit).unwrap();
    for name in ["Carga A", "Carga B"] {
        let edit: ModelEdit =
            serde_json::from_value(json!({"edit":"add_nodal_action","action":{"name":name,
            "application_node_id":nodes[1],"force":{"values":[0,0,-5],"unit":"kilonewton"},
            "couple":{"values":[0,0,0],"unit":"kilonewton_metre"},"frame":{"kind":"engineering"}}}))
            .unwrap();
        project = host.edit_model(project.revision, edit).unwrap();
    }
    let client = sdk(&path, true).await;
    let report = call(&client, "prumo.review.inspect", json!({})).await;
    assert_eq!(report["validated_emission_allowed"], false);
    assert_eq!(report["calculation_available"], false);
    assert_eq!(report["ready_for_calculation"], false);
    let ui = host.review_report().unwrap();
    assert_eq!(
        ui["findings"], report["findings"],
        "UI e MCP mostram as mesmas pendências"
    );
    let codes: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["code"].as_str().unwrap().to_owned())
        .collect();
    for expected in [
        "normative_package_missing",
        "unsupported_structure",
        "missing_material",
        "no_supports",
        "duplicate_action",
        "calculation_unavailable",
    ] {
        assert!(
            codes.iter().any(|c| c == expected),
            "{expected} em {codes:?}"
        );
    }
    let find = |code: &str| {
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["code"] == code)
            .unwrap()
            .clone()
    };
    let blocker = find("missing_material");
    assert!(blocker["locations"][0]["name"] == "Pilar solto");
    assert!(!blocker["alternatives"].as_array().unwrap().is_empty());
    // A blocker cannot be acknowledged through MCP; nothing is written.
    let denied = client
        .call_tool(CallToolRequestParams::new("prumo.model.edit").with_arguments(
            json!({"expected_revision":project.revision,"edit":{"edit":"edit_review","command":{
                "operation":"acknowledge","id":Uuid::new_v4(),"fingerprint":blocker["fingerprint"],
                "justification":"Tentativa de liberar sem corrigir."}}}).as_object().unwrap().clone()))
        .await
        .unwrap();
    assert_eq!(denied.is_error, Some(true));
    assert!(
        serde_json::to_string(&denied.structured_content)
            .unwrap()
            .contains("impedimento")
    );
    assert_eq!(host.read().unwrap().revision, project.revision);
    // The duplicated load is confirmed with a justification.
    let duplicate = find("duplicate_action");
    call(
        &client,
        "prumo.model.edit",
        json!({"expected_revision":project.revision,"edit":{"edit":"edit_review","command":{
        "operation":"acknowledge","id":Uuid::new_v4(),"fingerprint":duplicate["fingerprint"],
        "justification":"Duas talhas idênticas no mesmo ponto."}}}),
    )
    .await;
    let report = call(&client, "prumo.review.inspect", json!({})).await;
    let confirmed = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["code"] == "duplicate_action")
        .unwrap()
        .clone();
    assert_eq!(
        confirmed["acknowledgement"]["actor"], "mcp-local",
        "autoria registrada"
    );
    assert_eq!(
        host.review_report().unwrap()["findings"],
        report["findings"]
    );
    client.cancel().await.unwrap();
}
