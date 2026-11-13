use super::*;

#[test]
fn borrowed_plain_text_matches_an_explicit_default_span() {
    for plain in ["", "\n", "two words\r\n\t\n", "Ω café e\u{301} \u{10ffff}"] {
        let explicit = UiText {
            spans: vec![UiTextSpan {
                text: plain.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        for width in [0., 43.25, 32768.] {
            let fallback =
                measure_ui_text(&UiText::default(), plain, 19.5, [1.; 4], width).unwrap();
            let span = measure_ui_text(&explicit, "unused", 19.5, [1.; 4], width).unwrap();
            assert_eq!(
                serde_json::to_value(fallback).unwrap(),
                serde_json::to_value(span).unwrap()
            );
        }
    }
}

#[test]
fn explicit_spans_ignore_plain_content_but_preserve_its_input_bound() {
    let text = UiText {
        spans: vec![UiTextSpan {
            text: "authored span".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let report = measure_ui_text(&text, "\0", 20., [1.; 4], 100.).unwrap();
    let expected = measure_ui_text(&text, "", 20., [1.; 4], 100.).unwrap();
    assert_eq!(
        serde_json::to_value(report).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    for measure in [measure::<true>, measure::<false>] {
        assert_eq!(
            measure(&text, &"x".repeat(8193), 20., [1.; 4], 100.).unwrap_err(),
            "Invalid text measurement input"
        );
    }
}

#[test]
fn dimensions_match_full_reports_at_every_wrap_and_style_boundary() {
    let texts = [
        UiText::default(),
        UiText {
            spans: vec![UiTextSpan::default()],
            ..Default::default()
        },
        UiText {
            spans: vec![
                UiTextSpan {
                    text: " AV\tfi café\r\n".into(),
                    bold: true,
                    font_size: Some(13.375),
                    ..Default::default()
                },
                UiTextSpan {
                    text: "e\u{301} Москва \u{10ffff}\n\n".into(),
                    italic: true,
                    underline: true,
                    color: Some([0.1, 0.2, 0.3, 0.4]),
                    font_size: Some(24.),
                    ..Default::default()
                },
            ],
            letter_spacing: 0.375,
            ..Default::default()
        },
    ];
    for mut text in texts {
        for plain in ["", "\n", "two words\r\n\t\n", "Ω iii WWW \u{10ffff}"] {
            for wrap in [UiTextWrap::None, UiTextWrap::Word, UiTextWrap::Character] {
                text.wrap = wrap;
                for align in [UiTextAlign::Start, UiTextAlign::Center, UiTextAlign::End] {
                    text.align = align;
                    for max_lines in [1, 2, 256] {
                        text.max_lines = max_lines;
                        for width in [0., 1., 43.25, 100., 32768.] {
                            let full = measure_ui_text(&text, plain, 19.5, [1.; 4], width).unwrap();
                            let (metrics, report) =
                                measure::<false>(&text, plain, 19.5, [1.; 4], width).unwrap();
                            assert!(report.is_none(), "Dimensions must not emit paint data");
                            assert_eq!(metrics.size.map(f32::to_bits), full.size.map(f32::to_bits));
                            assert_eq!(
                                metrics.unwrapped_width.to_bits(),
                                full.unwrapped_width.to_bits()
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn dimensions_preserve_validation_and_expanded_text_errors() {
    fn check(text: &UiText, plain: &str, size: f32, color: [f32; 4], width: f32) {
        let full = measure_ui_text(text, plain, size, color, width).unwrap_err();
        let dimensions = measure_ui_text_metrics(text, plain, size, color, width).unwrap_err();
        assert_eq!(dimensions, full);
    }
    let text = UiText::default();
    for plain in ["\0".into(), "a".repeat(8193), "\t".repeat(2049)] {
        check(&text, &plain, 20., [1.; 4], 100.);
    }
    for size in [0., f32::NAN, f32::INFINITY] {
        check(&text, "text", size, [1.; 4], 100.);
    }
    for width in [-1., 32769., f32::NAN, f32::INFINITY] {
        check(&text, "text", 20., [1.; 4], width);
    }
    check(&text, "text", 20., [-1.; 4], 100.);
    for invalid in [
        UiText {
            max_lines: 0,
            ..Default::default()
        },
        UiText {
            letter_spacing: f32::NAN,
            ..Default::default()
        },
        UiText {
            spans: vec![UiTextSpan {
                text: "\0".into(),
                ..Default::default()
            }],
            ..Default::default()
        },
        UiText {
            spans: vec![UiTextSpan {
                text: "\t".repeat(2049),
                ..Default::default()
            }],
            ..Default::default()
        },
    ] {
        check(&invalid, "text", 20., [1.; 4], 100.);
    }
}
