//! Painel "Bases de cálculo" (PRU-030 a PRU-045): ações, combinações, etapas
//! construtivas, vento, sismo, concretos e verificações. O cadastro usa o comando `edit_design_basis` e
//! as análises o pedido de `prumo.design.run`; o hospedeiro executa o mesmo
//! serviço do MCP e da CLI.
use crate::UiAction;
use egui::{Color32, RichText};
use prumo_domain::checks::CheckKind;
use prumo_domain::design_basis::{self, ActionStatus, DesignBasis, DesignBasisEdit};
use prumo_domain::model::ModelEdit;
use prumo_domain::{Command, Project};
use serde_json::{Value, json};
pub use uuid::Uuid;

#[derive(Clone, Debug, PartialEq)]
pub struct DesignRunRequest {
    pub expected_revision: u64,
    /// `DesignRequest` em JSON; o hospedeiro decodifica e o serviço confere.
    pub request: Value,
}

pub struct DesignPanel {
    pub running: bool,
    /// Último relatório (`DesignReport`) em JSON.
    pub report: Option<Value>,
    pub current: bool,
    /// Prévia de vento (`WindPreview`) em JSON.
    pub wind: Option<Value>,
    pub command: String,
    pub request: String,
    pub message: String,
}

pub const REQUEST_TEMPLATE: &str = r#"{"combinations": {"enumeration": "full"}}"#;

impl Default for DesignPanel {
    fn default() -> Self {
        Self {
            running: false,
            report: None,
            current: false,
            wind: None,
            command: String::new(),
            request: REQUEST_TEMPLATE.into(),
            message: String::new(),
        }
    }
}

fn name(value: &design_basis::ActionCategory) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn category_text(category: &str) -> &str {
    match category {
        "self_weight" => "peso próprio",
        "permanent_finish" => "revestimento",
        "partition" => "parede",
        "permanent_equipment" => "equipamento fixo",
        "occupancy" => "uso e ocupação",
        "storage" => "armazenamento",
        "variable_equipment" => "equipamento móvel",
        "temperature" => "temperatura",
        "shrinkage" => "retração imposta",
        "settlement" => "recalque",
        "liquid" => "líquido",
        "soil" => "solo",
        "erection" => "montagem",
        "wind" => "vento",
        "seismic" => "sismo",
        "exceptional" => "excepcional",
        other => other,
    }
}

fn check_text(kind: &CheckKind) -> &'static str {
    match kind {
        CheckKind::Stability(_) => "estabilidade global",
        CheckKind::Deflection(_) => "deslocamentos",
        CheckKind::Vibration(_) => "vibração",
        CheckKind::Fatigue(_) => "fadiga",
        CheckKind::Fire(_) => "incêndio",
        CheckKind::SupportLoss(_) => "perda de suporte",
        CheckKind::ConcreteSection(_) => "seção de concreto isolada",
        CheckKind::ConcreteBeam(_) => "viga de concreto",
        CheckKind::ConcreteColumn(_) => "pilar de concreto",
        CheckKind::ConcreteSlab(_) => "laje de concreto",
        CheckKind::Punching(_) => "punção",
        CheckKind::Cracking(_) => "fissuração e tensões em serviço",
        CheckKind::Wall(_) => "parede de concreto",
        CheckKind::StrutTie(_) => "bielas e tirantes",
        CheckKind::BeamDetailing(_) => "detalhamento de viga",
        CheckKind::ColumnDetailing(_) => "detalhamento de pilar",
        CheckKind::SurfaceDetailing(_) => "detalhamento de lajes, paredes e escadas",
    }
}

/// Modelos de comando sem nenhum valor normativo: campos a preencher.
fn templates() -> [(&'static str, Value); 2] {
    let coefficient = json!({"value":0.0,"reference":{"norm":"","edition":"","item":"","condition":"","informed_by":""}});
    [
        (
            "Modelo de ação",
            json!({"operation":"put_action","id":Uuid::new_v4(),"action":{
                "name":"Uso","category":"occupancy","variability":"variable","duration":"medium",
                "origin":{"source":"","justification":""},"status":{"suggested":{}},"loads":[]}}),
        ),
        (
            "Modelo de regra",
            json!({"operation":"put_rule","id":Uuid::new_v4(),"rule":{
                "name":"Última normal","kind":"ultimate_normal","permanent_grouping":"together",
                "permanent":[{"category":"self_weight","unfavourable":coefficient,"favourable":coefficient}],
                "variable":[{"category":"occupancy","leading":[coefficient],"companion":[coefficient,coefficient]}]}}),
        ),
    ]
}

impl DesignPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Bases de cálculo", |ui| {
            ui.label("Ações, combinações, etapas construtivas, vento, sismo, concretos e verificações. O Prumo não fornece coeficientes normativos: cada valor traz norma, edição, item, condição e quem informou. Em qualificação: as verificações não aprovam o projeto e não liberam emissão.");
            match design_basis::state(project) {
                Ok(state) => self.show_basis(ui, project, &state, actions),
                Err(error) => {
                    ui.colored_label(Color32::LIGHT_RED, error.to_string());
                }
            }
            self.edit(ui, project, actions);
            self.run(ui, project, actions);
            if let Some(report) = &self.report {
                show_report(ui, report, self.current);
            }
        });
    }

    fn show_basis(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        state: &DesignBasis,
        actions: &mut Vec<UiAction>,
    ) {
        let mut remove = |ui: &mut egui::Ui, id: Uuid, label: &str| {
            if ui
                .small_button("Retirar")
                .on_hover_text(format!("Retirar {label}"))
                .clicked()
            {
                actions.push(UiAction::command(Command::EditModel {
                    expected_revision: project.revision,
                    edit: ModelEdit::EditDesignBasis {
                        command: DesignBasisEdit::Remove { id },
                    },
                }));
            }
        };
        for a in &state.actions {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "Ação {}: {}, {} carga(s), fonte: {}",
                    a.spec.name,
                    category_text(&name(&a.spec.category)),
                    a.spec.loads.len(),
                    a.spec.origin.source
                ));
                match &a.spec.status {
                    ActionStatus::Suggested {} => {
                        ui.colored_label(Color32::YELLOW, "sugestão, não confirmada");
                    }
                    ActionStatus::Confirmed { responsible } => {
                        ui.label(format!("confirmada por {responsible}"));
                    }
                }
                remove(ui, a.id, &a.spec.name);
            });
        }
        for (id, label) in state
            .groups
            .iter()
            .map(|g| {
                (
                    g.id,
                    format!("Grupo {} ({} ações)", g.spec.name, g.spec.action_ids.len()),
                )
            })
            .chain(
                state
                    .rules
                    .iter()
                    .map(|r| (r.id, format!("Regra {}", r.spec.name))),
            )
            .chain(
                state
                    .laws
                    .iter()
                    .map(|l| (l.id, format!("Lei no tempo {}", l.spec.id))),
            )
            .chain(state.stage_plans.iter().map(|p| {
                (
                    p.id,
                    format!(
                        "Etapas {}: {}",
                        p.spec.name,
                        p.spec
                            .stages
                            .iter()
                            .map(|s| s.name.as_str())
                            .collect::<Vec<_>>()
                            .join(" → ")
                    ),
                )
            }))
            .chain(
                state
                    .seismics
                    .iter()
                    .map(|s| (s.id, format!("Sismo {}", s.spec.name))),
            )
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(&label);
                remove(ui, id, &label);
            });
        }
        for x in &state.concretes {
            let s = x.spec.concrete.strengths();
            let d = &x.spec.durability;
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "Concreto {}: fck {:.1} MPa, fcm {:.1} MPa, fcd {:.1} MPa | {} {}, emendas: {}",
                    x.spec.name,
                    s.characteristic_pa / 1e6,
                    s.mean_pa / 1e6,
                    s.design_pa / 1e6,
                    x.spec.code.norm,
                    x.spec.code.edition,
                    x.spec.code.amendments
                ));
                remove(ui, x.id, &x.spec.name);
            });
            // Classe e cobrimento sempre à vista, para revisão.
            ui.small(format!(
                "Classe ambiental {} ({}), cobrimento nominal {:.0} mm, vida útil de {} anos",
                d.environment_class,
                d.class_origin.source,
                d.nominal_cover_m.value * 1e3,
                d.design_life_years
            ));
        }
        for x in &state.checks {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "Verificação {}: {}",
                    x.spec.name,
                    check_text(&x.spec.kind)
                ));
                remove(ui, x.id, &x.spec.name);
            });
        }
        let mut preview = None;
        for w in &state.winds {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Vento {}", w.spec.name));
                if ui.button("Ver pressões").clicked() {
                    preview = Some(w.id);
                }
                remove(ui, w.id, &w.spec.name);
            });
            // A hipótese de abertura fica visível antes de qualquer cálculo.
            for i in &w.spec.internal {
                ui.small(format!(
                    "Pressão interna {}: {}{}",
                    i.id,
                    i.permeability,
                    i.dominant_opening
                        .as_ref()
                        .map_or_else(String::new, |o| format!(
                            " | abertura dominante: {} ({} m²)",
                            o.description, o.area_m2
                        ))
                ));
            }
        }
        if let Some(id) = preview {
            actions.push(UiAction::PreviewWind(id));
        }
        match design_basis::review(project) {
            Ok(issues) if issues.is_empty() => {
                ui.colored_label(Color32::LIGHT_GREEN, "Ações completas para análise.");
            }
            Ok(issues) => {
                for issue in issues {
                    ui.colored_label(
                        Color32::YELLOW,
                        format!("{}: {}", issue.code, issue.message),
                    );
                }
            }
            Err(error) => {
                ui.colored_label(Color32::LIGHT_RED, error.to_string());
            }
        }
        if let Some(wind) = &self.wind {
            show_wind(ui, wind);
        }
    }

    fn edit(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.horizontal(|ui| {
            for (label, value) in templates() {
                if ui.button(label).clicked() {
                    self.command = serde_json::to_string_pretty(&value).unwrap_or_default();
                }
            }
        });
        let label = ui.label("Cadastro (comando edit_design_basis em JSON):");
        ui.add(
            egui::TextEdit::multiline(&mut self.command)
                .desired_rows(4)
                .code_editor(),
        )
        .labelled_by(label.id);
        if ui.button("Aplicar às bases de cálculo").clicked() {
            match serde_json::from_str::<Value>(&self.command)
                .and_then(serde_json::from_value::<DesignBasisEdit>)
            {
                Ok(command) => {
                    self.message.clear();
                    actions.push(UiAction::command(Command::EditModel {
                        expected_revision: project.revision,
                        edit: ModelEdit::EditDesignBasis { command },
                    }));
                }
                Err(error) => self.message = format!("Comando inválido: {error}"),
            }
        }
    }

    fn run(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        let label = ui.label(
            "Análise (combinations, stages, gust, tunnel, seismic ou checks, no JSON de prumo.design.run):",
        );
        ui.add(
            egui::TextEdit::multiline(&mut self.request)
                .desired_rows(3)
                .code_editor(),
        )
        .labelled_by(label.id);
        if !self.message.is_empty() {
            ui.colored_label(Color32::LIGHT_RED, &self.message);
        }
        if self.running {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Análise das bases em execução em processo separado.");
                if ui.button("Cancelar análise").clicked() {
                    actions.push(UiAction::CancelAnalysis);
                }
            });
        } else if ui.button("Executar análise das bases").clicked() {
            match serde_json::from_str::<Value>(&self.request) {
                Ok(request) if request.is_object() => {
                    self.message.clear();
                    actions.push(UiAction::RunDesign(DesignRunRequest {
                        expected_revision: project.revision,
                        request,
                    }));
                }
                _ => self.message = "Pedido inválido: informe um objeto JSON.".into(),
            }
        }
    }
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}
fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(f64::NAN)
}
fn vector(value: &Value) -> String {
    items(value)
        .map(|v| format!("{:.4e}", number(v)))
        .collect::<Vec<_>>()
        .join("; ")
}

fn show_wind(ui: &mut egui::Ui, preview: &Value) {
    ui.collapsing(
        format!("Pressões do vento {}", text(&preview["name"])),
        |ui| {
            if let Some(issue) = preview["static_method_issue"].as_str() {
                ui.colored_label(Color32::YELLOW, issue);
            }
            for case in items(&preview["cases"]) {
                ui.label(format!(
                    "Direção {} | interna {} ({}): força ({}) N, momento na origem ({}) N·m",
                    text(&case["direction"]),
                    text(&case["internal"]),
                    text(&case["permeability"]),
                    vector(&case["resultant"]["force_n"]),
                    vector(&case["resultant"]["moment_nm"]),
                ));
                for patch in items(&case["patches"]).take(50) {
                    ui.small(format!(
                    "Zona {} | {:.2} m² | V = {:.2} m/s | q = {:.1} Pa | pressão líquida {:.1} Pa",
                    text(&patch["zone"]),
                    number(&patch["area_m2"]),
                    number(&patch["speed_m_per_s"]),
                    number(&patch["dynamic_pressure_pa"]),
                    number(&patch["net_pressure_pa"]),
                ));
                }
            }
        },
    );
}

fn show_report(ui: &mut egui::Ui, report: &Value, current: bool) {
    let status = text(&report["status"]);
    let solved = status == "solved";
    ui.colored_label(
        if solved {
            Color32::LIGHT_GREEN
        } else {
            Color32::LIGHT_RED
        },
        if solved {
            "Análise das bases concluída. Confira hipóteses, coeficientes e limites."
        } else {
            "Análise das bases sem resultado. Veja os motivos abaixo."
        },
    );
    if solved && !current {
        ui.colored_label(
            Color32::YELLOW,
            "Resultado obsoleto: o modelo ou as bases de cálculo mudaram depois da análise.",
        );
    }
    for issue in items(&report["issues"]) {
        ui.label(
            RichText::new(format!(
                "{}: {}",
                text(&issue["code"]),
                text(&issue["message"])
            ))
            .color(Color32::LIGHT_RED),
        );
    }
    let outcome = &report["outcome"];
    show_combinations(ui, &outcome["combinations"]);
    show_stages(ui, &outcome["stages"]);
    show_gust(ui, &outcome["gust"]);
    show_tunnel(ui, &outcome["tunnel"]);
    show_seismic(ui, &outcome["seismic"]);
    show_checks(ui, &outcome["checks"]);
}

fn show_checks(ui: &mut egui::Ui, outcome: &Value) {
    use crate::results::{state_color, state_text};
    for c in items(&outcome["checks"]) {
        ui.colored_label(
            state_color(&c["state"]),
            format!(
                "{}: {} ({} comparações)",
                text(&c["name"]),
                state_text(&c["state"]),
                c["compared"]
            ),
        );
        ui.collapsing(format!("Verificações de {}", text(&c["name"])), |ui| {
            for v in items(&c["verifications"]) {
                let mut line = format!("{} | {}", text(&v["name"]), state_text(&v["state"]));
                for (label, key) in [("elemento", "element"), ("combinação", "combination")] {
                    if !text(&v[key]).is_empty() {
                        line += &format!(" | {label} {}", text(&v[key]));
                    }
                }
                if let (Some(d), Some(l)) = (v["demand"].as_f64(), v["limit"].as_f64()) {
                    line += &format!(" | {d:.4e} contra {l:.4e} {}", text(&v["unit"]));
                }
                if let Some(u) = v["utilisation"].as_f64() {
                    line += &format!(" | aproveitamento {:.1} %", 100.0 * u);
                }
                ui.colored_label(state_color(&v["state"]), line);
                let r = &v["reference"];
                if r.is_object() {
                    ui.small(format!(
                        "{} | {} {}, {}",
                        text(&v["method"]),
                        text(&r["norm"]),
                        text(&r["edition"]),
                        text(&r["item"])
                    ));
                }
                if let Some(note) = v["note"].as_str() {
                    ui.small(note);
                }
            }
            for a in items(&c["detail"]["concrete"]["alternatives"]).filter(|a| a["satisfies"] == true) {
                ui.small(format!(
                    "{}, face {}: {} barras de {:.1} mm em {} camada(s), {:.2} cm², d = {:.1} cm, aproveitamento {:.1} %{}",
                    text(&a["stretch"]),
                    text(&a["face"]),
                    a["count"],
                    number(&a["diameter_m"]) * 1e3,
                    a["layers"],
                    number(&a["area_m2"]) * 1e4,
                    number(&a["effective_depth_m"]) * 1e2,
                    number(&a["utilisation"]) * 100.0,
                    if a["lightest"] == true { " (menor área)" } else { "" }
                ));
            }
            hypotheses(ui, c);
        });
    }
    if let Some(c) = outcome["conclusion"].as_str() {
        ui.colored_label(Color32::YELLOW, c);
    }
}

const COMPONENTS: [&str; 6] = ["N", "Vy", "Vz", "T", "My", "Mz"];

fn show_combinations(ui: &mut egui::Ui, outcome: &Value) {
    for rule in items(&outcome["rules"]) {
        let title = text(&rule["rule"]["name"]);
        ui.label(format!(
            "Regra {title}: {} combinações ({}) de {:.0} possíveis",
            items(&rule["combinations"]).count(),
            if rule["enumeration"] == "full" {
                "enumeração completa"
            } else {
                "só as governantes"
            },
            number(&rule["possible"]),
        ));
        ui.collapsing(format!("Lista de combinações de {title}"), |ui| {
            for (c, e) in items(&rule["combinations"]).zip(items(&rule["expressions"])) {
                ui.label(format!("{}: {}", text(&c["id"]), text(e)));
            }
        });
        ui.collapsing(format!("Coeficientes de {title}"), |ui| {
            let mut line = |c: &Value, what: &str| {
                let r = &c["reference"];
                ui.small(format!(
                    "{what}: {} | {} {}, {} | {} | informado por {}",
                    c["value"],
                    text(&r["norm"]),
                    text(&r["edition"]),
                    text(&r["item"]),
                    text(&r["condition"]),
                    text(&r["informed_by"]),
                ));
            };
            for p in items(&rule["rule"]["permanent"]) {
                let category = category_text(text(&p["category"]));
                line(&p["unfavourable"], &format!("{category}, desfavorável"));
                line(&p["favourable"], &format!("{category}, favorável"));
            }
            for v in items(&rule["rule"]["variable"]) {
                let category = category_text(text(&v["category"]));
                for c in items(&v["leading"]) {
                    line(c, &format!("{category}, principal"));
                }
                for c in items(&v["companion"]) {
                    line(c, &format!("{category}, acompanhante"));
                }
            }
            for x in items(&rule["rule"]["exceptional"]) {
                line(
                    &x["factor"],
                    &format!("{}, excepcional", category_text(text(&x["category"]))),
                );
            }
        });
        ui.collapsing(format!("Envelope das barras de {title}"), |ui| {
            ui.small("Cada extremo mostra a combinação governante e os seis esforços que ocorrem juntos nela.");
            for m in items(&rule["members"]).take(100) {
                for (side, name) in [("maximum", "máximo"), ("minimum", "mínimo")] {
                    for (k, component) in COMPONENTS.iter().enumerate() {
                        let g = &m[side][k];
                        if number(&g["value"]) == 0.0 {
                            continue;
                        }
                        ui.small(format!(
                            "Barra {} | {component} {name} {:.5e} em x = {:.3} m, {} | juntos: ({})",
                            text(&m["member"]),
                            number(&g["value"]),
                            number(&g["x_m"]),
                            text(&g["combination"]),
                            vector(&g["concurrent"]),
                        ));
                    }
                }
            }
        });
    }
}

fn show_stages(ui: &mut egui::Ui, outcome: &Value) {
    if !outcome.is_object() {
        return;
    }
    for s in items(&outcome["states"]) {
        let largest = items(&s["displacements"])
            .filter_map(|d| {
                let t: f64 = items(&d["translation_m"]).map(|v| number(v).powi(2)).sum();
                Some((t.sqrt(), d["node"].as_str()?))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        ui.label(format!(
            "Etapa {} ({}) em {:.2} dias: {} barras ativas{}",
            text(&s["stage"]),
            if s["end_of_interval"] == true {
                "fim do intervalo"
            } else {
                "após os eventos"
            },
            number(&s["time_days"]),
            s["active_members"],
            largest.map_or_else(String::new, |(v, n)| format!(
                ", maior deslocamento {v:.4e} m no nó {n}"
            )),
        ));
    }
    let instant = &outcome["instant"];
    ui.collapsing("Comparação com o modelo instantâneo", |ui| {
        ui.label(format!(
            "Maior diferença: {:.4e} N (barra {}) e {:.4e} N·m (barra {})",
            number(&instant["largest_force_difference_n"]),
            text(&instant["force_member"]),
            number(&instant["largest_moment_difference_nm"]),
            text(&instant["moment_member"]),
        ));
        for reason in items(&instant["reasons"]) {
            ui.small(text(reason));
        }
    });
}

fn show_gust(ui: &mut egui::Ui, outcome: &Value) {
    if !outcome.is_object() {
        return;
    }
    ui.label(format!(
        "Resistência: deslocamento de pico por nível ({}) m, fator de rajada {:.3}",
        vector(&outcome["strength"]["peak_displacement_m"]),
        number(&outcome["strength"]["gust_factor"]),
    ));
    ui.label(format!(
        "Conforto: aceleração de pico por nível ({}) m/s²{}",
        vector(&outcome["comfort"]["peak_acceleration_m_per_s2"]),
        limit(&outcome["comfort"]),
    ));
    hypotheses(ui, outcome);
}

fn limit(comfort: &Value) -> String {
    match (
        comfort["limit_m_per_s2"].as_f64(),
        comfort["within_limit"].as_bool(),
    ) {
        (Some(v), Some(ok)) => format!(
            ", {} do limite declarado de {v} m/s²",
            if ok { "dentro" } else { "acima" }
        ),
        _ => ", sem limite declarado".into(),
    }
}

fn show_tunnel(ui: &mut egui::Ui, outcome: &Value) {
    if !outcome.is_object() {
        return;
    }
    let h = &outcome["header"];
    ui.label(format!(
        "Túnel: {} ({}, {}, {}), direção {}°, passo real {:.4} s, duração {:.1} s",
        text(&h["report"]),
        text(&h["laboratory"]),
        text(&h["author"]),
        text(&h["date"]),
        text(&h["wind_direction_deg"]),
        number(&outcome["full_scale_step_s"]),
        number(&outcome["duration_s"]),
    ));
    ui.label(format!(
        "Resistência: força média na base ({}) N, de pico ({}) N",
        vector(&outcome["strength"]["mean_base_force_n"]),
        vector(&outcome["strength"]["peak_base_force_n"]),
    ));
    ui.label(format!(
        "Conforto: aceleração de pico {:.4e} m/s²{}",
        number(&outcome["comfort"]["peak_acceleration_m_per_s2"]),
        limit(&outcome["comfort"]),
    ));
    hypotheses(ui, outcome);
}

fn show_seismic(ui: &mut egui::Ui, outcome: &Value) {
    if !outcome.is_object() {
        return;
    }
    ui.label(format!(
        "Categoria {}: {}",
        text(&outcome["category"]),
        text(&outcome["method"]["reason"])
    ));
    for d in items(&outcome["directions"]) {
        ui.label(format!(
            "Direção {}: modo {}, T = {:.4} s, força estática na base {:.4e} N",
            text(&d["direction"]),
            d["mode"],
            number(&d["period_s"]),
            number(&d["static_forces"]["base_shear_n"]),
        ));
        for s in items(&d["storeys"]) {
            ui.small(format!(
                "{}: deslocamento relativo {:.4e} m ({:.5} da altura, {} do limite)",
                text(&s["storey"]),
                number(&s["design_drift_m"]),
                number(&s["drift_ratio"]),
                if s["drift_within_limit"] == true {
                    "dentro"
                } else {
                    "acima"
                },
            ));
        }
    }
    for i in items(&outcome["irregularities"]) {
        ui.colored_label(
            Color32::YELLOW,
            format!(
                "Irregularidade {} em {}: {:.3} (limite {:.3})",
                text(&i["kind"]),
                text(&i["storey"]),
                number(&i["value"]),
                number(&i["limit"]),
            ),
        );
    }
    for s in items(&outcome["spectral"]) {
        ui.label(format!(
            "Espectral {}: força na base {:.4e} N, multiplicada por {:.3}",
            text(&s["direction"]),
            number(&s["base_force_n"]),
            number(&s["scale"]),
        ));
    }
    for p in items(&outcome["pending_requirements"]) {
        ui.colored_label(
            Color32::YELLOW,
            format!("Pendente, bloqueia a emissão: {}", text(p)),
        );
    }
    hypotheses(ui, outcome);
}

fn hypotheses(ui: &mut egui::Ui, outcome: &Value) {
    for h in items(&outcome["hypotheses"]) {
        ui.small(text(h));
    }
}
