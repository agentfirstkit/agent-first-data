use super::{ArgSpec, Budget, CliStop, Failure, ResolvedInvocation, TextError, ValueSource, read};
use agent_first_data::text::{self, Matches};
use regex::Regex;
use std::ops::Range;

pub(crate) fn regex_arg() -> ArgSpec {
    ArgSpec::flag("--regex").about("Rust regular expression [literal]")
}

#[derive(Default)]
pub(super) struct Lines {
    pub(super) skip: usize,
    through: Option<usize>,
}

pub(super) struct Region<'a> {
    text: &'a str,
    pub(super) range: Range<usize>,
    include_end: bool,
}

impl Region<'_> {
    // A zero-width match immediately after the last selected newline
    // would insert text on the next line, outside the requested range.
    fn includes(&self, m: regex::Match<'_>) -> bool {
        self.include_end || m.start() < self.text.len()
    }
}

impl Lines {
    pub(super) fn bind(args: &ResolvedInvocation) -> Result<Self, CliStop> {
        let skip = args.optional_integer::<usize>("from_line")?.unwrap_or(1) - 1;
        let through = args.optional_integer("through_line")?;
        if through.is_some_and(|end| end <= skip) {
            return Err(CliStop::invalid_argument(
                "Reversed line range",
                "Use --from-line no greater than --through-line",
            ));
        }
        Ok(Self { skip, through })
    }

    pub(super) fn select<'a>(&self, text: &'a str) -> Region<'a> {
        let boundary = |n: usize| match n {
            0 => Some(0),
            _ => text
                .match_indices('\n')
                .nth(n - 1)
                .map(|(index, _)| index + 1),
        };
        let start = boundary(self.skip).unwrap_or(text.len());
        let end = self.through.and_then(boundary);
        let range = start..end.unwrap_or(text.len());
        Region {
            text: &text[range.clone()],
            range,
            include_end: end.is_none() && (self.skip == 0 || start < text.len()),
        }
    }
}

pub(crate) fn compile(text: &str) -> Result<Regex, CliStop> {
    Regex::new(text).map_err(|_| {
        CliStop::invalid_argument(
            "Invalid or oversized regular expression",
            "Use Rust regex syntax without backreferences or look-around",
        )
    })
}

// Compile argv before opening any files. Deferred operands keep their normal
// read budget and diagnostics never include their contents.
pub(crate) enum Search {
    Arg(Needle),
    Source(ValueSource, bool),
}

impl Search {
    pub(crate) fn bind(args: &ResolvedInvocation, source: ValueSource) -> Result<Self, CliStop> {
        let regex = args.declares("regex") && args.flag("regex")?;
        Ok(match source {
            ValueSource::Literal(s) if regex => Self::Arg(Needle::Regex(compile(&s)?)),
            ValueSource::Literal(s) => Self::Arg(Needle::Literal(s)),
            other => Self::Source(other, regex),
        })
    }

    pub(crate) fn resolve(self, name: &str, budget: &mut Budget) -> Result<Needle, Failure> {
        match self {
            Self::Arg(search) => Ok(search),
            Self::Source(source, regex) => {
                let text = read(name, &source, budget)?;
                if text.is_empty() {
                    return Err(TextError::EmptySearch.into());
                }
                if regex {
                    Ok(Needle::Regex(compile(&text).map_err(|_| {
                        Failure::Pattern("invalid_regex", "Invalid or oversized regular expression")
                    })?))
                } else {
                    Ok(Needle::Literal(text))
                }
            }
        }
    }
}

pub(crate) enum Needle {
    Literal(String),
    Regex(Regex),
}

impl Needle {
    pub(crate) fn count_all(&self, text: &str, whole_line: bool) -> Result<usize, TextError> {
        if whole_line && let Self::Literal(s) = self {
            return Ok(text::find_lines(text, s)?.count());
        }
        Ok(self.count(&Lines::default().select(text)))
    }

    pub(super) fn count(&self, region: &Region<'_>) -> usize {
        match self {
            Self::Literal(s) => region.text.matches(s).count(),
            Self::Regex(re) => re
                .find_iter(region.text)
                .filter(|m| region.includes(*m))
                .count(),
        }
    }

    pub(super) fn find(&self, region: &Region<'_>) -> Result<Matches, TextError> {
        let text = region.text;
        match self {
            Self::Literal(s) => text::find(text, s),
            Self::Regex(re) => {
                let mut start = 0;
                let mut line = 1;
                let start_lines = re
                    .find_iter(text)
                    .filter(|m| region.includes(*m))
                    .map(|m| {
                        line += text[start..m.start()].matches('\n').count();
                        start = m.start();
                        line
                    })
                    .collect();
                Ok(Matches { start_lines })
            }
        }
    }

    pub(super) fn find_captures(
        &self,
        region: &Region<'_>,
        group: &str,
    ) -> Result<(Matches, Vec<String>), Failure> {
        let Self::Regex(re) = self else {
            return Err(Failure::Pattern(
                "invalid_capture",
                "Capture extraction requires --regex",
            ));
        };
        let index = if let Ok(i) = group.parse::<usize>() {
            if i >= re.captures_len() {
                return Err(Failure::Pattern(
                    "invalid_capture",
                    "Capture group index is out of range",
                ));
            }
            i
        } else {
            re.capture_names()
                .enumerate()
                .find_map(|(i, name)| (name == Some(group)).then_some(i))
                .ok_or(Failure::Pattern(
                    "invalid_capture",
                    "Unknown capture group name",
                ))?
        };
        let text = region.text;
        let mut start = 0;
        let mut line = 1;
        let mut start_lines = Vec::new();
        let mut values = Vec::new();
        for caps in re.captures_iter(text) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            if !region.includes(m) {
                break;
            }
            line += text[start..m.start()].matches('\n').count();
            start = m.start();
            start_lines.push(line);
            values.push(caps.get(index).map_or("", |g| g.as_str()).to_owned());
        }
        Ok((Matches { start_lines }, values))
    }

    pub(super) fn replace(
        &self,
        region: &Region<'_>,
        new: &str,
        expected: usize,
        limit: usize,
    ) -> Result<String, Failure> {
        let text = region.text;
        let actual = self.count(region);
        if actual != expected {
            return Err(TextError::CountMismatch { expected, actual }.into());
        }
        let re = match self {
            Self::Literal(old) => {
                let kept = text.len() - old.len() * actual;
                if kept.saturating_add(new.len().saturating_mul(actual)) > limit {
                    return Err(Failure::TooLarge);
                }
                return Ok(text.replace(old, new));
            }
            Self::Regex(re) => re,
        };
        let invalid = Failure::Pattern(
            "invalid_capture",
            "Replacement refers to an unknown capture",
        );
        let mut out = String::new();
        let mut end = 0;
        let names: std::collections::HashMap<_, _> = re
            .capture_names()
            .enumerate()
            .filter_map(|(i, name)| name.map(|n| (n, i)))
            .collect();
        for captures in re.captures_iter(text) {
            let Some(m) = captures.get(0) else {
                return Err(invalid);
            };
            if !region.includes(m) {
                break;
            }
            out.push_str(&text[end..m.start()]);
            let mut unknown = false;
            let mut overflow = false;
            regex_automata::util::interpolate::string(
                new,
                |i, buf| {
                    if i >= captures.len() {
                        unknown = true;
                    }
                    if let Some(value) = captures.get(i) {
                        if value.len() > limit.saturating_sub(buf.len()) {
                            overflow = true;
                        } else {
                            buf.push_str(value.as_str());
                        }
                    }
                },
                |name| Some(names.get(name).copied().unwrap_or(usize::MAX)),
                &mut out,
            );
            if unknown {
                return Err(invalid);
            }
            if overflow || out.len() > limit {
                return Err(Failure::TooLarge);
            }
            end = m.end();
        }
        out.push_str(&text[end..]);
        if out.len() > limit {
            return Err(Failure::TooLarge);
        }
        Ok(out)
    }
}
