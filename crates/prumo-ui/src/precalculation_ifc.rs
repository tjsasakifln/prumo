//! Importação direta de IFC e resumo da leitura. Usa o mesmo comando do MCP.
use egui::Color32;
use prumo_domain::Project;
use prumo_domain::ifc_reader::{IfcGeoreference, IfcReading, MAX_IFC_BYTES};
use prumo_domain::precalculation::{self, PrecalculationEdit};
use uuid::Uuid;

#[derive(Default)]
pub struct IfcImportForm {
    label: String,
    // A leitura por caminho só existe no aplicativo nativo.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    path: String,
    source_text: String,
    replacement: Option<Uuid>,
    message: Option<String>,
}

impl IfcImportForm {
    pub fn show(&mut self, ui: &mut egui::Ui, project: &Project) -> Option<PrecalculationEdit> {
        let mut command = None;
        ui.collapsing("Importar arquivo IFC (IFC2X3, IFC4, IFC4X3)", |ui| {
            ui.label("O arquivo é lido por inteiro. Pilares, vigas e barras com eixo interpretável viram candidatos; os demais elementos ficam como referência identificada. Nada é promovido a peça calculável sem sua conferência.");
            let label = ui.label("Nome da referência");
            ui.text_edit_singleline(&mut self.label).labelled_by(label.id);
            #[cfg(not(target_arch = "wasm32"))]
            {
                let label = ui.label("Caminho do arquivo .ifc");
                ui.text_edit_singleline(&mut self.path).labelled_by(label.id);
                if ui.button("Ler arquivo").clicked() {
                    self.message = match std::fs::metadata(&self.path) {
                        Ok(meta) if meta.len() as usize > MAX_IFC_BYTES => {
                            Some("O arquivo excede 8 MiB.".into())
                        }
                        Ok(_) => match std::fs::read_to_string(&self.path) {
                            Ok(text) => {
                                self.source_text = text;
                                None
                            }
                            Err(error) => Some(format!("Não foi possível ler o arquivo: {error}")),
                        },
                        Err(error) => Some(format!("Não foi possível abrir o arquivo: {error}")),
                    };
                }
            }
            let label = ui.label("Ou cole o conteúdo STEP");
            ui.add(
                egui::TextEdit::multiline(&mut self.source_text)
                    .desired_rows(4)
                    .code_editor(),
            )
            .labelled_by(label.id);
            if let Ok(saved) = precalculation::state(project) {
                egui::ComboBox::from_label("Substituir revisão de uma referência existente")
                    .selected_text(
                        self.replacement
                            .and_then(|id| saved.ifc.iter().find(|r| r.id == id))
                            .map_or("Nova referência", |r| r.label.as_str()),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.replacement, None, "Nova referência");
                        for reference in &saved.ifc {
                            ui.selectable_value(
                                &mut self.replacement,
                                Some(reference.id),
                                &reference.label,
                            );
                        }
                    });
                let ready = !self.source_text.is_empty()
                    && self.source_text.len() <= MAX_IFC_BYTES
                    && !self.label.trim().is_empty();
                if ui
                    .add_enabled(ready, egui::Button::new("Conferir importação IFC"))
                    .clicked()
                {
                    let (id, expected_sha256) = match self.replacement {
                        Some(id) => (
                            id,
                            saved.ifc.iter().find(|r| r.id == id).map(|r| r.sha256.clone()),
                        ),
                        None => (Uuid::new_v4(), None),
                    };
                    command = Some(PrecalculationEdit::ImportIfc {
                        id,
                        label: self.label.trim().to_owned(),
                        source_text: self.source_text.clone(),
                        expected_sha256,
                    });
                }
            }
            if let Some(message) = &self.message {
                ui.colored_label(Color32::from_rgb(255, 127, 127), message);
            }
        });
        command
    }
}

/// Resumo da leitura direta, exibido junto da referência.
pub fn show_reading(ui: &mut egui::Ui, reading: &IfcReading) {
    ui.label(format!(
        "Esquema {} | gerador declarado: {} {}",
        reading.schema_identifier,
        reading.generator.originating_system,
        reading.generator.authoring_tool_hint
    ));
    ui.label(format!(
        "Unidade de comprimento: {} ({} m por unidade). {}",
        reading.length_unit.declared, reading.length_unit.metres_per_unit, reading.coordinates
    ));
    match &reading.georeference {
        Some(IfcGeoreference::MapConversion {
            crs_name,
            eastings_m,
            northings_m,
            orthogonal_height_m,
            rotation_radians,
            scale,
        }) => ui.label(format!(
            "Georreferência {crs_name}: E {eastings_m} m, N {northings_m} m, H {orthogonal_height_m} m, rotação {:.6}°, escala {scale}",
            rotation_radians.to_degrees()
        )),
        Some(IfcGeoreference::SiteLocation {
            latitude_degrees,
            longitude_degrees,
            elevation_m,
        }) => ui.label(format!(
            "Localização do terreno: latitude {latitude_degrees:.6}°, longitude {longitude_degrees:.6}°, elevação {elevation_m} m"
        )),
        None => ui.label("Sem georreferência declarada."),
    };
    for storey in &reading.storeys {
        ui.label(format!(
            "Pavimento {}: {}",
            storey.name,
            storey
                .elevation_m
                .map_or("cota não declarada".into(), |z| format!("cota {z} m"))
        ));
    }
    ui.collapsing(
        format!("Dados ausentes ou aproximados ({})", reading.missing.len()),
        |ui| {
            for item in reading.missing.iter().take(200) {
                ui.label(format!("{} | {}: {}", item.guid, item.field, item.message));
            }
        },
    );
    ui.collapsing(
        format!(
            "Elementos preservados como referência ({})",
            reading.uninterpreted.len()
        ),
        |ui| {
            for item in reading.uninterpreted.iter().take(200) {
                ui.label(format!(
                    "{} | {} | {} | {}",
                    item.entity_type,
                    item.name,
                    item.guid,
                    item.storey.as_deref().unwrap_or("sem pavimento")
                ));
            }
        },
    );
}
