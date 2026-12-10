//! Keep wire bytes for receipts and decode a separate, bounded view for capture.
use super::capture_schedule::MAX_RESPONSE_BYTES;
use flate2::{Decompress, FlushDecompress, Status, bufread::GzDecoder};
use std::{borrow::Cow, io::Read};

#[derive(Clone, Copy)]
pub(super) enum ContentEncoding {
    Identity,
    Gzip,
    XGzip,
    Deflate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BodyFailure {
    UnsupportedEncoding,
    InvalidEncoding,
    EncodedLimit,
    DecodedLimit,
    CredentialReflection,
}

impl BodyFailure {
    pub(super) const fn code(self) -> &'static str {
        match self {
            Self::UnsupportedEncoding => "capture-content-encoding-unsupported",
            Self::InvalidEncoding => "capture-content-encoding-invalid",
            Self::EncodedLimit => "capture-response-byte-cap",
            Self::DecodedLimit => "capture-decoded-response-byte-cap",
            Self::CredentialReflection => "credential-reflection-suppressed",
        }
    }
}

impl ContentEncoding {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Gzip => "gzip",
            Self::XGzip => "x-gzip",
            Self::Deflate => "deflate",
        }
    }

    pub(super) fn parse(header: Option<&str>) -> Result<Self, BodyFailure> {
        let encoding = header.unwrap_or("identity").trim();
        if encoding.eq_ignore_ascii_case("identity") {
            Ok(Self::Identity)
        } else if encoding.eq_ignore_ascii_case("gzip") {
            Ok(Self::Gzip)
        } else if encoding.eq_ignore_ascii_case("x-gzip") {
            Ok(Self::XGzip)
        } else if encoding.eq_ignore_ascii_case("deflate") {
            Ok(Self::Deflate)
        } else {
            Err(BodyFailure::UnsupportedEncoding)
        }
    }
}

pub(super) fn verified_body<'a>(
    encoded: &'a [u8],
    encoding: ContentEncoding,
    token: Option<&str>,
) -> Result<Cow<'a, [u8]>, BodyFailure> {
    let token = token.filter(|token| !token.is_empty());
    if token.is_some_and(|token| contains(encoded, token)) {
        return Err(BodyFailure::CredentialReflection);
    }
    if encoded.len() > MAX_RESPONSE_BYTES {
        return Err(BodyFailure::EncodedLimit);
    }
    let decoded = match encoding {
        ContentEncoding::Identity => Cow::Borrowed(encoded),
        ContentEncoding::Gzip | ContentEncoding::XGzip => Cow::Owned(gzip(encoded)?),
        ContentEncoding::Deflate => Cow::Owned(deflate(encoded)?),
    };
    if !matches!(encoding, ContentEncoding::Identity)
        && token.is_some_and(|token| contains(&decoded, token))
    {
        return Err(BodyFailure::CredentialReflection);
    }
    Ok(decoded)
}

fn contains(haystack: &[u8], token: &str) -> bool {
    haystack
        .utf8_chunks()
        .any(|chunk| chunk.valid().contains(token))
}

fn gzip(encoded: &[u8]) -> Result<Vec<u8>, BodyFailure> {
    let mut decoder = GzDecoder::new(encoded);
    let mut decoded = Vec::new();
    decoder
        .by_ref()
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut decoded)
        .map_err(|_| BodyFailure::InvalidEncoding)?;
    if decoded.len() > MAX_RESPONSE_BYTES {
        return Err(BodyFailure::DecodedLimit);
    }
    if !decoder.get_ref().is_empty() {
        return Err(BodyFailure::InvalidEncoding);
    }
    Ok(decoded)
}

fn deflate(encoded: &[u8]) -> Result<Vec<u8>, BodyFailure> {
    let mut decoder = Decompress::new(true);
    let mut decoded = Vec::with_capacity(MAX_RESPONSE_BYTES + 1);
    let status = decoder
        .decompress_vec(encoded, &mut decoded, FlushDecompress::Finish)
        .map_err(|_| BodyFailure::InvalidEncoding)?;
    if decoded.len() > MAX_RESPONSE_BYTES {
        return Err(BodyFailure::DecodedLimit);
    }
    if status != Status::StreamEnd || decoder.total_in() != encoded.len() as u64 {
        return Err(BodyFailure::InvalidEncoding);
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{
        Compression,
        write::{GzEncoder, ZlibEncoder},
    };
    use std::io::Write;

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn capture_body_decodes_exactly_one_complete_legacy_encoding() {
        let bytes = b"source capture fixture";
        let variants = [
            (ContentEncoding::Gzip, gz(bytes)),
            (ContentEncoding::Deflate, zlib(bytes)),
        ];
        for (encoding, mut encoded) in variants {
            assert_eq!(
                verified_body(&encoded, encoding, None).unwrap().as_ref(),
                bytes
            );
            assert_eq!(
                verified_body(&encoded[..encoded.len() - 1], encoding, None),
                Err(BodyFailure::InvalidEncoding),
            );
            encoded.push(0);
            assert_eq!(
                verified_body(&encoded, encoding, None),
                Err(BodyFailure::InvalidEncoding)
            );
        }
        assert_eq!(
            ContentEncoding::parse(Some("x-gzip")).unwrap().name(),
            "x-gzip"
        );
        assert!(ContentEncoding::parse(Some("gzip, deflate")).is_err());
        assert_eq!(
            BodyFailure::InvalidEncoding.code(),
            "capture-content-encoding-invalid"
        );
    }

    #[test]
    fn capture_body_bounds_encoded_and_decoded_bytes_independently() {
        let at_limit = vec![b'x'; MAX_RESPONSE_BYTES];
        assert_eq!(
            verified_body(&gz(&at_limit), ContentEncoding::Gzip, None)
                .unwrap()
                .len(),
            MAX_RESPONSE_BYTES,
        );
        assert_eq!(
            verified_body(&zlib(&at_limit), ContentEncoding::Deflate, None)
                .unwrap()
                .len(),
            MAX_RESPONSE_BYTES,
        );
        let above_limit = vec![b'x'; MAX_RESPONSE_BYTES + 1];
        assert_eq!(
            verified_body(&above_limit, ContentEncoding::Identity, None),
            Err(BodyFailure::EncodedLimit),
        );
        assert_eq!(
            verified_body(&gz(&above_limit), ContentEncoding::Gzip, None),
            Err(BodyFailure::DecodedLimit),
        );
        assert_eq!(
            verified_body(&zlib(&above_limit), ContentEncoding::Deflate, None),
            Err(BodyFailure::DecodedLimit),
        );
    }

    #[test]
    fn capture_body_suppresses_reflection_in_plain_and_compressed_responses() {
        let token = "synthetic-credential";
        let response = b"unexpected synthetic-credential in the response";
        for (encoding, encoded) in [
            (ContentEncoding::Identity, response.to_vec()),
            (ContentEncoding::Gzip, gz(response)),
            (ContentEncoding::Deflate, zlib(response)),
        ] {
            assert_eq!(
                verified_body(&encoded, encoding, Some(token)),
                Err(BodyFailure::CredentialReflection),
            );
        }
    }
}
