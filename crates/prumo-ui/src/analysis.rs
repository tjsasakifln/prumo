//! Painel "Análise linear" (PRU-021/022/023/024). Executa pelo serviço do
//! hospedeiro em segundo plano; mostra estado, equilíbrio, condicionamento,
//! diagnósticos, malha de cascas, pontos singulares, estudo de malha,
//! vínculos, diafragmas e condensação; ações transferidas e livro de
//! balanço de cargas (PRU-025).
use crate::UiAction;
use egui::{Color32, RichText};
use prumo_domain::Project;
use serde_json::Value;

/// Pedido emitido pelo painel: revisão exibida e formulação escolhida.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalysisRequest {
    pub expected_revision: u64,
    pub timoshenko: bool,
    pub justification: Option<String>,
    /// Nós internos de um subsistema a condensar (vazio: sem condensação).
    pub condensed_nodes: Vec<uuid::Uuid>,
    /// Tamanho-alvo da malha das superfícies (m); `None` = automático.
    pub mesh_size_m: Option<f64>,
    /// Refinamentos uniformes aninhados (0 a 3).
    pub refinement_level: u32,
    /// Verdadeiro: estudo de convergência com três malhas aninhadas.
    pub mesh_study: bool,
    /// Verdadeiro: barras de apoio ligadas à malha pela seção (PRU-024).
    pub section_connection: bool,
    /// Ações transferidas (contrato `LoadModelOptions` do serviço, PRU-025).
    pub loads: Value,
}

#[derive(Default)]
pub struct AnalysisPanel {
    pub running: bool,
    /// Relatório do serviço (`LinearAnalysisReport`) em JSON.
    pub report: Option<Value>,
    /// Falso quando o modelo mudou depois do cálculo.
    pub current: bool,
    pub timoshenko: bool,
    pub justification: String,
    /// Nomes dos nós a condensar, separados por vírgula.
    pub condensed: String,
    pub message: String,
    /// Texto do tamanho de malha (m); vazio = automático.
    pub mesh_size: String,
    pub refinement_level: u32,
    pub section_connection: bool,
    /// Último estudo de malha (`MeshStudyReport`) em JSON.
    pub study: Option<Value>,
    pub study_current: bool,
    /// Peso próprio automático pela densidade do material.
    pub self_weight: bool,
    /// Sobrecarga uniforme (kPa) nas lajes analíticas horizontais (normal
    /// paralela à gravidade); vazio = nenhuma.
    pub live_load: String,
    /// Ações a rastrear até os apoios, separadas por vírgula.
    pub trace: String,
    /// Lajes distribuídas por área tributária (nomes separados por vírgula).
    pub tributary: String,
    /// Ações adicionais no contrato `loads` do serviço (JSON): cargas de
    /// linha, pontuais, de parede e de área por região.
    pub extra_loads: String,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64()
}

impl AnalysisPanel {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project, actions: &mut Vec<UiAction>) {
        ui.collapsing("Análise linear", |ui| {
            ui.label("Análise estática linear de pórticos, treliças e cascas, num processo separado: caso 'acoes' (ações nodais) e casos das ações transferidas (peso próprio, sobrecarga, rastreios). Em qualificação: não dimensiona, não verifica normas e não libera emissão.");
            ui.horizontal(|ui| {
                ui.label("Formulação");
                ui.radio_value(&mut self.timoshenko, false, "Euler-Bernoulli");
                ui.radio_value(&mut self.timoshenko, true, "Timoshenko");
            });
            ui.horizontal(|ui| {
                let label = ui.label("Justificativa (opcional)");
                ui.text_edit_singleline(&mut self.justification)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Nós a condensar (nomes separados por vírgula, opcional)");
                ui.text_edit_singleline(&mut self.condensed)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Tamanho da malha das superfícies (m, vazio = automático)");
                ui.text_edit_singleline(&mut self.mesh_size)
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                ui.label("Refinamento uniforme");
                for level in 0..=3 {
                    ui.radio_value(&mut self.refinement_level, level, format!("nível {level}"));
                }
            });
            ui.checkbox(
                &mut self.section_connection,
                "Ligar barras de apoio às cascas pela seção (vínculos rígidos)",
            );
            ui.separator();
            ui.label("Ações transferidas pelos elementos analíticos (nunca direto aos apoios).");
            ui.checkbox(
                &mut self.self_weight,
                "Peso próprio automático (densidade do material do projeto, g = 9,80665 m/s²)",
            );
            ui.horizontal(|ui| {
                let label = ui.label("Sobrecarga nas lajes horizontais (kPa, vazio = nenhuma)");
                ui.text_edit_singleline(&mut self.live_load).labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Lajes por área tributária (nomes separados por vírgula)");
                ui.text_edit_singleline(&mut self.tributary).labelled_by(label.id);
            });
            ui.vertical(|ui| {
                let label = ui.label("Ações adicionais (JSON do contrato loads: line_loads, point_loads, wall_loads, area_loads com region)");
                ui.add(egui::TextEdit::multiline(&mut self.extra_loads).desired_rows(4))
                    .labelled_by(label.id);
            });
            ui.horizontal(|ui| {
                let label = ui.label("Rastrear ações (identificadores separados por vírgula)");
                ui.text_edit_singleline(&mut self.trace).labelled_by(label.id);
            });
            let loads = loads_request(
                project,
                self.self_weight,
                &self.live_load,
                &self.trace,
                &self.tributary,
                &self.extra_loads,
            );
            if let Err(message) = &loads {
                ui.colored_label(Color32::LIGHT_RED, message);
            }
            let size = self.mesh_size.trim().replace(',', ".");
            let mesh_size_m = if size.is_empty() {
                Ok(None)
            } else {
                match size.parse::<f64>() {
                    Ok(value) if value.is_finite() && value > 0.0 => Ok(Some(value)),
                    _ => Err(()),
                }
            };
            if mesh_size_m.is_err() {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "Tamanho de malha inválido: informe um número positivo em metros.",
                );
            }
            if !self.message.is_empty() {
                ui.colored_label(Color32::LIGHT_RED, &self.message);
            }
            if self.running {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Análise em execução em processo separado.");
                    if ui.button("Cancelar análise").clicked() {
                        actions.push(UiAction::CancelAnalysis);
                    }
                });
            } else if let (Ok(mesh_size_m), Ok(loads)) = (mesh_size_m, loads) {
                let justification = self.justification.trim();
                let request = |mesh_study, condensed_nodes: Vec<uuid::Uuid>| AnalysisRequest {
                    expected_revision: project.revision,
                    timoshenko: self.timoshenko,
                    justification: (!justification.is_empty()).then(|| justification.to_owned()),
                    mesh_size_m,
                    refinement_level: self.refinement_level,
                    mesh_study,
                    condensed_nodes,
                    section_connection: self.section_connection,
                    loads: loads.clone(),
                };
                let condensed = condensed_nodes(project, &self.condensed);
                let mut clicked = None;
                ui.horizontal(|ui| {
                    if ui.button("Executar análise linear").clicked() {
                        clicked = Some(false);
                    }
                    if ui.button("Estudo de malha").clicked() {
                        clicked = Some(true);
                    }
                });
                if let Some(mesh_study) = clicked {
                    match condensed {
                        Ok(condensed_nodes) => {
                            self.message.clear();
                            actions.push(UiAction::RunAnalysis(request(mesh_study, condensed_nodes)));
                        }
                        Err(message) => self.message = message,
                    }
                }
            }
            if let Some(study) = &self.study {
                show_study(ui, study, self.study_current);
            }
            let Some(report) = &self.report else {
                return;
            };
            let status = report["status"].as_str().unwrap_or("desconhecido");
            let solved = status == "solved";
            ui.colored_label(
                if solved { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED },
                match status {
                    "solved" => "Resolvido. Confira equilíbrio, condicionamento e diagnósticos.",
                    "refused_by_translation" => "Modelo recusado antes do cálculo. Veja os motivos abaixo.",
                    "singular_mechanism" => "Mecanismo: a matriz de rigidez é singular. Nenhum resultado foi aceito.",
                    "ill_conditioned" => "Sistema mal condicionado. Nenhum resultado foi aceito.",
                    "refused" => "O motor recusou a entrada. Veja os diagnósticos.",
                    "limit_exceeded" => "O modelo excede os limites do motor.",
                    "cancelled" => "Análise cancelada.",
                    _ => "Estado desconhecido.",
                },
            );
            if !self.current {
                ui.colored_label(
                    Color32::YELLOW,
                    "Resultado obsoleto: o modelo, o material, a seção, um apoio ou uma ação mudou depois do cálculo.",
                );
            }
            ui.label(format!(
                "Revisão {} | Snapshot {}",
                report["project_revision"],
                report["snapshot_sha256"].as_str().unwrap_or("")
            ));
            if let Some(note) = report["record_note"].as_str() {
                ui.small(note);
            }
            for warning in report["translation_warnings"].as_array().into_iter().flatten() {
                ui.colored_label(
                    Color32::YELLOW,
                    format!(
                        "Aviso {}: {}",
                        warning["code"].as_str().unwrap_or(""),
                        warning["message"].as_str().unwrap_or("")
                    ),
                );
            }
            for issue in report["translation_issues"].as_array().into_iter().flatten() {
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        issue["code"].as_str().unwrap_or(""),
                        issue["message"].as_str().unwrap_or("")
                    ))
                    .color(Color32::LIGHT_RED),
                );
            }
            let result = &report["result"];
            if result.is_null() {
                return;
            }
            ui.label(format!(
                "Motor: {} {} | Graus livres: {} | Condicionamento estimado: {}",
                result["engine"]["name"].as_str().unwrap_or(""),
                result["engine"]["version"].as_str().unwrap_or(""),
                result["dofs"]["free"],
                number(&result["condition_estimate"])
                    .map_or_else(|| "não calculado".into(), |value| format!("{value:.3e}"))
            ));
            let coupling = &result["coupling"];
            if coupling.is_object() {
                ui.label(format!(
                    "Vínculos: {} graus dependentes eliminados por transformação exata (sem penalidade).",
                    coupling["dependent_dofs"]
                ));
                for diaphragm in coupling["diaphragms"].as_array().into_iter().flatten() {
                    let point = |v: &Value| match (number(&v[0]), number(&v[1])) {
                        (Some(x), Some(y)) => format!("({x:.3}; {y:.3}) m"),
                        _ => "não disponível".into(),
                    };
                    let check = &diaphragm["in_plane_check"];
                    ui.label(format!(
                        "Diafragma {} ({}): centro geométrico {}, centro de massa {}, centro de rigidez {}, excentricidade {}. Critério de uso: {}",
                        diaphragm["id"].as_str().unwrap_or(""),
                        diaphragm["kind"].as_str().unwrap_or(""),
                        point(&diaphragm["geometric_centre_m"]),
                        point(&diaphragm["mass_centre_m"]),
                        point(&diaphragm["rigidity_centre_m"]),
                        point(&diaphragm["eccentricity_m"]),
                        if check.is_object() {
                            format!(
                                "razão de deformação no plano {:.3e} (X) e {:.3e} (Y), limite {}; {}",
                                number(&check["deformation_ratio_x"]).unwrap_or(f64::NAN),
                                number(&check["deformation_ratio_y"]).unwrap_or(f64::NAN),
                                check["max_deformation_ratio"],
                                if check["passed"] == true { "atendido" } else { "não atendido, veja os avisos" }
                            )
                        } else {
                            "não conferido".into()
                        }
                    ));
                    for distortion in diaphragm["in_plane_distortion"].as_array().into_iter().flatten() {
                        ui.label(format!(
                            "Diafragma {}, caso {}: distorção no plano {:.3} (afastamento {:.3e} m do melhor movimento rígido, deslocamento máx. {:.3e} m).",
                            diaphragm["id"].as_str().unwrap_or(""),
                            distortion["case"].as_str().unwrap_or(""),
                            number(&distortion["ratio"]).unwrap_or(f64::NAN),
                            number(&distortion["max_deviation_from_rigid_m"]).unwrap_or(f64::NAN),
                            number(&distortion["max_in_plane_displacement_m"]).unwrap_or(f64::NAN),
                        ));
                    }
                }
                for sub in coupling["substructures"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Subsistema {} condensado: {} equações internas, {} de contorno; internos recuperados.",
                        sub["id"].as_str().unwrap_or(""),
                        sub["internal_equations"],
                        sub["boundary"].as_array().map_or(0, Vec::len)
                    ));
                }
            }
            for case in result["cases"].as_array().into_iter().flatten() {
                if let Some(energy) = number(&case["strain_energy_j"]) {
                    ui.label(format!(
                        "Caso {}: energia de deformação {energy:.6e} J{}",
                        case["id"].as_str().unwrap_or(""),
                        number(&case["condensed_work_j"]).map_or_else(String::new, |w| format!(", trabalho no sistema condensado {w:.6e} J"))
                    ));
                }
                let equilibrium = &case["equilibrium"];
                ui.label(format!(
                    "Caso {}: erro relativo de forças {:.2e}, de momentos {:.2e} ({})",
                    case["id"].as_str().unwrap_or(""),
                    number(&equilibrium["relative_force_error"]).unwrap_or(f64::NAN),
                    number(&equilibrium["relative_moment_error"]).unwrap_or(f64::NAN),
                    if equilibrium["passed"] == true { "equilíbrio conferido" } else { "equilíbrio não conferido" }
                ));
                ui.collapsing(format!("Deslocamentos do caso {}", case["id"].as_str().unwrap_or("")), |ui| {
                    for item in case["displacements"].as_array().into_iter().flatten() {
                        let name = node_name(project, item["node"].as_str().unwrap_or(""));
                        let t = &item["translation_m"];
                        if t.is_array() {
                            ui.label(format!(
                                "{name}: ux {:.4e} m, uy {:.4e} m, uz {:.4e} m",
                                number(&t[0]).unwrap_or(f64::NAN),
                                number(&t[1]).unwrap_or(f64::NAN),
                                number(&t[2]).unwrap_or(f64::NAN)
                            ));
                        }
                    }
                });
                ui.collapsing(format!("Reações do caso {}", case["id"].as_str().unwrap_or("")), |ui| {
                    for item in case["reactions"].as_array().into_iter().flatten() {
                        let name = node_name(project, item["node"].as_str().unwrap_or(""));
                        let f = &item["force_n"];
                        ui.label(format!(
                            "{name}: Fx {:.4e} N, Fy {:.4e} N, Fz {:.4e} N",
                            number(&f[0]).unwrap_or(f64::NAN),
                            number(&f[1]).unwrap_or(f64::NAN),
                            number(&f[2]).unwrap_or(f64::NAN)
                        ));
                    }
                });
            }
            show_shells(ui, report, result);
            show_ledger(ui, project, &report["load_balance"], self.current);
            ui.collapsing("Diagnósticos do motor", |ui| {
                for diagnostic in result["diagnostics"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "[{}] {}: {}",
                        diagnostic["severity"].as_str().unwrap_or(""),
                        diagnostic["code"].as_str().unwrap_or(""),
                        diagnostic["message"].as_str().unwrap_or("")
                    ));
                }
            });
        });
    }
}

/// Monta o pedido de ações transferidas a partir dos controles do painel.
/// O JSON adicional usa o mesmo contrato do serviço (validado lá); as listas
/// são somadas às dos controles.
pub fn loads_request(
    project: &Project,
    self_weight: bool,
    live_load_kpa: &str,
    trace: &str,
    tributary: &str,
    extra_json: &str,
) -> Result<Value, String> {
    let mut loads = serde_json::Map::new();
    if !extra_json.trim().is_empty() {
        match serde_json::from_str::<Value>(extra_json) {
            Ok(Value::Object(map)) => loads = map,
            _ => return Err("Ações adicionais: informe um objeto JSON do contrato loads.".into()),
        }
    }
    let mut push = |key: &str, values: Vec<Value>| -> Result<(), String> {
        if values.is_empty() {
            return Ok(());
        }
        match loads
            .entry(key.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            Value::Array(list) => {
                list.extend(values);
                Ok(())
            }
            _ => Err(format!("Ações adicionais: '{key}' deve ser uma lista.")),
        }
    };
    let mut names = Vec::new();
    for name in tributary
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        let object = project
            .objects
            .iter()
            .find(|o| {
                o.name == name && prumo_domain::surfaces::metadata(o).ok().flatten().is_some()
            })
            .ok_or_else(|| format!("Laje tributária '{name}' não encontrada."))?;
        names.push(Value::String(object.id.to_string()));
    }
    push("tributary_surfaces", names)?;
    let text = live_load_kpa.trim().replace(',', ".");
    if !text.is_empty() {
        let kpa = text
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0 && *v <= 1.0e4)
            .ok_or("Sobrecarga inválida: informe kPa positivo.")?;
        let mut area = Vec::new();
        for object in &project.objects {
            let Ok(Some(record)) = prumo_domain::surfaces::metadata(object) else {
                continue;
            };
            // Só lajes horizontais: pressão vertical numa parede ficaria no
            // plano da casca (o serviço recusa).
            if record.surface.role != prumo_domain::model::PhysicalRole::AnalyticalSource
                || record.region.is_none()
                || record.surface.frame.normal()[2].abs() < 1.0 - 1.0e-9
            {
                continue;
            }
            area.push(serde_json::json!({
                "id": format!("sobrecarga_{}", area.len() + 1),
                "case_id": "sobrecarga",
                "origin": "sobrecarga uniforme",
                "surface_id": object.id,
                "pressure_pa": kpa * 1.0e3,
                "direction": [0.0, 0.0, -1.0],
            }));
        }
        if area.is_empty() {
            return Err("Não há laje analítica horizontal para receber a sobrecarga.".into());
        }
        push("area_loads", area)?;
    }
    let traced: Vec<Value> = trace
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| Value::String(t.to_owned()))
        .collect();
    push("trace", traced)?;
    if self_weight {
        if loads.contains_key("self_weight") {
            return Err("Peso próprio informado no controle e no JSON adicional.".into());
        }
        loads.insert("self_weight".into(), serde_json::json!({}));
    }
    Ok(Value::Object(loads))
}

fn component_name(ledger: &Value, id: &str) -> String {
    ledger["components"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["id"] == id)
        .and_then(|c| c["name"].as_str())
        .map_or_else(|| id.to_owned(), str::to_owned)
}

/// Livro de balanço: fechamento por caso, origem e pavimento; parcelas dos
/// apoios; caminho das ações rastreadas.
fn show_ledger(ui: &mut egui::Ui, project: &Project, ledger: &Value, current: bool) {
    if !ledger.is_object() {
        return;
    }
    ui.collapsing("Livro de balanço de cargas", |ui| {
        let status = ledger["status"].as_str().unwrap_or("");
        ui.colored_label(
            if status == "closed" { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED },
            match status {
                "closed" => "Balanço fechado em todos os casos com carga, pavimentos e componentes dentro da tolerância.",
                "not_closed" => "Balanço NÃO fechado: veja os casos marcados.",
                "no_load" => "Nenhum caso com carga: nada a fechar.",
                _ => "Sem resultado resolvido: nada foi fechado nem aprovado.",
            },
        );
        if !current {
            ui.colored_label(Color32::YELLOW, "Livro obsoleto: o modelo mudou depois do cálculo.");
        }
        ui.small(format!(
            "Tolerância relativa {:.0e}; momentos em relação a ({:.3}; {:.3}; {:.3}) m. Não libera dimensionamento.",
            number(&ledger["tolerance"]).unwrap_or(f64::NAN),
            number(&ledger["reference_m"][0]).unwrap_or(f64::NAN),
            number(&ledger["reference_m"][1]).unwrap_or(f64::NAN),
            number(&ledger["reference_m"][2]).unwrap_or(f64::NAN),
        ));
        for case in ledger["cases"].as_array().into_iter().flatten() {
            let id = case["case"].as_str().unwrap_or("");
            ui.label(format!(
                "Caso {id}: aplicado Fz {:.4e} N, reações Fz {:.4e} N, erro {:.2e} ({})",
                number(&case["applied_force_n"][2]).unwrap_or(f64::NAN),
                number(&case["reactions_force_n"][2]).unwrap_or(f64::NAN),
                number(&case["relative_error"]).unwrap_or(f64::NAN),
                match case["status"].as_str() {
                    Some("closed") => "fechado",
                    Some("no_load") => "sem carga",
                    _ => "não fechado",
                }
            ));
            ui.collapsing(format!("Detalhes do caso {id}"), |ui| {
                for origin in case["by_origin"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Origem {}: Fz {:.4e} N",
                        origin["origin"].as_str().unwrap_or(""),
                        number(&origin["force_n"][2]).unwrap_or(f64::NAN)
                    ));
                }
                for storey in case["storeys"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Pavimento {}: próprio Fz {:.4e} N, acumulado {:.4e} N, reações {:.4e} N, transmitido abaixo {:.4e} N, erro {:.2e}",
                        storey["name"].as_str().unwrap_or(""),
                        number(&storey["own_applied_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["applied_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["reactions_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["transmitted_below_force_n"][2]).unwrap_or(f64::NAN),
                        number(&storey["relative_error"]).unwrap_or(f64::NAN),
                    ));
                }
                for support in case["supports"].as_array().into_iter().flatten() {
                    ui.label(format!(
                        "Apoio {}: Fz {:.4e} N, parcela {:.2}%",
                        node_name(project, support["node"].as_str().unwrap_or("")),
                        number(&support["reaction_force_n"][2]).unwrap_or(f64::NAN),
                        100.0 * number(&support["share"]).unwrap_or(f64::NAN)
                    ));
                }
            });
        }
        for trace in ledger["traces"].as_array().into_iter().flatten() {
            let path: Vec<String> = trace["path"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|id| component_name(ledger, id))
                .collect();
            let supports: Vec<String> = trace["supports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|id| node_name(project, id))
                .collect();
            ui.label(format!(
                "Caminho de {}: {} -> apoios {} ({})",
                trace["load_id"].as_str().unwrap_or(""),
                path.join(" -> "),
                supports.join(", "),
                if trace["closed"] == true { "fechado" } else { "não fechado" }
            ));
        }
        ui.collapsing("Regras de distribuição", |ui| {
            for rule in ledger["rules"].as_array().into_iter().flatten() {
                ui.small(rule.as_str().unwrap_or(""));
            }
        });
    });
}

/// Resolve os nomes digitados para identidades de nós analíticos.
fn condensed_nodes(project: &Project, text: &str) -> Result<Vec<uuid::Uuid>, String> {
    let mut ids = Vec::new();
    for name in text.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let node = project
            .model
            .analytical_nodes
            .iter()
            .find(|node| node.name == name)
            .ok_or_else(|| format!("Nó '{name}' não encontrado para condensação."))?;
        ids.push(node.id);
    }
    Ok(ids)
}

/// Malha de cascas: qualidade, nós compartilhados, desenho e pontos singulares.
fn show_shells(ui: &mut egui::Ui, report: &Value, result: &Value) {
    let surfaces = report["surfaces"].as_array().cloned().unwrap_or_default();
    if surfaces.is_empty() {
        return;
    }
    ui.label(RichText::new("Malha de cascas").strong());
    ui.label("Picos em pontos singulares (cantos reentrantes, apoios, ligações e cargas pontuais) não são valores de dimensionamento.");
    for surface in &surfaces {
        ui.label(format!(
            "{}: {} cascas, {} nós, tamanho representativo {:.3} m, ângulos {:.1}° a {:.1}°, razão de aspecto máx. {:.2}, erro de área {:.1e}, {} nós compartilhados com o pórtico",
            surface["name"].as_str().unwrap_or(""),
            surface["elements"],
            surface["nodes"],
            number(&surface["representative_size_m"]).unwrap_or(f64::NAN),
            number(&surface["min_angle_deg"]).unwrap_or(f64::NAN),
            number(&surface["max_angle_deg"]).unwrap_or(f64::NAN),
            number(&surface["max_aspect_ratio"]).unwrap_or(f64::NAN),
            number(&surface["area_error"]).unwrap_or(f64::NAN),
            surface["shared_nodes"].as_array().map_or(0, Vec::len),
        ));
        for link in surface["section_links"].as_array().into_iter().flatten() {
            ui.label(format!(
                "Ligação pela seção ({}): {} nós da malha seguem o nó da barra por vínculos rígidos.",
                link["shape"].as_str().unwrap_or(""),
                link["linked_nodes"],
            ));
            for note in link["notes"].as_array().into_iter().flatten() {
                ui.label(format!("Aviso da ligação: {}", note.as_str().unwrap_or("")));
            }
        }
        draw_mesh(ui, surface);
    }
    let mesh = &result["shell_mesh"];
    if mesh.is_object() {
        ui.label(format!(
            "Formulação {}; giro no plano por penalidade α = {:.1e} (hipótese declarada); razão de empenamento máx. {:.2e}; t/√A máx. {:.3}",
            mesh["formulation"].as_str().unwrap_or(""),
            number(&mesh["drilling_factor"]).unwrap_or(f64::NAN),
            number(&mesh["max_warp_ratio"]).unwrap_or(f64::NAN),
            number(&mesh["max_thickness_to_span"]).unwrap_or(f64::NAN),
        ));
    }
    for case in result["cases"].as_array().into_iter().flatten() {
        for region in case["shell_regions"].as_array().into_iter().flatten() {
            let points = region["singular_points"].as_array().map_or(0, Vec::len);
            ui.label(format!(
                "Região {}: {} pontos singulares; momento máximo fora das zonas singulares {}; deslocamento máximo {:.3e} m{}. Picos liberados para dimensionamento: {}.",
                region["region"].as_str().unwrap_or(""),
                points,
                number(&region["peak_moment_regular_nm_per_m"])
                    .map_or_else(|| "indefinido".into(), |v| format!("{v:.3e} N·m/m")),
                number(&region["max_translation_m"]).unwrap_or(f64::NAN),
                if region["locking_suspected"] == true { "; suspeita de travamento por cisalhamento" } else { "" },
                if region["peaks_usable_for_design"] == true { "sim" } else { "não" }
            ));
            for point in region["singular_points"].as_array().into_iter().flatten() {
                ui.small(format!(
                    "Ponto singular {} ({}), raio {:.3} m",
                    point["kind"].as_str().unwrap_or(""),
                    point["node"].as_str().unwrap_or(""),
                    number(&point["radius_m"]).unwrap_or(f64::NAN)
                ));
            }
        }
    }
}

/// Desenha os quadriláteros da malha no plano local da superfície.
fn draw_mesh(ui: &mut egui::Ui, surface: &Value) {
    let quads: Vec<[[f64; 2]; 4]> = surface["outline_quads_local_m"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|quad| serde_json::from_value(quad.clone()).ok())
        .collect();
    if quads.is_empty() {
        return;
    }
    let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in quads.iter().flatten() {
        for k in 0..2 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    let span = (max[0] - min[0]).max(max[1] - min[1]).max(1e-9);
    let side = 220.0_f32;
    let (response, painter) = ui.allocate_painter(egui::vec2(side, side), egui::Sense::hover());
    let rect = response.rect;
    let to_screen = |p: [f64; 2]| {
        egui::pos2(
            rect.left() + ((p[0] - min[0]) / span) as f32 * side,
            rect.bottom() - ((p[1] - min[1]) / span) as f32 * side,
        )
    };
    let stroke = egui::Stroke::new(0.5, Color32::GRAY);
    for quad in &quads {
        let points: Vec<egui::Pos2> = quad.iter().map(|p| to_screen(*p)).collect();
        painter.add(egui::Shape::closed_line(points, stroke));
    }
}

/// Estudo de convergência: estado global e classificação de cada grandeza.
fn show_study(ui: &mut egui::Ui, study: &Value, current: bool) {
    ui.label(RichText::new("Estudo de malha").strong());
    let status = study["status"].as_str().unwrap_or("");
    ui.colored_label(
        if status == "converged" { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED },
        match status {
            "converged" => "Estudo de malha: grandezas regulares convergidas. Picos singulares continuam sem valor de dimensionamento.",
            "not_converged" => "Estudo de malha: há grandeza regular não convergida. Refine a malha ou revise o modelo.",
            "refused_by_translation" => "Estudo de malha recusado antes do cálculo. Veja os motivos.",
            _ => "Estudo de malha sem resultado aceito.",
        },
    );
    if !current {
        ui.colored_label(
            Color32::YELLOW,
            "Estudo obsoleto: o modelo mudou depois do estudo.",
        );
    }
    ui.small(study["criteria"].as_str().unwrap_or(""));
    for issue in study["translation_issues"].as_array().into_iter().flatten() {
        ui.label(
            RichText::new(format!(
                "{}: {}",
                issue["code"].as_str().unwrap_or(""),
                issue["message"].as_str().unwrap_or("")
            ))
            .color(Color32::LIGHT_RED),
        );
    }
    for level in study["levels"].as_array().into_iter().flatten() {
        ui.label(format!(
            "Nível {}: {} cascas, tamanho {:.3} m, estado {}",
            level["refinement_level"],
            level["shell_elements"],
            number(&level["representative_size_m"]).unwrap_or(f64::NAN),
            level["status"].as_str().unwrap_or("")
        ));
    }
    ui.collapsing("Grandezas do estudo de malha", |ui| {
        for quantity in study["quantities"].as_array().into_iter().flatten() {
            let a = &quantity["assessment"];
            let status = match a["status"].as_str().unwrap_or("") {
                "converged" => "convergida",
                "not_converged" => "não convergida",
                "singular" => "singular",
                other => other,
            };
            ui.label(format!(
                "{} {} [{}]: {}; ordem {}, GCI {}{}",
                quantity["quantity"].as_str().unwrap_or(""),
                quantity["region_id"].as_str().unwrap_or(""),
                quantity["unit"].as_str().unwrap_or(""),
                status,
                number(&a["observed_order"])
                    .map_or_else(|| "indefinida".into(), |v| format!("{v:.2}")),
                number(&a["gci_fine"])
                    .map_or_else(|| "indefinido".into(), |v| format!("{:.2} %", 100.0 * v)),
                if quantity["singular_region"] == true {
                    " (zona singular)"
                } else {
                    ""
                }
            ));
        }
    });
}

fn node_name(project: &Project, id: &str) -> String {
    project
        .model
        .analytical_nodes
        .iter()
        .find(|node| node.id.to_string() == id)
        .map_or_else(|| id.to_owned(), |node| node.name.clone())
}
