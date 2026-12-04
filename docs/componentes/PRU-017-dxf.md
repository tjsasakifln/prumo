# Leitura de referências DXF na PRU-017

O leitor Rust recebe os bytes de um DXF textual, calcula seu SHA-256 e produz uma inspeção de referência. Não abre caminhos, resolve referências externas, altera o projeto ou promove traços. As coordenadas ainda estão nas unidades do arquivo. O fator de `$INSUNITS` é apenas uma indicação da escala declarada pelo autor. Ausência do cabeçalho, código 0 e código desconhecido não geram fator, mesmo se `$MEASUREMENT` estiver presente. A calibração permanece uma decisão separada.

## Perfil implementado

- Model space em DXF textual UTF-8 ou ASCII, com BOM e terminações LF/CRLF aceitos. Unidades, camadas e traços saem separados.
- `LINE` e os segmentos centrais de `LWPOLYLINE` reta, inclusive polígono fechado em OCS alinhado ao WCS. Largura e espessura não viram contorno de peça.
- `BLOCK` e `INSERT` aninhados, com base local, translação, escalas por eixo e rotação sobre Z. Em cada passo a base é subtraída antes de escalar, evitando perder dimensões pequenas quando a base fica longe da origem. Há apoio a espelhamento por escala negativa.
- Sinal de cor da camada, estado congelado e visibilidade da entidade. A camada 0 de um bloco herda a camada da inserção. Inserção invisível oculta toda a sua descendência. Camadas ausentes da tabela aparecem como não declaradas, sem inventar um estado desligado.
- O relatório enumera omissões, inclusive entidades sem representação, curva de polilinha, OCS não alinhado, matrizes de inserção, papel, referência externa e segmento degenerado. Conteúdo de papel nunca vira candidato do model space.
- Códigos inválidos em campos suportados, seções truncadas, blocos locais sem definição, ciclos e expansões excessivas causam erro, sem devolver uma inspeção parcialmente analisada.
- Limites iniciais de 2 MiB, 80.000 pares, 16 níveis de bloco, 40.000 visitas e 2.000 traços. A coordenada bruta ou final de um traço é limitada a 1e9 em módulo, conforme o contrato de geometria de referência atual. Nenhum DXF binário, codificação legada não UTF-8, arquivo DWG ou Xref externo é aceito como geometria deste perfil.

Um arquivo pode abrir com omissões. A lista não comprova que todos os contornos e cotas da planta foram interpretados. Esta leitura não resolve as pendências de extração de PDF vetorial, PDF raster, vetorização de imagem ou promoção paramétrica de toda uma planta.

## Reuso e procedência

| Componente | Decisão e motivo |
| --- | --- |
| [Autodesk DXF](https://help.autodesk.com/cloudhelp/2024/ENU/AutoCAD-DXF/files/GUID-28FA4CFB-9D5E-4880-9F11-36C97578252F.htm) | Especificação de formato para [INSERT](https://help.autodesk.com/cloudhelp/2024/ENU/AutoCAD-DXF/files/GUID-28FA4CFB-9D5E-4880-9F11-36C97578252F.htm), [BLOCK](https://help.autodesk.com/cloudhelp/2024/ENU/AutoCAD-DXF/files/GUID-66D32572-005A-4E23-8B8B-8726E8C14302.htm), [LAYER](https://help.autodesk.com/cloudhelp/2020/ENU/AutoCAD-DXF/files/GUID-D94802B0-8BE8-4AC9-8054-17197688AFDB.htm), [LWPOLYLINE](https://help.autodesk.com/cloudhelp/2024/ENU/AutoCAD-DXF/files/GUID-748FC305-F3F2-4F74-825A-61F04D757A50.htm) e [INSUNITS](https://help.autodesk.com/cloudhelp/2026/ENU/AutoCAD-Core/files/GUID-A58A87BB-482B-4042-A00A-EEF55A2B4FD8.htm), além das [propriedades herdadas dos blocos](https://help.autodesk.com/cloudhelp/2026/ENU/AutoCAD-Core/files/GUID-25E9F20C-D146-426C-8815-37DF48D2D33F.htm). Nenhum código, descrição integral ou base da Autodesk incorporada. |
| [IxMilia dxf 0.6.2](https://docs.rs/crate/dxf/0.6.2/source/Cargo.toml.orig) | Candidato Rust com licença [MIT](https://github.com/ixmilia/dxf-rs/blob/main/LICENSE.txt). Já oferece leitura DXF/DXB e codificações variadas. O manifesto traz `encoding_rs`, `image` e gerador em build. A decisão neste perfil foi não adicionar o grafo de leitura ampla ao domínio antes de validar consumo de recursos, alvos nativo e WASM, e mapeamento de visibilidade por bloco. Reavaliar primeiro para ampliar DXF e evitar reinventar formatos binários. Nenhum trecho reaproveitado. |
| [ezdxf 1.4.5](https://github.com/mozman/ezdxf/discussions/1428) | Biblioteca Python com licença [MIT](https://github.com/mozman/ezdxf/blob/master/LICENSE). Utilizada apenas para gerar e reler a fixture própria de teste. O leitor incorporado ao produto é Rust e não depende de instalação Python, ezdxf, subprocesso ou binário externo. |
| `sha2` e `uuid` | Dependências já fixadas e inventariadas no workspace. Calculam a identidade do arquivo e identificadores determinísticos de traço, respectivamente. Sem novo pacote ou atualização de lockfile. |

## Contraprovas

A fixture `crates/prumo-domain/tests/fixtures/pru017-ezdxf-reference.dxf` foi escrita pelo ezdxf 1.4.5 em DXF R2010, com dados geométricos próprios. O mesmo gerador reabriu o arquivo usando `virtual_entities()` em cada nível de INSERT e retornou a reta visível (2000, 3000, 0) a (2000, 3200, 0), ou 0,20 m conforme a unidade declarada. A reta na camada desligada termina em (1700, 3000, 0). A referência inclui bloco duas vezes, polilinha com e sem curva, círculo, traço invisível e folha de papel. SHA-256 da fixture `e55f486c2e65b66b85a656f999befb1b5c3025907e875d42b79197814059356a`.

```sh
cargo test -p prumo-domain -p prumo-app --test pru017_dxf --test pru017_dxf_service --locked
cargo clippy -p prumo-domain --test pru017_dxf --locked -- -D warnings
```

As contraprovas incluem unidades ausentes, rotas externas inertes, ciclagem, tamanho máximo, matrizes de INSERT fora do perfil, transformações espelhadas, escala aninhada e uma dimensão curta em coordenadas distantes. O ensaio de serviço também reabre o projeto gravado e verifica prévia, SHA da revisão, origem alterada, recuperação dos bytes e promoção confirmada de viga e pilar com material e seção. Precisão dos pontos de referência do caso externo de 1e-10 unidades do desenho e da distância conferida de 1e-12 m.
