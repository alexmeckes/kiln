//! Per-call normalization; unchanged spans borrow their original UTF-8 bytes.
use std::borrow::Cow;

pub(super) fn normalize(text: &str) -> Cow<'_, str> {
    // Keep the original replacement order when needed. Separate ASCII searches
    // use the standard library's optimized paths even in unoptimized dev builds.
    let lines = if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(text)
    };
    if lines.contains('\t') {
        Cow::Owned(lines.replace('\t', "    "))
    } else {
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(text: &str) {
        let original = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ");
        let result = normalize(text);
        assert_eq!(result, original, "{text:?}");
        if !text.contains(['\r', '\t']) {
            assert!(matches!(result, Cow::Borrowed(_)));
            assert_eq!(result.as_ptr(), text.as_ptr());
        }
    }

    #[test]
    fn normalization_matches_original_for_all_short_sequences() {
        let alphabet = ['a', '\r', '\n', '\t', 'é', '💡', '\0'];
        for length in 0..=5 {
            for mut number in 0..alphabet.len().pow(length) {
                let mut text = String::new();
                for _ in 0..length {
                    text.push(alphabet[number % alphabet.len()]);
                    number /= alphabet.len();
                }
                compare(&text);
            }
        }
    }

    #[test]
    fn normalization_preserves_long_and_expanded_byte_boundaries() {
        for text in [
            "a".repeat(8192),
            "é".repeat(4096),
            "\t".repeat(2048),
            "\t".repeat(2049),
            "é\r\n\t💡\r".repeat(512),
        ] {
            compare(&text);
        }
    }
}
