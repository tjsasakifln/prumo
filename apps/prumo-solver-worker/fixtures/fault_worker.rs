//! Process failure fixture compiled only by integration tests, never packaged.
use std::io::{Read, Write};
fn main() {
    let path = std::env::current_exe().unwrap();
    let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input).unwrap();
    if name.starts_with("crash") {
        std::process::exit(17);
    }
    if name.starts_with("silent") {
        return;
    }
    if name.starts_with("invalid") {
        print!("{{\"unexpected\":true}}");
        return;
    }
    if name.starts_with("tamper") {
        // Runs the real worker, then alters its valid answer: another engine
        // version, an extra reaction that breaks global equilibrium, or a
        // displacement that violates a constraint, while the declared
        // `passed` flag stays true.
        // The test writes the real worker path next to this fixture.
        let real = std::fs::read_to_string(path.with_file_name("real_worker_path")).unwrap();
        let mut child = std::process::Command::new(real)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        let mut out = String::new();
        child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        child.wait().unwrap();
        if name.starts_with("tamper_version") {
            let engine = out.find("\"engine\":{").unwrap();
            let at = engine + out[engine..].find("\"version\":\"").unwrap() + 11;
            out.insert(at, '9');
        } else if name.starts_with("tamper_kinematics") {
            // Moves one dependent node of a rigid diaphragm (first ux of T2)
            // without touching reactions: equilibrium still closes.
            let key = "\"node\":\"T2\",\"translation_m\":[";
            let start = out.find(key).unwrap() + key.len();
            let end = start + out[start..].find(',').unwrap();
            out.replace_range(start..end, "1.0e-2");
        } else if name.starts_with("tamper_nonlinear_step") {
            // PRU-027: escala os deslocamentos do primeiro passo convergido
            // da história; equilíbrio e etapas finais ficam intactos.
            let at = out.find("\"steps\":[{").unwrap();
            let start = at + out[at..].find("\"displacements\":[").unwrap() + 17;
            let end = start + out[start..].find(']').unwrap();
            let scaled: Vec<String> = out[start..end]
                .split(',')
                .map(|v| format!("{:?}", v.parse::<f64>().unwrap() * 1.01))
                .collect();
            out.replace_range(start..end, &scaled.join(","));
        } else if name.starts_with("tamper_nonlinear_converged") {
            // Declara resolvido um caminho que não convergiu.
            out = out.replacen("\"status\":\"not_converged\"", "\"status\":\"solved\"", 1);
            out = out.replace("\"status\":\"not_converged\"", "\"status\":\"converged\"");
        } else if name.starts_with("tamper_nonlinear_law") {
            // Altera o limite de escoamento declarado no relatório.
            let key = "\"yield_si\":";
            let start = out.find(key).unwrap() + key.len();
            let end = start + out[start..].find([',', '}']).unwrap();
            out.replace_range(start..end, "1.0e9");
        } else if name.starts_with("tamper_nonlinear_state") {
            // PRU-027 (A3): altera a força normal do primeiro ponto de
            // integração do estado final; deslocamentos ficam intactos.
            let key = "\"n_n\":";
            let start = out.find(key).unwrap() + key.len();
            let end = start + out[start..].find([',', '}']).unwrap();
            let value: f64 = out[start..end].parse().unwrap();
            out.replace_range(start..end, &format!("{:?}", 1.01 * value + 1.0));
        } else if name.starts_with("tamper_nonlinear_pivots") {
            // Oculta um pivô negativo (instabilidade) declarando zero → um,
            // o que a reconferência compara com a contagem refeita.
            out = out.replacen("\"negative_pivots\":0", "\"negative_pivots\":1", 1);
        } else if name.starts_with("tamper_nonlinear_iterations") {
            // Declara mais iterações no primeiro passo da história.
            let at = out.find("\"steps\":[{").unwrap();
            let start = at + out[at..].find("\"iterations\":").unwrap() + 13;
            let end = start + out[start..].find([',', '}']).unwrap();
            let value: u64 = out[start..end].parse().unwrap();
            out.replace_range(start..end, &(value + 1).to_string());
        } else if name.starts_with("tamper_nonlinear_hypotheses") {
            // Troca o texto da primeira hipótese declarada do motor.
            let key = "\"hypotheses\":[\"";
            let start = out.find(key).unwrap() + key.len();
            out.insert_str(start, "Adulterada: ");
        } else if name.starts_with("tamper_nonlinear_blocked_factor") {
            // N1: publica um fator de carga num resultado bloqueado.
            out = out.replacen("\"load_factor\":null", "\"load_factor\":0.9", 1);
        } else if name.starts_with("tamper_nonlinear_path") {
            // Oculta a dependência do caminho de carga.
            out = out.replacen("\"path_dependent\":true", "\"path_dependent\":false", 1);
        } else if name.starts_with("tamper_drop_warning") {
            // Deletes the distortion warning of a flexible floor.
            let code = out
                .find("\"code\":\"rigid_hypothesis_would_hide_deformation\"")
                .unwrap();
            let start = out[..code].rfind('{').unwrap();
            let end = object_end(&out, start);
            if out[end..].starts_with(',') {
                out.replace_range(start..end + 1, "");
            } else {
                out.replace_range(start - 1..end, "");
            }
        } else if name.starts_with("tamper_constraint_force") {
            // Doubles the first component (ux, dependent) of the first
            // constraint force; displacements and reactions are untouched.
            let at = out.find("\"constraint_forces\":[{").unwrap();
            let start = at + out[at..].find("\"force_n\":[").unwrap() + 11;
            let end = start + out[start..].find(',').unwrap();
            let value: f64 = out[start..end].parse().unwrap();
            out.replace_range(start..end, &format!("{:?}", 2.0 * value + 1.0));
        } else if name.starts_with("tamper_coupling_none") {
            // Removes the coupling report.
            let at = out.find("\"coupling\":{").unwrap();
            let start = at + 11;
            let end = object_end(&out, start);
            out.replace_range(start..end, "null");
        } else if name.starts_with("tamper_rigid_move") {
            // Moves master and every node of the floor by the same rigid
            // translation: constraints and global equilibrium still hold.
            for node in ["M", "T1", "T2", "T3"] {
                let key = format!("\"node\":\"{node}\",\"translation_m\":[");
                let start = out.find(&key).unwrap() + key.len();
                let end = start + out[start..].find(',').unwrap();
                let value: f64 = out[start..end].parse().unwrap();
                out.replace_range(start..end, &format!("{:?}", value + 1.0e-3));
            }
        } else if name.starts_with("tamper_null") {
            // Declares the translations of a dependent node inactive.
            let key = "\"node\":\"T2\",\"translation_m\":";
            let start = out.find(key).unwrap() + key.len();
            let end = start + out[start..].find(']').unwrap() + 1;
            out.replace_range(start..end, "null");
        } else if name.starts_with("tamper_energy") {
            let key = "\"strain_energy_j\":";
            let start = out.find(key).unwrap() + key.len();
            let end = start + out[start..].find([',', '}']).unwrap();
            let value: f64 = out[start..end].parse().unwrap();
            out.replace_range(start..end, &format!("{:?}", 1.5 * value));
        } else if name.starts_with("tamper_shell_peak") {
            // Libera um pico de casca para dimensionamento.
            out = out.replacen(
                "\"peaks_usable_for_design\":false",
                "\"peaks_usable_for_design\":true",
                1,
            );
        } else if name.starts_with("tamper_shell_moment") {
            // Zera os momentos do primeiro elemento de casca.
            let at = out.find("\"shells\":[{").unwrap();
            let start = at + out[at..].find("\"moment_nm_per_m\":[").unwrap() + 19;
            let end = start + out[start..].find(']').unwrap();
            out.replace_range(start..end, "0.0,0.0,0.0");
        } else if name.starts_with("tamper_shell_singular") {
            // Remove os pontos singulares da primeira região.
            let start = out.find("\"singular_points\":[").unwrap() + 19;
            let mut depth = 1;
            let mut end = start;
            for (k, c) in out[start..].char_indices() {
                match c {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = start + k;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            out.replace_range(start..end, "");
        } else if name.starts_with("tamper_shell_swap") {
            // Troca o pico singular com o regular.
            let value = |out: &str, key: &str| {
                let start = out.find(key).unwrap() + key.len();
                let end = start + out[start..].find([',', '}']).unwrap();
                (start, end)
            };
            let (rs, re) = value(&out, "\"peak_moment_regular_nm_per_m\":");
            let (ss, se) = value(&out, "\"peak_moment_singular_nm_per_m\":");
            let regular = out[rs..re].to_owned();
            let singular = out[ss..se].to_owned();
            if rs < ss {
                out.replace_range(ss..se, &regular);
                out.replace_range(rs..re, &singular);
            } else {
                out.replace_range(rs..re, &singular);
                out.replace_range(ss..se, &regular);
            }
        } else if name.starts_with("tamper_member_forces") {
            // PRU-025: altera o primeiro esforço de extremidade da última
            // barra do último caso (um caso de carga transferida ou de
            // rastreio); reações e deslocamentos ficam intactos.
            let at = out.rfind("\"end_forces_local\":[[").unwrap() + 21;
            let end = at + out[at..].find(',').unwrap();
            out.replace_range(at..end, "12345.0");
        } else if name.starts_with("tamper_last_reaction") {
            // PRU-025: retira a reação vertical de um apoio no último caso.
            let at = out.rfind("\"reactions\":[{").unwrap();
            let force = at + out[at..].find("\"force_n\":[").unwrap() + 11;
            let end = force + out[force..].find(']').unwrap();
            out.replace_range(force..end, "0.0,0.0,0.0");
        } else if name.starts_with("tamper_shell_load") {
            // Retira a contribuição de uma casca: a pressão continua na
            // entrada, mas a reação de um apoio é alterada.
            let at = out.find("\"reactions\":[{").unwrap();
            let force = at + out[at..].find("\"force_n\":[").unwrap() + 11;
            let end = force + out[force..].find(']').unwrap();
            out.replace_range(force..end, "0.0,0.0,0.0");
        } else if name.starts_with("tamper_nl_axial") {
            // Segunda ordem: zera o esforço normal de todos os subelementos
            // (resposta de primeira ordem apresentada como P-Δ).
            let start = out.find("\"segments\":[").unwrap();
            let mut tail = out[start..].to_owned();
            let mut from = 0;
            while let Some(k) = tail[from..].find("\"axial_force_n\":") {
                let value = from + k + 16;
                let end = value + tail[value..].find([',', '}']).unwrap();
                tail.replace_range(value..end, "0.0");
                from = value;
            }
            out.replace_range(start.., &tail);
        } else if name.starts_with("tamper_nl_amplification") {
            let start = out.find("\"amplification\":").unwrap() + 16;
            let end = start + out[start..].find([',', '}']).unwrap();
            out.replace_range(start..end, "1.0");
        } else if name.starts_with("tamper_nl_resistance") {
            out = out.replacen("\"usable_as_resistance\":false", "\"usable_as_resistance\":true", 1);
        } else if name.starts_with("tamper_nl_lambda") {
            // Fator crítico abaixo de 1 num caso declarado convergido.
            let at = out.find("\"modes\":[{").unwrap();
            let start = at + out[at..].find("\"load_factor\":").unwrap() + 14;
            let end = start + out[start..].find([',', '}']).unwrap();
            out.replace_range(start..end, "0.5");
        } else if name.starts_with("tamper_modal_frequency") {
            // Modal (PRU-028): first frequency raised by 1 %, with ω, f and T
            // kept consistent with the altered ω².
            let scale = |out: &mut String, key: &str, factor: f64| {
                let start = out.find(key).unwrap() + key.len();
                let end = start + out[start..].find([',', '}']).unwrap();
                let value: f64 = out[start..end].parse().unwrap();
                out.replace_range(start..end, &format!("{:?}", value * factor));
            };
            scale(&mut out, "\"eigenvalue_rad2_per_s2\":", 1.0201);
            scale(&mut out, "\"angular_frequency_rad_per_s\":", 1.01);
            scale(&mut out, "\"frequency_hz\":", 1.01);
            scale(&mut out, "\"period_s\":", 1.0 / 1.01);
        } else if name.starts_with("tamper_modal_omit") {
            // Drops the second mode of a double pair and declares the first
            // simple, with a Sturm record for one mode.
            let at = out.find("\"modes\":[{\"index\":1").unwrap() + 9;
            let first_end = object_end(&out, at);
            let second_end = object_end(&out, first_end + 1);
            out.replace_range(first_end..second_end, "");
            let m = at + out[at..].find("\"multiplicity\":2").unwrap();
            out.replace_range(m..m + 16, "\"multiplicity\":1");
            out = out.replacen(
                "\"negative_pivots\":2,\"modes_returned\":2",
                "\"negative_pivots\":1,\"modes_returned\":1",
                1,
            );
        } else if name.starts_with("tamper_modal_participation") {
            // Adds 1 kg to the first effective mass of the first mode.
            let key = "\"effective_mass_kg\":[";
            let start = out.find(key).unwrap() + key.len();
            let end = start + out[start..].find(',').unwrap();
            let value: f64 = out[start..end].parse().unwrap();
            out.replace_range(start..end, &format!("{:?}", value + 1.0));
        } else {
            out = out.replacen(
                "\"reactions\":[{",
                "\"reactions\":[{\"node\":\"A\",\"force_n\":[0.0,0.0,0.0],\"moment_nm\":[0.0,0.0,50.0]},{",
                1,
            );
        }
        print!("{out}");
        return;
    }
    if name.starts_with("oversized") {
        let _ = std::io::stdout().write_all(&vec![b'x'; 4 * 1024 * 1024]);
    }
    loop {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Index just after the JSON object that opens at `start` (no braces inside
/// strings in the worker answer).
fn object_end(out: &str, start: usize) -> usize {
    let mut depth = 0;
    for (k, c) in out[start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return start + k + 1;
                }
            }
            _ => {}
        }
    }
    panic!("objeto JSON sem fechamento");
}
