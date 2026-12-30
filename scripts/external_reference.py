"""Referência numérica externa das PRU-021, PRU-022, PRU-023, PRU-025, PRU-026, PRU-028 e PRU-029.

Ferramenta de manutenção, fora do runtime do produto (REQ-15). Escreve modelos no
contrato JSON público `AnalysisInput` e os resolve com motores de terceiros que
não compartilham código com o Prumo:

- OpenSees (openseespy 3.8.0.0), pórticos, treliças, molas, cascas, modos próprios
  e segunda ordem geométrica;
- PyNite (PyNiteFEA 3.4.0, MIT), pórticos Euler-Bernoulli, como segunda opinião.

Nenhum dos dois é distribuído nem ligado ao produto: só números de saída entram
no repositório. As tolerâncias ficam em `protocol.json`, escrito por `protocol`
e versionado antes da primeira comparação; `reference` não as altera.

Uso: python scripts/external_reference.py protocol|reference
"""

import json
import math
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "crates/prumo-verification/fixtures/external"
E_STEEL, G_STEEL = 200.0e9, 80.0e9
E_CONC, NU_CONC = 30.0e9, 0.2
G_CONC = E_CONC / (2 * (1 + NU_CONC))

SETTINGS = {
    "max_dofs": 200_000,
    "max_memory_bytes": 1 << 30,
    "pivot_tolerance": 1.0e-13,
    "max_condition_estimate": 1.0e11,
    "residual_tolerance": 1.0e-10,
    "equilibrium_tolerance": 1.0e-8,
    "stations_per_member": 11,
    "euler_bernoulli_min_slenderness": 10.0,
}

# ------------------------------------------------------------ vetores


def sub(a, b):
    return [x - y for x, y in zip(a, b)]


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def cross(a, b):
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]


def unit(a):
    n = math.sqrt(dot(a, a))
    return [x / n for x in a]


# ------------------------------------------------------------ montagem


def rectangle(b, h, shear=False):
    """Seção b (y local) × h (z local). J pela série truncada usual de Roark."""
    long, short = max(b, h), min(b, h)
    r = short / long
    j = long * short**3 * (1 / 3 - 0.21 * r * (1 - r**4 / 12))
    a = b * h
    return {
        "area_m2": a,
        "iy_m4": b * h**3 / 12,
        "iz_m4": h * b**3 / 12,
        "torsion_j_m4": j,
        "shear_area_y_m2": 5 / 6 * a if shear else None,
        "shear_area_z_m2": 5 / 6 * a if shear else None,
        "depth_y_m": b,
        "depth_z_m": h,
    }


def member(name, start, end, positions, section, e, g, behavior="frame", timoshenko=False, release=()):
    """`release`: pares (extremidade 0 ou 1, grau local 0 a 5) liberados."""
    axis = unit(sub(positions[end], positions[start]))
    up = [0.0, 0.0, 1.0] if abs(axis[2]) < 0.9 else [1.0, 0.0, 0.0]
    local_y = unit(cross(up, axis))
    ends = [["continuous"] * 6, ["continuous"] * 6]
    for end_index, dof in release:
        ends[end_index][dof] = "released"
    return {
        "id": name,
        "start_node": start,
        "end_node": end,
        "local_y": local_y,
        "behavior": behavior,
        "formulation": "timoshenko" if timoshenko else "euler_bernoulli",
        "formulation_justification": None if timoshenko else "Mesma hipótese nos motores comparados.",
        "torsion": "saint_venant",
        "material": {"elastic_modulus_pa": e, "shear_modulus_pa": g, "thermal_expansion_per_k": None},
        "section": {"constant": {"properties": section}},
        "releases": ends,
        "offsets_m": [[0.0] * 3, [0.0] * 3],
    }


def model(label, positions, members, supports, loads, shells=()):
    data = {
        "schema_version": 1,
        "units": "SI",
        "label": label,
        "nodes": [{"id": n, "position_m": p} for n, p in positions.items()],
        "members": members,
        "supports": [{"node": n, "axes": None, "conditions": c} for n, c in supports.items()],
        "load_cases": [{"id": "caso", "loads": loads}],
        "settings": SETTINGS,
    }
    if shells:
        data["shells"] = list(shells)
    return data


def nodal(node, force=(0, 0, 0), moment=(0, 0, 0)):
    return {"nodal": {"node": node, "force_n": [float(x) for x in force], "moment_nm": [float(x) for x in moment]}}


def uniform(name, q):
    q = [float(x) for x in q]
    return {"distributed": {"member": name, "frame": "global", "start_n_per_m": q, "end_n_per_m": q}}


FIXED = ["fixed"] * 6
PINNED = ["fixed"] * 3 + ["free"] * 3


def spatial_frame(timoshenko):
    """Pórtico de dois pavimentos, planta irregular, viga inclinada, sem simetria."""
    plan = {"a": (0.0, 0.0), "b": (5.0, 0.0), "c": (5.5, 4.0), "d": (0.0, 4.5)}
    p = {}
    for level, z in enumerate((0.0, 3.0, 6.2)):
        for k, (x, y) in plan.items():
            p[f"{k}{level}"] = [x, y, z]
    p["e2"] = [8.0, 2.0, 7.0]
    # Seções curtas em relação ao vão na variante com cisalhamento.
    column = rectangle(0.4, 0.5, timoshenko) if timoshenko else rectangle(0.25, 0.25)
    beam = rectangle(0.3, 0.7, timoshenko) if timoshenko else rectangle(0.2, 0.3)
    m, loads = [], []

    def add(a, b, section):
        name = f"{a}-{b}"
        m.append(member(name, a, b, p, section, E_CONC, G_CONC, timoshenko=timoshenko))
        return name

    for level in (0, 1):
        for k in plan:
            add(f"{k}{level}", f"{k}{level + 1}", column)
    for level in (1, 2):
        for a, b in (("a", "b"), ("b", "c"), ("c", "d"), ("d", "a")):
            loads.append(uniform(add(f"{a}{level}", f"{b}{level}", beam), (0, 0, -12e3)))
    for a in ("b2", "c2"):
        loads.append(uniform(add(a, "e2", beam), (800.0, -500.0, -4e3)))
    loads += [
        nodal("a1", (15e3, 4e3, 0)),
        nodal("d2", (22e3, -6e3, -10e3), (1e3, 2e3, -3e3)),
        nodal("e2", (0, 7e3, -9e3)),
    ]
    supports = {f"{k}0": FIXED for k in plan}
    supports["c0"] = PINNED
    return model("Pórtico espacial irregular", p, m, supports, loads)


def released_frame():
    """Pórtico plano no espaço com rótula, mola de rotação na base e recalque elástico."""
    p = {
        "a": [0.0, 0.0, 0.0],
        "b": [0.0, 0.0, 4.0],
        "c": [6.0, 0.0, 5.0],
        "d": [6.0, 0.0, 0.0],
        "f": [6.0, 5.0, 5.0],
        "g": [6.0, 5.0, 0.0],
    }
    s, w = rectangle(0.15, 0.3), rectangle(0.12, 0.25)
    m = [
        member("ab", "a", "b", p, s, E_STEEL, G_STEEL),
        member("bc", "b", "c", p, w, E_STEEL, G_STEEL, release=[(1, 4), (1, 5)]),
        member("dc", "d", "c", p, s, E_STEEL, G_STEEL),
        member("cf", "c", "f", p, w, E_STEEL, G_STEEL, release=[(0, 4), (0, 5)]),
        member("gf", "g", "f", p, s, E_STEEL, G_STEEL),
    ]
    supports = {
        "a": ["fixed", "fixed", "fixed", "fixed", {"spring": {"stiffness_si": 4.0e6}}, "fixed"],
        "d": ["fixed", "fixed", {"spring": {"stiffness_si": 2.0e7}}, "fixed", "fixed", "fixed"],
        "g": FIXED,
    }
    loads = [
        uniform("bc", (0, 0, -9e3)),
        uniform("cf", (0, 0, -6e3)),
        nodal("b", (18e3, 5e3, 0)),
        nodal("f", (0, -7e3, -20e3)),
    ]
    return model("Pórtico com rótulas e molas", p, m, supports, loads)


def space_truss():
    p = {
        "a": [0.0, 0.0, 0.0],
        "b": [4.0, 0.0, 0.0],
        "c": [4.4, 3.6, 0.0],
        "d": [0.0, 3.0, 0.2],
        "e": [1.2, 1.0, 3.0],
        "f": [3.4, 1.8, 3.3],
    }
    pairs = ["ae", "be", "de", "bf", "cf", "df", "ef", "af", "ce"]
    m = [
        member(q, q[0], q[1], p, rectangle(0.03 + 0.004 * i, 0.03), E_STEEL, G_STEEL, "truss")
        for i, q in enumerate(pairs)
    ]
    loads = [nodal("e", (12e3, -5e3, -40e3)), nodal("f", (-3e3, 9e3, -25e3))]
    return model("Treliça espacial irregular", p, m, {k: PINNED for k in "abcd"}, loads)


def floor(step, lateral):
    """Laje em L 6 × 6 m com abertura, sobre seis pilares: cascas e barras com nós comuns."""
    n = round(1 / step)
    t, height, size = 0.16, 3.0, 6 * n
    inside = lambda i, j: not (i >= 4 * n and j >= 3 * n) and not (n <= i < 2 * n and 3 * n <= j < 4 * n)
    cells = [(i, j) for j in range(size) for i in range(size) if inside(i, j)]
    name = lambda i, j: f"n{i}_{j}"
    p, shells, loads = {}, [], []
    for i, j in cells:
        corners = [(i, j), (i + 1, j), (i + 1, j + 1), (i, j + 1)]
        for a, b in corners:
            p.setdefault(name(a, b), [a / n, b / n, height])
        shells.append(
            {
                "id": f"s{i}_{j}",
                "region": "laje",
                "nodes": [name(a, b) for a, b in corners],
                "thickness_m": t,
                "material": {"elastic_modulus_pa": E_CONC, "poisson_ratio": NU_CONC},
                "normal": [0.0, 0.0, 1.0],
                "local_x": [1.0, 0.0, 0.0],
                "formulation": "mitc4",
            }
        )
        if not lateral:
            loads.append({"shell_traction": {"shell": f"s{i}_{j}", "traction_pa": [0.0, 0.0, -7.5e3]}})
    m, supports = [], {}
    section = rectangle(0.3, 0.3)
    for x, y in ((0, 0), (4, 0), (6, 0), (0, 6), (4, 6), (6, 3)):
        base, top = f"b{x}_{y}", name(x * n, y * n)
        p[base] = [float(x), float(y), 0.0]
        m.append(member(f"p{x}_{y}", base, top, p, section, E_CONC, G_CONC))
        supports[base] = FIXED
    if lateral:
        loads += [nodal(name(0, 0), (60e3, 0, 0)), nodal(name(6 * n, 0), (0, 40e3, 0))]
    return model("Pavimento em L com abertura", p, m, supports, loads, shells)


def shaft(d):
    """Seção circular: J = Iy + Iz, a mesma inércia polar de massa nos dois motores."""
    a, i = math.pi * d**2 / 4, math.pi * d**4 / 64
    return {
        "area_m2": a,
        "iy_m4": i,
        "iz_m4": i,
        "torsion_j_m4": 2 * i,
        "shear_area_y_m2": None,
        "shear_area_z_m2": None,
        "depth_y_m": d,
        "depth_z_m": d,
    }


def portal(section):
    """Pórtico espacial de um pavimento, planta em trapézio, sem simetria."""
    plan = {"a": (0.0, 0.0), "b": (5.0, 0.0), "c": (6.0, 4.0), "d": (0.0, 3.5)}
    p = {k + "0": [x, y, 0.0] for k, (x, y) in plan.items()}
    p |= {k + "1": [x, y, 4.0] for k, (x, y) in plan.items()}
    pairs = [(k + "0", k + "1") for k in plan]
    pairs += [("a1", "b1"), ("b1", "c1"), ("c1", "d1"), ("d1", "a1")]
    m = [member(f"{a}-{b}", a, b, p, section, E_STEEL, G_STEEL) for a, b in pairs]
    return p, m, {k + "0": FIXED for k in plan}


ORIGIN = {"source": "Ensaio externo", "justification": "Valor fixado no protocolo."}
DENSITY = 7850.0


def modal_model(kind, segments):
    p, m, supports = portal(shaft(0.2))
    data = model("Modos do pórtico", p, m, supports, [nodal("a1", (1e3, 0, 0))])
    nodal_mass = [
        {"id": n, "node": n, "translational_kg": [w] * 3, "rotational_kg_m2": [0.0] * 3, "origin": ORIGIN}
        for n, w in (("a1", 800.0), ("b1", 1500.0), ("c1", 1100.0), ("d1", 600.0))
    ]
    density = [
        {"id": b["id"], "target": {"member": b["id"]}, "density_kg_per_m3": DENSITY, "origin": ORIGIN} for b in m
    ]
    data["settings"] = SETTINGS | {
        "modal": {
            "modes": 6,
            "mass_matrix": kind,
            "segments_per_member": segments,
            "max_iterations": 200,
            "participation": {"directions": ["x", "y"], "minimum_ratio": 0.5, "origin": ORIGIN},
            "mass": {"density": density if kind == "consistent" else [], "nodal": nodal_mass, "load_cases": []},
        }
    }
    return data


def dynamic_model():
    """Pórtico com massas nodais, aceleração de base em X com pulsos e Rayleigh."""
    data = modal_model("lumped", 1)
    data["label"] = "Histórico do pórtico"
    # Doze graus de translação: todos os modos, sem truncamento.
    data["settings"]["modal"]["modes"] = 12
    data["settings"]["modal"]["participation"]["minimum_ratio"] = 0.99
    pulses = [[0.0, 0.0], [0.05, 2.0], [0.12, -1.5], [0.2, 2.5], [0.3, -2.0], [0.42, 0.8], [0.5, 0.0]]
    data["settings"]["dynamic"] = {
        "damping": {"rayleigh": {"mass_per_s": 1.2, "stiffness_s": 2.0e-4, "origin": ORIGIN}},
        "histories": [
            {
                "id": "base",
                "excitation": {"base_acceleration": {"direction": "x"}},
                "signal": {"points": {"points": pulses}},
                "step_s": HISTORY_STEP,
                "duration_s": 1.5,
                "monitor": ["b1", "c1"],
                "origin": ORIGIN,
            }
        ],
    }
    return data


HISTORY_STEP = 2.0e-4
#: Newmark de aceleração média: subpassos por passo comparado.
NEWMARK_SUBSTEPS = 4


def second_order(formulation, scale):
    p, m, supports = portal(shaft(0.12))
    loads = [
        nodal("a1", (6e3 * scale, 2e3 * scale, -90e3 * scale)),
        nodal("b1", (0, 0, -140e3 * scale)),
        nodal("c1", (0, 3e3 * scale, -110e3 * scale)),
        nodal("d1", (0, 0, -70e3 * scale)),
    ]
    data = model("Segunda ordem do pórtico", p, m, supports, loads)
    data["settings"] = SETTINGS | {
        "nonlinear": {
            "formulation": formulation,
            "segments_per_member": SEGMENTS,
            "load_steps": 10,
            "max_iterations": 50,
            "force_tolerance": 1.0e-9,
            "displacement_tolerance": 1.0e-9,
            "energy_tolerance": 1.0e-14,
            "max_active_set_iterations": 20,
        }
    }
    return data


#: Trechos por barra nos dois motores, na segunda ordem.
SEGMENTS = 16


def cases():
    """id -> (modelo, motores, tolerâncias relativas à maior grandeza do grupo, motivo)."""
    exact = "Mesma formulação discreta exata nos nós; só há arredondamento e solução linear."
    plate = (
        "Mesma malha e mesmo tipo de elemento (MITC4), com tratamentos próprios de membrana, giro no "
        "plano e carga; a tolerância cobre essa diferença de formulação, não a de discretização."
    )
    tight = {"translation": 1e-6, "rotation": 1e-6, "reaction_force": 1e-6, "reaction_moment": 1e-6, "member_end_force": 1e-6, "member_end_moment": 1e-6}
    shell = {"translation": 2e-2, "rotation": 2e-2, "reaction_force": 2e-2, "reaction_moment": 5e-2, "member_end_force": 2e-2, "member_end_moment": 5e-2}
    modes = {"frequency": 1e-6, "effective_mass": 1e-6}
    curved = {"translation": 5e-3, "rotation": 5e-3, "reaction_force": 5e-3, "reaction_moment": 5e-3}
    return {
        "frame-euler-bernoulli": (spatial_frame(False), ["opensees", "pynite"], tight, exact),
        "frame-timoshenko": (spatial_frame(True), ["opensees"], tight, exact),
        "frame-releases-springs": (released_frame(), ["opensees", "pynite"], tight, exact),
        "space-truss": (space_truss(), ["opensees"], tight, exact),
        "floor-gravity": (floor(0.5, False), ["opensees"], shell, plate),
        "floor-lateral": (floor(0.5, True), ["opensees"], shell, plate),
        "modal-nodal-mass": (modal_model("lumped", 1), ["opensees"], modes, "Só massas nodais: a mesma matriz de rigidez e de massa nos dois motores."),
        "modal-consistent": (modal_model("consistent", 4), ["opensees"], modes, "Massa consistente de Hermite com quatro trechos por barra nos dois motores; seção circular, em que J é a inércia polar."),
        "second-order-p-delta": (second_order("p_delta", 1.0), ["opensees"], curved, "Formulações geométricas diferentes (matriz geométrica consistente e P-Delta de corda) com 16 trechos por barra; a tolerância cobre a diferença de discretização."),
        "second-order-corotational": (second_order("corotational", 1.6), ["opensees"], curved, "Corrotacionais independentes com 16 trechos por barra e deslocamentos da ordem de um centésimo da altura ou maiores."),
        "history-base": (dynamic_model(), ["opensees"], {"history_displacement": 1e-3, "history_base_force": 2e-3}, "Integração direta de Newmark com aceleração média (erro de ordem 2 no tempo) no OpenSees contra superposição de todos os modos com integração exata; a tolerância cobre o alongamento de período do Newmark."),
    }


# ------------------------------------------------------------ motores


def local_axes(data, m):
    p = {n["id"]: n["position_m"] for n in data["nodes"]}
    x = unit(sub(p[m["end_node"]], p[m["start_node"]]))
    y = m["local_y"]
    return x, y, cross(x, y)


def solve_opensees(data):
    import openseespy.opensees as ops

    ops.wipe()
    ops.model("basic", "-ndm", 3, "-ndf", 6)
    tag = {n["id"]: i + 1 for i, n in enumerate(data["nodes"])}
    for n in data["nodes"]:
        ops.node(tag[n["id"]], *n["position_m"])
    rotational = set()
    for m in data["members"]:
        if m["behavior"] == "frame":
            rotational |= {m["start_node"], m["end_node"]}
    for s in data.get("shells", []):
        rotational |= set(s["nodes"])
    ground, springs = len(tag), []
    supports = {s["node"]: s["conditions"] for s in data["supports"]}
    for n in tag:
        conditions = supports.get(n, ["free"] * 6)
        flags = [int(c == "fixed") for c in conditions]
        if n not in rotational:  # nó só de treliça: rotações fora do modelo
            flags[3:] = [1, 1, 1]
        if any(flags):
            ops.fix(tag[n], *flags)
        for dof, c in enumerate(conditions):
            if isinstance(c, dict):
                springs.append((n, dof, c["spring"]["stiffness_si"]))
    element = 0
    spring_elements = []
    p = {n["id"]: n["position_m"] for n in data["nodes"]}
    for n, dof, k in springs:
        ground += 1
        element += 1
        ops.node(ground, *p[n])
        ops.fix(ground, 1, 1, 1, 1, 1, 1)
        ops.uniaxialMaterial("Elastic", element, k)
        ops.element("zeroLength", element, ground, tag[n], "-mat", element, "-dir", dof + 1)
        spring_elements.append((n, dof, k))
    member_tag, axes = {}, {}
    for m in data["members"]:
        element += 1
        member_tag[m["id"]] = element
        axes[m["id"]] = local_axes(data, m)
        s = m["section"]["constant"]["properties"]
        e, g = m["material"]["elastic_modulus_pa"], m["material"]["shear_modulus_pa"]
        a, b = tag[m["start_node"]], tag[m["end_node"]]
        if m["behavior"] == "truss":
            ops.uniaxialMaterial("Elastic", element, e)
            ops.element("Truss", element, a, b, s["area_m2"], element)
            continue
        ops.geomTransf("Linear", element, *axes[m["id"]][2])
        if m["formulation"] == "timoshenko":
            ops.element("ElasticTimoshenkoBeam", element, a, b, e, g, s["area_m2"], s["torsion_j_m4"], s["iy_m4"], s["iz_m4"], s["shear_area_y_m2"], s["shear_area_z_m2"], element)
            continue
        code = lambda dof: int(m["releases"][0][dof] == "released") + 2 * int(m["releases"][1][dof] == "released")
        ops.element("elasticBeamColumn", element, a, b, s["area_m2"], e, g, s["torsion_j_m4"], s["iy_m4"], s["iz_m4"], element, "-releasez", code(5), "-releasey", code(4))
    sections = {}
    shell_nodes = {}
    for s in data.get("shells", []):
        element += 1
        key = (s["thickness_m"], s["material"]["elastic_modulus_pa"], s["material"]["poisson_ratio"])
        if key not in sections:
            sections[key] = len(sections) + 1
            ops.section("ElasticMembranePlateSection", sections[key], key[1], key[2], key[0], 0.0)
        ops.element("ShellMITC4", element, *[tag[n] for n in s["nodes"]], sections[key])
        shell_nodes[s["id"]] = s["nodes"]
    ops.timeSeries("Linear", 1)
    ops.pattern("Plain", 1, 1)
    for load in data["load_cases"][0]["loads"]:
        (kind, v), = load.items()
        if kind == "nodal":
            ops.load(tag[v["node"]], *v["force_n"], *v["moment_nm"])
        elif kind == "distributed":
            x, y, z = axes[v["member"]]
            q = v["start_n_per_m"]
            ops.eleLoad("-ele", member_tag[v["member"]], "-type", "-beamUniform", dot(q, y), dot(q, z), dot(q, x))
        elif kind == "shell_traction":  # elementos quadrados: um quarto por nó
            corners = [p[n] for n in shell_nodes[v["shell"]]]
            area = abs((corners[2][0] - corners[0][0]) * (corners[2][1] - corners[0][1]))
            for n in shell_nodes[v["shell"]]:
                ops.load(tag[n], *[t * area / 4 for t in v["traction_pa"]], 0, 0, 0)
    ops.system("UmfPack")
    ops.numberer("RCM")
    ops.constraints("Plain")
    ops.integrator("LoadControl", 1.0)
    ops.algorithm("Linear")
    ops.analysis("Static")
    if ops.analyze(1) != 0:
        raise SystemExit("OpenSees não resolveu " + data["label"])
    ops.reactions()
    displacements = {n: list(ops.nodeDisp(t)) for n, t in tag.items()}
    for n in tag:
        if n not in rotational:
            displacements[n] = displacements[n][:3]
    reactions = {n: list(ops.nodeReaction(tag[n])) for n in supports}
    for n, dof, k in spring_elements:
        reactions[n][dof] = -k * displacements[n][dof]
    ends = {}
    for m in data["members"]:
        if m["behavior"] == "truss":
            force = ops.eleResponse(member_tag[m["id"]], "axialForce")[0]
            ends[m["id"]] = [-force, 0, 0, 0, 0, 0, force, 0, 0, 0, 0, 0]
        else:
            ends[m["id"]] = list(ops.eleResponse(member_tag[m["id"]], "localForces"))
    return {"displacements": displacements, "reactions": reactions, "member_end_forces": ends}


def solve_pynite(data):
    from Pynite import FEModel3D

    fe = FEModel3D()
    for n in data["nodes"]:
        fe.add_node(n["id"], *n["position_m"])
    for m in data["members"]:
        s = m["section"]["constant"]["properties"]
        e, g = m["material"]["elastic_modulus_pa"], m["material"]["shear_modulus_pa"]
        fe.add_material("M" + m["id"], e, g, 0.2, 0.0)
        fe.add_section("S" + m["id"], s["area_m2"], s["iy_m4"], s["iz_m4"], s["torsion_j_m4"])
        fe.add_member(m["id"], m["start_node"], m["end_node"], "M" + m["id"], "S" + m["id"])
        # PyNite escolhe os próprios eixos; gira-se até o y declarado.
        x, y, _ = local_axes(data, m)
        t = fe.members[m["id"]].T()
        y0, z0 = [float(v) for v in t[1, 0:3]], [float(v) for v in t[2, 0:3]]
        fe.members[m["id"]].rotation = math.degrees(math.atan2(dot(y, z0), dot(y, y0)))
        t = fe.members[m["id"]].T()
        if max(abs(float(t[1, k]) - y[k]) for k in range(3)) > 1e-9:
            raise SystemExit("PyNite: eixo local não reproduzido em " + m["id"])
        released = [[c == "released" for c in end] for end in m["releases"]]
        fe.def_releases(m["id"], *released[0], *released[1])
    springs = []
    for s in data["supports"]:
        fe.def_support(s["node"], *[c == "fixed" for c in s["conditions"]])
        for dof, c in enumerate(s["conditions"]):
            if isinstance(c, dict):
                label = ["DX", "DY", "DZ", "RX", "RY", "RZ"][dof]
                fe.def_support_spring(s["node"], label, c["spring"]["stiffness_si"])
                springs.append((s["node"], dof, c["spring"]["stiffness_si"]))
    for load in data["load_cases"][0]["loads"]:
        (kind, v), = load.items()
        if kind == "nodal":
            for direction, value in zip(("FX", "FY", "FZ", "MX", "MY", "MZ"), v["force_n"] + v["moment_nm"]):
                if value:
                    fe.add_node_load(v["node"], direction, value)
        else:
            for direction, value in zip(("FX", "FY", "FZ"), v["start_n_per_m"]):
                if value:
                    fe.add_member_dist_load(v["member"], direction, value, value)
    fe.analyze(check_statics=False)
    combo = "Combo 1"
    displacements = {n: [float(getattr(node, k)[combo]) for k in ("DX", "DY", "DZ", "RX", "RY", "RZ")] for n, node in fe.nodes.items()}
    reactions = {}
    for s in data["supports"]:
        node = fe.nodes[s["node"]]
        reactions[s["node"]] = [float(getattr(node, "Rxn" + k)[combo]) for k in ("FX", "FY", "FZ", "MX", "MY", "MZ")]
    for n, dof, k in springs:
        reactions[n][dof] = -k * displacements[n][dof]
    ends = {m["id"]: [float(v) for v in fe.members[m["id"]].f(combo).flatten()] for m in data["members"]}
    return {"displacements": displacements, "reactions": reactions, "member_end_forces": ends}


def subdivided(data, segments, transformation, rho=0.0, consistent=False):
    """Pórtico de barras retas no OpenSees, com `segments` elementos por barra."""
    import openseespy.opensees as ops

    ops.wipe()
    ops.model("basic", "-ndm", 3, "-ndf", 6)
    tag = {n["id"]: i + 1 for i, n in enumerate(data["nodes"])}
    p = {n["id"]: n["position_m"] for n in data["nodes"]}
    for n, t in tag.items():
        ops.node(t, *p[n])
    for s in data["supports"]:
        ops.fix(tag[s["node"]], *[int(c == "fixed") for c in s["conditions"]])
    following, element = len(tag), 0
    for i, m in enumerate(data["members"], 1):
        ops.geomTransf(transformation, i, *local_axes(data, m)[2])
        a, b = p[m["start_node"]], p[m["end_node"]]
        chain = [tag[m["start_node"]]]
        for k in range(1, segments):
            following += 1
            ops.node(following, *[u + (v - u) * k / segments for u, v in zip(a, b)])
            chain.append(following)
        chain.append(tag[m["end_node"]])
        s = m["section"]["constant"]["properties"]
        e, g = m["material"]["elastic_modulus_pa"], m["material"]["shear_modulus_pa"]
        mass = ["-mass", rho * s["area_m2"], "-cMass"] if consistent else []
        for u, v in zip(chain, chain[1:]):
            element += 1
            ops.element("elasticBeamColumn", element, u, v, s["area_m2"], e, g, s["torsion_j_m4"], s["iy_m4"], s["iz_m4"], i, *mass)
    return ops, tag


def solve_modes(data):
    settings = data["settings"]["modal"]
    consistent = settings["mass_matrix"] == "consistent"
    ops, tag = subdivided(data, settings["segments_per_member"], "Linear", DENSITY, consistent)
    for source in settings["mass"]["nodal"]:
        ops.mass(tag[source["node"]], *source["translational_kg"], *source["rotational_kg_m2"])
    values = ops.eigen("-genBandArpack", settings["modes"])
    properties = ops.modalProperties("-return")
    return {
        "frequencies_hz": [math.sqrt(v) / (2 * math.pi) for v in values],
        "effective_mass_kg": [list(row) for row in zip(*[properties[k] for k in ("partiMassMX", "partiMassMY", "partiMassMZ")])],
    }


def solve_second_order(data):
    settings = data["settings"]["nonlinear"]
    transformation = {"p_delta": "PDelta", "corotational": "Corotational"}[settings["formulation"]]
    ops, tag = subdivided(data, settings["segments_per_member"], transformation)
    ops.timeSeries("Linear", 1)
    ops.pattern("Plain", 1, 1)
    for load in data["load_cases"][0]["loads"]:
        v = load["nodal"]
        ops.load(tag[v["node"]], *v["force_n"], *v["moment_nm"])
    ops.system("UmfPack")
    ops.numberer("RCM")
    ops.constraints("Plain")
    ops.test("NormDispIncr", 1e-11, 50)
    ops.integrator("LoadControl", 1 / settings["load_steps"])
    ops.algorithm("Newton")
    ops.analysis("Static")
    if ops.analyze(settings["load_steps"]) != 0:
        raise SystemExit("OpenSees não convergiu: " + data["label"])
    ops.reactions()
    return {
        "displacements": {n: list(ops.nodeDisp(t)) for n, t in tag.items()},
        "reactions": {s["node"]: list(ops.nodeReaction(tag[s["node"]])) for s in data["supports"]},
    }


def solve_history(data):
    settings = data["settings"]["dynamic"]
    request, rayleigh = settings["histories"][0], settings["damping"]["rayleigh"]
    ops, tag = subdivided(data, 1, "Linear")
    for source in data["settings"]["modal"]["mass"]["nodal"]:
        ops.mass(tag[source["node"]], *source["translational_kg"], *source["rotational_kg_m2"])
    # Rigidez inicial: C = αM + βK.
    ops.rayleigh(rayleigh["mass_per_s"], 0.0, rayleigh["stiffness_s"], 0.0)
    points = request["signal"]["points"]["points"]
    ops.timeSeries("Path", 1, "-time", *[p[0] for p in points], "-values", *[p[1] for p in points])
    ops.pattern("UniformExcitation", 1, 1, "-accel", 1)
    ops.system("UmfPack")
    ops.numberer("RCM")
    ops.constraints("Plain")
    ops.integrator("Newmark", 0.5, 0.25)
    ops.algorithm("Linear")
    ops.analysis("Transient")
    every = 50
    steps = round(request["duration_s"] / request["step_s"])
    history = {n: [[0.0] * 3] for n in request["monitor"]}
    force = [[0.0] * 3]
    supports = [tag[s["node"]] for s in data["supports"]]
    for k in range(1, steps + 1):
        if ops.analyze(NEWMARK_SUBSTEPS, request["step_s"] / NEWMARK_SUBSTEPS) != 0:
            raise SystemExit("OpenSees não integrou " + data["label"])
        if k % every == 0:
            ops.reactions()
            for n in history:
                history[n].append(list(ops.nodeDisp(tag[n]))[:3])
            force.append([sum(ops.nodeReaction(t, d) for t in supports) for d in (1, 2, 3)])
    return {"every": every, "displacement": history, "base_force": force}


def dispatch_opensees(data):
    if "dynamic" in data["settings"]:
        return solve_history(data)
    if "modal" in data["settings"]:
        return solve_modes(data)
    if "nonlinear" in data["settings"]:
        return solve_second_order(data)
    return solve_opensees(data)


ENGINES = {"opensees": dispatch_opensees, "pynite": solve_pynite}


def write(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")


def rounded(value):
    if isinstance(value, dict):
        return {k: rounded(v) for k, v in value.items()}
    if isinstance(value, list):
        return [rounded(v) for v in value]
    return float(f"{value:.12g}")


def main():
    action = sys.argv[1] if len(sys.argv) == 2 else ""
    # Casos já registrados não são reescritos: o protocolo só cresce.
    if action == "protocol":
        OUT.mkdir(parents=True, exist_ok=True)
        protocol = {
            "schema_version": 1,
            "rule": "Para cada grupo, |prumo - referência| <= tolerância × maior módulo do grupo na referência. Fixado antes da primeira comparação; não pode ser alargado para aprovar um resultado.",
            "engines": {"opensees": "openseespy 3.8.0.0", "pynite": "PyNiteFEA 3.4.0"},
            "cases": {},
        }
        registered = {}
        if (OUT / "protocol.json").exists():
            registered = json.loads((OUT / "protocol.json").read_text(encoding="utf-8"))["cases"]
        for name, (data, engines, tolerances, reason) in cases().items():
            if name in registered:
                protocol["cases"][name] = registered[name]
                continue
            write(OUT / f"{name}.input.json", data)
            protocol["cases"][name] = {"engines": engines, "tolerances": tolerances, "rationale": reason}
        (OUT / "protocol.json").write_text(json.dumps(protocol, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    elif action == "reference":
        protocol = json.loads((OUT / "protocol.json").read_text(encoding="utf-8"))
        for name, spec in protocol["cases"].items():
            data = json.loads((OUT / f"{name}.input.json").read_text(encoding="utf-8"))
            for engine in spec["engines"]:
                if (OUT / f"{name}.{engine}.json").exists():
                    continue
                write(OUT / f"{name}.{engine}.json", rounded(ENGINES[engine](data)))
                print(name, engine)
    else:
        raise SystemExit(__doc__)


main()
