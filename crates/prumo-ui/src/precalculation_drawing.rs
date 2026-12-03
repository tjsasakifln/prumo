//! Importação de PDF e PNG como referência, conferência por pontos de controle
//! e conversão de contornos em lajes. Usa os mesmos comandos do MCP.
use egui::Color32;
use prumo_domain::Project;
use prumo_domain::drawing_import::DrawingFileRecord;
#[cfg(not(target_arch = "wasm32"))]
use prumo_domain::drawing_import::MAX_DRAWING_FILE_BYTES;
use prumo_domain::precalculation::{
    Calibration, DrawingReference, PrecalculationEdit, ReferenceFormat,
};
use prumo_domain::raster_reference::{ControlPoint, VectorizeOptions};
use std::collections::BTreeSet;
use uuid::Uuid;

pub fn encode_base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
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

/// Pontos de controle em linhas "x_desenho y_desenho x_m y_m".
pub fn parse_control_points(text: &str) -> Result<Vec<ControlPoint>, String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let values: Vec<f64> = line
                .split_whitespace()
                .map(|v| v.replace(',', ".").parse::<f64>())
                .collect::<Result<_, _>>()
                .map_err(|_| format!("Linha inválida: {line}"))?;
            if values.len() != 4 {
                return Err(format!("Informe quatro números por linha: {line}"));
            }
            Ok(ControlPoint {
                drawing: [values[0], values[1]],
                known_m: [values[2], values[3]],
            })
        })
        .collect()
}

pub struct DrawingFileForm {
    label: String,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    path: String,
    bytes: Vec<u8>,
    format: ReferenceFormat,
    calibration: [f64; 4],
    origin_m: [f64; 3],
    control_points: String,
    residual_limit_m: f64,
    vectorize: bool,
    threshold: u8,
    min_length_px: u32,
    page: u32,
    message: Option<String>,
    contour: BTreeSet<Uuid>,
    contour_thickness_m: f64,
    contour_confirm: bool,
}

impl Default for DrawingFileForm {
    fn default() -> Self {
        Self {
            label: String::new(),
            path: String::new(),
            bytes: Vec::new(),
            format: ReferenceFormat::PdfVector,
            calibration: [0.0; 4],
            origin_m: [0.0; 3],
            control_points: String::new(),
            residual_limit_m: 0.01,
            vectorize: false,
            threshold: 128,
            min_length_px: 20,
            page: 1,
            message: None,
            contour: BTreeSet::new(),
            contour_thickness_m: 0.0,
            contour_confirm: false,
        }
    }
}

impl DrawingFileForm {
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<PrecalculationEdit> {
        let mut command = None;
        ui.collapsing("Importar PDF ou imagem PNG/JPEG", |ui| {
            ui.label("O PDF não declara escala: a referência só ganha medidas pelas duas cotas conferidas. Imagens exigem pontos de controle antes de gerar peças.");
            ui.horizontal(|ui| {
                for (format, label) in [
                    (ReferenceFormat::PdfVector, "PDF vetorial"),
                    (ReferenceFormat::PdfRaster, "PDF raster"),
                    (ReferenceFormat::Image, "Imagem PNG ou JPEG"),
                ] {
                    ui.selectable_value(&mut self.format, format, label);
                }
            });
            let label = ui.label("Nome da referência");
            ui.text_edit_singleline(&mut self.label).labelled_by(label.id);
            #[cfg(not(target_arch = "wasm32"))]
            {
                let label = ui.label("Caminho do arquivo");
                ui.text_edit_singleline(&mut self.path).labelled_by(label.id);
                if ui.button("Ler arquivo").clicked() {
                    self.message = match std::fs::read(&self.path) {
                        Ok(bytes) if bytes.len() > MAX_DRAWING_FILE_BYTES => {
                            Some("O arquivo excede 16 MiB.".into())
                        }
                        Ok(bytes) => {
                            self.bytes = bytes;
                            Some(format!("{} bytes lidos.", self.bytes.len()))
                        }
                        Err(error) => Some(format!("Não foi possível ler o arquivo: {error}")),
                    };
                }
            }
            if self.format != ReferenceFormat::Image {
                let label = ui.label("Página do PDF");
                ui.add(egui::DragValue::new(&mut self.page).range(1..=10_000))
                    .labelled_by(label.id);
            }
            ui.label("Cotas de calibração: medida no desenho e valor real (m), duas vezes");
            ui.horizontal(|ui| {
                for value in &mut self.calibration {
                    ui.add(egui::DragValue::new(value).speed(0.1));
                }
            });
            ui.label("Origem da referência no projeto (m)");
            ui.horizontal(|ui| {
                for value in &mut self.origin_m {
                    ui.add(egui::DragValue::new(value).speed(0.1));
                }
            });
            let label = ui.label("Pontos de controle: x y do desenho e x y conhecidos em metros, um por linha");
            ui.text_edit_multiline(&mut self.control_points)
                .labelled_by(label.id);
            let label = ui.label("Resíduo admissível dos pontos de controle (m)");
            ui.add(egui::DragValue::new(&mut self.residual_limit_m).speed(0.001))
                .labelled_by(label.id);
            if self.format != ReferenceFormat::PdfVector {
                ui.checkbox(&mut self.vectorize, "Propor traços por vetorização assistida");
                if self.vectorize {
                    ui.add(egui::Slider::new(&mut self.threshold, 1..=254).text("Limiar de tom escuro"));
                    ui.add(egui::Slider::new(&mut self.min_length_px, 4..=2000).text("Comprimento mínimo (px)"));
                }
            }
            let calibration = Calibration {
                measured_a: self.calibration[0],
                actual_a_m: self.calibration[1],
                measured_b: self.calibration[2],
                actual_b_m: self.calibration[3],
            };
            let points = parse_control_points(&self.control_points);
            if let Err(error) = &points {
                ui.colored_label(Color32::from_rgb(255, 127, 127), error);
            }
            let ready = !self.bytes.is_empty()
                && !self.label.trim().is_empty()
                && calibration.factors().is_ok()
                && points.is_ok();
            if ui
                .add_enabled(ready, egui::Button::new("Conferir importação do desenho"))
                .clicked()
                && let Ok(points) = points
            {
                command = Some(PrecalculationEdit::ImportDrawingFile {
                    id: Uuid::new_v4(),
                    label: self.label.trim().to_owned(),
                    format: self.format,
                    source_base64: encode_base64(&self.bytes),
                    expected_sha256: None,
                    calibration,
                    origin_m: self.origin_m,
                    residual_limit_m: (!points.is_empty()).then_some(self.residual_limit_m),
                    control_points: points,
                    vectorize: self.vectorize.then_some(VectorizeOptions {
                        threshold: self.threshold,
                        min_length_px: self.min_length_px,
                    }),
                    page: (self.format != ReferenceFormat::Image).then_some(self.page),
                });
            }
            if let Some(message) = &self.message {
                ui.label(message);
            }
        });
        command
    }

    /// Resumo de uma referência importada e seleção de contorno para laje.
    pub fn show_reference(
        &mut self,
        ui: &mut egui::Ui,
        project: &Project,
        drawing: &DrawingReference,
        record: &DrawingFileRecord,
        material: Option<Uuid>,
    ) -> Option<PrecalculationEdit> {
        let mut command = None;
        ui.label(format!(
            "{} bytes | unidade do desenho: {} | camadas: {}",
            record.byte_length,
            record.drawing_unit,
            record.layers.join(", ")
        ));
        if let Some([w, h]) = record.page_size {
            ui.label(format!("Página de {w} x {h} pt"));
        }
        if let Some(page) = &record.pdf_page {
            ui.label(format!(
                "Página {} de {} | giro de exibição aplicado: {}°",
                page.page, page.page_count, page.rotation_degrees
            ));
        }
        if let Some([w, h]) = record.raster_size_px {
            ui.label(format!("Imagem de {w} x {h} px"));
        }
        for (key, count) in &record.omissions {
            ui.label(format!("Omitido: {key} ({count})"));
        }
        match &record.fit {
            Some(fit) => {
                let color = if fit.deformed {
                    Color32::from_rgb(255, 127, 127)
                } else {
                    Color32::LIGHT_GREEN
                };
                ui.colored_label(
                    color,
                    format!(
                        "Pontos de controle: {} | escalas {:.6} e {:.6} m por unidade | cisalhamento {:.3}° | resíduo máximo {:.4} m",
                        fit.points, fit.scale_x, fit.scale_y, fit.shear_degrees, fit.max_residual_m
                    ),
                );
                for reason in &fit.reasons {
                    ui.colored_label(color, reason);
                }
            }
            None if record.format != ReferenceFormat::PdfVector => {
                ui.colored_label(
                    Color32::YELLOW,
                    "Sem pontos de controle: a imagem não pode gerar peças.",
                );
            }
            None => {}
        }
        ui.label("Selecione traços em sequência para formar o contorno de uma laje:");
        for trace in drawing.traces.iter().filter(|t| t.visible).take(400) {
            let proposal = record
                .proposals
                .get(&trace.id)
                .map(|p| {
                    format!(
                        " | proposta: confiança {:.0}%, diferença {:.3} {}",
                        p.confidence * 100.0,
                        p.difference,
                        record.drawing_unit
                    )
                })
                .unwrap_or_default();
            let mut checked = self.contour.contains(&trace.id);
            if ui
                .checkbox(
                    &mut checked,
                    format!(
                        "{} | ({:.2}; {:.2}) a ({:.2}; {:.2}){proposal}",
                        trace.layer, trace.a[0], trace.a[1], trace.b[0], trace.b[1]
                    ),
                )
                .changed()
            {
                if checked {
                    self.contour.insert(trace.id);
                } else {
                    self.contour.remove(&trace.id);
                }
            }
        }
        let label = ui.label("Espessura da laje (m)");
        ui.add(egui::DragValue::new(&mut self.contour_thickness_m).speed(0.01))
            .labelled_by(label.id);
        ui.checkbox(
            &mut self.contour_confirm,
            "Conferi as cotas e o fechamento do contorno",
        );
        // A ordem de seleção segue a ordem dos traços na referência.
        let ordered: Vec<Uuid> = drawing
            .traces
            .iter()
            .filter(|t| self.contour.contains(&t.id))
            .map(|t| t.id)
            .collect();
        let ready = self.contour_confirm
            && ordered.len() >= 3
            && self.contour_thickness_m > 0.0
            && material.is_some_and(|m| project.model.materials.iter().any(|x| x.id == m));
        if ui
            .add_enabled(
                ready,
                egui::Button::new("Conferir laje a partir do contorno"),
            )
            .clicked()
            && let Some(material_id) = material
        {
            command = Some(PrecalculationEdit::PromoteDrawingContour {
                reference_id: drawing.id,
                trace_ids: ordered,
                name: format!("Laje de {}", drawing.label),
                material_id,
                thickness_m: self.contour_thickness_m,
                confirm_dimensions: true,
            });
            self.contour.clear();
            self.contour_confirm = false;
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors_and_control_points_need_four_numbers() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(
            prumo_domain::drawing_import::decode_base64(&encode_base64(&bytes)).unwrap(),
            bytes
        );
        let points = parse_control_points("0 0 0 0\n100 0 1,0 0\n").unwrap();
        assert_eq!(points[1].known_m, [1.0, 0.0]);
        assert!(parse_control_points("1 2 3").is_err());
    }
}
