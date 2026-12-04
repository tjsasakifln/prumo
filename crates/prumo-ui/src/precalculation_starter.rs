//! Modelos de partida e decisões sobre suas pendências. Usa os mesmos comandos do MCP.
use egui::Color32;
use prumo_domain::Project;
use prumo_domain::catalogue::{CatalogPayload, project_catalogue};
use prumo_domain::precalculation::{self, PrecalculationEdit};
use prumo_domain::starter::{StarterInput, StarterKind, pending_items};
use std::collections::BTreeMap;
use uuid::Uuid;

pub struct StarterForm {
    kind: StarterKind,
    name: String,
    material: Option<Uuid>,
    column_section: Option<Uuid>,
    beam_section: Option<Uuid>,
    bays_x: String,
    bays_y: String,
    heights: String,
    slab_thickness: String,
    ridge_rise: String,
    justifications: BTreeMap<(Uuid, String), String>,
}

impl Default for StarterForm {
    fn default() -> Self {
        // Campos vazios: o modelo de partida não sugere dimensões.
        Self {
            kind: StarterKind::House,
            name: "Modelo de partida".into(),
            material: None,
            column_section: None,
            beam_section: None,
            bays_x: String::new(),
            bays_y: String::new(),
            heights: String::new(),
            slab_thickness: String::new(),
            ridge_rise: String::new(),
            justifications: BTreeMap::new(),
        }
    }
}

/// Lista de medidas separadas por ponto e vírgula, cada uma com unidade.
pub fn split_lengths(text: &str) -> Vec<String> {
    text.split(';')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn optional(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

impl StarterForm {
    pub fn input(&self) -> Option<StarterInput> {
        Some(StarterInput {
            kind: self.kind,
            name: self.name.trim().to_owned(),
            material_id: self.material?,
            column_section_id: self.column_section?,
            beam_section_id: self.beam_section?,
            bays_x: split_lengths(&self.bays_x),
            bays_y: split_lengths(&self.bays_y),
            storey_heights: split_lengths(&self.heights),
            slab_thickness: optional(&self.slab_thickness),
            ridge_rise: optional(&self.ridge_rise),
        })
    }

    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project) -> Option<PrecalculationEdit> {
        let mut command = None;
        ui.heading("Modelo de partida");
        ui.label("Organiza eixos, níveis e peças a partir das medidas que você informar. Não define ações, fundações, estabilidade nem verifica seções: esses itens ficam como pendências na conferência.");
        ui.horizontal(|ui| {
            for (kind, label) in [
                (StarterKind::House, "Casa"),
                (StarterKind::Building, "Edifício"),
                (StarterKind::Shed, "Galpão"),
            ] {
                ui.selectable_value(&mut self.kind, kind, label);
            }
        });
        let label = ui.label("Nome");
        ui.text_edit_singleline(&mut self.name)
            .labelled_by(label.id);
        egui::ComboBox::from_label("Material das peças")
            .selected_text(
                self.material
                    .and_then(|id| project.model.materials.iter().find(|m| m.id == id))
                    .map_or("Selecione o material", |m| m.name.as_str()),
            )
            .show_ui(ui, |ui| {
                for m in &project.model.materials {
                    ui.selectable_value(&mut self.material, Some(m.id), &m.name);
                }
            });
        if let Ok(catalogue) = project_catalogue(project) {
            let sections: Vec<_> = catalogue
                .entries
                .values()
                .filter_map(|versions| versions.last())
                .filter(|v| matches!(v.entry.payload, CatalogPayload::Section { .. }))
                .map(|v| (v.entry.id, v.entry.name.clone()))
                .collect();
            for (label, slot) in [
                ("Seção dos pilares", &mut self.column_section),
                ("Seção das vigas", &mut self.beam_section),
            ] {
                egui::ComboBox::from_label(label)
                    .selected_text(
                        slot.and_then(|id| sections.iter().find(|s| s.0 == id))
                            .map_or("Selecione a seção", |s| s.1.as_str()),
                    )
                    .show_ui(ui, |ui| {
                        for (id, name) in &sections {
                            ui.selectable_value(slot, Some(*id), name);
                        }
                    });
            }
        }
        ui.label("Medidas com unidade (m, cm ou mm), separadas por ponto e vírgula. Exemplo de formato: 4 m; 350 cm.");
        for (label, text) in [
            ("Vãos em X", &mut self.bays_x),
            ("Vãos em Y (no galpão, entre pórticos)", &mut self.bays_y),
            (
                "Altura de cada pavimento (no galpão, do beiral)",
                &mut self.heights,
            ),
        ] {
            let label = ui.label(label);
            ui.text_edit_singleline(text).labelled_by(label.id);
        }
        if self.kind == StarterKind::Shed {
            let label = ui.label("Elevação da cumeeira sobre o beiral");
            ui.text_edit_singleline(&mut self.ridge_rise)
                .labelled_by(label.id);
        } else {
            let label = ui.label("Espessura das lajes");
            ui.text_edit_singleline(&mut self.slab_thickness)
                .labelled_by(label.id);
        }
        ui.label("Pendências que este modelo vai registrar:");
        for item in pending_items(self.kind) {
            ui.label(format!("• {}", item.description));
        }
        let mut input = self.input();
        if let Some(input) = &mut input {
            if self.kind == StarterKind::Shed {
                input.slab_thickness = None;
            } else {
                input.ridge_rise = None;
            }
        }
        if ui
            .add_enabled(
                input.is_some(),
                egui::Button::new("Conferir modelo de partida"),
            )
            .clicked()
            && let Some(input) = input
        {
            command = Some(PrecalculationEdit::ApplyStarterTemplate {
                id: Uuid::new_v4(),
                input,
            });
        }
        if let Ok(state) = precalculation::state(project) {
            for starter in &state.starters {
                ui.separator();
                ui.strong(format!("{} ({})", starter.input.name, starter.id));
                for decision in &starter.decisions {
                    ui.label(format!(
                        "Decidido na revisão {} por {}: {} — {}",
                        decision.revision, decision.actor, decision.code, decision.justification
                    ));
                }
                for item in starter.open_pending() {
                    ui.colored_label(Color32::from_rgb(255, 127, 127), &item.description);
                    let key = (starter.id, item.code.clone());
                    let text = self.justifications.entry(key).or_default();
                    let label = ui.label("Justificativa da decisão");
                    ui.text_edit_singleline(text).labelled_by(label.id);
                    if ui
                        .add_enabled(
                            !text.trim().is_empty(),
                            egui::Button::new("Conferir registro da decisão"),
                        )
                        .clicked()
                    {
                        command = Some(PrecalculationEdit::DecideStarterPending {
                            starter_id: starter.id,
                            code: item.code.clone(),
                            justification: text.trim().to_owned(),
                        });
                    }
                }
            }
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_does_not_invent_dimensions_or_choices() {
        let form = StarterForm::default();
        assert!(
            form.input().is_none(),
            "sem material e seções não há comando"
        );
        assert!(form.bays_x.is_empty() && form.heights.is_empty());
        assert_eq!(
            split_lengths(" 4 m; 350 cm ;; "),
            vec!["4 m".to_owned(), "350 cm".to_owned()]
        );
    }
}
