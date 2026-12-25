mod url;
pub(crate) use url::valid_url_field;

use self::url::{redact_url_field_value, redact_url_in_str, redact_url_spans};
use crate::document::PathStep;
use crate::names::{Names, Regions};
use serde_json::Value;

// ═══════════════════════════════════════════
// Public API: Output Formatters
// ═══════════════════════════════════════════

/// Redacts what field names mark as sensitive, under one set of [`Names`].
///
/// It has no off switch. Data that is not this program's own is a
/// [foreign region](Names::foreign_at), and the empty route covers a whole
/// value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Redactor {
    names: Names,
    reveal: Vec<Vec<PathStep>>,
}

impl Redactor {
    /// A redactor that reads suffixes alone.
    pub const fn new() -> Self {
        Self {
            names: Names::new(),
            reveal: Vec::new(),
        }
    }

    /// Read names as `names` says: listed secrets and URLs besides the
    /// suffixes, and foreign regions left as they are.
    #[must_use]
    pub fn names(mut self, names: Names) -> Self {
        self.names = names;
        self
    }

    /// Reveal the secret field at `route`, the one a caller asked to be handed.
    ///
    /// The exception belongs to that place, not to the name: the same name
    /// anywhere else stays masked. What the field holds is redacted by its own
    /// names, and a secret field above it still masks it unless that one is
    /// revealed too. URL parameters and argv have no route, so they never use
    /// this exception.
    ///
    /// The route starts at the root of the value being redacted, which for an
    /// event is the event itself. One that leads nowhere reveals nothing. Each
    /// call adds one field.
    #[must_use]
    pub fn reveal_at(mut self, route: impl IntoIterator<Item = PathStep>) -> Self {
        self.reveal.push(route.into_iter().collect());
        self
    }

    /// Redact a copy of a JSON value.
    ///
    /// Clones `value` first; for a large payload you already own and can
    /// mutate, prefer [`Redactor::redact_in_place`] to avoid the copy.
    pub fn value(&self, value: &Value) -> Value {
        let mut v = value.clone();
        self.redact_in_place(&mut v);
        v
    }

    /// Redact `value` as the node found at `path` inside a larger value: the
    /// result is exactly what that node looks like in [`Redactor::value`] of
    /// the whole.
    ///
    /// Taking a node out of its document drops the names above it, and those
    /// names are what redaction reads. So `path` carries them back: an object
    /// key on it that is secret (see [`Names::is_secret`]) and not
    /// [revealed](Redactor::reveal_at) there masks the node whole — to `***`, except that a node
    /// which is itself the secret field and is `null` stays `null`, as it does
    /// in the whole. A key on it that is a URL field (see [`Names::is_url`])
    /// scrubs credentials from every string the node holds. A node inside a
    /// [foreign](Names::foreign_at) region is left as it is, and one above a
    /// region leaves that region as it is.
    ///
    /// `path` is the structural route — [`PathStep::Field`] for each object key,
    /// [`PathStep::Element`] for each array element — as
    /// [`document::locate`](crate::document::locate) returns it. An
    /// identifier that selected an element is not a key on the route, so it
    /// never makes the element secret; the element's own keys still do.
    pub fn value_at(&self, path: &[PathStep], value: &Value) -> Value {
        let mut v = value.clone();
        self.redact_in_place_at(path, &mut v);
        v
    }

    /// [`Redactor::value_at`] without the copy.
    pub fn redact_in_place_at(&self, path: &[PathStep], value: &mut Value) {
        let mut walk = Walk::new(self);
        for (index, step) in path.iter().enumerate() {
            if walk.is_too_deep() {
                break;
            }
            if walk.masks(step) {
                // The null exemption belongs to the secret field itself. A node
                // below one was inside a value the whole render hides.
                if index + 1 < path.len() || !value.is_null() {
                    *value = Value::String(REDACTED_MARKER.into());
                }
                return;
            }
            walk = walk.enter(step);
        }
        walk.redact(value);
    }

    /// Whether the node at `path` is secret by name: some object key on the
    /// route, outside any [foreign](Names::foreign_at) region, is secret and not
    /// revealed. This is the gate for a caller about to print the raw node
    /// rather than its redacted form. A URL field on the route does not count:
    /// whether its strings carry a credential is a question about the value,
    /// which [`Redactor::value_at`] answers by changing them or not.
    pub fn is_secret_path(&self, path: &[PathStep]) -> bool {
        let mut walk = Walk::new(self);
        path.iter().any(|step| {
            let masked = walk.masks(step);
            walk = walk.enter(step);
            masked
        })
    }

    /// Redact secret components of a URL string using this redactor's settings.
    ///
    /// A query parameter is redacted iff its (form-decoded) name ends in
    /// `_secret` in any name style, or matches an exact entry in `secret_names`. A
    /// fragment written in the same `k=v&k=v` shape — how an OAuth implicit-flow
    /// response carries its token — is redacted by that same rule; any other
    /// fragment passes through byte-for-byte. The userinfo password
    /// (`scheme://user:pass@host`) is always redacted as a structural rule.
    /// Only the secret spans are replaced with `***`; every other byte is
    /// preserved. A string that is not a single, whitespace-free,
    /// scheme-prefixed URL (including a URL embedded in surrounding prose) is
    /// returned unchanged.
    ///
    /// A URL has no structure to route through, so no foreign region applies.
    pub fn url(&self, url: &str) -> String {
        redact_url_in_str(url, self).unwrap_or_else(|| url.to_string())
    }

    /// Redact complete scheme-prefixed URLs embedded in prose.
    ///
    /// This is deliberately explicit and independent from structured field
    /// redaction. It recognizes URL spans only; it never scans surrounding text
    /// for secret-looking names or values.
    pub fn urls_in_text(&self, text: &str) -> String {
        redact_url_spans(text, self)
    }

    /// Redact `value` in place.
    ///
    /// The zero-copy counterpart of [`Redactor::value`] — use it on a large
    /// payload you already own to avoid cloning.
    pub fn redact_in_place(&self, value: &mut Value) {
        self.redact_in_place_at(&[], value);
    }

    /// Redact a command line by the names of its long flags, as the fields of
    /// the same names are redacted.
    ///
    /// The value of a secret flag (`--api-key-secret`, or an exact
    /// `secret_names` entry) is replaced by `***`. The value of a URL flag
    /// (`--proxy-url`, or an exact `url_names` entry) is scrubbed as a URL
    /// field is. Both hold for `--flag=value` and `--flag value`. Everything
    /// else is preserved byte-for-byte.
    ///
    /// Free text is deliberately never scanned: a bare `api_key_secret=sk-live`
    /// positional, or a secret-looking token after a non-secret flag, is left
    /// alone. AFDATA decides sensitivity from the *field name*, and argv is no
    /// exception — rename the flag rather than pattern-matching values.
    ///
    /// The token after a secret flag is always redacted, even one that starts
    /// with `--`: whether a program reads `--api-key-secret --abc` as a value or
    /// as a missing one is its parser's rule, which argv does not record, so an
    /// innocent flag may be hidden but a credential never shows. After a URL
    /// flag, a token that starts with `--` is read as the next flag, because no
    /// URL starts that way.
    ///
    /// Only long (`--`) flags are recognized, matching the convention's
    /// long-flags-only rule.
    ///
    /// A command line has no structure to route through, so no foreign region
    /// applies.
    pub fn argv<S: AsRef<str>>(&self, args: &[S]) -> Vec<String> {
        let mut out = Vec::with_capacity(args.len());
        // What the flag before this token says of its value.
        let mut value_of = None;
        for arg in args {
            let arg = arg.as_ref();
            let flag = arg.strip_prefix("--");
            out.push(match (value_of.take(), flag) {
                (Some(Protected::Secret), _) => {
                    // The token may itself be a protected flag, when the one
                    // before it took no value; the token after it is then a
                    // value too.
                    value_of = flag.and_then(|name| self.protected_flag(name));
                    REDACTED_MARKER.to_string()
                }
                (Some(Protected::Url), None) => redact_url_field_value(arg, self),
                (_, Some(flag)) => match flag.split_once('=') {
                    Some((name, value)) => match self.protected_flag(name) {
                        Some(Protected::Secret) => format!("--{name}={REDACTED_MARKER}"),
                        Some(Protected::Url) => {
                            format!("--{name}={}", redact_url_field_value(value, self))
                        }
                        None => arg.to_string(),
                    },
                    None => {
                        value_of = self.protected_flag(flag);
                        arg.to_string()
                    }
                },
                (None, None) => arg.to_string(),
            });
        }
        out
    }

    /// Whether this redactor reads `name` as a secret's; see
    /// [`Names::is_secret`].
    ///
    /// This judges one name. A value taken out of a document is judged by its
    /// whole route instead — a secret ancestor hides it as surely as a secret
    /// leaf, and an identifier that selected an array element is not a name at
    /// all — so use [`Redactor::is_secret_path`] and [`Redactor::value_at`]
    /// there rather than testing the path's last segment with this.
    pub fn is_secret_name(&self, name: &str) -> bool {
        self.names.is_secret(name)
    }

    /// Whether this redactor reads `name` as a URL's; see [`Names::is_url`].
    ///
    /// The counterpart to [`Redactor::is_secret_name`], with the same caveat:
    /// for a value taken out of a document, [`Redactor::value_at`] applies the
    /// URL scrubbing its route calls for.
    pub fn is_url_name(&self, name: &str) -> bool {
        self.names.is_url(name)
    }

    /// What a long flag's name says of its value, in its kebab-case spelling or
    /// the snake_case field spelling the convention is defined in.
    fn protected_flag(&self, name: &str) -> Option<Protected> {
        let field = name.replace('-', "_");
        if self.names.is_secret(&field) || self.names.is_secret(name) {
            Some(Protected::Secret)
        } else if self.names.is_url(&field) || self.names.is_url(name) {
            Some(Protected::Url)
        } else {
            None
        }
    }
}

/// How the value under a name is protected.
enum Protected {
    /// Hidden whole.
    Secret,
    /// Scrubbed of the credentials a URL carries.
    Url,
}

// ═══════════════════════════════════════════
// Public API: Redaction & Utility
// ═══════════════════════════════════════════

/// Return a JSON value copy with default `_secret` redaction applied.
pub fn redacted_value(value: &Value) -> Value {
    Redactor::new().value(value)
}

/// Redact a command line by the names of its long flags, using default options.
///
/// Returns `args` with the value of every `_secret`-suffixed long flag replaced
/// by `***` and that of every `_url`-suffixed one scrubbed of credentials,
/// covering both `--flag=value` and `--flag value`. Use [`Redactor::argv`] for
/// listed names.
///
/// Intended for CLIs that record their own invocation — startup diagnostics,
/// audit trails, crash reports — where writing argv verbatim would put a
/// credential in the log.
pub fn redact_argv<S: AsRef<str>>(args: &[S]) -> Vec<String> {
    Redactor::new().argv(args)
}

/// Redact secret components of a single URL string, using default options.
///
/// Returns `url` with its userinfo password and any `_secret`-suffixed query
/// parameter values replaced by `***`.
pub fn redact_url_secrets(url: &str) -> String {
    Redactor::new().url(url)
}

/// Redact complete scheme-prefixed URLs embedded in prose, using default
/// secret-name rules.
///
/// This helper is opt-in. Ordinary structured redaction never scans prose.
pub fn redact_urls_in_text(text: &str) -> String {
    Redactor::new().urls_in_text(text)
}

// ═══════════════════════════════════════════
// Secret Redaction
// ═══════════════════════════════════════════

/// The scalar every redacted span, value, and subtree is replaced with. Also
/// the signal plain rendering reads to tell a hidden field from a live one.
pub(crate) const REDACTED_MARKER: &str = "***";

/// The structured walk standing at one node, with everything the names above
/// it decided. Redacting a whole value and judging a node by its route are the
/// same walk, so the two cannot disagree.
struct Walk<'a> {
    redactor: &'a Redactor,
    regions: Regions<'a>,
    /// What is left of each revealed route that agrees with the steps so far.
    reveal: Vec<&'a [PathStep]>,
    depth: usize,
    /// Below a URL field: strings are scrubbed.
    in_url: bool,
}

impl<'a> Walk<'a> {
    fn new(redactor: &'a Redactor) -> Self {
        Self {
            redactor,
            regions: redactor.names.regions(),
            reveal: redactor.reveal.iter().map(Vec::as_slice).collect(),
            depth: 0,
            in_url: false,
        }
    }

    fn masks(&self, step: &PathStep) -> bool {
        matches!(step, PathStep::Field(key) if self.masks_key(key))
    }

    fn masks_key(&self, key: &str) -> bool {
        !self.regions.inside() && self.redactor.is_secret_name(key) && !self.reveals(key)
    }

    /// Whether a revealed route ends at the member `key`.
    fn reveals(&self, key: &str) -> bool {
        self.reveal
            .iter()
            .any(|route| matches!(route, [PathStep::Field(name)] if name == key))
    }

    fn enter(&self, step: &PathStep) -> Self {
        self.child(match step {
            PathStep::Field(key) => Some(key),
            PathStep::Element => None,
        })
    }

    fn child(&self, key: Option<&str>) -> Self {
        Self {
            redactor: self.redactor,
            regions: self.regions.enter(key),
            reveal: self
                .reveal
                .iter()
                .filter_map(|route| match (route.split_first()?, key) {
                    ((PathStep::Field(name), rest), Some(key)) if name == key => Some(rest),
                    ((PathStep::Element, rest), None) => Some(rest),
                    _ => None,
                })
                .collect(),
            depth: self.depth + 1,
            in_url: self.in_url
                || (!self.regions.inside()
                    && key.is_some_and(|key| self.redactor.is_url_name(key))),
        }
    }

    /// Whether nothing at or below this node can change.
    fn is_settled(&self) -> bool {
        self.regions.inside() && !self.in_url
    }

    fn is_too_deep(&self) -> bool {
        self.depth >= MAX_DEPTH && !self.is_settled()
    }

    fn redact(&self, value: &mut Value) {
        if self.is_settled() {
            return;
        }
        if self.is_too_deep() {
            *value = Value::String(MAX_DEPTH_MARKER.into());
            return;
        }
        match value {
            Value::Object(map) => {
                for (key, child) in map.iter_mut() {
                    if !self.masks_key(key) {
                        self.child(Some(key)).redact(child);
                    } else if !child.is_null() {
                        // A null secret is an *absent* secret. Masking it would
                        // manufacture the appearance of a configured credential:
                        // readers cannot tell `"***"`-because-set from
                        // `"***"`-because-null, so a tool showing its own config
                        // would report every unset secret as configured.
                        // Redaction hides a value that exists; it does not
                        // invent one.
                        *child = Value::String(REDACTED_MARKER.into());
                    }
                }
            }
            Value::Array(items) => {
                let element = self.child(None);
                for item in items {
                    element.redact(item);
                }
            }
            Value::String(text) if self.in_url => {
                *text = redact_url_field_value(text, self.redactor);
            }
            _ => {}
        }
    }
}

const MAX_DEPTH: usize = 256;
const MAX_DEPTH_MARKER: &str = "<afdata:max-depth>";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ── A node out of its document keeps its route ──────────

    fn routed_document() -> Value {
        json!({
            "name": "console",
            "endpoint_url": "https://reviewer:pw@h/?token_secret=t&page=2",
            "mirror_url": [
                "https://u:pw@a/",
                {"nested": "https://u:pw@b/", "key_secret": "k", "plain": "mailto:x@y.z"}
            ],
            "vault_secret": {"inner": {"leaf": "x"}, "list": [1, 2], "gone": null},
            "absent_secret": null,
            "api_token": "configured-name",
            "servers": [
                {"name": "api_secret", "port": 1, "password_secret": "p", "hook_url": "https://u:pw@d/"}
            ],
            "trace": {"session_secret": "s", "callback_url": "https://u:pw@c/", "step": 3},
            "shown_secret": "visible"
        })
    }

    fn compare_nodes(redactor: &Redactor, raw: &Value, shown: &Value, route: &mut Vec<PathStep>) {
        assert_eq!(redactor.value_at(route, raw), *shown, "{route:?}");
        match raw {
            Value::Object(map) => {
                for (key, child) in map {
                    route.push(PathStep::Field(key.clone()));
                    compare_nodes(redactor, child, shown.get(key).unwrap_or(shown), route);
                    route.pop();
                }
            }
            Value::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    route.push(PathStep::Element);
                    compare_nodes(redactor, child, shown.get(index).unwrap_or(shown), route);
                    route.pop();
                }
            }
            _ => {}
        }
    }

    fn route(steps: &[Option<&str>]) -> Vec<PathStep> {
        steps
            .iter()
            .map(|step| step.map_or(PathStep::Element, |key| PathStep::Field(key.to_owned())))
            .collect()
    }

    #[test]
    fn a_routed_node_equals_the_same_node_in_the_redacted_whole() {
        let document = routed_document();
        let regions: [&[Option<&str>]; 7] = [
            &[Some("nowhere"), None],
            &[Some("trace")],
            &[Some("servers"), None],
            &[Some("vault_secret"), Some("inner")],
            &[Some("mirror_url")],
            &[Some("mirror_url"), None],
            &[],
        ];
        for region in regions {
            let names = Names::new()
                .secret_names(["api_token"])
                .foreign_at(route(region));
            let redactor = Redactor::new()
                .names(names)
                .reveal_at(route(&[Some("shown_secret")]))
                .reveal_at(route(&[Some("servers"), None, Some("password_secret")]))
                .reveal_at(route(&[Some("vault_secret"), Some("inner")]));
            let whole = redactor.value(&document);
            compare_nodes(&redactor, &document, &whole, &mut Vec::new());
        }
    }

    #[test]
    fn a_route_carries_secret_ancestors_url_fields_and_absent_secrets() {
        let document = routed_document();
        let redactor = Redactor::new().names(Names::new().secret_names(["api_token"]));
        let at = |path: &str| {
            let document = crate::document::Value::from(document.clone());
            let node =
                crate::document::locate(&document, path, crate::document::Addressing::INDEX_ONLY)
                    .unwrap();
            let value = Value::try_from(node.value).unwrap();
            (
                redactor.value_at(&node.steps, &value),
                redactor.is_secret_path(&node.steps),
            )
        };
        let key = |name: &str| PathStep::Field(name.to_string());

        // A child beneath a secret ancestor is hidden, even a null one.
        assert_eq!(at("/vault_secret/inner/leaf"), (json!("***"), true));
        assert_eq!(at("/vault_secret/list/0"), (json!("***"), true));
        assert_eq!(at("/vault_secret/gone"), (json!("***"), true));
        // The secret field itself stays null when it is null.
        assert_eq!(at("/absent_secret"), (Value::Null, true));
        // A configured exact name counts like the suffix.
        assert_eq!(at("/api_token"), (json!("***"), true));
        // A URL field scrubs the selected string, and each element of a
        // URL collection, without hiding the readable parts.
        assert_eq!(
            at("/endpoint_url"),
            (
                json!("https://reviewer:***@h/?token_secret=***&page=2"),
                false
            )
        );
        assert_eq!(at("/mirror_url/0"), (json!("https://u:***@a/"), false));
        assert_eq!(
            at("/mirror_url/1/nested"),
            (json!("https://u:***@b/"), false)
        );
        // A plain field is itself.
        assert_eq!(at("/name"), (json!("console"), false));
        // Revealing a field lifts that one alone.
        let revealing = Redactor::new().reveal_at([key("shown_secret")]);
        assert_eq!(
            revealing.value_at(&[key("shown_secret")], &json!("visible")),
            json!("visible")
        );
        assert!(!revealing.is_secret_path(&[key("shown_secret")]));
        assert!(revealing.is_secret_path(&[key("trace"), key("shown_secret")]));
    }

    #[test]
    fn an_identifier_that_selects_an_element_is_data_not_a_field_name() {
        use crate::document::{self, Addressing, ArrayIdentity};
        let source = document::Value::from(routed_document());
        let lists = [ArrayIdentity::new("/servers", "name")];
        let located = document::locate(
            &source,
            "/servers/api_secret",
            Addressing::identified(&lists),
        )
        .unwrap();
        assert_eq!(
            located.steps,
            vec![PathStep::Field("servers".to_string()), PathStep::Element]
        );
        let redactor = Redactor::new();
        assert!(!redactor.is_secret_path(&located.steps));
        let element = Value::try_from(located.value).unwrap();
        // The element's own keys still count.
        assert_eq!(
            redactor.value_at(&located.steps, &element),
            json!({"name": "api_secret", "port": 1, "password_secret": "***", "hook_url": "https://u:***@d/"})
        );

        let located = document::locate(
            &source,
            "/servers/api_secret/password_secret",
            Addressing::identified(&lists),
        )
        .unwrap();
        assert!(redactor.is_secret_path(&located.steps));
    }

    #[test]
    fn a_region_path_reads_a_dash_as_the_value_it_meets() {
        let shown = |path: &str, value: Value| {
            Names::new()
                .foreign_at_path(path)
                .map(|names| Redactor::new().names(names).value(&value))
                .ok()
        };
        let row = || json!({"a_secret": 1});
        assert_eq!(
            shown("/m/-", json!({"m": [row(), row()]})),
            Some(json!({"m": [row(), row()]}))
        );
        assert_eq!(
            shown("/m/-", json!({"m": {"-": row(), "x": row()}})),
            Some(json!({"m": {"-": row(), "x": {"a_secret": "***"}}}))
        );
        // An index names one element, and a region covers all of them.
        assert_eq!(
            shown("/m/0", json!({"m": [row()]})),
            Some(json!({"m": [{"a_secret": "***"}]}))
        );
        assert_eq!(shown("m", json!({})), None);
    }

    #[test]
    fn names_inside_a_foreign_region_are_not_read() {
        let redactor = Redactor::new().names(
            Names::new()
                .foreign_at(route(&[Some("rows")]))
                .foreign_at(route(&[Some("vault_secret"), Some("rows")]))
                .foreign_at(route(&[Some("link_url")])),
        );
        let route = |keys: &[&str]| {
            keys.iter()
                .map(|key| PathStep::Field((*key).to_owned()))
                .collect::<Vec<_>>()
        };
        assert!(!redactor.is_secret_path(&route(&["rows", "key_secret"])));
        assert!(redactor.is_secret_path(&route(&["key_secret"])));
        // A secret name above the region still hides it.
        assert!(redactor.is_secret_path(&route(&["vault_secret", "rows", "a"])));
        // The region's own URL name scrubs its strings, whatever they are
        // called inside.
        assert_eq!(
            redactor.value(&json!({
                "rows": [{"key_secret": "k", "home_url": "https://u:p@h/"}],
                "vault_secret": {"rows": 1},
                "link_url": {"key_secret": "https://u:p@h/"}
            })),
            json!({
                "rows": [{"key_secret": "k", "home_url": "https://u:p@h/"}],
                "vault_secret": "***",
                "link_url": {"key_secret": "https://u:***@h/"}
            })
        );
    }

    #[test]
    fn a_route_past_the_depth_bound_is_cut_like_the_whole() {
        let mut document = json!("leaf");
        for _ in 0..(MAX_DEPTH + 4) {
            document = json!({ "k": document });
        }
        let redactor = Redactor::new();
        let whole = redactor.value(&document);
        compare_nodes(&redactor, &document, &whole, &mut Vec::new());
    }

    // ── URL fragments carry secrets too ──────────

    #[test]
    fn url_fragment_params_redacted_like_query_params() {
        assert_eq!(
            redact_url_secrets("https://h/p?token_secret=QUERYLEAK#token_secret=FRAGLEAK"),
            "https://h/p?token_secret=***#token_secret=***"
        );
    }

    #[test]
    fn url_fragment_params_redacted_without_a_query() {
        // The OAuth implicit-flow shape: the credential exists only after '#'.
        assert_eq!(
            redact_url_secrets("https://h/cb#access_token_secret=abc&state=xyz"),
            "https://h/cb#access_token_secret=***&state=xyz"
        );
    }

    #[test]
    fn url_fragment_without_params_is_preserved() {
        for url in [
            "https://h/p?a=1#section",
            "https://h/p#",
            "https://h/p#a/b?c",
        ] {
            assert_eq!(redact_url_secrets(url), url);
        }
    }

    #[test]
    fn url_fragment_honors_secret_names() {
        let redactor = Redactor::new().names(Names::new().secret_names(["token"]));
        assert_eq!(
            redactor.url("https://h/cb#token=abc&page=2"),
            "https://h/cb#token=***&page=2"
        );
    }

    #[test]
    fn url_names_are_exact_and_recurse_through_collections() {
        let names =
            Names::new()
                .secret_names(["token"])
                .url_names(["url", "relays", "synapse_selector"]);
        let redactor = Redactor::new().names(names);
        let input = json!({
            "url": "https://u:pw@h/?token=one",
            "URL": "https://u:visible@h/?token=two",
            "relays": [
                "wss://relay.example/?token=three",
                {"nested": "https://u:pw@nested.example/"}
            ],
            "synapse_selector": "user:pass@host/db",
            "other": "https://u:visible@h/?token=four"
        });

        assert_eq!(
            redactor.value(&input),
            json!({
                "url": "https://u:***@h/?token=***",
                "URL": "https://u:visible@h/?token=two",
                "relays": [
                    "wss://relay.example/?token=***",
                    {"nested": "https://u:***@nested.example/"}
                ],
                "synapse_selector": "***",
                "other": "https://u:visible@h/?token=four"
            })
        );
        assert!(redactor.is_url_name("url"));
        assert!(!redactor.is_url_name("URL"));
    }

    #[test]
    fn prose_url_redaction_is_explicit_and_preserves_punctuation() {
        let message = "connect (https://u:pw@h/?token_secret=one), then wss://h/?token_secret=two. bare user:pw@h stays";
        assert_eq!(
            redact_urls_in_text(message),
            "connect (https://u:***@h/?token_secret=***), then wss://h/?token_secret=***. bare user:pw@h stays"
        );
        assert_eq!(
            redacted_value(&json!({"message": message})),
            json!({"message": message})
        );
    }

    #[test]
    fn prose_url_redaction_honors_secret_names() {
        assert_eq!(
            Redactor::new()
                .names(Names::new().secret_names(["token"]))
                .urls_in_text("see https://h/?token=abc"),
            "see https://h/?token=***"
        );
    }

    // ── One set of names across value, argv, url ──────────

    fn scoped_value() -> Value {
        json!({
            "result": {"api_key_secret": "sk-result"},
            "trace": {"api_key_secret": "sk-trace"}
        })
    }

    fn argv() -> Vec<String> {
        vec!["tool".to_string(), "--api-key-secret=sk-live".to_string()]
    }

    #[test]
    fn values_argv_and_urls_are_all_redacted() {
        let redactor = Redactor::new();
        assert_eq!(
            redactor.value(&scoped_value()),
            json!({
                "result": {"api_key_secret": "***"},
                "trace": {"api_key_secret": "***"}
            })
        );
        assert_eq!(redactor.argv(&argv()), vec!["tool", "--api-key-secret=***"]);
        assert_eq!(
            redactor.url("https://u:pw@h/cb?token_secret=abc"),
            "https://u:***@h/cb?token_secret=***"
        );
    }

    #[test]
    fn foreign_regions_apply_to_values_and_never_to_argv_or_a_bare_url() {
        let redactor = Redactor::new().names(Names::new().foreign_at(route(&[Some("result")])));
        assert_eq!(
            redactor.value(&scoped_value()),
            json!({
                "result": {"api_key_secret": "sk-result"},
                "trace": {"api_key_secret": "***"}
            })
        );
        assert_eq!(redactor.argv(&argv()), vec!["tool", "--api-key-secret=***"]);
        assert_eq!(
            redactor.url("https://u:pw@h/cb?token_secret=abc"),
            "https://u:***@h/cb?token_secret=***"
        );
    }

    #[test]
    fn an_empty_route_leaves_the_whole_value_and_nothing_else() {
        let redactor = Redactor::new().names(Names::new().foreign_at([]));
        assert_eq!(redactor.value(&scoped_value()), scoped_value());
        assert_eq!(redactor.argv(&argv()), vec!["tool", "--api-key-secret=***"]);
    }
}
