//! Standard base64 (RFC 4648, with padding) for authorised originals carried in
//! commands and in the project package. Decoding is strict: no whitespace, no
//! URL alphabet and no missing padding, so one text has exactly one byte content.
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (index, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if index <= chunk.len() {
                out.push(ALPHABET[((n >> shift) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn value(byte: u8) -> Option<u32> {
    ALPHABET.iter().position(|x| *x == byte).map(|x| x as u32)
}

/// Decodes at most `limit` bytes. Larger content is refused before allocation.
pub fn decode(text: &str, limit: usize) -> Result<Vec<u8>, String> {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err("Conteúdo base64 vazio ou com comprimento que não é múltiplo de 4.".into());
    }
    let padding = bytes.iter().rev().take_while(|x| **x == b'=').count();
    if padding > 2 {
        return Err("Preenchimento base64 inválido.".into());
    }
    let size = bytes.len() / 4 * 3 - padding;
    if size > limit {
        return Err(format!(
            "O arquivo tem {size} bytes e excede o limite de {limit} bytes para referências."
        ));
    }
    let mut out = Vec::with_capacity(size);
    for (chunk_index, chunk) in bytes.chunks(4).enumerate() {
        let last = chunk_index + 1 == bytes.len() / 4;
        let mut n = 0u32;
        let mut count = 0;
        for (i, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                if !last || i < 2 || chunk[i..].iter().any(|x| *x != b'=') {
                    return Err("Preenchimento base64 fora do fim do conteúdo.".into());
                }
                n <<= 6;
            } else {
                n = (n << 6)
                    | value(*byte).ok_or_else(|| {
                        format!(
                            "Caractere inválido no conteúdo base64 (posição {}).",
                            chunk_index * 4 + i
                        )
                    })?;
                count += 1;
            }
        }
        let decoded = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        let emitted = count - 1;
        // Non-canonical trailing bits would give two texts for one content.
        if emitted < 3 && decoded[emitted..].iter().any(|x| *x != 0) {
            return Err("Bits residuais não nulos no fim do conteúdo base64.".into());
        }
        out.extend_from_slice(&decoded[..emitted]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_strictness() {
        for sample in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar"] {
            let text = encode(sample);
            if sample.is_empty() {
                assert!(decode(&text, 10).is_err());
            } else {
                assert_eq!(decode(&text, 10).unwrap(), sample);
            }
        }
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
        assert!(decode("Zm9vYmFy", 5).is_err());
        assert!(decode("Zm9=YmFy", 10).is_err());
        assert!(decode("Zm9vYmF", 10).is_err());
        assert!(decode("Zm9vYmG=", 10).is_err());
        assert!(decode("Zm9v YmF", 10).is_err());
    }
}
