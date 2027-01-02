//! PRU-050: treliça plana de bielas e tirantes, resolvida só pelo equilíbrio
//! dos nós. O modelo precisa ser isostático: incógnitas (forças das barras
//! e componentes de reação) em número igual a duas vezes o de nós e matriz
//! não singular. Modelo hiperestático ou hipostático é recusado; não há
//! rigidez para repartir forças.
use crate::declared::{Refusal, refusal};

pub type P2 = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Support {
    /// Reação nas duas direções.
    Pin,
    /// Reação só na direção dada.
    Roller { direction: P2 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Solution {
    /// Tração positiva (N), na ordem das barras.
    pub forces: Vec<f64>,
    /// Reação em cada nó apoiado, na ordem dos apoios (N).
    pub reactions: Vec<P2>,
    /// Maior resíduo de equilíbrio dos nós (N).
    pub residual_n: f64,
}

fn unit(a: P2, b: P2) -> Option<P2> {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = d[0].hypot(d[1]);
    (l > 0.0 && l.is_finite()).then(|| [d[0] / l, d[1] / l])
}

/// Forças nas barras e reações para as cargas nodais `loads` (uma por nó).
pub fn solve(
    nodes: &[P2],
    members: &[[usize; 2]],
    supports: &[(usize, Support)],
    loads: &[P2],
) -> Result<Solution, Refusal> {
    let n = nodes.len();
    if loads.len() != n {
        return Err(refusal("stm_loads", "Uma carga por nó."));
    }
    let mut columns: Vec<Vec<(usize, f64)>> = Vec::new();
    for (k, m) in members.iter().enumerate() {
        if m[0] >= n || m[1] >= n || m[0] == m[1] {
            return Err(refusal(
                "stm_member",
                format!("Barra {k} com nós inválidos."),
            ));
        }
        let Some(e) = unit(nodes[m[0]], nodes[m[1]]) else {
            return Err(refusal(
                "stm_member",
                format!("Barra {k} de comprimento nulo."),
            ));
        };
        // Tração puxa cada nó em direção ao outro.
        columns.push(vec![
            (2 * m[0], e[0]),
            (2 * m[0] + 1, e[1]),
            (2 * m[1], -e[0]),
            (2 * m[1] + 1, -e[1]),
        ]);
    }
    let mut reaction_columns = Vec::new();
    for (node, s) in supports {
        if *node >= n {
            return Err(refusal("stm_support", "Apoio em nó inexistente."));
        }
        match s {
            Support::Pin => {
                reaction_columns.push(columns.len());
                columns.push(vec![(2 * node, 1.0)]);
                columns.push(vec![(2 * node + 1, 1.0)]);
            }
            Support::Roller { direction } => {
                let l = direction[0].hypot(direction[1]);
                if !(l > 0.0 && l.is_finite()) {
                    return Err(refusal("stm_support", "Direção de apoio nula."));
                }
                reaction_columns.push(columns.len());
                columns.push(vec![
                    (2 * node, direction[0] / l),
                    (2 * node + 1, direction[1] / l),
                ]);
            }
        }
    }
    // Equações triviais (nó só com barras alinhadas, sem carga na
    // perpendicular) saem do sistema; com carga, o modelo não a equilibra.
    let load = |i: usize| loads[i / 2][i % 2];
    let mut rows = Vec::new();
    for i in 0..2 * n {
        let trivial = columns.iter().all(|col| {
            col.iter()
                .filter(|(r, _)| *r == i)
                .map(|(_, v)| *v)
                .sum::<f64>()
                .abs()
                < 1.0e-12
        });
        if !trivial {
            rows.push(i);
        } else if load(i).abs() > 0.0 {
            return Err(refusal(
                "stm_singular",
                format!(
                    "O nó {} recebe carga numa direção sem barra nem apoio.",
                    i / 2
                ),
            ));
        }
    }
    if columns.len() != rows.len() {
        return Err(refusal(
            "stm_not_determinate",
            format!(
                "Modelo com {} incógnitas e {} equações: só modelos isostáticos são resolvidos.",
                columns.len(),
                rows.len()
            ),
        ));
    }
    // A·x = −cargas, eliminação de Gauss com pivô parcial.
    let size = rows.len();
    let mut a = vec![vec![0.0; size + 1]; size];
    for (j, col) in columns.iter().enumerate() {
        for (i, v) in col {
            if let Some(r) = rows.iter().position(|x| x == i) {
                a[r][j] += v;
            }
        }
    }
    for (r, i) in rows.iter().enumerate() {
        a[r][size] = -load(*i);
    }
    let scale = loads
        .iter()
        .flat_map(|l| l.iter())
        .fold(0.0_f64, |m, v| m.max(v.abs()));
    for c in 0..size {
        let p = (c..size)
            .max_by(|x, y| a[*x][c].abs().total_cmp(&a[*y][c].abs()))
            .unwrap_or(c);
        if a[p][c].abs() < 1.0e-9 {
            return Err(refusal(
                "stm_singular",
                "Modelo hipostático ou com barras alinhadas: a matriz de equilíbrio é singular.",
            ));
        }
        a.swap(c, p);
        let pivot = a[c].clone();
        for (r, row) in a.iter_mut().enumerate() {
            if r != c {
                let f = row[c] / pivot[c];
                if f != 0.0 {
                    for (x, y) in row[c..].iter_mut().zip(&pivot[c..]) {
                        *x -= f * y;
                    }
                }
            }
        }
    }
    let x: Vec<f64> = (0..size).map(|i| a[i][size] / a[i][i]).collect();
    if x.iter().any(|v| !v.is_finite()) {
        return Err(refusal("stm_singular", "Solução não finita."));
    }
    // Resíduo conferido com as colunas originais.
    let mut sum = vec![0.0; 2 * n];
    for (j, col) in columns.iter().enumerate() {
        for (i, v) in col {
            sum[*i] += v * x[j];
        }
    }
    let residual_n = (0..n)
        .map(|i| (sum[2 * i] + loads[i][0]).hypot(sum[2 * i + 1] + loads[i][1]))
        .fold(0.0_f64, f64::max);
    if residual_n > 1.0e-9 * scale.max(1.0) {
        return Err(refusal(
            "stm_residual",
            format!("Equilíbrio não fechou: resíduo de {residual_n:.3e} N."),
        ));
    }
    let reactions = supports
        .iter()
        .zip(&reaction_columns)
        .map(|((_, s), j)| match s {
            Support::Pin => [x[*j], x[j + 1]],
            Support::Roller { direction } => {
                let l = direction[0].hypot(direction[1]);
                [x[*j] * direction[0] / l, x[*j] * direction[1] / l]
            }
        })
        .collect();
    Ok(Solution {
        forces: x[..members.len()].to_vec(),
        reactions,
        residual_n,
    })
}

/// Comprimento de ancoragem necessário φ/4·σs/fbd (m).
pub fn anchorage_length(diameter_m: f64, steel_stress_pa: f64, bond_pa: f64) -> f64 {
    diameter_m / 4.0 * steel_stress_pa / bond_pa
}

/// Ponto dentro do polígono (borda excluída por paridade).
pub fn inside(ring: &[P2], p: P2) -> bool {
    let mut c = false;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
        {
            c = !c;
        }
    }
    c
}

/// Distância de `p` ao segmento ab.
pub fn distance(a: P2, b: P2, p: P2) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l2 = d[0] * d[0] + d[1] * d[1];
    let s = if l2 > 0.0 {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - a[0] - s * d[0]).hypot(p[1] - a[1] - s * d[1])
}

/// Ponto sobre a borda do polígono, a menos de `tol`.
pub fn on_ring(ring: &[P2], p: P2, tol: f64) -> bool {
    (0..ring.len()).any(|i| distance(ring[i], ring[(i + 1) % ring.len()], p) < tol)
}

/// Ponto no concreto: dentro ou na borda do contorno e fora do interior das
/// aberturas (a borda da abertura é concreto).
pub fn in_concrete(outline: &[P2], openings: &[Vec<P2>], p: P2, tol: f64) -> bool {
    (inside(outline, p) || on_ring(outline, p, tol))
        && !openings.iter().any(|o| inside(o, p) && !on_ring(o, p, tol))
}

/// Segmento inteiro no concreto. O segmento é cortado em todos os pontos
/// em que encontra uma aresta não paralela, pontas incluídas (cruzamento
/// ou toque em vértice; o fim de um trecho colinear vem das arestas
/// vizinhas), e o ponto médio de cada pedaço é testado.
pub fn segment_in_concrete(outline: &[P2], openings: &[Vec<P2>], a: P2, b: P2, tol: f64) -> bool {
    let d = [b[0] - a[0], b[1] - a[1]];
    let mut t = vec![0.0, 1.0];
    for ring in std::iter::once(outline).chain(openings.iter().map(Vec::as_slice)) {
        for i in 0..ring.len() {
            let (c, e) = (ring[i], ring[(i + 1) % ring.len()]);
            let f = [e[0] - c[0], e[1] - c[1]];
            let den = d[0] * f[1] - d[1] * f[0];
            if den.abs() > 1.0e-15 {
                let g = [c[0] - a[0], c[1] - a[1]];
                let s = (g[0] * f[1] - g[1] * f[0]) / den;
                let u = (g[0] * d[1] - g[1] * d[0]) / den;
                if (0.0..=1.0).contains(&s) && (-1.0e-12..=1.0 + 1.0e-12).contains(&u) {
                    t.push(s);
                }
            }
        }
    }
    t.sort_by(f64::total_cmp);
    t.windows(2).filter(|w| w[1] - w[0] > 1.0e-12).all(|w| {
        let m = (w[0] + w[1]) / 2.0;
        in_concrete(outline, openings, [a[0] + m * d[0], a[1] + m * d[1]], tol)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-9 * b.abs().max(1.0), "{a} != {b}");
    }

    /// Consolo: carga P e H no ponto A a `a` da face, braço z. À mão:
    /// biela P/sen θ, tirante P·a/z + H.
    #[test]
    fn corbel_matches_the_hand_solution() {
        let (a, z, p, h) = (0.2, 0.4, 200.0e3, 20.0e3);
        let nodes = [[a, 0.0], [0.0, 0.0], [0.0, -z]];
        let members = [[0, 1], [0, 2]];
        let supports = [(1, Support::Pin), (2, Support::Pin)];
        let loads = [[h, -p], [0.0, 0.0], [0.0, 0.0]];
        let s = solve(&nodes, &members, &supports, &loads).unwrap();
        close(s.forces[0], p * a / z + h);
        close(s.forces[1], -p * a.hypot(z) / z);
        // Reações somam a carga com sinal trocado.
        close(s.reactions[0][0] + s.reactions[1][0], -h);
        close(s.reactions[0][1] + s.reactions[1][1], p);
        assert!(s.residual_n < 1e-6);
    }

    /// Viga-parede biapoiada com carga no meio: tirante P·L/(4z).
    #[test]
    fn deep_beam_and_the_bad_models() {
        let (l, z, p) = (4.0, 1.6, 500.0e3);
        let nodes = [[0.0, 0.0], [l, 0.0], [l / 2.0, z]];
        let members = [[0, 2], [1, 2], [0, 1]];
        let supports = [
            (0, Support::Pin),
            (
                1,
                Support::Roller {
                    direction: [0.0, 1.0],
                },
            ),
        ];
        let loads = [[0.0, 0.0], [0.0, 0.0], [0.0, -p]];
        let s = solve(&nodes, &members, &supports, &loads).unwrap();
        close(s.forces[2], p * l / (4.0 * z));
        close(s.forces[0], -p / 2.0 * (l / 2.0).hypot(z) / z);
        close(s.reactions[1][1], p / 2.0);
        // Sem o tirante: hipostático (incógnitas a menos).
        let e = solve(&nodes, &members[..2], &supports, &loads).unwrap_err();
        assert_eq!(e.code, "stm_not_determinate");
        // Dois apoios fixos: hiperestático.
        let fixed = [(0, Support::Pin), (1, Support::Pin)];
        assert_eq!(
            solve(&nodes, &members, &fixed, &loads).unwrap_err().code,
            "stm_not_determinate"
        );
        // Nós alinhados: singular.
        let flat = [[0.0, 0.0], [l, 0.0], [l / 2.0, 0.0]];
        assert_eq!(
            solve(&flat, &members, &supports, &loads).unwrap_err().code,
            "stm_singular"
        );
    }

    #[test]
    fn collinear_tie_node_drops_the_trivial_equation() {
        // Tirante dividido em M, sem outra barra: a perpendicular em M é
        // trivial e sai; a força segue igual nos dois pedaços.
        let (l, z, p) = (4.0, 1.6, 100.0);
        let nodes = [[0.0, 0.0], [l, 0.0], [l / 2.0, z], [l / 2.0, 0.0]];
        let members = [[0, 2], [1, 2], [0, 3], [3, 1]];
        let supports = [
            (0, Support::Pin),
            (
                1,
                Support::Roller {
                    direction: [0.0, 1.0],
                },
            ),
        ];
        let loads = [[0.0, 0.0], [0.0, 0.0], [0.0, -p], [0.0, 0.0]];
        let s = solve(&nodes, &members, &supports, &loads).unwrap();
        close(s.forces[2], p * l / (4.0 * z));
        close(s.forces[3], p * l / (4.0 * z));
        // Carga perpendicular no nó sem barra nessa direção: recusada.
        let pushed = [[0.0, 0.0], [0.0, 0.0], [0.0, -p], [0.0, -1.0]];
        assert_eq!(
            solve(&nodes, &members, &supports, &pushed)
                .unwrap_err()
                .code,
            "stm_singular"
        );
    }

    #[test]
    fn geometry_helpers() {
        let tol = 1.0e-6;
        let square = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let none: [Vec<P2>; 0] = [];
        assert!(!segment_in_concrete(
            &square,
            &none,
            [-1.0, 0.5],
            [0.5, 0.5],
            tol
        ));
        assert!(segment_in_concrete(
            &square,
            &none,
            [0.2, 0.2],
            [0.8, 0.8],
            tol
        ));
        // Ao longo da aresta: na borda, aceito.
        assert!(segment_in_concrete(
            &square,
            &none,
            [0.0, 0.0],
            [1.0, 0.0],
            tol
        ));
        // Abertura atravessada pela diagonal, só tocando vértices: o ponto
        // médio da barra fica fora dela, mas um pedaço passa por dentro.
        let hole = vec![vec![[1.25, 1.0], [1.75, 1.0], [1.75, 1.4], [1.25, 1.4]]];
        let plate = [[0.0, 0.0], [4.0, 0.0], [4.0, 1.6], [0.0, 1.6]];
        assert!(!segment_in_concrete(
            &plate,
            &hole,
            [0.0, 0.0],
            [2.0, 1.6],
            tol
        ));
        // Encostada nas arestas esquerda ou direita da abertura: as duas
        // aceitas (simetria da borda).
        assert!(segment_in_concrete(
            &plate,
            &hole,
            [1.25, 0.2],
            [1.25, 1.5],
            tol
        ));
        assert!(segment_in_concrete(
            &plate,
            &hole,
            [1.75, 0.2],
            [1.75, 1.5],
            tol
        ));
        // Contorno em E: a barra passa pelos vértices dos dentes e cruza
        // dois vazios.
        let e = [
            [0.0, 0.0],
            [5.0, 0.0],
            [5.0, 2.0],
            [4.0, 2.0],
            [4.0, 1.0],
            [3.0, 1.0],
            [3.0, 2.0],
            [2.0, 2.0],
            [2.0, 1.0],
            [1.0, 1.0],
            [1.0, 2.0],
            [0.0, 2.0],
        ];
        assert!(!segment_in_concrete(&e, &none, [0.5, 2.0], [4.5, 2.0], tol));
        assert!(segment_in_concrete(&e, &none, [0.5, 1.0], [4.5, 1.0], tol));
        assert!(in_concrete(&plate, &hole, [1.25, 1.2], tol));
        assert!(!in_concrete(&plate, &hole, [1.5, 1.2], tol));
        close(anchorage_length(0.0125, 300.0e6, 2.5e6), 0.375);
    }
}
