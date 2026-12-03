# Referências PDF e imagem na PRU-017

A operação `import_drawing_file` (interface e MCP) recebe um PDF ou PNG em base64, calcula o SHA-256 dos bytes e registra uma referência calibrada. Nada vira peça na importação. A promoção de vigas, pilares e contornos continua exigindo cotas conferidas e, para imagens, pontos de controle sem deformação.

## Perfil implementado

**PDF vetorial (primeira página).** Leitor Rust próprio: varredura de objetos `n g obj` (resistente a xref desatualizada), fluxos de objetos `/ObjStm`, filtro `FlateDecode` com limite de 64 MiB descomprimidos por fluxo, árvore de páginas com herança de `MediaBox` e `Resources`, `UserUnit`. No conteúdo: `q`/`Q`, `cm`, `m`, `l`, `h`, `re` e pintura com traço (`S`, `s`, `B`, `b` e variantes). Camadas de conteúdo opcional (`/OC ... BDC`) dão nome à camada do traço. Curvas Bézier, preenchimentos sem traço, texto, degradês, formulários XObject e imagens em linha são contados como omissões. As coordenadas ficam em pontos da página vezes `UserUnit`; a escala real vem só da calibração.

**PDF raster.** Página feita apenas de imagens. A imagem é posicionada pela matriz de transformação vigente. Imagens `FlateDecode` em `DeviceGray` ou `DeviceRGB` de 8 bits são decodificadas para vetorização; JPEG (`DCTDecode`) e outros filtros ficam registrados como omissão e a referência continua calibrável, sem propostas automáticas.

**PNG.** Decodificado pela biblioteca `image` com limites de 20.000 px por lado, 40 megapixels e 512 MiB de alocação. Coordenadas do desenho em pixels, eixo Y para cima.

**Conferência por pontos de controle.** De 3 a 64 pontos (posição no desenho e posição conhecida em metros). Ajuste afim por mínimos quadrados (SVD da nalgebra) informa escala por eixo, anisotropia, cisalhamento, espelhamento e resíduos. A referência é marcada deformada acima de 1% de anisotropia, 0,5° de cisalhamento ou resíduo máximo maior que o admissível declarado. Referência raster sem conferência ou deformada não gera peças.

**Vetorização assistida.** Faixas contínuas de pixels escuros (limiar e comprimento mínimo escolhidos pelo projetista) nas direções horizontal e vertical viram propostas de traço, cada uma com confiança (fração de pixels escuros na faixa) e diferença geométrica (meia espessura da faixa, na unidade do desenho). Propostas ficam na camada "Vetorização assistida" e seguem a mesma conferência dos demais traços.

**Contornos.** `promote_drawing_contour` encadeia de 3 a 512 traços na ordem dada (aceita sentido invertido), exige fechamento e gera laje maciça paramétrica editável, com origem `Imported` (formato, SHA e primeiro traço) e registro completo dos traços de origem.

## Fora do perfil

Páginas além da primeira, `/Rotate`, criptografia, preditores de fluxo, filtros além de `FlateDecode`, curvas convertidas em traço, vetorização de diagonais e arcos, e imagens JPEG para vetorização. PDF criptografado e página girada são recusados.

## Reuso e procedência

| Componente | Decisão e motivo |
| --- | --- |
| [PDF.js](https://github.com/mozilla/pdf.js) | Candidato listado. Rejeitado para o domínio: JavaScript, exigiria runtime e fronteira fora de Rust (TEC-RUST-01). Útil como referência visual independente na conferência manual. |
| [OpenCV](https://opencv.org/) | Candidato listado. Rejeitado neste perfil: C++ com adaptador nativo e worker; a vetorização exigida aqui (faixas ortogonais com confiança) e o ajuste afim são curtos e testáveis em Rust. Reavaliar para detecção de linhas diagonais e correção de perspectiva. |
| [lopdf](https://github.com/J-F-Liu/lopdf) e [pdf](https://github.com/pdf-rs/pdf) | Leitores Rust de PDF não presentes no `Cargo.lock`. Não adicionados nesta etapa para não incorporar dependências novas sem avaliação de licença, manutenção e alvo WASM. Primeira opção a reavaliar ao ampliar o perfil (criptografia, preditores, páginas múltiplas). |
| `flate2` 1.1.11 e `image` 0.25.10 (PNG) | Já fixados no `Cargo.lock` e inventariados em THIRD_PARTY_NOTICES.md (via `zip` e `prumo-desktop`). Passam a ser dependências diretas do domínio com os mesmos recursos; nenhum pacote novo. |
| `nalgebra` 0.35.0 | Já fixada; usada para o SVD do ajuste afim. |

## Contraprovas

Os PDFs e PNGs são gerados pelo próprio teste com geometria conhecida: linha transformada por `cm`, retângulo em camada opcional, curva, texto e preenchimento; a mesma página comprimida e dentro de `/ObjStm`; imagem 40 x 30 posicionada em 400 x 300 pt; PNG com traço de 3 px; pontos de controle reto, esticado 5%, cisalhado e em perspectiva. A distância conhecida de 50 pt (5 m pela calibração) é conferida antes da importação e depois, na laje gerada.

```sh
cargo test -p prumo-domain --test pru017_pdf_imagem --test pru017_dxf --locked
cargo test -p prumo-mcp-server --test stdio import_drawing_file --locked
```

Pendente: ensaio com PDFs e imagens de plantas reais de terceiros, com licença de uso para teste.
