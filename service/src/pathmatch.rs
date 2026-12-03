//! Windows path comparison used for client pinning.
//!
//! Kept platform neutral so the rules are unit tested on any host.

use std::path::PathBuf;

/// Compares two Windows paths after removing the extended-length prefix and
/// normalising separators and case.
pub fn same_path(left: &str, right: &str) -> bool {
    normalise(left) == normalise(right)
}

fn normalise(path: &str) -> PathBuf {
    let trimmed = path
        .trim()
        .trim_start_matches(r"\\?\")
        .trim_start_matches(r"\??\")
        .replace('/', "\\");
    let lowered = trimmed.to_lowercase();
    let mut normalised = PathBuf::new();
    for part in lowered.split('\\') {
        if part.is_empty() || part == "." {
            continue;
        }
        normalised.push(part);
    }
    normalised
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_length_and_slashes_normalise() {
        assert!(same_path(
            r"\\?\C:\Program Files\ByMeVPN\ByMeVPN.exe",
            r"C:\Program Files\ByMeVPN\ByMeVPN.exe"
        ));
        assert!(same_path(
            "c:/program files/bymevpn/bymevpn.exe",
            r"C:\Program Files\ByMeVPN\ByMeVPN.exe"
        ));
    }

    #[test]
    fn another_executable_is_not_the_client() {
        assert!(!same_path(
            r"C:\Users\user\Downloads\ByMeVPN.exe",
            r"C:\Program Files\ByMeVPN\ByMeVPN.exe"
        ));
        assert!(!same_path(
            r"C:\Windows\System32\cmd.exe",
            r"C:\Program Files\ByMeVPN\ByMeVPN.exe"
        ));
    }

    #[test]
    fn traversal_does_not_collapse_into_the_installed_path() {
        assert!(!same_path(
            r"C:\Program Files\ByMeVPN\..\..\Windows\System32\cmd.exe",
            r"C:\Program Files\ByMeVPN\ByMeVPN.exe"
        ));
    }
}
