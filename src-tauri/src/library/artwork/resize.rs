//! Artwork sizing and decoding: supported sizes, query parsing,
//! validated decode and bounded resize.

use image::{ImageReader, Limits};

use crate::error::AppError;
use crate::library::metadata;

pub const THUMBNAIL_ARTWORK_SIZE: u32 = 128;
pub const STANDARD_ARTWORK_SIZE: u32 = 384;
pub const FULLSCREEN_ARTWORK_SIZE: u32 = 768;

pub fn artwork_size_from_query(query: Option<&str>) -> u32 {
    query
        .and_then(|query| {
            query.split('&').find_map(|pair| {
                let (key, value) = pair.split_once('=')?;
                (key == "size").then(|| value.parse::<u32>().ok()).flatten()
            })
        })
        .filter(|size| {
            matches!(
                size,
                &THUMBNAIL_ARTWORK_SIZE | &STANDARD_ARTWORK_SIZE | &FULLSCREEN_ARTWORK_SIZE
            )
        })
        .unwrap_or(STANDARD_ARTWORK_SIZE)
}

/// Accept only the supported artwork sizes, defaulting to the standard size.
pub(crate) fn normalize_artwork_size(size: Option<u32>) -> u32 {
    size.filter(|size| {
        matches!(
            size,
            &THUMBNAIL_ARTWORK_SIZE | &STANDARD_ARTWORK_SIZE | &FULLSCREEN_ARTWORK_SIZE
        )
    })
    .unwrap_or(STANDARD_ARTWORK_SIZE)
}

/// A successful `None` means the original passed validation and needs no resize.
pub(crate) fn resize_artwork(
    bytes: &[u8],
    max_edge: Option<u32>,
) -> Result<(Option<Vec<u8>>, String), AppError> {
    if bytes.len() > metadata::MAX_ARTWORK_BYTES {
        return Err(AppError::Other("Artwork exceeds size limit".into()));
    }
    let decode_error = |err| AppError::Other(format!("Could not decode artwork: {err}"));
    let format = image::guess_format(bytes).map_err(decode_error)?;
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(decode_error)?;
    let mime = format.to_mime_type().to_string();
    let Some(max_edge) = max_edge.filter(|&edge| image.width().max(image.height()) > edge) else {
        return Ok((None, mime));
    };

    let resized = image.thumbnail(max_edge, max_edge);
    let mut output = std::io::Cursor::new(Vec::new());
    resized
        .write_to(&mut output, format)
        .map_err(|err| AppError::Other(format!("Could not encode resized artwork: {err}")))?;
    Ok((Some(output.into_inner()), mime))
}
