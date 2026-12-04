# Leitura direta de IFC na PRU-018

O leitor Rust `prumo_domain::ifc_reader` recebe o conteúdo STEP (ISO 10303-21) de um arquivo IFC2X3, IFC4 ou IFC4X3, calcula seu SHA-256 e produz uma leitura de referência. A operação `import_ifc` (interface e MCP) alimenta o mesmo registro, histórico e comparação por GUID da reimportação já existente. Nenhuma peça é criada; a promoção continua exigindo escolha explícita de material, seção e confirmação de hipóteses.

## Perfil implementado

- Sintaxe STEP completa da seção DATA: inteiros, reais com expoente, texto com apóstrofo duplicado e diretivas `\S\`, `\X\`, `\X2\`, `\X4\` e `\P?\`, enumerações, binários, referências, valores omitidos e derivados, valores tipados e instâncias complexas. Comentários em qualquer posição. Conteúdo após `END-ISO-10303-21;` é recusado.
- Limites: 8 MiB, 400.000 entidades, 32 níveis de aninhamento, 32.768 caracteres por texto, cadeia de 64 posicionamentos, 2.000 candidatos e 16.000 itens no inventário. Referências órfãs, entidades repetidas e GUID repetido ou inválido recusam o arquivo inteiro.
- Esquemas `IFC2X3`, `IFC4`, `IFC4X3` e variantes `IFC4X3_*`. Outros esquemas são recusados.
- Unidade de comprimento do `IfcProject`: `IfcSIUnit` com prefixo ou `IfcConversionBasedUnit` com `IfcMeasureWithUnit` (por exemplo pé = 0,3048 m). Sem unidade declarada, ou com mais de uma, o arquivo é recusado; o leitor não presume milímetro.
- Posicionamento: cadeia de `IfcLocalPlacement` com `IfcAxis2Placement3D`/`2D`, ortonormalizado e com a regra `IfcFirstProjAxis` para `RefDirection` omitida. Ciclos viram pendência localizada.
- Eixo de `IfcColumn`, `IfcBeam`, `IfcMember` (e variantes `StandardCase`): representação `Axis` (`IfcPolyline` ou `IfcIndexedPolyCurve`) ou corpo `IfcExtrudedAreaSolid` com perfil paramétrico centrado ou deslocado, perfil arbitrário poligonal (centro dos vértices, marcado como aproximado), `IfcBooleanClippingResult` (eixo da extrusão base, marcado) e `IfcMappedItem` com operador cartesiano uniforme.
- Pavimentos (`IfcBuildingStorey`, cota convertida), contenção espacial, materiais (`IfcMaterial`, listas, conjuntos de camadas, perfis e constituintes), propriedades simples de `IfcPropertySet` e ferramenta do `IfcApplication`.
- Georreferência registrada sem ser aplicada às coordenadas: `IfcMapConversion` com `IfcProjectedCRS` (unidade de mapa do CRS ou, na falta, a do projeto) e, no IFC2x3, latitude, longitude e elevação do `IfcSite`.
- Paredes, lajes, instalações, proxies e demais produtos ficam no inventário como referência identificada, com GUID, tipo, nome, pavimento e motivo. Elementos estruturais sem eixo interpretável também. A contagem por tipo de entidade acompanha a leitura.

## Fora do perfil

B-rep, superfícies, extrusões por curva, operadores não uniformes, `IfcGridPlacement`, posicionamentos lineares do IFC4.3 e materiais herdados apenas do tipo (`IfcRelDefinesByType`) não são interpretados; o elemento vira pendência ou referência. A leitura não valida o arquivo contra o esquema EXPRESS completo nem certifica modelo analítico.

## Reuso e procedência

| Componente | Decisão e motivo |
| --- | --- |
| [ruststep 0.4.0](https://github.com/ricosjp/ruststep) | Já adotado no ensaio isolado da PRU-003 (Apache-2.0). Rejeitado para a importação: o ensaio registrou que a versão avaliada não aceita escapes de texto STEP, inclusive apóstrofo duplicado e `\X2\`, que geradores reais usam em nomes acentuados. Mantido no worker de qualificação sem alteração. |
| [IfcOpenShell](https://ifcopenshell.org/) | C++ e Python, LGPL-3.0. Referência independente recomendada para conferir os casos de geradores reais. Não incorporado: exigiria adaptador nativo e worker isolado, e a linguagem do produto é Rust (TEC-RUST-01). |
| [web-ifc](https://github.com/ThatOpen/engine_web-ifc) | C++/WASM, MPL-2.0. Não incorporado pelo mesmo motivo de fronteira de linguagem e porque o domínio precisa rodar igual no nativo e no WASM sem runtime JavaScript. |
| [Especificação IFC4.3](https://standards.buildingsmart.org/IFC/RELEASE/IFC4_3/) e ISO 10303-21 | Fonte dos índices de atributos, da regra de eixos padrão e das diretivas de texto. Nenhum texto da especificação incorporado. |

Nenhuma dependência nova foi adicionada; o leitor usa `serde` e `thiserror`, já fixados.

## Contraprovas e pendência

Os três arquivos em `crates/prumo-domain/tests/fixtures/pru018-gerador-*.ifc` foram **escritos à mão** nas convenções típicas de exportadores (IFC2X3 em mm com georreferência do terreno e corpo mapeado com recorte; IFC4 em m com conversão de mapa e edifício girado 90°; IFC4X3 em pés com afastamento de 1.000 ft e unidade de mapa em metros). Os valores esperados foram calculados à mão a partir dos posicionamentos. Eles **não substituem** o critério de arquivos de três geradores reais, que continua pendente: é preciso obter exportações com licença compatível para teste e conferi-las contra uma referência independente (por exemplo IfcOpenShell).

```sh
cargo test -p prumo-domain --test pru018_ifc_reader --test pru018_reimport --locked
cargo test -p prumo-mcp-server --test stdio import_ifc --locked
```
