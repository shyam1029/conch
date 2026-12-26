//! Where a terminal is: the folder its shell reports (OSC 7 and friends).

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::path::PathBuf;

/// The folder a working-folder report names, if it's on this machine (`host`): a
/// `file://host/path` URL (OSC 7; the host may be empty, `localhost`, or this machine's name or
/// its short form, in any case) or a bare absolute path (OSC 9;9, OSC 1337 `CurrentDir`). `None`
/// for another machine's folder (a shell over ssh), a relative path, or a malformed report.
pub(crate) fn folder_from_report(report: &str, host: &str) -> Option<PathBuf> {
    let bytes = if let Some(rest) = report.strip_prefix("file://") {
        let (reported_host, path) = rest.split_at(rest.find('/')?);
        if !same_host(reported_host, host) {
            return None;
        }
        percent_decode(path)?
    } else if report.starts_with('/') {
        report.as_bytes().to_vec()
    } else {
        return None;
    };
    if bytes.contains(&0) {
        return None;
    }
    let path = PathBuf::from(OsString::from_vec(bytes));
    path.is_absolute().then_some(path)
}

fn same_host(reported: &str, ours: &str) -> bool {
    let short = |name: &str| name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    // `Mac` and `Mac.local` are this Mac; `Mac.example.com` may be another one.
    let local = |name: &str| !name.contains('.') || name.to_ascii_lowercase().ends_with(".local");
    reported.is_empty()
        || reported.eq_ignore_ascii_case("localhost")
        || reported.eq_ignore_ascii_case(ours)
        || (!ours.is_empty() && local(reported) && local(ours) && short(reported) == short(ours))
}

/// `%XX` escapes decoded; `None` if one is malformed.
fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(report: &str) -> Option<PathBuf> {
        folder_from_report(report, "Mac.local")
    }

    #[test]
    fn file_urls_on_this_machine_are_folders() {
        assert_eq!(folder("file:///Users/me/src"), Some("/Users/me/src".into()));
        assert_eq!(folder("file://localhost/tmp"), Some("/tmp".into()));
        assert_eq!(folder("file://Mac.local/tmp"), Some("/tmp".into()));
        assert_eq!(
            folder("file://mac/tmp"),
            Some("/tmp".into()),
            "the short name, any case"
        );
        assert_eq!(
            folder("file://Mac/a%20b/%C3%A9"),
            Some("/a b/\u{e9}".into()),
            "decoded"
        );
    }

    #[test]
    fn bare_paths_are_folders() {
        assert_eq!(folder("/Users/me"), Some("/Users/me".into()));
    }

    #[test]
    fn other_machines_and_odd_reports_are_not() {
        assert_eq!(
            folder("file://other-host/tmp"),
            None,
            "another machine (ssh)"
        );
        assert_eq!(folder(""), None);
        assert_eq!(folder("relative/path"), None);
        assert_eq!(folder("file://Mac"), None, "no path");
        assert_eq!(folder("file://Mac/a%00b"), None, "a NUL");
        assert_eq!(folder("file://Mac/a%zz"), None, "bad escape");
        assert_eq!(folder("https://Mac/tmp"), None);
        assert_eq!(folder("file://Mac/a%+fb"), None, "not two hex digits");
        assert_eq!(
            folder("file://Mac.corp.example/tmp"),
            None,
            "another domain's Mac"
        );
    }
}
