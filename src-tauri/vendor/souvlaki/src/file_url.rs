//! Converts `file://` URLs to the native paths that Windows file APIs require.

/// Returns the native Windows path for a `file://` URL, or `None` if the URL
/// does not name a file on a drive or network share.
///
/// `file:///C:/Cover%20Art.jpg` becomes `C:\Cover Art.jpg`, and
/// `file://server/share/cover.jpg` becomes `\\server\share\cover.jpg`.
pub(crate) fn windows_path_from_file_url(url: &str) -> Option<String> {
    let (host, path) = url.strip_prefix("file://")?.split_once('/')?;
    let path = percent_decode(&path.replace('/', "\\"))?;
    if !host.is_empty() {
        return Some(format!(r"\\{}\{path}", percent_decode(host)?));
    }
    let has_drive =
        matches!(path.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic());
    has_drive.then_some(path)
}

fn percent_decode(input: &str) -> Option<String> {
    let mut decoded = Vec::with_capacity(input.len());
    let mut bytes = input.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::windows_path_from_file_url;

    #[test]
    fn drive_url_becomes_a_native_path() {
        assert_eq!(
            windows_path_from_file_url(
                "file:///C:/Users/Alice/AppData/Roaming/com.viby.app/mpris-artwork/1f.png"
            )
            .as_deref(),
            Some(r"C:\Users\Alice\AppData\Roaming\com.viby.app\mpris-artwork\1f.png")
        );
    }

    #[test]
    fn percent_encoding_is_decoded_as_utf8() {
        assert_eq!(
            windows_path_from_file_url("file:///D:/caf%C3%A9%20100%25%20%231.jpg").as_deref(),
            Some("D:\\caf\u{e9} 100% #1.jpg")
        );
    }

    #[test]
    fn network_share_url_becomes_a_unc_path() {
        assert_eq!(
            windows_path_from_file_url("file://fileserver/Music/Covers/a%20b.jpg").as_deref(),
            Some(r"\\fileserver\Music\Covers\a b.jpg")
        );
    }

    #[test]
    fn urls_without_a_windows_path_are_rejected() {
        for url in [
            "https://example.com/cover.jpg",
            "file:///home/alice/cover.jpg",
            "file:///C:",
            "file://",
            "file:///C:/bad%2",
            "file:///C:/bad%zz",
            "file:///C:/bad%FF",
        ] {
            assert_eq!(windows_path_from_file_url(url), None, "{url}");
        }
    }
}
