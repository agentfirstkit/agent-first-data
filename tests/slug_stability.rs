#![cfg(feature = "slug")]

//! Published slugs are stored identifiers: a caller who wrote one to disk or
//! into a URL must get the same one back from the next release. Each row below
//! is the output of the released crate for one input under one configuration,
//! chosen where the rules make a difference — case expansion, combining marks,
//! dots between digits, truncation boundaries, empty output and fallbacks.
//!
//! A row that stops matching means the output changed. That is a decision to
//! record and announce, not a test to update quietly.
//!
//! Rows are written as `the slug generator` flags so one table pins both surfaces:
//! the library through the configuration those flags spell out, and the CLI by
//! running them.

use agent_first_data::slug::{
    AllowedCharacterSet, DotHandlingPolicy, EmptyOutputPolicy, SlugConfig, SlugNormalization,
    SlugValidationPolicy, slugify,
};

/// `(input, the slug generator flags, slug)`.
const PUBLISHED: &[(&str, &[&str], &str)] = &[
    // `unicode-letters-digits`, the set a row uses unless it names another.
    ("Hello, 世界!", &[], "hello-世界"),
    (
        "現在的Nobody，未來的Somebody！",
        &[],
        "現在的nobody-未來的somebody",
    ),
    ("-- already -- spaced --", &[], "already-spaced"),
    // `İ` lowercases to `i` plus a combining dot the default set filters.
    ("\u{130}stanbul", &[], "i-stanbul"),
    // Final sigma is context-sensitive lowercasing.
    ("ΣΑΣ σ", &[], "σας-σ"),
    ("Straße ẞ", &[], "straße-ß"),
    ("Chapter \u{2163}", &[], "chapter"),
    ("தமிழ்", &[], "தம-ழ"),
    // A decomposed accent is a mark, so this set splits on it;
    // the precomposed form is one letter. Nothing normalizes.
    ("Cafe\u{301}s bar", &[], "cafe-s-bar"),
    ("Caf\u{e9}s bar", &[], "caf\u{e9}s-bar"),
    ("नमस्ते ไม่ใช่", &[], "नमस-त-ไม-ใช"),
    ("I ❤️ Rust", &[], "i-rust"),
    ("Ubuntu 16.04", &[], "ubuntu-16-04"),
    // Character sets.
    ("Hello 世界", &["--charset", "ascii-alphanumeric"], "hello"),
    (
        "１２.３４",
        &[
            "--charset",
            "ascii-alphanumeric",
            "--dots",
            "preserve-between-digits",
            "--fallback",
            "0",
        ],
        "0",
    ),
    (
        "नमस्ते ไม่ใช่",
        &["--charset", "unicode-letters-marks-digits"],
        "नमस्ते-ไม่ใช่",
    ),
    (
        "Cafe\u{301} Noir",
        &["--charset", "unicode-letters-marks-digits"],
        "cafe\u{301}-noir",
    ),
    (
        "\u{301}abc",
        &["--charset", "unicode-letters-marks-digits"],
        "abc",
    ),
    // A keycap emoji is a digit, a variation selector, which no set keeps, and a
    // mark with nothing kept before it.
    (
        "1\u{fe0f}\u{20e3} x",
        &["--charset", "unicode-letters-marks-digits"],
        "1-x",
    ),
    (
        "\u{130}stanbul",
        &["--charset", "unicode-letters-marks-digits"],
        "i\u{307}stanbul",
    ),
    // Dots.
    (
        "T.U.S.F.G.E.3.0.8",
        &["--dots", "preserve-between-digits"],
        "t-u-s-f-g-e-3.0.8",
    ),
    (
        ".18 increased ! ",
        &["--dots", "preserve-between-digits"],
        "18-increased",
    ),
    ("١٢.٣٤ v", &["--dots", "preserve-between-digits"], "١٢.٣٤-v"),
    (
        "١.2",
        &[
            "--dots",
            "preserve-between-digits",
            "--charset",
            "ascii-alphanumeric",
        ],
        "2",
    ),
    ("A.B..C", &["--dots", "preserve"], "a.b..c"),
    ("...", &["--dots", "preserve"], "..."),
    (
        "1.\u{301}2",
        &[
            "--dots",
            "preserve",
            "--charset",
            "unicode-letters-marks-digits",
        ],
        "1.-2",
    ),
    // Truncation boundaries.
    ("Long Example", &["--max-chars", "8"], "long-exa"),
    ("hello world", &["--max-chars", "6"], "hello"),
    ("नमस्ते", &["--max-chars", "5"], "नमस-त"),
    (
        "ไม่ใช่",
        &[
            "--max-chars",
            "2",
            "--charset",
            "unicode-letters-marks-digits",
        ],
        "ไ",
    ),
    (
        "Ubuntu 16.04",
        &["--max-chars", "10", "--dots", "preserve-between-digits"],
        "ubuntu-16",
    ),
    ("a.b", &["--max-chars", "2", "--dots", "preserve"], "a."),
    ("\u{130}", &["--max-chars", "1"], "i"),
    // Case and delimiter.
    ("Hello World", &["--no-lowercase"], "Hello-World"),
    ("hello world", &["--delimiter", "_"], "hello_world"),
    ("a.b c", &["--delimiter", "."], "a.b.c"),
    // Empty output.
    (
        "!!!",
        &["--fallback", "untitled", "--max-chars", "8"],
        "untitled",
    ),
    (
        "!!!",
        &["--fallback-verbatim", "Legacy_Name", "--max-chars", "8"],
        "Legacy_Name",
    ),
    ("Hello", &["--fallback", "untitled"], "hello"),
    // Target surfaces.
    (
        "Ubuntu 16.04",
        &["--dots", "preserve-between-digits", "--policy", "url-path"],
        "ubuntu-16.04",
    ),
    ("你好，世界", &["--policy", "local-path"], "你好-世界"),
];

fn unicode_config() -> SlugConfig {
    SlugConfig {
        max_slug_bytes: None,
        normalization: SlugNormalization::None,
        allowed_character_set: AllowedCharacterSet::UnicodeLettersAndDecimalDigits,
        validation_policy: SlugValidationPolicy::None,
        ..SlugConfig::default()
    }
}

/// The configuration a row's flags spell out, written independently of the
/// CLI's own projection so the two can disagree.
fn config_of(flags: &[&str]) -> SlugConfig {
    let mut config = unicode_config();
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        let mut value = || flags.next().copied().unwrap_or_default();
        match *flag {
            "--no-lowercase" => config.lowercase_enabled = false,
            "--delimiter" => {
                config.replacement_delimiter = value().chars().next().unwrap_or_default();
            }
            "--max-chars" => config.max_slug_chars = value().parse().ok(),
            "--charset" => {
                config.allowed_character_set = match value() {
                    "ascii-alphanumeric" => AllowedCharacterSet::AsciiAlphanumericCharacters,

                    "unicode-letters-marks-digits" => {
                        AllowedCharacterSet::UnicodeLettersMarksAndDecimalDigits
                    }
                    other => unreachable_flag("--charset", other),
                }
            }
            "--dots" => {
                config.dot_handling_policy = match value() {
                    "preserve" => DotHandlingPolicy::PreserveAllDots,
                    "preserve-between-digits" => {
                        DotHandlingPolicy::PreserveDotsBetweenDecimalDigits
                    }
                    other => unreachable_flag("--dots", other),
                }
            }
            "--policy" => {
                config.validation_policy = match value() {
                    "local-path" => SlugValidationPolicy::LocalPathSegment,
                    "url-path" => SlugValidationPolicy::UrlPathSegment,
                    other => unreachable_flag("--policy", other),
                }
            }
            "--fallback" => {
                config.empty_output_policy = EmptyOutputPolicy::UseFallbackSlug(value().into());
            }
            "--fallback-verbatim" => {
                config.empty_output_policy =
                    EmptyOutputPolicy::UseVerbatimFallbackSlug(value().into());
            }
            other => unreachable_flag("flag", other),
        }
    }
    config
}

#[allow(clippy::panic)]
fn unreachable_flag(name: &str, value: &str) -> ! {
    panic!("the table uses {name} {value:?}, which this test does not map")
}

#[test]
fn published_slugs_are_unchanged() {
    for (input, flags, expected) in PUBLISHED {
        assert_eq!(
            slugify(input, &config_of(flags)).map(|result| result.slug.into_string()),
            Ok((*expected).to_string()),
            "{input:?} with {flags:?}"
        );
    }
}

#[cfg(feature = "cli")]
#[test]
#[allow(clippy::expect_used)]
fn the_cli_returns_the_published_slugs() {
    use std::process::Command;

    for (input, flags, expected) in PUBLISHED {
        // `--` ends the options, so an input such as `-- already -- spaced --`
        // is read as text rather than as an unknown argument.
        let config = config_of(flags);
        let mut args = vec![
            "slug",
            "generate",
            "--raw",
            "--normalization",
            "none",
            "--no-byte-limit",
        ];
        if !flags.contains(&"--charset") {
            args.extend(["--charset", "unicode-letters-digits"]);
        }
        if config.validation_policy == SlugValidationPolicy::None {
            args.extend(["--policy", "none"]);
        }
        let output = Command::new(env!("CARGO_BIN_EXE_afdata"))
            .args(args)
            .args(*flags)
            .arg("--")
            .arg(input)
            .output()
            .expect("afdata should run");
        assert_eq!(output.status.code(), Some(0), "{input:?} with {flags:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            *expected,
            "{input:?} with {flags:?}"
        );
    }
    let input = "a".repeat(256);
    let output = Command::new(env!("CARGO_BIN_EXE_afdata"))
        .args([
            "slug",
            "generate",
            "--raw",
            "--policy",
            "url-path",
            "--no-byte-limit",
            "--",
            &input,
        ])
        .output()
        .expect("afdata should run");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stdout, input.as_bytes());
}
