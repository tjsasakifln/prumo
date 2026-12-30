"""Leitura de contraprova dos arquivos IFC reais da PRU-018 com o IfcOpenShell.

Ferramenta de manutenção, fora do runtime do produto. Registra, por GlobalId, o
tipo, a posição no mundo em metros e o pavimento de cada IfcObject. Não usa
código do Prumo. Requer ifcopenshell 0.9.0.

Uso: python scripts/ifc_reference.py
"""

import hashlib
import json
from pathlib import Path

import ifcopenshell
import ifcopenshell.util.element as element
import ifcopenshell.util.placement as placement
import ifcopenshell.util.unit as unit

REAL = Path(__file__).resolve().parent.parent / "crates/prumo-domain/fixtures/ifc/real"


def storey(product):
    container = element.get_container(product) if product.is_a("IfcElement") else None
    while container is not None and not container.is_a("IfcBuildingStorey"):
        container = element.get_aggregate(container)
    return container.GlobalId if container else None


result = {}
for path in sorted(REAL.glob("*.ifc")):
    file = ifcopenshell.open(str(path))
    scale = unit.calculate_unit_scale(file)
    objects = {}
    for product in file.by_type("IfcObject"):
        if product.is_a("IfcProject"):
            continue
        local = getattr(product, "ObjectPlacement", None)
        position = None
        if local:
            position = [round(float(v) * scale, 9) for v in placement.get_local_placement(local)[:3, 3]]
        objects[product.GlobalId] = {
            "type": product.is_a().upper(),
            "position_m": position,
            "is_element": product.is_a("IfcElement"),
            "storey": storey(product),
        }
    result[path.name] = {
        "sha256": hashlib.sha256(path.read_bytes()).hexdigest(),
        "metres_per_unit": scale,
        "objects": objects,
    }
(REAL / "ifcopenshell.json").write_text(
    json.dumps(result, ensure_ascii=False, indent=1, sort_keys=True) + "\n", encoding="utf-8"
)
