//! Force histories of a wind tunnel (PRU-034).
//!
//! Text file: header lines `# key: value` and then comma separated columns,
//! the first one `time` and the others `<channel>.<component>`. The header
//! carries units, scales, orientation, authorship and the mean resultant
//! printed in the report, which must agree with the converted data: a wrong
//! unit or a swapped axis is refused instead of becoming a load.
use crate::declared::{Refusal, refusal, text};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_TUNNEL_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TUNNEL_COLUMNS: usize = 1_200;
pub const MAX_TUNNEL_SAMPLES: usize = 200_000;
/// Largest relative difference to the mean resultant of the report.
pub const CONTROL_TOLERANCE: f64 = 0.01;
/// Largest relative variation of the time step.
pub const STEP_TOLERANCE: f64 = 1.0e-3;
pub const TUNNEL_FORMAT: &str = "prumo-tunel-1";

pub const REQUIRED_KEYS: [&str; 17] = [
    "format",
    "report",
    "laboratory",
    "author",
    "date",
    "wind_direction_deg",
    "axis_x",
    "axis_y",
    "axis_z",
    "force_unit",
    "moment_unit",
    "time_unit",
    "length_scale",
    "velocity_scale",
    "density_scale",
    "control_mean_force_x",
    "control_mean_force_y",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelChannel {
    pub name: String,
    /// Fx, Fy, Fz (N), Mx, My, Mz (N·m), full scale, model axes.
    pub samples: Vec<[f64; 6]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelData {
    /// Header exactly as read.
    pub header: BTreeMap<String, String>,
    /// Full scale step (s).
    pub step_s: f64,
    pub channels: Vec<TunnelChannel>,
    /// Rows: tunnel axes in the axes of the model.
    pub axes: [[f64; 3]; 3],
    pub force_factor: f64,
    pub moment_factor: f64,
    pub time_factor: f64,
    /// Converted mean of the sum of the channels, in the tunnel axes (N).
    pub mean_force_n: [f64; 3],
}

fn unit(kind: &str, name: &str) -> Option<f64> {
    Some(match (kind, name) {
        ("force", "N") | ("moment", "N.m") | ("time", "s") => 1.0,
        ("force", "kN") | ("moment", "kN.m") => 1.0e3,
        ("force", "MN") | ("moment", "MN.m") => 1.0e6,
        ("force", "kgf") | ("moment", "kgf.m") => 9.806_65,
        ("force", "tf") | ("moment", "tf.m") => 9_806.65,
        ("time", "ms") => 1.0e-3,
        _ => return None,
    })
}

fn axis(name: &str) -> Option<[f64; 3]> {
    let (sign, letter) = name.split_at_checked(1)?;
    let s = match sign {
        "+" => 1.0,
        "-" => -1.0,
        _ => return None,
    };
    let k = ["X", "Y", "Z"].iter().position(|l| *l == letter)?;
    let mut v = [0.0; 3];
    v[k] = s;
    Some(v)
}

/// Reads, converts to full scale and checks a tunnel file.
pub fn parse(content: &str) -> Result<TunnelData, Refusal> {
    let bad = |code: &str, m: String| Err(refusal(code, m));
    if content.len() > MAX_TUNNEL_BYTES {
        return bad(
            "tunnel_file_too_large",
            format!("Arquivo com mais de {MAX_TUNNEL_BYTES} bytes."),
        );
    }
    let mut header = BTreeMap::new();
    let mut lines = content
        .trim_start_matches('\u{feff}')
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .peekable();
    while let Some((n, line)) = lines.next_if(|(_, l)| l.trim_start().starts_with('#')) {
        let Some((k, v)) = line.trim_start().trim_start_matches('#').split_once(':') else {
            return bad(
                "tunnel_header",
                format!("Linha {}: use `# chave: valor`.", n + 1),
            );
        };
        let (k, v) = (k.trim().to_owned(), v.trim().to_owned());
        if !text(&v, 2_000) || header.insert(k.clone(), v).is_some() {
            return bad("tunnel_header", format!("Chave '{k}' vazia ou repetida."));
        }
    }
    for k in REQUIRED_KEYS {
        if !header.contains_key(k) {
            return bad(
                "tunnel_header",
                format!("Falta a chave '{k}' no cabeçalho."),
            );
        }
    }
    if let Some(k) = header.keys().find(|k| !REQUIRED_KEYS.contains(&k.as_str())) {
        return bad("tunnel_header", format!("Chave desconhecida '{k}'."));
    }
    if header["format"] != TUNNEL_FORMAT {
        return bad(
            "tunnel_header",
            format!(
                "Formato '{}' desconhecido; use {TUNNEL_FORMAT}.",
                header["format"]
            ),
        );
    }
    let number = |k: &str| -> Result<f64, Refusal> {
        header[k]
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .ok_or_else(|| refusal("tunnel_header", format!("'{k}' não é um número finito.")))
    };
    let units = |kind: &str| -> Result<f64, Refusal> {
        let name = &header[&format!("{kind}_unit")];
        unit(kind, name).ok_or_else(|| {
            refusal(
                "tunnel_unit",
                format!("Unidade '{name}' não é aceita em '{kind}_unit'."),
            )
        })
    };
    number("wind_direction_deg")?;
    // Scales are full over model.
    let scales = [
        number("length_scale")?,
        number("velocity_scale")?,
        number("density_scale")?,
    ];
    if scales.iter().any(|s| *s <= 0.0 || *s > 1.0e5) {
        return bad(
            "tunnel_scale",
            "Escalas (protótipo sobre modelo) devem ser positivas.".into(),
        );
    }
    let [length, velocity, density] = scales;
    let mut axes = [[0.0; 3]; 3];
    for (row, k) in axes.iter_mut().zip(["axis_x", "axis_y", "axis_z"]) {
        *row = axis(&header[k]).ok_or_else(|| {
            refusal(
                "tunnel_axes",
                format!("'{k}' deve ser +X, -X, +Y, -Y, +Z ou -Z."),
            )
        })?;
    }
    let c = crate::wind::cross(axes[0], axes[1]);
    if (0..3).any(|k| c[k] != axes[2][k]) {
        return bad(
            "tunnel_axes",
            "Os eixos do ensaio não formam um triedro direto nos eixos do modelo.".into(),
        );
    }
    let pressure = density * velocity * velocity;
    let force_factor = units("force")? * pressure * length * length;
    let moment_factor = units("moment")? * pressure * length.powi(3);
    let time_factor = units("time")? * length / velocity;

    let Some((_, names)) = lines.next() else {
        return bad("tunnel_data", "Arquivo sem colunas.".into());
    };
    let names: Vec<&str> = names.split(',').map(str::trim).collect();
    if names[0] != "time" || names.len() < 2 || names.len() > MAX_TUNNEL_COLUMNS {
        return bad(
            "tunnel_data",
            format!("A primeira coluna é `time`, com até {MAX_TUNNEL_COLUMNS} colunas."),
        );
    }
    let mut channels: Vec<TunnelChannel> = Vec::new();
    let mut place = Vec::new();
    for name in &names[1..] {
        let parsed = name.rsplit_once('.').and_then(|(channel, component)| {
            Some((
                channel,
                ["fx", "fy", "fz", "mx", "my", "mz"]
                    .iter()
                    .position(|c| *c == component)?,
            ))
        });
        let Some((channel, component)) = parsed.filter(|(c, _)| text(c, 128)) else {
            return bad(
                "tunnel_data",
                format!("Coluna '{name}': use `<canal>.fx` a `<canal>.mz`."),
            );
        };
        let k = channels
            .iter()
            .position(|c| c.name == channel)
            .unwrap_or_else(|| {
                channels.push(TunnelChannel {
                    name: channel.to_owned(),
                    samples: Vec::new(),
                });
                channels.len() - 1
            });
        if place.contains(&(k, component)) {
            return bad("tunnel_data", format!("Coluna '{name}' repetida."));
        }
        place.push((k, component));
    }
    let mut times = Vec::new();
    for (n, line) in lines {
        if times.len() == MAX_TUNNEL_SAMPLES {
            return bad(
                "tunnel_file_too_large",
                format!("Mais de {MAX_TUNNEL_SAMPLES} amostras."),
            );
        }
        let row: Vec<f64> = line
            .split(',')
            .map_while(|v| v.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
            .collect();
        if row.len() != names.len() || line.split(',').count() != names.len() {
            return bad(
                "tunnel_data",
                format!(
                    "Linha {}: {} valores numéricos finitos são esperados.",
                    n + 1,
                    names.len()
                ),
            );
        }
        times.push(row[0] * time_factor);
        for c in &mut channels {
            c.samples.push([0.0; 6]);
        }
        let last = times.len() - 1;
        for (v, (k, component)) in row[1..].iter().zip(&place) {
            channels[*k].samples[last][*component] = v * if *component < 3 {
                force_factor
            } else {
                moment_factor
            };
        }
    }
    if times.len() < 2 || times[0] != 0.0 {
        return bad(
            "tunnel_data",
            "São necessárias ao menos duas amostras, a primeira em t = 0.".into(),
        );
    }
    let step = times[times.len() - 1] / (times.len() - 1) as f64;
    if step <= 0.0
        || times
            .windows(2)
            .any(|w| ((w[1] - w[0]) / step - 1.0).abs() > STEP_TOLERANCE)
    {
        return bad(
            "tunnel_time_step",
            "O passo de tempo deve ser constante e crescente.".into(),
        );
    }
    let count = times.len() as f64;
    let mut mean = [0.0; 3];
    for c in &channels {
        for s in &c.samples {
            for k in 0..3 {
                mean[k] += s[k] / count;
            }
        }
    }
    // The report gives the full scale mean base force in N, tunnel axes.
    let control = [
        number("control_mean_force_x")?,
        number("control_mean_force_y")?,
    ];
    let size = control[0].hypot(control[1]);
    let error = (mean[0] - control[0]).hypot(mean[1] - control[1]);
    if size <= 0.0 || error > CONTROL_TOLERANCE * size {
        return bad(
            "tunnel_control_mismatch",
            format!(
                "A resultante média convertida ({:.4e}; {:.4e}) N não confere com a do relatório ({:.4e}; {:.4e}) N. Confira unidades, escalas e eixos.",
                mean[0], mean[1], control[0], control[1]
            ),
        );
    }
    let turn = |v: &[f64]| -> [f64; 3] {
        std::array::from_fn(|k| (0..3).map(|r| axes[r][k] * v[r]).sum())
    };
    for c in &mut channels {
        for s in &mut c.samples {
            let (f, m) = (turn(&s[..3]), turn(&s[3..]));
            *s = [f[0], f[1], f[2], m[0], m[1], m[2]];
        }
    }
    Ok(TunnelData {
        header,
        step_s: step,
        channels,
        axes,
        force_factor,
        moment_factor,
        time_factor,
        mean_force_n: mean,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(change: &[(&str, &str)], rows: &str) -> String {
        let mut keys: Vec<(&str, &str)> = vec![
            ("format", TUNNEL_FORMAT),
            ("report", "RT-1"),
            ("laboratory", "Laboratório fictício"),
            ("author", "Autora do ensaio"),
            ("date", "2026-12-01"),
            ("wind_direction_deg", "90"),
            ("axis_x", "+Y"),
            ("axis_y", "-X"),
            ("axis_z", "+Z"),
            ("force_unit", "N"),
            ("moment_unit", "N.m"),
            ("time_unit", "ms"),
            ("length_scale", "400"),
            ("velocity_scale", "4"),
            ("density_scale", "1"),
            ("control_mean_force_x", "7.68e6"),
            ("control_mean_force_y", "0"),
        ];
        for (k, v) in change {
            keys.iter_mut().find(|x| x.0 == *k).unwrap().1 = v;
        }
        let header: String = keys.iter().map(|(k, v)| format!("# {k}: {v}\n")).collect();
        format!("{header}{rows}")
    }
    const ROWS: &str = "time,n1.fx,n1.mz,n2.fx,n2.fy\n0,1,0.5,2,0.1\n2,1,0.5,2,-0.1\n4,1,0.5,2,0\n";

    /// Escalas: força ρV²L² = 16·160 000, tempo L/V = 100, momento L³.
    #[test]
    fn scales_axes_and_authorship_are_kept() {
        let d = parse(&file(&[], ROWS)).unwrap();
        assert!((d.step_s - 0.2).abs() < 1e-15);
        let f = 16.0 * 160_000.0;
        assert_eq!(d.force_factor, f);
        // Eixo x do ensaio é +Y do modelo; y do ensaio é −X.
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-6 * f, "{a} {b}");
        near(d.channels[0].samples[0][1], f);
        near(d.channels[0].samples[0][5], 0.5 * f * 400.0);
        near(d.channels[1].samples[0][0], -0.1 * f);
        assert_eq!(d.header["author"], "Autora do ensaio");
        assert_eq!(d.header["wind_direction_deg"], "90");
    }

    #[test]
    fn wrong_units_axes_scales_and_data_are_refused() {
        let code =
            |change: &[(&str, &str)], rows: &str| parse(&file(change, rows)).unwrap_err().code;
        // Rótulo inexistente e rótulo existente mas errado.
        assert_eq!(code(&[("force_unit", "kN/m")], ROWS), "tunnel_unit");
        assert_eq!(
            code(&[("force_unit", "kgf")], ROWS),
            "tunnel_control_mismatch"
        );
        assert_eq!(
            code(&[("length_scale", "300")], ROWS),
            "tunnel_control_mismatch"
        );
        assert_eq!(code(&[("time_unit", "min")], ROWS), "tunnel_unit");
        assert_eq!(code(&[("axis_y", "+X")], ROWS), "tunnel_axes");
        assert_eq!(code(&[("velocity_scale", "0")], ROWS), "tunnel_scale");
        assert_eq!(code(&[("format", "outro")], ROWS), "tunnel_header");
        assert_eq!(code(&[], "time,n1.fx\n0,3\n1,3\n3,3\n"), "tunnel_time_step");
        assert_eq!(code(&[], "time,n1.fx\n0,3\n1,x\n"), "tunnel_data");
        assert_eq!(code(&[], "time,n1.pressao\n0,3\n1,3\n"), "tunnel_data");
        let missing = file(&[], ROWS).replace("# author: Autora do ensaio\n", "");
        assert_eq!(parse(&missing).unwrap_err().code, "tunnel_header");
    }
}
