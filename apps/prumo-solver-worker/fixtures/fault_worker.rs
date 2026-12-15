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
        } else if name.starts_with("tamper_nonlinear_path") {
            // Oculta a dependência do caminho de carga.
            out = out.replacen("\"path_dependent\":true", "\"path_dependent\":false", 1);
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
        } else if name.starts_with("tamper_shell_load") {
            // Retira a contribuição de uma casca: a pressão continua na
            // entrada, mas a reação de um apoio é alterada.
            let at = out.find("\"reactions\":[{").unwrap();
            let force = at + out[at..].find("\"force_n\":[").unwrap() + 11;
            let end = force + out[force..].find(']').unwrap();
            out.replace_range(force..end, "0.0,0.0,0.0");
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
