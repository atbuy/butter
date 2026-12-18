//! Decoding compressed response bodies.

use std::io::Read;

use super::Response;

/// Decodes the body as its `Content-Encoding` says. When it can't be
/// decoded, the body stays as received and the reason is recorded.
pub(super) fn response(response: &mut Response) {
    let encodings: Vec<String> = response
        .headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("content-encoding"))
        .flat_map(|(_, v)| v.split(','))
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty() && v != "identity")
        .collect();
    if encodings.is_empty() || response.body.is_empty() {
        return;
    }
    let mut body = response.body.clone();
    // Encodings are listed in the order they were applied, so undo them backwards.
    for encoding in encodings.iter().rev() {
        match decode(encoding, &body) {
            Ok(decoded) => body = decoded,
            Err(why) => {
                response.decode_error = Some(why);
                return;
            }
        }
    }
    response.body = body;
}

fn decode(encoding: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let result = match encoding {
        "gzip" | "x-gzip" => flate2::read::MultiGzDecoder::new(data).read_to_end(&mut out),
        // Servers send either zlib-wrapped or bare deflate data.
        "deflate" => flate2::read::ZlibDecoder::new(data)
            .read_to_end(&mut out)
            .or_else(|_| {
                out.clear();
                flate2::read::DeflateDecoder::new(data).read_to_end(&mut out)
            }),
        "br" => brotli_decompressor::Decompressor::new(data, 4096).read_to_end(&mut out),
        other => return Err(format!("the `{other}` encoding is not supported")),
    };
    result.map_err(|e| format!("the body is not valid {encoding} data: {e}"))?;
    Ok(out)
}
