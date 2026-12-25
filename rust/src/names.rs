use crate::document::{DocumentResult, PathStep, parse_path};
use crate::suffix::{Suffix, has_suffix};
use std::collections::BTreeSet;

/// What a caller says about field names it did not choose.
///
/// A name declares what its suffix says. A program that carries somebody
/// else's names can add to that — these are secrets, these hold URLs — or mark
/// a place where names declare nothing. [`Redactor`](crate::Redactor) and
/// [`LintOptions`](crate::lint::LintOptions) both take this one value, so what
/// is redacted and what is linted cannot disagree about a name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Names {
    secret: BTreeSet<String>,
    url: BTreeSet<String>,
    foreign: Vec<Vec<RegionStep>>,
}

impl Names {
    /// Suffixes alone: nothing listed, and no foreign region.
    pub const fn new() -> Self {
        Self {
            secret: BTreeSet::new(),
            url: BTreeSet::new(),
            foreign: Vec::new(),
        }
    }

    /// Treat these exact field names as if they ended in `_secret`.
    ///
    /// They match at any depth, with no change of case, whitespace or
    /// spelling. The same list matches query-parameter names inside a URL and
    /// the names of long flags in argv.
    #[must_use]
    pub fn secret_names<I: IntoIterator<Item = S>, S: Into<String>>(mut self, names: I) -> Self {
        self.secret = names.into_iter().map(Into::into).collect();
        self
    }

    /// Treat these exact field names as if they ended in `_url`.
    ///
    /// They match fields and long flags as [`Names::secret_names`] do. An array
    /// or object under such a name is a collection of URLs, down to every string
    /// leaf.
    #[must_use]
    pub fn url_names<I: IntoIterator<Item = S>, S: Into<String>>(mut self, names: I) -> Self {
        self.url = names.into_iter().map(Into::into).collect();
        self
    }

    /// Mark the value at `route` as foreign: data carried here, whose names
    /// were chosen elsewhere and declare nothing under this convention — the
    /// rows of a query, a schema's own definitions, another program's document.
    ///
    /// Names inside the region are not read, so nothing below it is redacted
    /// or judged. Names on the route to it, its own key included, are this
    /// value's and keep their meaning: a secret one masks the whole region, and
    /// a URL one scrubs its strings.
    ///
    /// The empty route marks the whole value. A route that leads nowhere marks
    /// nothing. Each call adds one region.
    #[must_use]
    pub fn foreign_at(mut self, route: impl IntoIterator<Item = PathStep>) -> Self {
        self.foreign
            .push(route.into_iter().map(RegionStep::Stated).collect());
        self
    }

    /// [`Names::foreign_at`] for a route a person wrote, as a JSON Pointer.
    ///
    /// A pointer does not say whether a segment is a key or an array position,
    /// so the value it meets decides: `-` stands for every element of an array
    /// and is an ordinary key of an object. No other segment enters an array.
    ///
    /// # Errors
    ///
    /// `path` is not a JSON Pointer.
    pub fn foreign_at_path(mut self, path: &str) -> DocumentResult<Self> {
        self.foreign.push(
            parse_path(path)?
                .into_iter()
                .map(RegionStep::Segment)
                .collect(),
        );
        Ok(self)
    }

    /// Whether `name` marks a secret: a `_secret` suffix in any name style, or
    /// a listed name.
    pub fn is_secret(&self, name: &str) -> bool {
        has_suffix(name, Suffix::Secret) || self.secret.contains(name)
    }

    /// Whether `name` marks a URL: a `_url` suffix in any name style, or a
    /// listed name.
    pub fn is_url(&self, name: &str) -> bool {
        has_suffix(name, Suffix::Url) || self.is_listed_url(name)
    }

    pub(crate) fn is_listed_url(&self, name: &str) -> bool {
        self.url.contains(name)
    }

    /// The foreign regions, seen from the root of a value.
    pub(crate) fn regions(&self) -> Regions<'_> {
        Regions::seen(false, self.foreign.iter().map(Vec::as_slice).collect())
    }
}

/// One step of the way to a foreign region.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RegionStep {
    /// A step whose kind the caller stated.
    Stated(PathStep),
    /// A JSON Pointer segment, whose kind the value it meets decides.
    Segment(String),
}

impl RegionStep {
    /// Whether the step leads to the member `key`, or to an array element.
    fn leads_to(&self, key: Option<&str>) -> bool {
        match (self, key) {
            (Self::Stated(PathStep::Field(name)) | Self::Segment(name), Some(key)) => name == key,
            (Self::Stated(PathStep::Element), None) => true,
            (Self::Segment(segment), None) => segment == "-",
            _ => false,
        }
    }
}

/// The foreign regions seen from one node: whether it is in one, and what is
/// left of each marked route that agrees with the steps taken to get there.
#[derive(Clone)]
pub(crate) struct Regions<'a> {
    inside: bool,
    ahead: Vec<&'a [RegionStep]>,
}

impl<'a> Regions<'a> {
    fn seen(within: bool, ahead: Vec<&'a [RegionStep]>) -> Self {
        Self {
            inside: within || ahead.iter().any(|route| route.is_empty()),
            ahead,
        }
    }

    /// Whether the node is a region's root or below one: the names it holds
    /// are not read.
    pub(crate) const fn inside(&self) -> bool {
        self.inside
    }

    /// The regions seen from an object member, or from an array element.
    pub(crate) fn enter(&self, key: Option<&str>) -> Self {
        let ahead = self
            .ahead
            .iter()
            .filter_map(|route| {
                let (step, rest) = route.split_first()?;
                step.leads_to(key).then_some(rest)
            })
            .collect();
        Self::seen(self.inside, ahead)
    }
}
