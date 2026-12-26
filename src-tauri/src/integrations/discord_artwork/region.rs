pub(super) fn storefront() -> String {
    country_code(system_region().as_deref())
}

fn country_code(region: Option<&str>) -> String {
    region
        .filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
        .unwrap_or("US")
        .to_ascii_uppercase()
}

#[cfg(target_os = "macos")]
fn system_region() -> Option<String> {
    // regionCode requires macOS 13. Older supported systems expose countryCode.
    #[allow(deprecated)]
    objc2_foundation::NSLocale::autoupdatingCurrentLocale()
        .countryCode()
        .map(|s| s.to_string())
}

#[cfg(target_os = "windows")]
fn system_region() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultGeoName;
    let mut name = [0u16; 4];
    // SAFETY: name holds the supplied number of writable UTF-16 code units.
    let len = unsafe { GetUserDefaultGeoName(name.as_mut_ptr(), name.len() as i32) };
    (len == 3).then(|| String::from_utf16_lossy(&name[..2]))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn system_region() -> Option<String> {
    let locale = ["LC_ALL", "LC_ADDRESS", "LANG"]
        .into_iter()
        .filter_map(|key| std::env::var(key).ok())
        .find(|value| !value.is_empty())?;
    locale_region(&locale).map(str::to_owned)
}

#[cfg(any(test, not(any(target_os = "macos", target_os = "windows"))))]
fn locale_region(locale: &str) -> Option<&str> {
    locale
        .split(['.', '@'])
        .next()?
        .split(['_', '-'])
        .skip(1)
        .find(|part| part.len() == 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_country_codes_reach_the_storefront() {
        for (locale, expected) in [
            ("th_TH.UTF-8", "TH"),
            ("zh-Hant-tw", "TW"),
            ("ja_JP@calendar", "JP"),
            ("C.UTF-8", "US"),
            ("en", "US"),
            ("es_419", "US"),
            ("en_12", "US"),
        ] {
            assert_eq!(country_code(locale_region(locale)), expected);
        }
    }
}
